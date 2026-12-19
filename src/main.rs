// Hide the console window on Windows release builds.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
// The executable is called "RMacro".
#![allow(non_snake_case)]

mod app;
mod backend;
mod engine;
mod icon;
mod logger;
mod mem;
mod render;
mod theme;
mod widgets;

use std::num::NonZeroU32;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::window::{Window, WindowId};

/// Name shown to the user.
pub const APP_NAME: &str = "RMacro";
/// Folder name for settings and logs (and the Linux app ID).
#[cfg(windows)]
pub const APP_DIR: &str = "RMacro";
#[cfg(not(windows))]
pub const APP_DIR: &str = "rmacro";

/// `base/APP_DIR`. Data from before the rename ("rust-macro") is moved there once.
pub fn app_dir(base: PathBuf) -> PathBuf {
    let dir = base.join(APP_DIR);
    let old = base.join("rust-macro");
    if !dir.exists() && old.is_dir() {
        let _ = std::fs::rename(&old, &dir);
    }
    dir
}

/// The glyph atlas is as wide as this; keeping it small keeps texture memory low.
const MAX_TEXTURE_SIDE: usize = 1024;

/// Sent from any thread when egui wants a repaint at the given time.
struct RepaintAt(Instant);

struct Gui {
    ctx: egui::Context,
    app: app::MacroApp,
    renderer: render::SoftRenderer,
    window: Option<Rc<Window>>,
    surface: Option<softbuffer::Surface<Rc<Window>, Rc<Window>>>,
    egui_state: Option<egui_winit::State>,
    repaint_at: Option<Instant>,
}

impl Gui {
    fn schedule(&mut self, at: Instant) {
        self.repaint_at = Some(self.repaint_at.map_or(at, |t| t.min(at)));
    }

    fn redraw(&mut self) {
        let (Some(window), Some(surface), Some(state)) =
            (&self.window, &mut self.surface, &mut self.egui_state)
        else {
            return;
        };

        let mut input = state.take_egui_input(window);
        if self.app.is_binding() {
            // The key pressed for a new hotkey must not also operate the UI
            // (e.g. Space/Enter re-pressing the focused button).
            input.events.retain(|e| !matches!(e, egui::Event::Key { .. } | egui::Event::Text(_)));
        }
        let app = &mut self.app;
        let output = self.ctx.run_ui(input, |ui| app.ui(ui));
        state.handle_platform_output(window, output.platform_output);

        let size = window.inner_size();
        if let (Some(w), Some(h)) = (NonZeroU32::new(size.width), NonZeroU32::new(size.height)) {
            let primitives = self.ctx.tessellate(output.shapes, output.pixels_per_point);
            self.renderer.update_textures(&output.textures_delta);
            if surface.resize(w, h).is_ok()
                && let Ok(mut buffer) = surface.buffer_mut()
            {
                let clear = self.ctx.global_style().visuals.panel_fill;
                self.renderer
                    .paint(&mut buffer, size.width as usize, clear, &primitives, output.pixels_per_point);
                let _ = buffer.present();
            }
            self.renderer.free_textures(&output.textures_delta);
        }

        if let Some(viewport) = output.viewport_output.get(&egui::ViewportId::ROOT) {
            let delay = viewport.repaint_delay;
            if delay.is_zero() {
                window.request_redraw();
            } else if delay < Duration::from_secs(3600) {
                self.schedule(Instant::now() + delay);
            }
        }
    }
}

impl ApplicationHandler<RepaintAt> for Gui {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let attributes = Window::default_attributes()
            .with_title(APP_NAME)
            .with_window_icon(icon::window_icon())
            .with_inner_size(LogicalSize::new(980.0, 760.0))
            .with_min_inner_size(LogicalSize::new(460.0, 520.0));
        #[cfg(target_os = "linux")]
        let attributes = {
            use winit::platform::{wayland::WindowAttributesExtWayland, x11::WindowAttributesExtX11};
            let attributes = WindowAttributesExtWayland::with_name(attributes, APP_DIR, APP_DIR);
            WindowAttributesExtX11::with_name(attributes, APP_DIR, APP_DIR)
        };

        let window = Rc::new(event_loop.create_window(attributes).expect("failed to create window"));
        let context = softbuffer::Context::new(window.clone()).expect("failed to init softbuffer");
        let surface = softbuffer::Surface::new(&context, window.clone()).expect("failed to create surface");
        let state = egui_winit::State::new(
            self.ctx.clone(),
            egui::ViewportId::ROOT,
            &window,
            Some(window.scale_factor() as f32),
            window.theme(),
            Some(MAX_TEXTURE_SIDE),
        );
        window.request_redraw();
        self.window = Some(window);
        self.surface = Some(surface);
        self.egui_state = Some(state);
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        let (Some(window), Some(state)) = (&self.window, &mut self.egui_state) else {
            return;
        };
        let response = state.on_window_event(window, &event);
        match event {
            WindowEvent::CloseRequested => {
                self.app.shutdown();
                event_loop.exit();
                return;
            }
            WindowEvent::RedrawRequested => {
                self.redraw();
                return;
            }
            WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => window.request_redraw(),
            _ => {}
        }
        if response.repaint {
            window.request_redraw();
        }
    }

    fn user_event(&mut self, _event_loop: &ActiveEventLoop, RepaintAt(at): RepaintAt) {
        self.schedule(at);
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let now = Instant::now();
        if let Some(at) = self.repaint_at
            && at <= now
        {
            self.repaint_at = None;
            if let Some(window) = &self.window {
                window.request_redraw();
            }
        }
        let save_at = self.app.autosave(now);
        let wake = match (self.repaint_at, save_at) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        event_loop.set_control_flow(match wake {
            Some(at) => ControlFlow::WaitUntil(at),
            None => ControlFlow::Wait,
        });
    }
}

fn main() {
    mem::configure_allocator();

    let event_loop = EventLoop::<RepaintAt>::with_user_event()
        .build()
        .expect("failed to create event loop");
    let proxy = event_loop.create_proxy();
    // winit's own device-event Raw Input registration would compete with ours on
    // Windows (only one registration per device type per process); it's unused.
    event_loop.listen_device_events(winit::event_loop::DeviceEvents::Never);

    let ctx = egui::Context::default();
    theme::apply(&ctx);
    logger::init(&ctx);
    ctx.set_request_repaint_callback(move |info| {
        let _ = proxy.send_event(RepaintAt(Instant::now() + info.delay));
    });

    let mut gui = Gui {
        app: app::MacroApp::new(ctx.clone()),
        ctx,
        renderer: render::SoftRenderer::default(),
        window: None,
        surface: None,
        egui_state: None,
        repaint_at: None,
    };
    event_loop.run_app(&mut gui).expect("event loop failed");
}
