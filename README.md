<p align="center">
  <img src="assets/icon-256.png" width="128" height="128" alt="RMacro logo">
</p>

<h1 align="center">RMacro</h1>

<p align="center">
  A lightweight keyboard and mouse macro recorder for <b>Linux</b> (Wayland, X11) and <b>Windows</b>.<br>
  Record once, replay as often as you like, with loops, speed control and global hotkeys. Uses about 15 MB of RAM.
</p>

## Features

- **Modern dark interface:** big Record / Play buttons, a live status pill and progress bar, toggle switches,
  speed presets, and an event list with colored type labels that follows playback. Wide windows show settings
  and events side by side; narrow windows switch to a single scrolling column. Hover over anything for a tooltip.

- **Separate global hotkeys** for recording and replaying. These work even when the window isn't focused.
  - `F9`: start or stop recording
  - `F10`: start or stop playback
  - You can rebind either one in the GUI (**Change**, then press any key or an extra mouse button such as
    middle, back or forward; `Esc` cancels).
- **Loop playback**: repeat N times, or forever with a count of `0`. You can set a delay between loops.
- **Playback speed** from 0.1× to 10×.
- Choose what gets recorded: keyboard, mouse buttons, mouse movement, scroll wheel.
- Live event list with timings. The current event is highlighted during playback.
- **Activity log:** timestamped entries for everything the app does (recordings, playback and loops,
  saves/loads, hotkey and settings changes, input devices, errors). Shown in the **Log** tab (a badge counts new
  entries and turns red for warnings and errors). It's also written to
  `~/.local/state/rmacro/rmacro.log` (`%LOCALAPPDATA%\RMacro\rmacro.log` on Windows), which
  rotates at 1 MB (one previous file is kept as `rmacro.log.1`). The log never contains what you type, only
  what the app does.
- **Save… / Load…** open the system file dialog, so you can store and load `.json` macros anywhere.
  On Linux this goes through the desktop's file-chooser portal (`xdg-desktop-portal`), falling back to `zenity`.
  Windows uses the standard Windows file dialog.
- Settings and hotkeys are remembered between runs (`~/.config/rmacro/settings.json`,
  `%APPDATA%\RMacro\settings.json` on Windows).
- Mouse moves that arrive within a few ms of each other (4 ms by default; you can change it) are merged into one event,
  which keeps long recordings small.
- Safety: keys and buttons still held when playback stops are released, so nothing gets stuck.

## Build

```sh
cargo build --release
# -> target/release/RMacro   (RMacro.exe on Windows)
```

### Linux build dependencies
Usually already present on a desktop system: a C toolchain, `libxkbcommon`, `wayland` and X11 libraries
(Debian/Ubuntu: `sudo apt install build-essential libxkbcommon-dev libwayland-dev libx11-dev`).

### Install on Linux (app launcher entry and icon)
```sh
packaging/linux/install.sh            # installs to ~/.local/bin + your app menu
packaging/linux/install.sh --uninstall
```
On Wayland the window icon comes from this `.desktop` entry (app ID `rmacro`), so install it to see the
icon in your launcher, dock or taskbar. On Windows the icon is built into the `.exe`.

### Cross-compiling for Windows from Linux (optional)
With [llvm-mingw](https://github.com/mstorsjo/llvm-mingw) and rustup:
```sh
rustup target add x86_64-pc-windows-gnullvm
CARGO_TARGET_X86_64_PC_WINDOWS_GNULLVM_LINKER=x86_64-w64-mingw32-clang \
  cargo build --release --target x86_64-pc-windows-gnullvm
```
The icon is embedded by `build.rs` (via `embed-resource`), which needs `x86_64-w64-mingw32-windres` (or
`llvm-windres`) when cross-compiling; native Windows builds use the SDK's `rc.exe`.

## How it works

| | Linux | Windows |
|---|---|---|
| Capture | `evdev`: reads `/dev/input/event*` directly | Low-level keyboard/mouse hooks + Raw Input |
| Replay | `uinput` virtual keyboard and mouse | `SendInput` with hardware scan codes |
| Mouse movement | Relative motion (like a real mouse) | Relative (games, default) or absolute cursor positions (desktop) |

On Linux the app reads the kernel input devices directly, so it works on **Wayland** too.
Hooking through X11 can't capture global input on Wayland.

## Memory use

The app uses about **14–17 MB of RAM** (depending on window size), down from ~360 MB for a typical
GPU-rendered egui app:

- **No GPU.** The UI is drawn by a small built-in CPU rasterizer (`src/render.rs`) into a plain
  shared-memory window buffer (`softbuffer`). OpenGL or Vulkan would load the GPU driver into the process,
  and that alone costs 200+ MB on systems with NVIDIA and Mesa drivers.
- **Minimal features.** No accessibility layer, clipboard daemon or title-bar font rendering, and
  the glyph atlas is capped at 1024 px wide.
- **2 threads.** On Linux, all input devices are read by one `poll()` thread, and glibc is told to use a
  single malloc arena and to return freed memory to the OS.
- **Compact recordings.** Each event is 16 bytes, playback shares the recording instead of copying
  it, and save/load streams to and from disk.
- The release build is optimized for size (`opt-level = "s"`) to shrink the resident code.

## Linux permissions

The app needs read access to `/dev/input/event*` and write access to `/dev/uinput`.
Many distros already grant this to the logged-in user. If the status bar shows an error:

```sh
sudo usermod -aG input $USER
echo 'KERNEL=="uinput", GROUP="input", MODE="0660", OPTIONS+="static_node=uinput"' \
  | sudo tee /etc/udev/rules.d/99-uinput.rules
sudo modprobe uinput
sudo udevadm control --reload-rules && sudo udevadm trigger
# then log out and back in
```

## Notes and limitations

- Macro files are platform-specific: a macro recorded on Linux can't be replayed on Windows, and the other way round.
- Linux: mouse movement is replayed as relative motion. It's accurate when the cursor starts at the same
  position as when you recorded. Touchpad *gestures and movement* (absolute touch input) aren't recorded.
  Mouse buttons and keys are. Devices plugged in after the app starts are picked up on the next launch.
- Windows and games: keys are replayed as hardware scan codes and mouse movement as relative motion, the way
  games read input (DirectInput / Raw Input). Use **Mouse mode → Relative (games)** for camera/aiming, and
  **Absolute (desktop)** for clicking exact spots on the desktop.
  - Games (or any app) running **as administrator** only accept replayed input if RMacro also runs as
    administrator (right-click → *Run as administrator*). The log says at startup whether it's elevated.
  - Games with kernel-level anti-cheat (e.g. Vanguard, some EAC/BattlEye titles) deliberately reject all
    simulated input. No user-mode macro tool can get around that.
  - Macros recorded with earlier Windows builds (before the scan-code backend) can't be loaded; record them again.
- If you stop a recording with the GUI button instead of the hotkey, the click on that button is
  removed from the recording automatically.
- The app icon is generated from `assets/icon-source.png` by `assets/make-icons.sh` (PNG, `.ico`, and the raw
  RGBA logo that's embedded in the binary). Replace the source image and rerun the script to change it.
- UI icons are drawn with shapes (no icon font). The UI font is [Inter](https://rsms.me/inter/), Latin subset,
  embedded in the binary. Inter is licensed under the SIL Open Font License; see `assets/Inter-LICENSE.txt`.
# RMacro
# RMacro
# RMacro
# RMacro
# RMacro
# RMacro
# RMacro
# RMacro
# RMacro
# RMacro
# RMacro
