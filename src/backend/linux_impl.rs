//! Linux backend: reads /dev/input/event* with evdev and replays through a uinput
//! virtual device. Works on Wayland, X11 and the console alike.

use super::{Action, InputEvent};
use evdev::uinput::VirtualDevice;
use evdev::{
    AttributeSet, Device, EventSummary, EventType, InputEvent as EvdevEvent, KeyCode,
    RelativeAxisCode, SynchronizationCode,
};
use std::io::ErrorKind;
use std::ops::RangeInclusive;
use std::os::fd::AsRawFd;
use std::thread;
use std::time::Instant;

pub const PLATFORM: &str = "linux";

/// Linux input key code (see `linux/input-event-codes.h`).
pub type Key = u16;
/// Linux mouse button code (`BTN_LEFT`, `BTN_RIGHT`, ...).
pub type Button = u16;

pub const LEFT_BUTTON: Button = KeyCode::BTN_LEFT.code();
pub const RIGHT_BUTTON: Button = KeyCode::BTN_RIGHT.code();
/// One wheel notch.
pub const WHEEL_STEP: i32 = 1;
/// evdev mice only report relative motion.
pub const ABSOLUTE_MOUSE_SUPPORTED: bool = false;

/// Facts about the environment worth logging at startup (none on Linux).
pub fn environment_notes() -> Vec<(bool, String)> {
    Vec::new()
}
pub const ESCAPE_KEY: Key = KeyCode::KEY_ESC.code();
pub const DEFAULT_RECORD_KEY: Key = KeyCode::KEY_F9.code();
pub const DEFAULT_PLAY_KEY: Key = KeyCode::KEY_F10.code();

const VIRTUAL_DEVICE_NAME: &str = "RMacro virtual input";
/// BTN_LEFT ..= BTN_TASK
const MOUSE_BUTTONS: RangeInclusive<u16> = 0x110..=0x117;

/// Friendly names for keys whose kernel names are not readable as-is.
const PRETTY_NAMES: &[(&str, &str)] = &[
    ("LEFTCTRL", "Left Ctrl"),
    ("RIGHTCTRL", "Right Ctrl"),
    ("LEFTSHIFT", "Left Shift"),
    ("RIGHTSHIFT", "Right Shift"),
    ("LEFTALT", "Left Alt"),
    ("RIGHTALT", "Right Alt"),
    ("LEFTMETA", "Left Super"),
    ("RIGHTMETA", "Right Super"),
    ("PAGEUP", "Page Up"),
    ("PAGEDOWN", "Page Down"),
    ("CAPSLOCK", "Caps Lock"),
    ("NUMLOCK", "Num Lock"),
    ("SCROLLLOCK", "Scroll Lock"),
    ("SYSRQ", "Print Screen"),
    ("ESC", "Esc"),
    ("LEFTBRACE", "["),
    ("RIGHTBRACE", "]"),
    ("SEMICOLON", ";"),
    ("APOSTROPHE", "'"),
    ("GRAVE", "`"),
    ("BACKSLASH", "\\"),
    ("COMMA", ","),
    ("DOT", "."),
    ("SLASH", "/"),
    ("MINUS", "-"),
    ("EQUAL", "="),
    ("KPENTER", "Num Enter"),
    ("KPPLUS", "Num +"),
    ("KPMINUS", "Num -"),
    ("KPASTERISK", "Num *"),
    ("KPSLASH", "Num /"),
    ("KPDOT", "Num ."),
    ("PLAYPAUSE", "Play/Pause"),
    ("NEXTSONG", "Next Track"),
    ("PREVIOUSSONG", "Previous Track"),
    ("VOLUMEUP", "Volume Up"),
    ("VOLUMEDOWN", "Volume Down"),
    ("COMPOSE", "Menu"),
    ("SIDE", "Back"),
    ("EXTRA", "Forward"),
];

fn code_name(code: u16) -> String {
    let raw = format!("{:?}", KeyCode::new(code));
    if raw.starts_with("unknown") {
        return format!("#{code}");
    }
    let name = raw
        .strip_prefix("KEY_")
        .or_else(|| raw.strip_prefix("BTN_"))
        .unwrap_or(&raw);
    if let Some((_, pretty)) = PRETTY_NAMES.iter().find(|(kernel, _)| *kernel == name) {
        return (*pretty).to_string();
    }
    if let Some(digit) = name.strip_prefix("KP")
        && digit.len() == 1
    {
        return format!("Num {digit}");
    }
    let mut out = String::with_capacity(name.len());
    for (i, part) in name.split('_').enumerate() {
        if i > 0 {
            out.push(' ');
        }
        let mut chars = part.chars();
        if let Some(first) = chars.next() {
            out.push(first);
            out.extend(chars.map(|c| c.to_ascii_lowercase()));
        }
    }
    out
}

pub fn key_name(key: &Key) -> String {
    code_name(*key)
}

pub fn button_name(button: &Button) -> String {
    code_name(*button)
}

/// Opens every keyboard / mouse device and reads them all from one thread with poll().
pub fn start_listener(handler: impl FnMut(InputEvent) + Send + 'static) -> Result<String, String> {
    let mut devices = Vec::new();
    for (_path, device) in evdev::enumerate() {
        if device.name() == Some(VIRTUAL_DEVICE_NAME) {
            continue;
        }
        let has_keys = device
            .supported_keys()
            .is_some_and(|keys| keys.iter().next().is_some());
        let has_pointer = device.supported_relative_axes().is_some_and(|axes| {
            axes.contains(RelativeAxisCode::REL_X) || axes.contains(RelativeAxisCode::REL_WHEEL)
        });
        if (has_keys || has_pointer) && device.set_nonblocking(true).is_ok() {
            devices.push(device);
        }
    }

    if devices.is_empty() {
        return Err("No readable input devices in /dev/input. Add your user to the 'input' group \
                    (sudo usermod -aG input $USER) and log out/in again."
            .into());
    }
    let count = devices.len();
    let names: Vec<&str> = devices.iter().map(|d| d.name().unwrap_or("unnamed device")).collect();
    crate::logger::info(format!("Input devices: {}", names.join(", ")));
    thread::Builder::new()
        .name("evdev-reader".into())
        .stack_size(128 * 1024)
        .spawn(move || read_devices(devices, handler))
        .map_err(|e| format!("Cannot start input reader thread: {e}"))?;
    Ok(format!("Listening on {count} input device(s)"))
}

/// Motion accumulated until the device's next SYN_REPORT.
#[derive(Default, Clone, Copy)]
struct Motion {
    dx: i32,
    dy: i32,
    wheel_x: i32,
    wheel_y: i32,
}

impl Motion {
    fn flush(&mut self, out: &mut Vec<Action>) {
        if self.dx != 0 || self.dy != 0 {
            out.push(Action::MoveBy { dx: self.dx, dy: self.dy });
        }
        if self.wheel_x != 0 || self.wheel_y != 0 {
            out.push(Action::Scroll { dx: self.wheel_x, dy: self.wheel_y });
        }
        *self = Self::default();
    }
}

fn read_devices(mut devices: Vec<Device>, mut handler: impl FnMut(InputEvent)) {
    let mut motion = vec![Motion::default(); devices.len()];
    let mut pending = Vec::new();
    let mut dead = Vec::new();
    let mut fds: Vec<libc::pollfd> = devices
        .iter()
        .map(|d| libc::pollfd {
            fd: d.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        })
        .collect();

    while !devices.is_empty() {
        let ready = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, -1) };
        if ready < 0 {
            let err = std::io::Error::last_os_error();
            if err.kind() == ErrorKind::Interrupted {
                continue;
            }
            crate::logger::error(format!("Input reader stopped: {err}"));
            return;
        }

        for (i, fd) in fds.iter().enumerate() {
            if fd.revents == 0 {
                continue;
            }
            if fd.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0 {
                dead.push(i);
                continue;
            }
            let events = match devices[i].fetch_events() {
                Ok(events) => events,
                Err(e) if e.kind() == ErrorKind::WouldBlock => continue,
                Err(_) => {
                    dead.push(i);
                    continue;
                }
            };
            let motion = &mut motion[i];
            for event in events {
                match event.destructure() {
                    EventSummary::Key(_, code, value) => {
                        // value: 0 = release, 1 = press, 2 = autorepeat (ignored)
                        if value == 2 {
                            continue;
                        }
                        let down = value == 1;
                        let code = code.code();
                        pending.push(if MOUSE_BUTTONS.contains(&code) {
                            Action::Button { button: code, down }
                        } else {
                            Action::Key { key: code, down }
                        });
                    }
                    EventSummary::RelativeAxis(_, axis, value) => match axis {
                        RelativeAxisCode::REL_X => motion.dx += value,
                        RelativeAxisCode::REL_Y => motion.dy += value,
                        RelativeAxisCode::REL_WHEEL => motion.wheel_y += value,
                        RelativeAxisCode::REL_HWHEEL => motion.wheel_x += value,
                        _ => {}
                    },
                    EventSummary::Synchronization(_, SynchronizationCode::SYN_REPORT, _) => {
                        motion.flush(&mut pending);
                    }
                    _ => {}
                }
            }
            motion.flush(&mut pending);
        }

        // Unplugged devices are dropped (removed back to front to keep indices valid).
        for &i in dead.iter().rev() {
            let name = devices[i].name().unwrap_or("unnamed device").to_string();
            crate::logger::warn(format!("Input device disconnected: {name}"));
            devices.remove(i);
            motion.remove(i);
            fds.remove(i);
        }
        dead.clear();

        let now = Instant::now();
        for action in pending.drain(..) {
            handler(InputEvent { time: now, action });
        }
    }
    crate::logger::error("All input devices are gone; hotkeys and recording stop working until restart");
}

/// Replays actions through a uinput virtual keyboard + mouse.
pub struct Injector {
    device: VirtualDevice,
}

impl Injector {
    pub fn new() -> Result<Self, String> {
        let mut keys = AttributeSet::<KeyCode>::new();
        // Keyboard keys, mouse buttons and extended (media etc.) keys. Joystick/tablet
        // button ranges are left out so the device is not misdetected as a gamepad.
        for code in (1..=0xffu16).chain(MOUSE_BUTTONS).chain(0x160..=0x2bf) {
            keys.insert(KeyCode::new(code));
        }
        let mut axes = AttributeSet::<RelativeAxisCode>::new();
        for axis in [
            RelativeAxisCode::REL_X,
            RelativeAxisCode::REL_Y,
            RelativeAxisCode::REL_WHEEL,
            RelativeAxisCode::REL_HWHEEL,
        ] {
            axes.insert(axis);
        }

        let build = || -> std::io::Result<VirtualDevice> {
            VirtualDevice::builder()?
                .name(VIRTUAL_DEVICE_NAME)
                .with_keys(&keys)?
                .with_relative_axes(&axes)?
                .build()
        };
        build().map(|device| Self { device }).map_err(|e| {
            format!(
                "Cannot create virtual input device (/dev/uinput: {e}). Run `sudo modprobe uinput` \
                 and make sure your user can write to /dev/uinput (see README)."
            )
        })
    }

    pub fn send(&mut self, action: &Action) -> Result<(), String> {
        let key = |code: u16, down: bool| EvdevEvent::new(EventType::KEY.0, code, down as i32);
        let rel = |axis: RelativeAxisCode, value: i32| {
            EvdevEvent::new(EventType::RELATIVE.0, axis.0, value)
        };

        let mut events = Vec::with_capacity(2);
        match *action {
            Action::Key { key: code, down } | Action::Button { button: code, down } => {
                events.push(key(code, down));
            }
            Action::MoveBy { dx, dy } => {
                if dx != 0 {
                    events.push(rel(RelativeAxisCode::REL_X, dx));
                }
                if dy != 0 {
                    events.push(rel(RelativeAxisCode::REL_Y, dy));
                }
            }
            Action::Scroll { dx, dy } => {
                if dy != 0 {
                    events.push(rel(RelativeAxisCode::REL_WHEEL, dy));
                }
                if dx != 0 {
                    events.push(rel(RelativeAxisCode::REL_HWHEEL, dx));
                }
            }
            // Absolute positions come from Windows recordings; not replayable here.
            Action::MoveTo { .. } => {}
        }
        if events.is_empty() {
            return Ok(());
        }
        self.device.emit(&events).map_err(|e| e.to_string())
    }
}
