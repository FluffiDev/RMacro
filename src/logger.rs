//! Activity log: timestamped entries kept in a small in-memory ring buffer (for
//! the Log tab) and appended to a log file that is rotated when it gets large.
//!
//! Linux:   $XDG_STATE_HOME/rmacro/rmacro.log  (~/.local/state/...)
//! Windows: %LOCALAPPDATA%\RMacro\rmacro.log

use std::collections::VecDeque;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

/// Entries kept in memory for the UI; older ones are only in the file.
const MAX_ENTRIES: usize = 500;
/// The file is rotated to `rmacro.log.1` once it grows past this size.
const MAX_FILE_BYTES: u64 = 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Info,
    Success,
    Warning,
    Error,
}

impl Level {
    pub fn label(self) -> &'static str {
        match self {
            Level::Info => "INFO",
            Level::Success => "OK",
            Level::Warning => "WARN",
            Level::Error => "ERROR",
        }
    }
}

pub struct Entry {
    /// Local time, "HH:MM:SS".
    pub time: String,
    pub level: Level,
    pub text: String,
}

struct Inner {
    entries: VecDeque<Entry>,
    /// Number of entries ever logged; lets the UI count unseen entries.
    seq: u64,
    /// `seq` of the most recent warning or error.
    last_problem_seq: u64,
    file: Option<File>,
    file_len: u64,
    path: Option<PathBuf>,
}

struct Logger {
    inner: Mutex<Inner>,
    repaint: OnceLock<egui::Context>,
}

static LOGGER: OnceLock<Logger> = OnceLock::new();

fn logger() -> &'static Logger {
    LOGGER.get_or_init(|| {
        let path = log_path();
        let (file, file_len) = match path.as_ref().and_then(|p| open_log(p).ok()) {
            Some((file, len)) => (Some(file), len),
            None => (None, 0),
        };
        Logger {
            inner: Mutex::new(Inner {
                entries: VecDeque::with_capacity(64),
                seq: 0,
                last_problem_seq: 0,
                file,
                file_len,
                path,
            }),
            repaint: OnceLock::new(),
        }
    })
}

fn lock() -> std::sync::MutexGuard<'static, Inner> {
    logger().inner.lock().unwrap_or_else(|e| e.into_inner())
}

fn log_path() -> Option<PathBuf> {
    #[cfg(windows)]
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    #[cfg(not(windows))]
    let base = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local").join("state")));
    base.map(|dir| {
        let dir = crate::app_dir(dir);
        // Keep the log from before the rename.
        for suffix in ["", ".1"] {
            let new = dir.join(format!("rmacro.log{suffix}"));
            if !new.exists() {
                let _ = std::fs::rename(dir.join(format!("rust-macro.log{suffix}")), new);
            }
        }
        dir.join("rmacro.log")
    })
}

fn open_log(path: &PathBuf) -> std::io::Result<(File, u64)> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let file = OpenOptions::new().create(true).append(true).open(path)?;
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    Ok((file, len))
}

/// Sets up the log and writes a session header. `ctx` is repainted on new entries.
pub fn init(ctx: &egui::Context) {
    let _ = logger().repaint.set(ctx.clone());
    {
        let mut inner = lock();
        let (date, time) = now();
        let header = format!(
            "\n===== {date} {time}  {} {} ({}) started =====\n",
            crate::APP_NAME,
            env!("CARGO_PKG_VERSION"),
            std::env::consts::OS
        );
        write_file(&mut inner, &header);
    }
    match path() {
        Some(path) => info(format!("Log file: {}", path.display())),
        None => warn("Could not open the log file; entries are only shown here"),
    }
}

pub fn info(text: impl Into<String>) {
    log(Level::Info, text);
}

pub fn warn(text: impl Into<String>) {
    log(Level::Warning, text);
}

pub fn error(text: impl Into<String>) {
    log(Level::Error, text);
}

pub fn log(level: Level, text: impl Into<String>) {
    let text = text.into();
    let (date, time) = now();
    {
        let mut inner = lock();
        let line = format!("{date} {time} [{:<5}] {text}\n", level.label());
        write_file(&mut inner, &line);
        if inner.entries.len() == MAX_ENTRIES {
            inner.entries.pop_front();
        }
        inner.entries.push_back(Entry {
            time: time[..8].to_string(),
            level,
            text,
        });
        inner.seq += 1;
        if matches!(level, Level::Warning | Level::Error) {
            inner.last_problem_seq = inner.seq;
        }
    }
    if let Some(ctx) = logger().repaint.get() {
        ctx.request_repaint();
    }
}

fn write_file(inner: &mut Inner, line: &str) {
    if inner.file_len + line.len() as u64 > MAX_FILE_BYTES
        && let Some(path) = inner.path.clone()
    {
        inner.file = None;
        let _ = std::fs::rename(&path, path.with_extension("log.1"));
        if let Ok((file, len)) = open_log(&path) {
            inner.file = Some(file);
            inner.file_len = len;
        }
    }
    if let Some(file) = &mut inner.file
        && file.write_all(line.as_bytes()).is_ok()
    {
        inner.file_len += line.len() as u64;
    }
}

/// Runs `f` with the in-memory entries (oldest first).
pub fn with_entries<R>(f: impl FnOnce(&VecDeque<Entry>) -> R) -> R {
    f(&lock().entries)
}

/// (total entries ever logged, seq of the latest warning/error, entries in memory)
pub fn counters() -> (u64, u64, usize) {
    let inner = lock();
    (inner.seq, inner.last_problem_seq, inner.entries.len())
}

/// Empties the in-memory view; the log file is kept.
pub fn clear_view() {
    let mut inner = lock();
    inner.entries.clear();
    inner.entries.shrink_to(64);
}

pub fn path() -> Option<PathBuf> {
    let inner = lock();
    inner.file.as_ref().and(inner.path.clone())
}

/// Opens the log file with the system's default app.
pub fn open_in_system_viewer() {
    let Some(path) = path() else {
        warn("There is no log file to open");
        return;
    };
    #[cfg(windows)]
    let result = std::process::Command::new("explorer").arg(&path).spawn();
    #[cfg(not(windows))]
    let result = std::process::Command::new("xdg-open").arg(&path).spawn();
    match result {
        // Reap the launcher in the background so it doesn't linger as a zombie.
        Ok(mut child) => {
            let _ = std::thread::Builder::new()
                .stack_size(64 * 1024)
                .spawn(move || child.wait());
        }
        Err(e) => error(format!("Could not open the log file: {e}")),
    }
}

/// Local date "YYYY-MM-DD" and time "HH:MM:SS.mmm".
fn now() -> (String, String) {
    let (y, mo, d, h, mi, s, ms) = local_time();
    (format!("{y:04}-{mo:02}-{d:02}"), format!("{h:02}:{mi:02}:{s:02}.{ms:03}"))
}

#[cfg(unix)]
fn local_time() -> (i32, u32, u32, u32, u32, u32, u32) {
    use std::time::{SystemTime, UNIX_EPOCH};
    let since_epoch = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    let secs = since_epoch.as_secs() as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&secs, &mut tm) };
    (
        tm.tm_year + 1900,
        (tm.tm_mon + 1) as u32,
        tm.tm_mday as u32,
        tm.tm_hour as u32,
        tm.tm_min as u32,
        tm.tm_sec as u32,
        since_epoch.subsec_millis(),
    )
}

#[cfg(windows)]
fn local_time() -> (i32, u32, u32, u32, u32, u32, u32) {
    use windows_sys::Win32::System::SystemInformation::GetLocalTime;
    let mut t = unsafe { std::mem::zeroed() };
    unsafe { GetLocalTime(&mut t) };
    (
        t.wYear as i32,
        t.wMonth as u32,
        t.wDay as u32,
        t.wHour as u32,
        t.wMinute as u32,
        t.wSecond as u32,
        t.wMilliseconds as u32,
    )
}
