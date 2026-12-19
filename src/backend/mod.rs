//! Platform abstraction: capturing global input and injecting synthetic input.
//!
//! Each platform module exposes the same API:
//! `Key`, `Button`, `LEFT_BUTTON`, `ESCAPE_KEY`, `DEFAULT_RECORD_KEY`, `DEFAULT_PLAY_KEY`,
//! `PLATFORM`, `key_name`, `button_name`, `start_listener` and `Injector`.
//!
//! `start_listener(handler)` calls `handler` for every captured event, always from
//! the same background thread.

use serde::{Deserialize, Serialize};
use std::time::Instant;

#[cfg(target_os = "linux")]
mod linux_impl;
#[cfg(target_os = "linux")]
pub use linux_impl::*;

#[cfg(windows)]
mod windows_impl;
#[cfg(windows)]
pub use windows_impl::*;

#[cfg(not(any(target_os = "linux", windows)))]
compile_error!("RMacro only supports Linux and Windows");

/// A single input action that can be recorded and replayed.
/// Kept small (12 bytes): long recordings hold one of these per input event.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Action {
    Key { key: Key, down: bool },
    Button { button: Button, down: bool },
    /// Absolute cursor position in pixels (Windows).
    MoveTo { x: i32, y: i32 },
    /// Relative mouse motion (Linux / evdev).
    MoveBy { dx: i32, dy: i32 },
    Scroll { dx: i32, dy: i32 },
}

impl Action {
    /// Short category label for the event list.
    pub fn category(&self) -> &'static str {
        match self {
            Action::Key { .. } => "KEY",
            Action::Button { .. } => "MOUSE",
            Action::MoveTo { .. } | Action::MoveBy { .. } => "MOVE",
            Action::Scroll { .. } => "SCROLL",
        }
    }

    /// Human readable details, without the category.
    pub fn details(&self) -> String {
        let state = |down: bool| if down { "pressed" } else { "released" };
        match self {
            Action::Key { key, down } => format!("{}  {}", key_name(key), state(*down)),
            Action::Button { button, down } => format!("{} button  {}", button_name(button), state(*down)),
            Action::MoveTo { x, y } => format!("to  {x}, {y}"),
            Action::MoveBy { dx, dy } => format!("by  {dx:+}, {dy:+}"),
            Action::Scroll { dx, dy } => {
                // In wheel notches when the amount is a whole number of them.
                let amount = |v: i32| {
                    let v = v.abs();
                    if v % WHEEL_STEP == 0 { (v / WHEEL_STEP).to_string() } else { format!("{:.2}", v as f32 / WHEEL_STEP as f32) }
                };
                match (*dx, *dy) {
                    (0, dy) if dy > 0 => format!("up  {}", amount(dy)),
                    (0, dy) => format!("down  {}", amount(dy)),
                    (dx, 0) if dx > 0 => format!("right  {}", amount(dx)),
                    (dx, 0) => format!("left  {}", amount(dx)),
                    (dx, dy) => format!("{dx:+}, {dy:+}"),
                }
            }
        }
    }

    pub fn is_motion(&self) -> bool {
        matches!(self, Action::MoveTo { .. } | Action::MoveBy { .. })
    }
}

/// Mouse buttons that may be used as hotkeys (not left/right: they're needed for clicking).
pub fn bindable_button(button: &Button) -> bool {
    *button != LEFT_BUTTON && *button != RIGHT_BUTTON
}

/// An action captured by the listener, timestamped on arrival.
pub struct InputEvent {
    pub time: Instant,
    pub action: Action,
}
