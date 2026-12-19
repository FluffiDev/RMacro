use crate::backend;
use crate::icon;
use crate::engine::{Engine, Hotkey, Mode, Settings, Tone};
use crate::logger::{self, Level};
use crate::theme::{self, *};
use crate::widgets::{self, Icon};
use egui::{
    Align, Align2, Button, Color32, DragValue, Frame, Layout, Margin, RichText, ScrollArea, Sense,
    Slider, Ui, pos2, vec2,
};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

/// Settings are written this long after the last change.
const SAVE_DELAY: Duration = Duration::from_secs(1);

fn settings_path() -> Option<PathBuf> {
    #[cfg(windows)]
    let base = std::env::var_os("APPDATA").map(PathBuf::from);
    #[cfg(not(windows))]
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")));
    base.map(|dir| crate::app_dir(dir).join("settings.json"))
}

fn load_settings() -> Settings {
    settings_path()
        .and_then(|path| std::fs::read(path).ok())
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn store_settings(settings: &Settings) {
    let Some(path) = settings_path() else { return };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(json) = serde_json::to_vec_pretty(settings) {
        let _ = std::fs::write(path, json);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FileAction {
    Save,
    Load,
}

/// Shows the system "Save as" / "Open" dialog on a background thread (the dialog
/// blocks until closed) and then saves or loads the chosen file.
fn run_file_dialog(engine: Engine, busy: Arc<AtomicBool>, action: FileAction, last_file: String) {
    let spawned = thread::Builder::new().name("file-dialog".into()).spawn({
        let busy = busy.clone();
        move || {
            let last = (!last_file.is_empty()).then(|| std::path::absolute(&last_file).ok()).flatten();
            let start_dir = last
                .as_deref()
                .and_then(Path::parent)
                .filter(|dir| dir.is_dir())
                .map(Path::to_path_buf)
                .or_else(|| std::env::current_dir().ok());
            let file_name = last
                .as_deref()
                .and_then(Path::file_name)
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| "macro.json".into());

            let mut dialog = rfd::FileDialog::new()
                .add_filter("Macro files (*.json)", &["json"])
                .add_filter("All files", &["*"]);
            if let Some(dir) = start_dir {
                dialog = dialog.set_directory(dir);
            }
            let picked = match action {
                FileAction::Save => dialog.set_title("Save macro").set_file_name(file_name).save_file(),
                FileAction::Load => dialog.set_title("Load macro").pick_file(),
            };

            if picked.is_none() {
                logger::info(match action {
                    FileAction::Save => "Save cancelled",
                    FileAction::Load => "Load cancelled",
                });
            }
            if let Some(mut path) = picked {
                if action == FileAction::Save && path.extension().is_none() {
                    path.set_extension("json");
                }
                let ok = match action {
                    FileAction::Save => engine.save(&path),
                    FileAction::Load => engine.load(&path),
                };
                if ok {
                    engine.lock().settings.file_path = path.to_string_lossy().into_owned();
                }
            }
            busy.store(false, Ordering::SeqCst);
            engine.request_repaint();
        }
    });
    if spawned.is_err() {
        busy.store(false, Ordering::SeqCst);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Events,
    Log,
}

/// State of the Events / Log card for one frame.
struct ActivityTabs {
    tab: Tab,
    /// Log entries logged so far / already seen by the user.
    log_seq: u64,
    log_seen: u64,
    log_problem_seq: u64,
    log_len: usize,
}

/// Human readable list of setting changes, for the activity log.
fn describe_changes(old: &Settings, new: &Settings) -> Vec<String> {
    let on_off = |on: bool| if on { "on" } else { "off" };
    let mut changes = Vec::new();
    if old.loop_enabled != new.loop_enabled {
        changes.push(format!("loop playback {}", on_off(new.loop_enabled)));
    }
    if old.loop_count != new.loop_count {
        changes.push(match new.loop_count {
            0 => "repeat forever".to_string(),
            n => format!("repeat {n} times"),
        });
    }
    if old.loop_delay_ms != new.loop_delay_ms {
        changes.push(format!("pause between loops {} ms", new.loop_delay_ms));
    }
    if old.speed != new.speed {
        changes.push(format!("speed {:.2}×", new.speed));
    }
    for (name, before, after) in [
        ("keyboard", old.record_keyboard, new.record_keyboard),
        ("mouse clicks", old.record_buttons, new.record_buttons),
        ("mouse movement", old.record_motion, new.record_motion),
        ("scroll wheel", old.record_scroll, new.record_scroll),
    ] {
        if before != after {
            changes.push(format!("record {name} {}", on_off(after)));
        }
    }
    if old.mouse_absolute != new.mouse_absolute {
        changes.push(if new.mouse_absolute { "mouse mode absolute" } else { "mouse mode relative" }.to_string());
    }
    if old.merge_motion_ms != new.merge_motion_ms {
        changes.push(format!("mouse smoothing {} ms", new.merge_motion_ms));
    }
    changes
}

pub struct MacroApp {
    engine: Engine,
    saved: Settings,
    changed_at: Option<Instant>,
    /// True while a file dialog is open.
    dialog_open: Arc<AtomicBool>,
    tab: Tab,
    log_seen: u64,
    /// The header logo, rendered at its exact pixel size (side in pixels).
    logo: Option<(usize, egui::TextureHandle)>,
}

/// Size of the header logo, in points.
const LOGO_SIZE: f32 = 44.0;

impl MacroApp {
    pub fn new(ctx: egui::Context) -> Self {
        let settings = load_settings();
        Self {
            engine: Engine::new(ctx, settings.clone()),
            saved: settings,
            changed_at: None,
            dialog_open: Arc::new(AtomicBool::new(false)),
            tab: Tab::Events,
            // Startup messages don't count as "new".
            log_seen: logger::counters().0,
            logo: None,
        }
    }

    /// Writes settings to disk shortly after they change. Returns when to check again.
    pub fn autosave(&mut self, now: Instant) -> Option<Instant> {
        let current = self.engine.lock().settings.clone();
        if current == self.saved {
            self.changed_at = None;
            return None;
        }
        let due = *self.changed_at.get_or_insert(now) + SAVE_DELAY;
        if now < due {
            return Some(due);
        }
        let changes = describe_changes(&self.saved, &current);
        if !changes.is_empty() {
            logger::info(format!("Settings changed: {}", changes.join(", ")));
        }
        store_settings(&current);
        self.saved = current;
        self.changed_at = None;
        None
    }

    pub fn is_binding(&self) -> bool {
        self.engine.is_binding()
    }

    pub fn shutdown(&mut self) {
        self.engine.shutdown();
        logger::info(format!("{} closed", crate::APP_NAME));
        let current = self.engine.lock().settings.clone();
        if current != self.saved {
            store_settings(&current);
        }
    }

    pub fn ui(&mut self, ui: &mut Ui) {
        let engine = self.engine.clone();
        let (view, original) = {
            let s = engine.lock();
            let view = View {
                mode: s.mode,
                loop_iteration: s.loop_iteration,
                progress: s.progress,
                event_count: s.events.len(),
                duration_us: s.duration_us,
                message: s.message.clone(),
                tone: s.tone,
                status: s.backend_status.clone(),
                record_key: s.settings.record_key.name(),
                play_key: s.settings.play_key.name(),
                dialog_open: self.dialog_open.load(Ordering::SeqCst),
                time: ui.input(|i| i.time),
            };
            (view, s.settings.clone())
        };
        let mut settings = original.clone();
        let (log_seq, log_problem_seq, log_len) = logger::counters();
        let mut tabs = ActivityTabs {
            tab: self.tab,
            log_seq,
            log_seen: self.log_seen,
            log_problem_seq,
            log_len,
        };
        let wide = ui.available_width() >= 860.0;
        if view.mode == Mode::Recording {
            // Blinks the recording dot.
            ui.ctx().request_repaint_after(Duration::from_millis(500));
        }

        let logo_side = (LOGO_SIZE * ui.ctx().pixels_per_point()).round().max(1.0) as usize;
        if self.logo.as_ref().is_none_or(|(side, _)| *side != logo_side) {
            let image = egui::ColorImage::from_rgba_unmultiplied([logo_side; 2], &icon::rgba(logo_side));
            let texture = ui.ctx().load_texture("logo", image, egui::TextureOptions::LINEAR);
            self.logo = Some((logo_side, texture));
        }
        let logo = self.logo.as_ref().map(|(_, texture)| texture.id());

        egui::Panel::top("header")
            .frame(Frame::new().fill(BG).inner_margin(Margin { left: 20, right: 20, top: 16, bottom: 10 }))
            .show_separator_line(false)
            .resizable(false)
            .show(ui, |ui| header(ui, &view, logo));

        egui::Panel::bottom("status_bar")
            .frame(Frame::new().fill(SURFACE).inner_margin(Margin::symmetric(20, 8)))
            .resizable(false)
            .show(ui, |ui| status_bar(ui, &view));

        let dialog_open = &self.dialog_open;
        if wide {
            egui::Panel::left("sidebar")
                .resizable(false)
                .exact_size(420.0)
                .show_separator_line(false)
                .frame(Frame::new().fill(BG).inner_margin(Margin { left: 20, right: 6, top: 6, bottom: 14 }))
                .show(ui, |ui| {
                    ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 12.0;
                        ui.set_max_width(ui.available_width() - 12.0);
                        error_banner(ui, &view);
                        controls_card(ui, &engine, &view, &settings);
                        playback_card(ui, &view, &mut settings);
                        recording_card(ui, &view, &mut settings);
                        hotkeys_card(ui, &engine, &view);
                        file_card(ui, &engine, &view, &settings, dialog_open);
                    });
                });
            egui::CentralPanel::default_margins()
                .frame(Frame::new().fill(BG).inner_margin(Margin { left: 8, right: 20, top: 6, bottom: 14 }))
                .show(ui, |ui| activity_card(ui, &engine, &view, None, &mut tabs));
        } else {
            egui::CentralPanel::default_margins()
                .frame(Frame::new().fill(BG).inner_margin(Margin { left: 16, right: 6, top: 6, bottom: 14 }))
                .show(ui, |ui| {
                    ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 12.0;
                        ui.set_max_width(ui.available_width() - 12.0);
                        error_banner(ui, &view);
                        controls_card(ui, &engine, &view, &settings);
                        activity_card(ui, &engine, &view, Some(300.0), &mut tabs);
                        playback_card(ui, &view, &mut settings);
                        recording_card(ui, &view, &mut settings);
                        hotkeys_card(ui, &engine, &view);
                        file_card(ui, &engine, &view, &settings, dialog_open);
                    });
                });
        }

        self.tab = tabs.tab;
        self.log_seen = if tabs.tab == Tab::Log { log_seq } else { tabs.log_seen };

        if settings != original {
            let mut s = engine.lock();
            // Hotkeys may have been rebound by the input thread in the meantime,
            // and the file path changed by the file dialog thread.
            settings.record_key = s.settings.record_key;
            settings.play_key = s.settings.play_key;
            settings.file_path = std::mem::take(&mut s.settings.file_path);
            s.settings = settings;
        }
    }
}

/// Everything the UI needs from the engine for one frame.
struct View {
    mode: Mode,
    loop_iteration: u32,
    progress: usize,
    event_count: usize,
    duration_us: u64,
    message: String,
    tone: Tone,
    status: Vec<(bool, String)>,
    record_key: String,
    play_key: String,
    dialog_open: bool,
    time: f64,
}

fn format_seconds(us: u64) -> String {
    let secs = us as f64 / 1e6;
    if secs < 60.0 {
        format!("{secs:.2} s")
    } else {
        format!("{}:{:05.2}", (secs / 60.0) as u64, secs % 60.0)
    }
}

fn format_delay(us: u32) -> String {
    if us < 1_000_000 {
        format!("+{:.1} ms", us as f64 / 1000.0)
    } else {
        format!("+{:.2} s", us as f64 / 1e6)
    }
}

fn dim(text: impl Into<String>) -> RichText {
    RichText::new(text).size(12.5).color(TEXT_DIM)
}

fn header(ui: &mut Ui, view: &View, logo: Option<egui::TextureId>) {
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(vec2(LOGO_SIZE, LOGO_SIZE), Sense::hover());
        if let Some(logo) = logo {
            // Snap to whole pixels so each texel lands on exactly one screen pixel.
            let ppp = ui.ctx().pixels_per_point();
            let min = ((rect.min.to_vec2() * ppp).round() / ppp).to_pos2();
            let side = (LOGO_SIZE * ppp).round() / ppp;
            let uv = egui::Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
            ui.painter().image(logo, egui::Rect::from_min_size(min, vec2(side, side)), uv, Color32::WHITE);
        }
        ui.add_space(4.0);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            ui.label(RichText::new(crate::APP_NAME).font(theme::semibold(18.0)).color(TEXT));
            ui.label(RichText::new("Record and replay keyboard & mouse input").size(12.5).color(TEXT_FAINT));
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let blink = (view.time * 2.0) as i64 % 2 == 0;
            let (text, color, dot) = match view.mode {
                Mode::Idle if view.event_count > 0 => ("Ready to play".to_string(), GREEN, true),
                Mode::Idle => ("Ready".to_string(), TEXT_DIM, true),
                Mode::Recording => ("Recording".to_string(), RED, blink),
                Mode::Playing => ("Playing".to_string(), GREEN, true),
                Mode::Binding(_) => ("Waiting for a key".to_string(), AMBER, true),
            };
            widgets::pill(ui, &text, color, dot);
        });
    });
}

fn status_bar(ui: &mut Ui, view: &View) {
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        let info: Vec<&str> = view.status.iter().filter(|(err, _)| !err).map(|(_, t)| t.as_str()).collect();
        if !info.is_empty() {
            ui.label(RichText::new(info.join("  ·  ")).size(12.0).color(TEXT_FAINT));
            let (rect, _) = ui.allocate_exact_size(vec2(8.0, 8.0), Sense::hover());
            ui.painter().circle_filled(rect.center(), 3.5, GREEN);
            ui.add_space(12.0);
        }
        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
            let color = match view.tone {
                Tone::Info => ACCENT,
                Tone::Success => GREEN,
                Tone::Warning => AMBER,
                Tone::Error => RED,
            };
            let (rect, _) = ui.allocate_exact_size(vec2(8.0, 8.0), Sense::hover());
            ui.painter().circle_filled(rect.center(), 4.0, color);
            let text_color = if view.tone == Tone::Info { TEXT } else { color };
            ui.add(egui::Label::new(RichText::new(&view.message).color(text_color)).truncate())
                .on_hover_text(&view.message);
        });
    });
}

fn error_banner(ui: &mut Ui, view: &View) {
    for (is_error, text) in &view.status {
        if *is_error {
            Frame::new()
                .fill(RED.gamma_multiply(0.12))
                .stroke(egui::Stroke::new(1.0, RED.gamma_multiply(0.5)))
                .corner_radius(12)
                .inner_margin(Margin::same(14))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(RichText::new("Setup needed").font(theme::semibold(14.0)).color(RED));
                    ui.label(RichText::new(text).color(TEXT));
                });
        }
    }
}

fn controls_card(ui: &mut Ui, engine: &Engine, view: &View, settings: &Settings) {
    widgets::card(ui, "", "", |ui| {
        let gap = 10.0;
        let width = ((ui.available_width() - gap) / 2.0).floor();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            let recording = view.mode == Mode::Recording;
            let response = ui
                .add_enabled_ui(matches!(view.mode, Mode::Idle | Mode::Recording), |ui| {
                    widgets::action_button(
                        ui,
                        if recording { Icon::Stop } else { Icon::Record },
                        if recording { "Stop" } else { "Record" },
                        &format!("Hotkey  {}", view.record_key),
                        RED,
                        recording,
                        width,
                    )
                })
                .inner
                .on_hover_text(if recording {
                    "Finish the recording"
                } else {
                    "Start capturing keyboard and mouse input (replaces the current recording)"
                });
            if response.clicked() {
                engine.toggle_record(Instant::now(), true);
            }

            let playing = view.mode == Mode::Playing;
            let can_play = playing || (view.mode == Mode::Idle && view.event_count > 0);
            let response = ui
                .add_enabled_ui(can_play, |ui| {
                    widgets::action_button(
                        ui,
                        if playing { Icon::Stop } else { Icon::Play },
                        if playing { "Stop" } else { "Play" },
                        &format!("Hotkey  {}", view.play_key),
                        GREEN,
                        playing,
                        width,
                    )
                })
                .inner
                .on_hover_text(if playing { "Stop playback" } else { "Replay the recorded macro" })
                .on_disabled_hover_text("Record something first");
            if response.clicked() {
                engine.toggle_play();
            }
        });

        ui.add_space(2.0);
        match view.mode {
            Mode::Playing => {
                let fraction = view.progress as f32 / view.event_count.max(1) as f32;
                ui.add(
                    egui::ProgressBar::new(fraction)
                        .fill(GREEN)
                        .desired_height(6.0)
                        .corner_radius(3),
                );
                ui.horizontal(|ui| {
                    let loops = match (settings.loop_enabled, settings.loop_count) {
                        (false, _) => "Single run".to_string(),
                        (true, 0) => format!("Loop {}, repeating until stopped", view.loop_iteration),
                        (true, n) => format!("Loop {} of {n}", view.loop_iteration),
                    };
                    ui.label(dim(loops));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(dim(format!("{} / {} events", view.progress, view.event_count)));
                    });
                });
            }
            Mode::Recording => {
                ui.label(dim(format!(
                    "Capturing input…  {} events  ·  {}",
                    view.event_count,
                    format_seconds(view.duration_us)
                )));
            }
            _ if view.event_count > 0 => {
                ui.label(dim(format!(
                    "{} events  ·  {} long",
                    view.event_count,
                    format_seconds(view.duration_us)
                )));
            }
            _ => {
                ui.label(dim(format!(
                    "Tip: press {} anywhere to start recording, then again to stop.",
                    view.record_key
                )));
            }
        }
    });
}

fn playback_card(ui: &mut Ui, view: &View, settings: &mut Settings) {
    widgets::card(ui, "Playback", "How the macro is replayed", |ui| {
        ui.add_enabled_ui(view.mode != Mode::Playing, |ui| {
            widgets::toggle_row(
                ui,
                &mut settings.loop_enabled,
                "Loop playback",
                "Repeat the macro instead of playing it once",
            );
            egui::Grid::new("playback_grid").num_columns(2).spacing([16.0, 10.0]).show(ui, |ui| {
                if settings.loop_enabled {
                    widgets::field_label(ui, "Repeat");
                    ui.horizontal(|ui| {
                        let forever = settings.loop_count == 0;
                        if let Some(forever) = widgets::segmented(ui, forever, ["Forever", "Times"]) {
                            settings.loop_count = if forever { 0 } else { 5 };
                        }
                        if settings.loop_count > 0 {
                            ui.add(DragValue::new(&mut settings.loop_count).range(1..=1_000_000).suffix("×"))
                                .on_hover_text("How many times to play the macro");
                        }
                    });
                    ui.end_row();

                    widgets::field_label(ui, "Pause between");
                    ui.add(
                        DragValue::new(&mut settings.loop_delay_ms)
                            .range(0..=3_600_000)
                            .speed(10)
                            .suffix(" ms"),
                    )
                    .on_hover_text("Wait this long before starting the next loop");
                    ui.end_row();
                }

                widgets::field_label(ui, "Speed");
                ui.add(Slider::new(&mut settings.speed, 0.1..=10.0).logarithmic(true).suffix("×"))
                    .on_hover_text("Playback speed. 2× plays twice as fast");
                ui.end_row();

                ui.label("");
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    for preset in [0.5, 1.0, 2.0, 4.0] {
                        let selected = (settings.speed - preset).abs() < 1e-6;
                        let text = RichText::new(format!("{preset}×")).size(12.5);
                        if ui
                            .add(Button::selectable(selected, text).min_size(vec2(44.0, 24.0)))
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .clicked()
                        {
                            settings.speed = preset;
                        }
                    }
                });
                ui.end_row();
            });
        });
    });
}

fn recording_card(ui: &mut Ui, view: &View, settings: &mut Settings) {
    widgets::card(ui, "Recording", "Choose what gets captured", |ui| {
        ui.add_enabled_ui(view.mode != Mode::Recording, |ui| {
            egui::Grid::new("record_grid").num_columns(2).spacing([28.0, 10.0]).show(ui, |ui| {
                widgets::toggle_row(ui, &mut settings.record_keyboard, "Keyboard", "Key presses and releases");
                widgets::toggle_row(ui, &mut settings.record_buttons, "Mouse clicks", "Mouse button presses and releases");
                ui.end_row();
                widgets::toggle_row(ui, &mut settings.record_motion, "Mouse movement", "Cursor movement");
                widgets::toggle_row(ui, &mut settings.record_scroll, "Scroll wheel", "Scrolling");
                ui.end_row();
            });
            ui.add_space(2.0);
            if backend::ABSOLUTE_MOUSE_SUPPORTED {
                ui.add_enabled_ui(settings.record_motion, |ui| {
                    ui.horizontal(|ui| {
                        widgets::field_label(ui, "Mouse mode").on_hover_text(
                            "Relative: records mouse movement the way games read it (camera, aiming). \
                             Absolute: records exact cursor positions, best for clicking on the desktop.",
                        );
                        if let Some(relative) =
                            widgets::segmented(ui, !settings.mouse_absolute, ["Relative (games)", "Absolute (desktop)"])
                        {
                            settings.mouse_absolute = !relative;
                        }
                    });
                });
            }
            ui.add_enabled_ui(settings.record_motion, |ui| {
                ui.horizontal(|ui| {
                    let tip = "Mouse moves closer together than this are merged into one event. \
                               Keeps recordings small; 0 keeps every single move.";
                    widgets::field_label(ui, "Mouse smoothing").on_hover_text(tip);
                    ui.add(DragValue::new(&mut settings.merge_motion_ms).range(0..=100).suffix(" ms"))
                        .on_hover_text(tip);
                });
            });
        });
    });
}

fn hotkeys_card(ui: &mut Ui, engine: &Engine, view: &View) {
    widgets::card(ui, "Hotkeys", "Work everywhere, even when this window is in the background", |ui| {
        egui::Grid::new("hotkeys_grid").num_columns(3).spacing([16.0, 10.0]).show(ui, |ui| {
            for (label, which, key) in [
                ("Record / stop", Hotkey::Record, &view.record_key),
                ("Play / stop", Hotkey::Play, &view.play_key),
            ] {
                widgets::field_label(ui, label);
                let binding = view.mode == Mode::Binding(which);
                widgets::keycap(ui, if binding { "Press a key or button…" } else { key }, binding);
                if binding {
                    if widgets::secondary_button(ui, "Cancel", true).clicked() {
                        engine.cancel_binding();
                    }
                } else if widgets::secondary_button(ui, "Change", view.mode == Mode::Idle)
                    .on_hover_text("Click, then press a key or an extra mouse button (middle, back, forward)")
                    .clicked()
                {
                    engine.begin_binding(which);
                }
                ui.end_row();
            }
        });
    });
}

fn file_card(ui: &mut Ui, engine: &Engine, view: &View, settings: &Settings, dialog_open: &Arc<AtomicBool>) {
    widgets::card(ui, "Macro file", "Save your recording or load an earlier one", |ui| {
        ui.horizontal(|ui| {
            let can_save = !view.dialog_open && view.event_count > 0 && view.mode != Mode::Recording;
            let save = widgets::primary_button(ui, "Save…", can_save)
                .on_hover_text("Save the macro to a .json file")
                .on_disabled_hover_text("Record something first");
            let load = widgets::secondary_button(ui, "Load…", !view.dialog_open && view.mode == Mode::Idle)
                .on_hover_text("Load a macro from a .json file");
            let action = if save.clicked() {
                Some(FileAction::Save)
            } else if load.clicked() {
                Some(FileAction::Load)
            } else {
                None
            };
            if let Some(action) = action {
                dialog_open.store(true, Ordering::SeqCst);
                run_file_dialog(engine.clone(), dialog_open.clone(), action, settings.file_path.clone());
            }
        });
        if view.dialog_open {
            ui.label(RichText::new("Waiting for the file dialog…").size(12.5).color(AMBER));
        }
        if settings.file_path.is_empty() {
            ui.label(dim("Not saved yet"));
        } else {
            let path = Path::new(&settings.file_path);
            let name = path.file_name().map_or(settings.file_path.clone(), |n| n.to_string_lossy().into_owned());
            Frame::new()
                .fill(SURFACE_2)
                .corner_radius(8)
                .inner_margin(Margin::symmetric(10, 6))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.add(egui::Label::new(RichText::new(name).font(theme::semibold(13.5)).color(TEXT)).truncate());
                    if let Some(dir) = std::path::absolute(path).ok().as_deref().and_then(Path::parent) {
                        ui.add(egui::Label::new(RichText::new(dir.display().to_string()).size(12.0).color(TEXT_FAINT)).truncate())
                            .on_hover_text(&settings.file_path);
                    }
                });
        }
    });
}

const ROW_HEIGHT: f32 = 26.0;
const COL_INDEX: f32 = 44.0;
const COL_TIME: f32 = 58.0;
const COL_TYPE: f32 = 146.0;
const COL_DETAILS: f32 = 218.0;

fn category_color(category: &str) -> Color32 {
    match category {
        "KEY" => ACCENT,
        "MOUSE" => BLUE,
        "MOVE" => TEAL,
        _ => AMBER,
    }
}

fn activity_card(ui: &mut Ui, engine: &Engine, view: &View, fixed_height: Option<f32>, tabs: &mut ActivityTabs) {
    widgets::card(ui, "", "", |ui| {
        ui.horizontal(|ui| {
            let unseen = tabs.log_seq.saturating_sub(tabs.log_seen);
            let log_badge = (tabs.tab != Tab::Log && unseen > 0).then(|| {
                let text = if unseen > 99 { "99+".to_string() } else { unseen.to_string() };
                let color = if tabs.log_problem_seq > tabs.log_seen { RED } else { ACCENT.gamma_multiply(0.8) };
                (text, color)
            });
            let selected = if tabs.tab == Tab::Events { 0 } else { 1 };
            if let Some(i) = widgets::tab_bar(ui, selected, &[("Events", None), ("Log", log_badge)]) {
                tabs.tab = if i == 0 { Tab::Events } else { Tab::Log };
            }

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| match tabs.tab {
                Tab::Events => {
                    let enabled = view.mode == Mode::Idle && view.event_count > 0;
                    if ui
                        .add_enabled(enabled, Button::new("Clear").min_size(vec2(64.0, 28.0)))
                        .on_hover_text("Delete the current recording")
                        .clicked()
                    {
                        engine.clear();
                    }
                }
                Tab::Log => {
                    if ui
                        .add_enabled(tabs.log_len > 0, Button::new("Clear").min_size(vec2(64.0, 28.0)))
                        .on_hover_text("Clear this view (the log file is kept)")
                        .clicked()
                    {
                        logger::clear_view();
                        tabs.log_seen = tabs.log_seq;
                    }
                    if ui
                        .add_enabled(logger::path().is_some(), Button::new("Open file").min_size(vec2(84.0, 28.0)))
                        .on_hover_text("Open the full log file in your default app")
                        .clicked()
                    {
                        logger::open_in_system_viewer();
                    }
                }
            });
        });

        let subtitle = match tabs.tab {
            Tab::Events if view.event_count == 0 => "Nothing recorded yet".to_string(),
            Tab::Events => format!("{} events  ·  {}", view.event_count, format_seconds(view.duration_us)),
            Tab::Log => match logger::path() {
                Some(path) => format!("Saved to {}", path.display()),
                None => "Not saved to disk (log file unavailable)".to_string(),
            },
        };
        ui.add(egui::Label::new(RichText::new(subtitle).size(12.0).color(TEXT_FAINT)).truncate());
        ui.add_space(2.0);

        let height = fixed_height.unwrap_or_else(|| ui.available_height()).max(120.0);
        if tabs.tab == Tab::Log {
            log_list(ui, height, tabs.log_len);
            return;
        }
        if view.event_count == 0 {
            empty_state(ui, view, height);
            return;
        }

        // Column headings.
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 18.0), Sense::hover());
        let painter = ui.painter();
        let heading = |x: f32, align: Align2, text: &str| {
            painter.text(pos2(rect.left() + x, rect.center().y), align, text, theme::semibold(11.0), TEXT_FAINT);
        };
        heading(COL_INDEX, Align2::RIGHT_CENTER, "#");
        heading(COL_TIME, Align2::LEFT_CENTER, "DELAY");
        heading(COL_TYPE, Align2::LEFT_CENTER, "TYPE");
        heading(COL_DETAILS, Align2::LEFT_CENTER, "DETAILS");

        let list_height = height - 22.0;
        let playing = view.mode == Mode::Playing;
        let mut scroll = ScrollArea::vertical()
            .id_salt("events")
            .max_height(list_height)
            .auto_shrink([false, false])
            .stick_to_bottom(view.mode == Mode::Recording);
        if playing && view.progress > 0 {
            // Keep the event being played in the middle of the list.
            let offset = (view.progress - 1) as f32 * ROW_HEIGHT - list_height / 2.0 + ROW_HEIGHT / 2.0;
            scroll = scroll.vertical_scroll_offset(offset.max(0.0));
        }
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            scroll.show_rows(ui, ROW_HEIGHT, view.event_count, |ui, rows| {
                let s = engine.lock();
                for i in rows {
                    let Some(event) = s.events.get(i) else { break };
                    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_HEIGHT), Sense::hover());
                    let painter = ui.painter();
                    let y = rect.center().y;
                    if playing && i + 1 == view.progress {
                        painter.rect_filled(rect, 6, GREEN.gamma_multiply(0.16));
                    } else if i % 2 == 1 {
                        painter.rect_filled(rect, 6, SURFACE_2.gamma_multiply(0.6));
                    }
                    painter.text(
                        pos2(rect.left() + COL_INDEX, y),
                        Align2::RIGHT_CENTER,
                        i + 1,
                        egui::FontId::monospace(12.0),
                        TEXT_FAINT,
                    );
                    painter.text(
                        pos2(rect.left() + COL_TIME, y),
                        Align2::LEFT_CENTER,
                        format_delay(event.delay_us),
                        egui::FontId::proportional(12.5),
                        TEXT_DIM,
                    );
                    let category = event.action.category();
                    let color = category_color(category);
                    let chip = egui::Rect::from_min_size(pos2(rect.left() + COL_TYPE, y - 9.0), vec2(58.0, 18.0));
                    painter.rect_filled(chip, 5, color.gamma_multiply(0.18));
                    painter.text(chip.center(), Align2::CENTER_CENTER, category, theme::semibold(10.5), color);
                    painter.text(
                        pos2(rect.left() + COL_DETAILS, y),
                        Align2::LEFT_CENTER,
                        event.action.details(),
                        egui::FontId::proportional(13.5),
                        TEXT,
                    );
                }
            });
        });
    });
}

const LOG_ROW_HEIGHT: f32 = 24.0;

fn level_color(level: Level) -> Color32 {
    match level {
        Level::Info => ACCENT,
        Level::Success => GREEN,
        Level::Warning => AMBER,
        Level::Error => RED,
    }
}

fn log_list(ui: &mut Ui, height: f32, len: usize) {
    if len == 0 {
        ui.allocate_ui_with_layout(vec2(ui.available_width(), height), Layout::top_down(Align::Center), |ui| {
            ui.set_min_height(height);
            ui.add_space((height / 2.0 - 30.0).max(8.0));
            ui.label(RichText::new("The log is empty").font(theme::semibold(15.0)).color(TEXT));
            ui.label(RichText::new("New activity will show up here.").size(13.0).color(TEXT_DIM));
        });
        return;
    }
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        ScrollArea::vertical()
            .id_salt("log")
            .max_height(height)
            .auto_shrink([false, false])
            .stick_to_bottom(true)
            .show_rows(ui, LOG_ROW_HEIGHT, len, |ui, rows| {
                logger::with_entries(|entries| {
                    for i in rows {
                        let Some(entry) = entries.get(i) else { break };
                        let (rect, response) =
                            ui.allocate_exact_size(vec2(ui.available_width(), LOG_ROW_HEIGHT), Sense::hover());
                        let painter = ui.painter_at(rect);
                        let y = rect.center().y;
                        let color = level_color(entry.level);
                        if entry.level == Level::Error {
                            painter.rect_filled(rect, 6, RED.gamma_multiply(0.1));
                        } else if i % 2 == 1 {
                            painter.rect_filled(rect, 6, SURFACE_2.gamma_multiply(0.6));
                        }
                        painter.text(
                            pos2(rect.left() + 8.0, y),
                            Align2::LEFT_CENTER,
                            &entry.time,
                            egui::FontId::monospace(12.0),
                            TEXT_FAINT,
                        );
                        let chip = egui::Rect::from_min_size(pos2(rect.left() + 80.0, y - 9.0), vec2(50.0, 18.0));
                        painter.rect_filled(chip, 5, color.gamma_multiply(0.18));
                        painter.text(chip.center(), Align2::CENTER_CENTER, entry.level.label(), theme::semibold(10.5), color);
                        let text_color = match entry.level {
                            Level::Error => Color32::from_rgb(252, 165, 165),
                            Level::Warning => Color32::from_rgb(253, 211, 140),
                            _ => TEXT,
                        };
                        painter.text(
                            pos2(rect.left() + 142.0, y),
                            Align2::LEFT_CENTER,
                            &entry.text,
                            egui::FontId::proportional(13.0),
                            text_color,
                        );
                        response.on_hover_text(&entry.text);
                    }
                });
            });
    });
}

fn empty_state(ui: &mut Ui, view: &View, height: f32) {
    ui.allocate_ui_with_layout(
        vec2(ui.available_width(), height),
        Layout::top_down(Align::Center),
        |ui| {
            ui.set_min_height(height);
            ui.add_space((height / 2.0 - 70.0).max(8.0));
            let (rect, _) = ui.allocate_exact_size(vec2(56.0, 56.0), Sense::hover());
            ui.painter().circle_filled(rect.center(), 28.0, SURFACE_2);
            let icon_color = if view.mode == Mode::Recording { RED } else { TEXT_FAINT };
            widgets::paint_icon(ui.painter(), Icon::Record, rect.center(), 18.0, icon_color);
            ui.add_space(6.0);
            let (title, body) = if view.mode == Mode::Recording {
                ("Listening…".to_string(), "Use your keyboard and mouse. Everything appears here.".to_string())
            } else {
                (
                    "No events yet".to_string(),
                    format!("Press {} or the Record button to capture keyboard and mouse input.", view.record_key),
                )
            };
            ui.label(RichText::new(title).font(theme::semibold(15.0)).color(TEXT));
            ui.label(RichText::new(body).size(13.0).color(TEXT_DIM));
        },
    );
}
