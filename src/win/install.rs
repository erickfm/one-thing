//! Installs this program into the user's profile, and start-with-Windows.

use crate::config::data_dir;
use crate::logln;
use std::path::PathBuf;
use std::time::Duration;
use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Registry::{
    RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ,
};
use windows::Win32::System::Threading::{
    CreateEventW, OpenEventW, SetEvent, WaitForSingleObject, EVENT_MODIFY_STATE,
};

const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const RUN_VALUE: &str = "one thing";
const QUIT_EVENT: &str = "Local\\one-thing-quit";

pub fn installed_exe() -> PathBuf {
    data_dir().join("one-thing.exe")
}

fn same_file(a: &std::path::Path, b: &std::path::Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase(),
        _ => false,
    }
}

/// An event a newer copy can signal to make the running copy quit, so it can
/// replace the exe.
pub struct QuitEvent(HANDLE);

impl QuitEvent {
    pub fn create() -> Option<QuitEvent> {
        unsafe { CreateEventW(None, true, false, &HSTRING::from(QUIT_EVENT)).ok().map(QuitEvent) }
    }

    pub fn is_signaled(&self) -> bool {
        unsafe { WaitForSingleObject(self.0, 0).0 == 0 }
    }
}

fn ask_running_copy_to_quit() {
    unsafe {
        if let Ok(event) = OpenEventW(EVENT_MODIFY_STATE, false, &HSTRING::from(QUIT_EVENT)) {
            let _ = SetEvent(event);
            let _ = CloseHandle(event);
        }
    }
}

/// If this exe was started from somewhere else (Downloads, say), copy it into
/// the install folder and start that copy. Returns true if the caller should
/// exit because the installed copy has taken over.
pub fn ensure_installed() -> bool {
    let Ok(current) = std::env::current_exe() else { return false };
    let target = installed_exe();
    if same_file(&current, &target) {
        return false;
    }
    let first_install = !target.exists();
    if let Some(dir) = target.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    ask_running_copy_to_quit();
    let mut copied = false;
    for _ in 0..40 {
        if std::fs::copy(&current, &target).is_ok() {
            copied = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    if !copied {
        logln!("could not copy to {}; running from {}", target.display(), current.display());
        return false;
    }
    if first_install {
        set_autostart(true);
    }
    let flag = if first_install { "--installed" } else { "--updated" };
    match std::process::Command::new(&target).arg(flag).spawn() {
        Ok(_) => true,
        Err(e) => {
            logln!("could not start the installed copy: {e}");
            false
        }
    }
}

pub fn autostart_enabled() -> bool {
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &HSTRING::from(RUN_KEY),
            &HSTRING::from(RUN_VALUE),
            RRF_RT_REG_SZ,
            None,
            None,
            None,
        )
        .is_ok()
    }
}

pub fn set_autostart(enabled: bool) {
    let key = HSTRING::from(RUN_KEY);
    let value = HSTRING::from(RUN_VALUE);
    unsafe {
        if enabled {
            // Normally the installed copy; a --portable copy registers itself.
            let exe = std::env::current_exe().unwrap_or_else(|_| installed_exe());
            let command: Vec<u16> = format!("\"{}\"", exe.display())
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let result = RegSetKeyValueW(
                HKEY_CURRENT_USER,
                &key,
                &value,
                REG_SZ.0,
                Some(command.as_ptr().cast()),
                (command.len() * 2) as u32,
            );
            if result.is_err() {
                logln!("could not enable start with Windows: {result:?}");
            }
        } else {
            let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, &key, PCWSTR(value.as_ptr()));
        }
    }
}
