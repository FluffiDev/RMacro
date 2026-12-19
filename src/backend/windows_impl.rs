//! Windows backend.
//!
//! Capture: low-level keyboard/mouse hooks (keys, buttons, wheel, cursor position)
//! plus Raw Input for relative mouse motion, which is what games read.
//! Replay: SendInput with hardware scan codes, so games that use DirectInput or
//! Raw Input see the keys, and relative mouse motion for camera movement.

use super::{Action, InputEvent};
use serde::{Deserialize, Serialize};
use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::sync::OnceLock;
use std::sync::mpsc::{self, Sender};
use std::thread;
use std::time::Instant;
use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, HANDLE, HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyNameTextW, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY,
    KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE, MAPVK_VK_TO_VSC, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL,
    MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_MOVE_NOCOALESCE,
    MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL, MOUSEEVENTF_XDOWN,
    MOUSEEVENTF_XUP, MOUSEINPUT, MapVirtualKeyW, SendInput,
};
use windows_sys::Win32::UI::Input::{
    GetRawInputData, HRAWINPUT, MOUSE_MOVE_ABSOLUTE, RAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER, RID_INPUT,
    RIDEV_INPUTSINK, RIM_TYPEMOUSE, RegisterRawInputDevices,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, GetSystemMetrics, HC_ACTION,
    HWND_MESSAGE, KBDLLHOOKSTRUCT, LLKHF_EXTENDED, MSG, MSLLHOOKSTRUCT, RegisterClassExW, SM_CXVIRTUALSCREEN,
    SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SetWindowsHookExW, TranslateMessage, WH_KEYBOARD_LL,
    WH_MOUSE_LL, WM_INPUT, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEHWHEEL,
    WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SYSKEYDOWN, WM_XBUTTONDOWN, WM_XBUTTONUP,
    WNDCLASSEXW, XBUTTON1, XBUTTON2,
};

pub const PLATFORM: &str = "windows";

/// A keyboard key: virtual-key code plus the hardware scan code used for replay.
/// Two keys are equal when their virtual key and "extended" flag match.
#[derive(Clone, Copy, Debug, Eq, Serialize, Deserialize)]
pub struct Key {
    pub vk: u16,
    pub scan: u16,
    pub ext: bool,
}

impl PartialEq for Key {
    fn eq(&self, other: &Self) -> bool {
        self.vk == other.vk && self.ext == other.ext
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Button {
    Left,
    Right,
    Middle,
    Back,
    Forward,
}

pub const LEFT_BUTTON: Button = Button::Left;
pub const RIGHT_BUTTON: Button = Button::Right;
pub const ESCAPE_KEY: Key = Key { vk: 0x1B, scan: 0x01, ext: false };
pub const DEFAULT_RECORD_KEY: Key = Key { vk: 0x78, scan: 0x43, ext: false }; // F9
pub const DEFAULT_PLAY_KEY: Key = Key { vk: 0x79, scan: 0x44, ext: false }; // F10
/// One wheel notch.
pub const WHEEL_STEP: i32 = 120;
/// Absolute cursor positions can be recorded and replayed on Windows.
pub const ABSOLUTE_MOUSE_SUPPORTED: bool = true;

/// Tag put on everything we inject, so the hooks can tell it apart from real input.
const MAGIC: u32 = 0x524D_4143; // "RMAC"

/// Names for keys that GetKeyNameTextW doesn't name (well).
fn fixed_key_name(vk: u16) -> Option<&'static str> {
    Some(match vk {
        0x5B => "Left Win",
        0x5C => "Right Win",
        0x5D => "Menu",
        0x13 => "Pause",
        0xAD => "Mute",
        0xAE => "Volume Down",
        0xAF => "Volume Up",
        0xB0 => "Next Track",
        0xB1 => "Previous Track",
        0xB2 => "Stop Media",
        0xB3 => "Play/Pause",
        _ => return None,
    })
}

/// "NUM LOCK" -> "Num Lock"; single characters and mixed case are left alone.
fn tidy_case(name: String) -> String {
    let letters: Vec<char> = name.chars().filter(|c| c.is_alphabetic()).collect();
    if letters.len() < 2 || letters.iter().any(|c| c.is_lowercase()) {
        return name;
    }
    name.split(' ')
        .map(|word| {
            let mut chars = word.chars();
            match chars.next() {
                Some(first) => first.to_string() + &chars.as_str().to_lowercase(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn key_name(key: &Key) -> String {
    if let Some(name) = fixed_key_name(key.vk) {
        return name.to_string();
    }
    let scan = if key.scan != 0 {
        key.scan as u32
    } else {
        unsafe { MapVirtualKeyW(key.vk as u32, MAPVK_VK_TO_VSC) }
    };
    if scan != 0 {
        let lparam = (((scan & 0xFF) << 16) | if key.ext { 1 << 24 } else { 0 }) as i32;
        let mut buffer = [0u16; 64];
        let len = unsafe { GetKeyNameTextW(lparam, buffer.as_mut_ptr(), buffer.len() as i32) };
        if len > 0 {
            return tidy_case(String::from_utf16_lossy(&buffer[..len as usize]));
        }
    }
    format!("Key {:#04X}", key.vk)
}

pub fn button_name(button: &Button) -> String {
    match button {
        Button::Left => "Left",
        Button::Right => "Right",
        Button::Middle => "Middle",
        Button::Back => "Back",
        Button::Forward => "Forward",
    }
    .to_string()
}

/// Facts about the environment worth logging at startup.
pub fn environment_notes() -> Vec<(bool, String)> {
    if is_elevated() {
        vec![(false, "Running as administrator".into())]
    } else {
        vec![(
            true,
            "Not running as administrator: games or apps that run as administrator ignore replayed input. \
             Right-click RMacro and choose \"Run as administrator\" for those."
                .into(),
        )]
    }
}

fn is_elevated() -> bool {
    unsafe {
        let mut token: HANDLE = null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return false;
        }
        let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
        let mut len = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            &mut elevation as *mut _ as *mut c_void,
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut len,
        ) != 0;
        CloseHandle(token);
        ok && elevation.TokenIsElevated != 0
    }
}

// ---------------------------------------------------------------------------
// Capture

static SENDER: OnceLock<Sender<InputEvent>> = OnceLock::new();

fn emit(action: Action) {
    if let Some(sender) = SENDER.get() {
        let _ = sender.send(InputEvent { time: Instant::now(), action });
    }
}

unsafe extern "system" fn keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let info = unsafe { &*(lparam as *const KBDLLHOOKSTRUCT) };
        if info.dwExtraInfo != MAGIC as usize {
            let down = matches!(wparam as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
            let key = Key {
                vk: info.vkCode as u16,
                scan: info.scanCode as u16,
                ext: info.flags & LLKHF_EXTENDED != 0,
            };
            emit(Action::Key { key, down });
        }
    }
    unsafe { CallNextHookEx(null_mut(), code, wparam, lparam) }
}

unsafe extern "system" fn mouse_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let info = unsafe { &*(lparam as *const MSLLHOOKSTRUCT) };
        if info.dwExtraInfo != MAGIC as usize {
            let high_word = (info.mouseData >> 16) as u16;
            let x_button = if high_word == XBUTTON1 { Button::Back } else { Button::Forward };
            let button = |button, down| Some(Action::Button { button, down });
            let action = match wparam as u32 {
                WM_MOUSEMOVE => Some(Action::MoveTo { x: info.pt.x, y: info.pt.y }),
                WM_LBUTTONDOWN => button(Button::Left, true),
                WM_LBUTTONUP => button(Button::Left, false),
                WM_RBUTTONDOWN => button(Button::Right, true),
                WM_RBUTTONUP => button(Button::Right, false),
                WM_MBUTTONDOWN => button(Button::Middle, true),
                WM_MBUTTONUP => button(Button::Middle, false),
                WM_XBUTTONDOWN => button(x_button, true),
                WM_XBUTTONUP => button(x_button, false),
                WM_MOUSEWHEEL => Some(Action::Scroll { dx: 0, dy: high_word as i16 as i32 }),
                WM_MOUSEHWHEEL => Some(Action::Scroll { dx: high_word as i16 as i32, dy: 0 }),
                _ => None,
            };
            if let Some(action) = action {
                emit(action);
            }
        }
    }
    unsafe { CallNextHookEx(null_mut(), code, wparam, lparam) }
}

/// Receives WM_INPUT for relative mouse motion (works even with a locked cursor).
unsafe extern "system" fn raw_input_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_INPUT {
        let mut raw: RAWINPUT = unsafe { zeroed() };
        let mut size = size_of::<RAWINPUT>() as u32;
        let read = unsafe {
            GetRawInputData(
                lparam as HRAWINPUT,
                RID_INPUT,
                &mut raw as *mut _ as *mut c_void,
                &mut size,
                size_of::<RAWINPUTHEADER>() as u32,
            )
        };
        if read != u32::MAX && read > 0 && raw.header.dwType == RIM_TYPEMOUSE {
            let mouse = unsafe { raw.data.mouse };
            let relative = mouse.usFlags & MOUSE_MOVE_ABSOLUTE == 0;
            if relative && mouse.ulExtraInformation != MAGIC && (mouse.lLastX != 0 || mouse.lLastY != 0) {
                emit(Action::MoveBy { dx: mouse.lLastX, dy: mouse.lLastY });
            }
        }
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

/// Installs the hooks and the Raw Input window on the calling thread.
/// Returns a warning if relative mouse capture is unavailable.
unsafe fn install() -> Result<Option<String>, String> {
    let instance = unsafe { GetModuleHandleW(null()) };
    let keyboard = unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_proc), instance, 0) };
    if keyboard.is_null() {
        return Err(format!("Cannot install the keyboard hook (error {})", unsafe { GetLastError() }));
    }
    let mouse = unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_proc), instance, 0) };
    if mouse.is_null() {
        return Err(format!("Cannot install the mouse hook (error {})", unsafe { GetLastError() }));
    }

    let class_name = wide("RMacroRawInput");
    let mut class: WNDCLASSEXW = unsafe { zeroed() };
    class.cbSize = size_of::<WNDCLASSEXW>() as u32;
    class.lpfnWndProc = Some(raw_input_proc);
    class.hInstance = instance;
    class.lpszClassName = class_name.as_ptr();
    unsafe { RegisterClassExW(&class) };
    let window = unsafe {
        CreateWindowExW(
            0,
            class_name.as_ptr(),
            null(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            null_mut(),
            instance,
            null(),
        )
    };
    if window.is_null() {
        return Ok(Some(format!(
            "Relative mouse capture unavailable (window error {}); mouse movement in games won't be recorded",
            unsafe { GetLastError() }
        )));
    }
    let device = RAWINPUTDEVICE {
        usUsagePage: 0x01, // generic desktop
        usUsage: 0x02,     // mouse
        dwFlags: RIDEV_INPUTSINK,
        hwndTarget: window,
    };
    if unsafe { RegisterRawInputDevices(&device, 1, size_of::<RAWINPUTDEVICE>() as u32) } == 0 {
        return Ok(Some(format!(
            "Relative mouse capture unavailable (Raw Input error {}); mouse movement in games won't be recorded",
            unsafe { GetLastError() }
        )));
    }
    Ok(None)
}

/// Starts the hook thread. Events are handed to a second thread so the hooks
/// never block (Windows silently removes hooks that take too long).
pub fn start_listener(mut handler: impl FnMut(InputEvent) + Send + 'static) -> Result<String, String> {
    let (tx, rx) = mpsc::channel::<InputEvent>();
    if SENDER.set(tx).is_err() {
        return Err("The input listener is already running".into());
    }
    thread::Builder::new()
        .name("input-dispatch".into())
        .stack_size(128 * 1024)
        .spawn(move || {
            for event in rx {
                handler(event);
            }
        })
        .map_err(|e| format!("Cannot start input thread: {e}"))?;

    let (ready_tx, ready_rx) = mpsc::channel();
    thread::Builder::new()
        .name("input-hook".into())
        .stack_size(256 * 1024)
        .spawn(move || {
            let result = unsafe { install() };
            let ok = result.is_ok();
            let _ = ready_tx.send(result);
            if ok {
                // Hooks and WM_INPUT are delivered through this thread's message loop.
                let mut msg: MSG = unsafe { zeroed() };
                while unsafe { GetMessageW(&mut msg, null_mut(), 0, 0) } > 0 {
                    unsafe {
                        TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
            }
        })
        .map_err(|e| format!("Cannot start input hook thread: {e}"))?;

    match ready_rx.recv() {
        Ok(Ok(None)) => Ok("Keyboard and mouse hooks installed".into()),
        Ok(Ok(Some(warning))) => {
            crate::logger::warn(warning);
            Ok("Keyboard and mouse hooks installed".into())
        }
        Ok(Err(e)) => Err(e),
        Err(_) => Err("The input hook thread stopped unexpectedly".into()),
    }
}

// ---------------------------------------------------------------------------
// Replay

pub struct Injector;

fn mouse_input(dx: i32, dy: i32, data: u32, flags: u32) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: data,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: MAGIC as usize,
            },
        },
    }
}

fn keyboard_input(key: Key, down: bool) -> INPUT {
    let scan = if key.scan != 0 {
        key.scan
    } else {
        unsafe { MapVirtualKeyW(key.vk as u32, MAPVK_VK_TO_VSC) as u16 }
    };
    let mut flags = if down { 0 } else { KEYEVENTF_KEYUP };
    if key.ext {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    // Games read hardware scan codes; fall back to the virtual key if there is none.
    let (vk, scan) = if scan != 0 {
        flags |= KEYEVENTF_SCANCODE;
        (0, scan)
    } else {
        (key.vk, 0)
    };
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: scan,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: MAGIC as usize,
            },
        },
    }
}

/// Converts a screen position to SendInput's 0..65535 virtual-desktop range.
fn absolute(x: i32, y: i32) -> (i32, i32) {
    let (left, top, width, height) = unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN).max(2),
            GetSystemMetrics(SM_CYVIRTUALSCREEN).max(2),
        )
    };
    let scale = |value: i32, origin: i32, size: i32| ((value - origin) as i64 * 65535 / (size - 1) as i64) as i32;
    (scale(x, left, width), scale(y, top, height))
}

impl Injector {
    pub fn new() -> Result<Self, String> {
        Ok(Self)
    }

    pub fn send(&mut self, action: &Action) -> Result<(), String> {
        let mut inputs = [mouse_input(0, 0, 0, 0), mouse_input(0, 0, 0, 0)];
        let count = match *action {
            Action::Key { key, down } => {
                inputs[0] = keyboard_input(key, down);
                1
            }
            Action::Button { button, down } => {
                let (flags, data) = match (button, down) {
                    (Button::Left, true) => (MOUSEEVENTF_LEFTDOWN, 0),
                    (Button::Left, false) => (MOUSEEVENTF_LEFTUP, 0),
                    (Button::Right, true) => (MOUSEEVENTF_RIGHTDOWN, 0),
                    (Button::Right, false) => (MOUSEEVENTF_RIGHTUP, 0),
                    (Button::Middle, true) => (MOUSEEVENTF_MIDDLEDOWN, 0),
                    (Button::Middle, false) => (MOUSEEVENTF_MIDDLEUP, 0),
                    (Button::Back, true) => (MOUSEEVENTF_XDOWN, XBUTTON1 as u32),
                    (Button::Back, false) => (MOUSEEVENTF_XUP, XBUTTON1 as u32),
                    (Button::Forward, true) => (MOUSEEVENTF_XDOWN, XBUTTON2 as u32),
                    (Button::Forward, false) => (MOUSEEVENTF_XUP, XBUTTON2 as u32),
                };
                inputs[0] = mouse_input(0, 0, data, flags);
                1
            }
            Action::MoveBy { dx, dy } => {
                inputs[0] = mouse_input(dx, dy, 0, MOUSEEVENTF_MOVE | MOUSEEVENTF_MOVE_NOCOALESCE);
                1
            }
            Action::MoveTo { x, y } => {
                let (nx, ny) = absolute(x, y);
                inputs[0] = mouse_input(nx, ny, 0, MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK);
                1
            }
            Action::Scroll { dx, dy } => {
                let mut n = 0;
                if dy != 0 {
                    inputs[n] = mouse_input(0, 0, dy as u32, MOUSEEVENTF_WHEEL);
                    n += 1;
                }
                if dx != 0 {
                    inputs[n] = mouse_input(0, 0, dx as u32, MOUSEEVENTF_HWHEEL);
                    n += 1;
                }
                n
            }
        };
        if count == 0 {
            return Ok(());
        }
        let sent = unsafe { SendInput(count as u32, inputs.as_ptr(), size_of::<INPUT>() as i32) };
        if sent == count as u32 {
            Ok(())
        } else {
            Err(format!("Windows rejected the replayed input (error {})", unsafe { GetLastError() }))
        }
    }
}
