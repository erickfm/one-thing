//! A small log file, for working out what happened on someone else's PC.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

static LOG: OnceLock<Mutex<File>> = OnceLock::new();
const MAX_BYTES: u64 = 1_000_000;

pub fn init(path: &Path) {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let too_big = std::fs::metadata(path).map(|m| m.len() > MAX_BYTES).unwrap_or(false);
    let file = OpenOptions::new()
        .create(true)
        .append(!too_big)
        .write(true)
        .truncate(too_big)
        .open(path);
    if let Ok(file) = file {
        let _ = LOG.set(Mutex::new(file));
    }
}

pub fn write(msg: &str) {
    let Some(log) = LOG.get() else { return };
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let (h, m, s) = ((secs / 3600) % 24, (secs / 60) % 60, secs % 60);
    if let Ok(mut file) = log.lock() {
        // Start over rather than grow without limit during a long session.
        if file.metadata().map(|m| m.len() > MAX_BYTES).unwrap_or(false) {
            let _ = file.set_len(0);
        }
        let _ = writeln!(file, "[day {} {h:02}:{m:02}:{s:02} UTC] {msg}", secs / 86_400);
    }
}

#[macro_export]
macro_rules! logln {
    ($($arg:tt)*) => { $crate::win::log::write(&format!($($arg)*)) };
}
