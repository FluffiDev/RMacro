//! Recording / playback state machine shared by the GUI and the input threads.

use crate::backend::{self, Action, Button, InputEvent, Injector, Key};
use crate::logger::{self, Level};
use crate::mem;
use serde::{Deserialize, Deserializer, Serialize};
use std::fs::File;
use std::io::{BufReader, BufWriter, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

/// Stack size for the app's helper threads; they do very little work.
const THREAD_STACK: usize = 128 * 1024;

/// One recorded event: 16 bytes.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Recorded {
    /// Time since the previous event (or since recording started), in microseconds.
    pub delay_us: u32,
    pub action: Action,
}

const _: () = assert!(std::mem::size_of::<Recorded>() <= 16);

#[derive(Serialize, Deserialize)]
struct MacroFile<P, E> {
    platform: P,
    events: E,
}

/// How a status message should be presented.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Info,
    Success,
    Warning,
    Error,
}

/// What a hotkey is bound to: a keyboard key or an extra mouse button.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Trigger {
    Key(Key),
    Button { button: Button },
}

impl Trigger {
    pub fn name(&self) -> String {
        match self {
            Trigger::Key(key) => backend::key_name(key),
            Trigger::Button { button } => format!("Mouse {}", backend::button_name(button)),
        }
    }

    /// The trigger an input action corresponds to, and whether it is a press.
    fn from_action(action: &Action) -> Option<(Trigger, bool)> {
        match *action {
            Action::Key { key, down } => Some((Trigger::Key(key), down)),
            Action::Button { button, down } if backend::bindable_button(&button) => {
                Some((Trigger::Button { button }, down))
            }
            _ => None,
        }
    }
}

/// Reads a hotkey, falling back to the default if the stored value is from an
/// older, incompatible version.
fn lenient_trigger<'de, D: Deserializer<'de>>(deserializer: D, default: Key) -> Result<Trigger, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value).unwrap_or(Trigger::Key(default)))
}

fn lenient_record_key<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Trigger, D::Error> {
    lenient_trigger(deserializer, backend::DEFAULT_RECORD_KEY)
}

fn lenient_play_key<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Trigger, D::Error> {
    lenient_trigger(deserializer, backend::DEFAULT_PLAY_KEY)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hotkey {
    Record,
    Play,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Idle,
    Recording,
    Playing,
    /// Waiting for the user to press the new key for a hotkey.
    Binding(Hotkey),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    #[serde(deserialize_with = "lenient_record_key")]
    pub record_key: Trigger,
    #[serde(deserialize_with = "lenient_play_key")]
    pub play_key: Trigger,
    pub loop_enabled: bool,
    /// Number of repetitions when looping; 0 = forever.
    pub loop_count: u32,
    pub loop_delay_ms: u64,
    pub speed: f64,
    pub record_keyboard: bool,
    pub record_buttons: bool,
    pub record_motion: bool,
    pub record_scroll: bool,
    /// Consecutive mouse moves closer together than this are merged into one event.
    pub merge_motion_ms: u32,
    /// Record absolute cursor positions instead of relative motion (Windows only).
    /// Relative motion is what games read; absolute is exact for desktop clicking.
    pub mouse_absolute: bool,
    pub file_path: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            record_key: Trigger::Key(backend::DEFAULT_RECORD_KEY),
            play_key: Trigger::Key(backend::DEFAULT_PLAY_KEY),
            loop_enabled: false,
            loop_count: 0,
            loop_delay_ms: 0,
            speed: 1.0,
            record_keyboard: true,
            record_buttons: true,
            record_motion: true,
            record_scroll: true,
            merge_motion_ms: 4,
            mouse_absolute: false,
            file_path: String::new(),
        }
    }
}

pub struct State {
    pub mode: Mode,
    /// Shared with the playback thread instead of being copied.
    pub events: Arc<Vec<Recorded>>,
    /// Sum of all event delays.
    pub duration_us: u64,
    pub settings: Settings,
    pub loop_iteration: u32,
    pub progress: usize,
    pub message: String,
    pub tone: Tone,
    /// (is_error, text) lines describing the input backend.
    pub backend_status: Vec<(bool, String)>,
    record_last: Instant,
    record_keys: Vec<Key>,
    record_buttons: Vec<Button>,
    hotkeys_down: Vec<Trigger>,
}

/// Updates a held-set and reports whether the event should be kept: releases for
/// things never pressed (e.g. the click that started a recording) are dropped.
fn track<T: PartialEq>(held: &mut Vec<T>, item: T, down: bool) -> bool {
    if down {
        if !held.contains(&item) {
            held.push(item);
        }
        true
    } else if let Some(pos) = held.iter().position(|h| *h == item) {
        held.remove(pos);
        true
    } else {
        false
    }
}

impl State {
    /// Shows a status message and records it in the activity log.
    fn say(&mut self, tone: Tone, text: impl Into<String>) {
        self.tone = tone;
        self.message = text.into();
        let level = match tone {
            Tone::Info => Level::Info,
            Tone::Success => Level::Success,
            Tone::Warning => Level::Warning,
            Tone::Error => Level::Error,
        };
        logger::log(level, self.message.clone());
    }
}

fn sum_delays(events: &[Recorded]) -> u64 {
    events.iter().map(|e| e.delay_us as u64).sum()
}

impl State {
    fn record(&mut self, event: InputEvent) {
        let settings = &self.settings;
        let keep = match &event.action {
            Action::Key { key, down } => {
                settings.record_keyboard && track(&mut self.record_keys, *key, *down)
            }
            Action::Button { button, down } => {
                settings.record_buttons && track(&mut self.record_buttons, *button, *down)
            }
            // Windows reports both kinds of motion; keep the one the user chose.
            Action::MoveTo { .. } => {
                settings.record_motion && settings.mouse_absolute && backend::ABSOLUTE_MOUSE_SUPPORTED
            }
            Action::MoveBy { .. } => {
                settings.record_motion && !(settings.mouse_absolute && backend::ABSOLUTE_MOUSE_SUPPORTED)
            }
            Action::Scroll { .. } => settings.record_scroll,
        };
        if !keep {
            return;
        }

        let events = Arc::make_mut(&mut self.events);
        let since_last = event.time.saturating_duration_since(self.record_last);

        // Fold rapid mouse moves into the previous move event. The merged event keeps
        // its original timestamp, so later timing is unchanged.
        let merge_window = Duration::from_millis(self.settings.merge_motion_ms as u64);
        if since_last < merge_window
            && let Some(last) = events.last_mut()
        {
            match (&mut last.action, &event.action) {
                (Action::MoveBy { dx, dy }, Action::MoveBy { dx: ndx, dy: ndy }) => {
                    *dx = dx.saturating_add(*ndx);
                    *dy = dy.saturating_add(*ndy);
                    return;
                }
                (Action::MoveTo { x, y }, Action::MoveTo { x: nx, y: ny }) => {
                    (*x, *y) = (*nx, *ny);
                    return;
                }
                _ => {}
            }
        }

        self.record_last = event.time;
        let delay_us = since_last.as_micros().min(u32::MAX as u128) as u32;
        self.duration_us += delay_us as u64;
        events.push(Recorded {
            delay_us,
            action: event.action,
        });
    }

    fn finish_recording(&mut self, drop_stop_click: bool) {
        let events = Arc::make_mut(&mut self.events);
        // When stopped with the GUI button, the click on that button was recorded too.
        if drop_stop_click {
            let mut cut = None;
            for (i, ev) in events.iter().enumerate().rev() {
                match &ev.action {
                    Action::Button { button, down: true } if *button == backend::LEFT_BUTTON => {
                        cut = Some(i);
                        break;
                    }
                    Action::Button { button, down: false } if *button == backend::LEFT_BUTTON => {}
                    a if a.is_motion() => {}
                    _ => break,
                }
            }
            if let Some(i) = cut {
                events.truncate(i);
            }
        }
        events.shrink_to_fit();
        self.duration_us = sum_delays(events);
        self.mode = Mode::Idle;
        let text = format!(
            "Recorded {} events ({:.2} s)",
            events.len(),
            self.duration_us as f64 / 1e6
        );
        self.say(Tone::Success, text);
        mem::release_free_memory();
    }

    fn replace_events(&mut self, events: Vec<Recorded>) {
        self.duration_us = sum_delays(&events);
        self.events = Arc::new(events);
        mem::release_free_memory();
    }
}

#[derive(Clone)]
pub struct Engine {
    state: Arc<Mutex<State>>,
    stop: Arc<AtomicBool>,
    injector: Option<Arc<Mutex<Injector>>>,
    ctx: egui::Context,
}

impl Engine {
    pub fn new(ctx: egui::Context, settings: Settings) -> Self {
        let mut backend_status = Vec::new();
        let injector = match Injector::new() {
            Ok(injector) => {
                logger::info("Input injection ready");
                Some(Arc::new(Mutex::new(injector)))
            }
            Err(err) => {
                logger::error(err.clone());
                backend_status.push((true, err));
                None
            }
        };

        let message = format!(
            "Press {} to record, {} to play",
            settings.record_key.name(),
            settings.play_key.name()
        );
        let engine = Self {
            state: Arc::new(Mutex::new(State {
                mode: Mode::Idle,
                events: Arc::default(),
                duration_us: 0,
                settings,
                loop_iteration: 0,
                progress: 0,
                message,
                tone: Tone::Info,
                backend_status,
                record_last: Instant::now(),
                record_keys: Vec::new(),
                record_buttons: Vec::new(),
                hotkeys_down: Vec::new(),
            })),
            stop: Arc::new(AtomicBool::new(false)),
            injector,
            ctx,
        };

        let worker = engine.clone();
        let status = backend::start_listener(move |event| worker.handle_input(event));
        let mut s = engine.lock();
        match status {
            Ok(msg) => {
                logger::info(msg.clone());
                s.backend_status.insert(0, (false, msg));
            }
            Err(err) => {
                logger::error(err.clone());
                s.backend_status.insert(0, (true, err));
            }
        }
        logger::info(format!(
            "Hotkeys: record {}, play {}",
            s.settings.record_key.name(),
            s.settings.play_key.name()
        ));
        for (is_warning, note) in backend::environment_notes() {
            if is_warning {
                logger::warn(note);
            } else {
                logger::info(note);
            }
        }
        drop(s);
        engine
    }

    pub fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn handle_input(&self, event: InputEvent) {
        let mut s = self.lock();

        if let Some((trigger, down)) = Trigger::from_action(&event.action) {
            if let Mode::Binding(which) = s.mode {
                if down {
                    s.mode = Mode::Idle;
                    let (tone, message) = self.bind(&mut s, which, trigger);
                    s.say(tone, message);
                    self.ctx.request_repaint();
                }
                return;
            }

            let is_record = trigger == s.settings.record_key;
            let is_play = trigger == s.settings.play_key;
            if is_record || is_play {
                if down {
                    // Ignore autorepeat while the hotkey is held.
                    if s.hotkeys_down.contains(&trigger) {
                        return;
                    }
                    s.hotkeys_down.push(trigger);
                    drop(s);
                    if is_record {
                        self.toggle_record(event.time, false);
                    } else {
                        self.toggle_play();
                    }
                } else {
                    s.hotkeys_down.retain(|t| *t != trigger);
                }
                return;
            }
        }

        if s.mode == Mode::Recording {
            s.record(event);
            // The window only needs to show the live count, ~30 times a second is plenty.
            self.ctx.request_repaint_after(Duration::from_millis(33));
        }
    }

    fn bind(&self, s: &mut State, which: Hotkey, trigger: Trigger) -> (Tone, String) {
        if trigger == Trigger::Key(backend::ESCAPE_KEY) {
            return (Tone::Info, "Hotkey change cancelled".into());
        }
        let (target, other) = match which {
            Hotkey::Record => (&mut s.settings.record_key, s.settings.play_key),
            Hotkey::Play => (&mut s.settings.play_key, s.settings.record_key),
        };
        if trigger == other {
            return (
                Tone::Warning,
                format!("{} is already used by the other hotkey", trigger.name()),
            );
        }
        *target = trigger;
        // Treat it as held so its autorepeat doesn't trigger the new hotkey.
        s.hotkeys_down.push(trigger);
        let label = match which {
            Hotkey::Record => "Record",
            Hotkey::Play => "Play",
        };
        (Tone::Success, format!("{label} hotkey set to {}", trigger.name()))
    }

    pub fn is_binding(&self) -> bool {
        matches!(self.lock().mode, Mode::Binding(_))
    }

    pub fn begin_binding(&self, which: Hotkey) {
        let mut s = self.lock();
        if s.mode == Mode::Idle {
            s.mode = Mode::Binding(which);
            s.say(Tone::Info, "Press a key or an extra mouse button for the hotkey (Esc to cancel)…");
        }
    }

    pub fn cancel_binding(&self) {
        let mut s = self.lock();
        if matches!(s.mode, Mode::Binding(_)) {
            s.mode = Mode::Idle;
            s.say(Tone::Info, "Hotkey change cancelled");
        }
    }

    pub fn toggle_record(&self, at: Instant, from_gui: bool) {
        let mut s = self.lock();
        match s.mode {
            Mode::Idle => {
                s.replace_events(Vec::new());
                s.record_last = at;
                s.record_keys.clear();
                s.record_buttons.clear();
                s.mode = Mode::Recording;
                let text = format!(
                    "Recording… press {} to stop",
                    s.settings.record_key.name()
                );
                s.say(Tone::Info, text);
            }
            Mode::Recording => s.finish_recording(from_gui),
            Mode::Playing => s.say(Tone::Warning, "Stop playback before recording"),
            Mode::Binding(_) => {}
        }
        self.ctx.request_repaint();
    }

    pub fn toggle_play(&self) {
        let mut s = self.lock();
        match s.mode {
            Mode::Binding(_) => return,
            Mode::Playing => {
                self.stop.store(true, Ordering::SeqCst);
                s.say(Tone::Info, "Stopping…");
            }
            Mode::Idle | Mode::Recording => {
                if s.mode == Mode::Recording {
                    s.finish_recording(false);
                }
                let Some(injector) = self.injector.clone() else {
                    s.say(Tone::Error, "Playback unavailable: input injection failed to start");
                    return;
                };
                if s.events.is_empty() {
                    s.say(Tone::Warning, "Nothing to play yet. Record a macro first");
                    return;
                }
                s.mode = Mode::Playing;
                s.loop_iteration = 0;
                s.progress = 0;
                let text = format!(
                    "Playing… press {} to stop",
                    s.settings.play_key.name()
                );
                s.say(Tone::Info, text);
                logger::info(format!(
                    "Playback: {} events, {}, speed {:.2}×",
                    s.events.len(),
                    match (s.settings.loop_enabled, s.settings.loop_count) {
                        (false, _) => "single run".to_string(),
                        (true, 0) => "looping until stopped".to_string(),
                        (true, n) => format!("{n} loops"),
                    },
                    s.settings.speed
                ));
                self.stop.store(false, Ordering::SeqCst);
                let events = Arc::clone(&s.events);
                let settings = s.settings.clone();
                drop(s);

                let engine = self.clone();
                thread::Builder::new()
                    .name("playback".into())
                    .stack_size(THREAD_STACK)
                    .spawn(move || engine.run_playback(injector, events, settings))
                    .expect("failed to spawn playback thread");
            }
        }
        self.ctx.request_repaint();
    }

    /// Stops playback (releasing held keys) before the app exits.
    pub fn shutdown(&self) {
        self.stop.store(true, Ordering::SeqCst);
        let deadline = Instant::now() + Duration::from_secs(1);
        while self.lock().mode == Mode::Playing && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// Sleeps until `deadline`; returns false if playback was stopped meanwhile.
    fn wait_until(&self, deadline: Instant) -> bool {
        loop {
            if self.stop.load(Ordering::SeqCst) {
                return false;
            }
            let now = Instant::now();
            if now >= deadline {
                return true;
            }
            thread::sleep((deadline - now).min(Duration::from_millis(5)));
        }
    }

    fn run_playback(
        &self,
        injector: Arc<Mutex<Injector>>,
        events: Arc<Vec<Recorded>>,
        settings: Settings,
    ) {
        let speed = settings.speed.clamp(0.05, 100.0);
        let total_loops = match (settings.loop_enabled, settings.loop_count) {
            (false, _) => Some(1),
            (true, 0) => None,
            (true, n) => Some(n),
        };
        let hotkeys = [settings.record_key, settings.play_key];
        let mut held_keys: Vec<Key> = Vec::new();
        let mut held_buttons: Vec<Button> = Vec::new();
        let mut iteration = 0u32;
        let mut error = None;
        let mut last_ui_update = Instant::now();
        let mut last_loop_log: Option<Instant> = None;

        'outer: loop {
            iteration += 1;
            // Logged at most once a second, so short looping macros don't flood the log.
            if total_loops != Some(1) && last_loop_log.is_none_or(|t| t.elapsed() >= Duration::from_secs(1)) {
                last_loop_log = Some(Instant::now());
                logger::info(match total_loops {
                    Some(n) => format!("Loop {iteration} of {n}"),
                    None => format!("Loop {iteration}"),
                });
            }
            {
                let mut s = self.lock();
                s.loop_iteration = iteration;
                s.progress = 0;
            }
            // Absolute schedule, so coarse OS sleep granularity doesn't accumulate drift.
            let mut deadline = Instant::now();
            for (i, ev) in events.iter().enumerate() {
                deadline += Duration::from_micros(ev.delay_us as u64).div_f64(speed);
                if !self.wait_until(deadline) {
                    break 'outer;
                }
                // Never replay the hotkeys themselves: they would stop the playback.
                if let Some((trigger, _)) = Trigger::from_action(&ev.action)
                    && hotkeys.contains(&trigger)
                {
                    continue;
                }
                let result = injector
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .send(&ev.action);
                if let Err(e) = result {
                    error = Some(e);
                    break 'outer;
                }
                match &ev.action {
                    Action::Key { key, down } => {
                        track(&mut held_keys, *key, *down);
                    }
                    Action::Button { button, down } => {
                        track(&mut held_buttons, *button, *down);
                    }
                    _ => {}
                }
                // Progress display is throttled to ~30 updates a second.
                if last_ui_update.elapsed() >= Duration::from_millis(33) || i + 1 == events.len() {
                    last_ui_update = Instant::now();
                    self.lock().progress = i + 1;
                    self.ctx.request_repaint();
                }
            }
            if total_loops.is_some_and(|n| iteration >= n) {
                break;
            }
            let pause = Duration::from_millis(settings.loop_delay_ms).div_f64(speed);
            if !self.wait_until(Instant::now() + pause) {
                break;
            }
        }

        // Never leave keys or buttons stuck down.
        {
            let mut injector = injector.lock().unwrap_or_else(|e| e.into_inner());
            for key in held_keys.into_iter().rev() {
                let _ = injector.send(&Action::Key { key, down: false });
            }
            for button in held_buttons.into_iter().rev() {
                let _ = injector.send(&Action::Button { button, down: false });
            }
        }
        drop(events);

        let stopped = self.stop.load(Ordering::SeqCst);
        let mut s = self.lock();
        s.mode = Mode::Idle;
        let (tone, text) = match error {
            Some(e) => (Tone::Error, format!("Playback error: {e}")),
            None if stopped => (Tone::Info, format!("Playback stopped during loop {iteration}")),
            None if iteration == 1 => (Tone::Success, "Playback finished".to_string()),
            None => (Tone::Success, format!("Playback finished ({iteration} loops)")),
        };
        s.say(tone, text);
        self.ctx.request_repaint();
    }

    pub fn clear(&self) {
        let mut s = self.lock();
        if s.mode == Mode::Idle {
            s.replace_events(Vec::new());
            s.say(Tone::Info, "Macro cleared");
        }
    }

    pub fn request_repaint(&self) {
        self.ctx.request_repaint();
    }

    /// Returns true on success; the outcome is also reported in the status message.
    pub fn save(&self, path: &Path) -> bool {
        let mut s = self.lock();
        let file = MacroFile {
            platform: backend::PLATFORM,
            events: &*s.events,
        };
        // Streamed straight to disk instead of building the JSON text in memory.
        let result = File::create(path).map_err(|e| e.to_string()).and_then(|f| {
            let mut writer = BufWriter::new(f);
            serde_json::to_writer(&mut writer, &file).map_err(|e| e.to_string())?;
            writer.flush().map_err(|e| e.to_string())
        });
        let ok = result.is_ok();
        let (tone, text) = match result {
            Ok(()) => (Tone::Success, format!("Saved {} events to {}", s.events.len(), path.display())),
            Err(e) => (Tone::Error, format!("Could not save {}: {e}", path.display())),
        };
        s.say(tone, text);
        ok
    }

    /// Returns true on success; the outcome is also reported in the status message.
    pub fn load(&self, path: &Path) -> bool {
        {
            let mut s = self.lock();
            if s.mode != Mode::Idle {
                s.say(Tone::Warning, "Stop recording / playback before loading a macro");
                return false;
            }
        }
        // Parsed without holding the lock, straight from the file.
        let loaded = File::open(path).map_err(|e| e.to_string()).and_then(|f| {
            serde_json::from_reader::<_, MacroFile<String, Vec<Recorded>>>(BufReader::new(f))
                .map_err(|e| e.to_string())
        });
        let mut s = self.lock();
        if s.mode != Mode::Idle {
            return false;
        }
        let (ok, message) = match loaded {
            Ok(file) if file.platform != backend::PLATFORM => (
                false,
                format!(
                    "That macro was recorded on {}, it can't be played on {}",
                    file.platform,
                    backend::PLATFORM
                ),
            ),
            Ok(mut file) => {
                file.events.shrink_to_fit();
                let count = file.events.len();
                s.replace_events(file.events);
                (true, format!("Loaded {count} events from {}", path.display()))
            }
            Err(e) => (false, format!("Could not load {}: {e}", path.display())),
        };
        s.say(if ok { Tone::Success } else { Tone::Error }, message);
        ok
    }
}
