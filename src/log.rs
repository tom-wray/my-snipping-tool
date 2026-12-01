//! A small local log file (`snip.log`, next to the settings) to diagnose problems.
//! It never grows past MAX_BYTES: when full it becomes `snip.old.log` (replacing the previous
//! one) and a fresh file starts, so at most about 1 MB is ever used. Nothing leaves the PC.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;

const MAX_BYTES: u64 = 512 * 1024;

static LOG: Mutex<Option<(File, u64)>> = Mutex::new(None);

pub fn path() -> PathBuf {
    crate::settings::path().with_file_name("snip.log")
}

fn old_path() -> PathBuf {
    crate::settings::path().with_file_name("snip.old.log")
}

fn open() -> Option<(File, u64)> {
    let p = path();
    let f = OpenOptions::new().create(true).append(true).open(&p).ok()?;
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    Some((f, len))
}

pub fn write(level: &str, msg: &str) {
    let (y, mo, d, h, mi, s, ms) = crate::util::local_time();
    let line = format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02}.{ms:03} {level:5} {msg}\r\n");
    let Ok(mut guard) = LOG.lock() else { return };
    if guard.is_none() {
        *guard = open();
    }
    let rotate = guard.as_ref().map(|(_, n)| *n + line.len() as u64 > MAX_BYTES).unwrap_or(false);
    if rotate {
        *guard = None;
        let _ = std::fs::remove_file(old_path());
        let _ = std::fs::rename(path(), old_path());
        *guard = open();
    }
    if let Some((f, n)) = guard.as_mut() {
        if f.write_all(line.as_bytes()).is_ok() {
            *n += line.len() as u64;
        }
    }
}

/// Logs panics too (release builds abort right after the hook runs).
pub fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        write("PANIC", &info.to_string());
    }));
}

#[macro_export]
macro_rules! info {
    ($($t:tt)*) => { $crate::log::write("INFO", &format!($($t)*)) };
}

#[macro_export]
macro_rules! warn {
    ($($t:tt)*) => { $crate::log::write("WARN", &format!($($t)*)) };
}
