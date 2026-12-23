//! A small log file, for working out what happened on someone else's PC.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

static LOG: OnceLock<Mutex<(PathBuf, File)>> = OnceLock::new();
const MAX_BYTES: u64 = 1_000_000;

/// Open the log for adding to. A big one is set aside as `….old.log` first,
/// so the previous session can still be read.
fn open(path: &Path) -> std::io::Result<File> {
    if std::fs::metadata(path).map(|m| m.len() > MAX_BYTES).unwrap_or(false) {
        let _ = std::fs::rename(path, path.with_extension("old.log"));
    }
    OpenOptions::new().create(true).append(true).open(path)
}

pub fn init(path: &Path) {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(file) = open(path) {
        let _ = LOG.set(Mutex::new((path.to_path_buf(), file)));
    }
}

/// Write crashes to the log. Without a window they would leave no trace.
pub fn log_crashes() {
    std::panic::set_hook(Box::new(|info| write(&format!("CRASH: {info}"))));
}

pub fn write(msg: &str) {
    let Some(log) = LOG.get() else { return };
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let (h, m, s) = ((secs / 3600) % 24, (secs / 60) % 60, secs % 60);
    // A crash report must not wait for a lock its own thread is holding.
    let Ok(mut log) = log.try_lock().or_else(|_| {
        std::thread::sleep(std::time::Duration::from_millis(50));
        log.try_lock()
    }) else {
        return;
    };
    if log.1.metadata().map(|m| m.len() > MAX_BYTES).unwrap_or(false) {
        if let Ok(file) = open(&log.0) {
            log.1 = file;
        }
    }
    let _ = writeln!(log.1, "[day {} {h:02}:{m:02}:{s:02} UTC] {msg}", secs / 86_400);
}

#[macro_export]
macro_rules! logln {
    ($($arg:tt)*) => { $crate::win::log::write(&format!($($arg)*)) };
}
