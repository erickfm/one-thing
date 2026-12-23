//! Installs this program into the user's profile, and start-with-Windows.

use crate::config::data_dir;
use crate::logln;
use std::path::PathBuf;
use std::time::Duration;
use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteKeyValueW, RegDeleteTreeW, RegGetValueW, RegOpenKeyExW, RegSetKeyValueW,
    HKEY, HKEY_CURRENT_USER, KEY_READ, REG_DWORD, REG_SZ, RRF_RT_REG_BINARY, RRF_RT_REG_SZ,
};
use windows::Win32::System::Threading::{
    CreateEventW, OpenEventW, SetEvent, WaitForSingleObject, EVENT_MODIFY_STATE,
};

const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const APPROVED_KEY: &str =
    "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run";
const RUN_VALUE: &str = "one thing";
const QUIT_EVENT: &str = "Local\\one-thing-quit";
/// Where Windows keeps its "Installed apps" list for this user.
const UNINSTALL_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\one thing";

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
    // An uninstall can leave the exe behind if it was in use, so the entry in
    // the installed-apps list decides, not the file.
    let first_install = !target.exists() || !key_exists(UNINSTALL_KEY);
    if let Some(dir) = target.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    // Copy next to the old one first and then swap, so that being switched
    // off half-way cannot leave a damaged program behind.
    let fresh = target.with_extension("new");
    let mut copied = false;
    if let Err(e) = std::fs::copy(&current, &fresh) {
        logln!("could not write {}: {e}", fresh.display());
    } else {
        ask_running_copy_to_quit();
        for _ in 0..40 {
            if std::fs::rename(&fresh, &target).is_ok() {
                copied = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        let _ = std::fs::remove_file(&fresh);
    }
    if !copied {
        logln!("could not copy to {}; running from {}", target.display(), current.display());
        return false;
    }
    if first_install {
        set_autostart_for(&target, true);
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

fn key_exists(key: &str) -> bool {
    let mut handle = HKEY::default();
    unsafe {
        let found = RegOpenKeyExW(HKEY_CURRENT_USER, &HSTRING::from(key), None, KEY_READ, &mut handle).is_ok();
        if found {
            let _ = RegCloseKey(handle);
        }
        found
    }
}

/// Task Manager's Startup page switches a program off by a note here, leaving
/// the Run entry in place. An odd first byte means off.
fn switched_off_in_task_manager() -> bool {
    let mut data = [0u8; 64];
    let mut size = data.len() as u32;
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &HSTRING::from(APPROVED_KEY),
            &HSTRING::from(RUN_VALUE),
            RRF_RT_REG_BINARY,
            None,
            Some(data.as_mut_ptr().cast()),
            Some(&mut size),
        )
        .is_ok()
            && size > 0
            && data[0] % 2 == 1
    }
}

fn clear_task_manager_switch() {
    let value = HSTRING::from(RUN_VALUE);
    unsafe {
        let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, &HSTRING::from(APPROVED_KEY), PCWSTR(value.as_ptr()));
    }
}

/// Will Windows really start this program at sign-in?
pub fn autostart_enabled() -> bool {
    autostart_registered() && !switched_off_in_task_manager()
}

/// The same in words, for the log.
pub fn autostart_state() -> &'static str {
    match (autostart_registered(), switched_off_in_task_manager()) {
        (false, _) => "no",
        (true, true) => "no, switched off in Task Manager",
        (true, false) => "yes",
    }
}

fn autostart_registered() -> bool {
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
    // The installed copy if there is one; a --portable copy registers itself.
    let installed = installed_exe();
    let exe = if installed.exists() {
        installed
    } else {
        std::env::current_exe().unwrap_or(installed)
    };
    if enabled {
        clear_task_manager_switch();
    }
    set_autostart_for(&exe, enabled);
}

fn set_reg_string(key: &str, name: &str, value: &str) {
    let data: Vec<u16> = value.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let result = RegSetKeyValueW(
            HKEY_CURRENT_USER,
            &HSTRING::from(key),
            &HSTRING::from(name),
            REG_SZ.0,
            Some(data.as_ptr().cast()),
            (data.len() * 2) as u32,
        );
        if result.is_err() {
            logln!("could not write registry value {name}: {result:?}");
        }
    }
}

fn set_reg_number(key: &str, name: &str, value: u32) {
    unsafe {
        let _ = RegSetKeyValueW(
            HKEY_CURRENT_USER,
            &HSTRING::from(key),
            &HSTRING::from(name),
            REG_DWORD.0,
            Some((&value as *const u32).cast()),
            4,
        );
    }
}

fn run_entry() -> Option<String> {
    let mut text = [0u16; 1024];
    let mut size = std::mem::size_of_val(&text) as u32;
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &HSTRING::from(RUN_KEY),
            &HSTRING::from(RUN_VALUE),
            RRF_RT_REG_SZ,
            None,
            Some(text.as_mut_ptr().cast()),
            Some(&mut size),
        )
        .ok()
        .ok()?;
    }
    let end = text.iter().position(|c| *c == 0).unwrap_or(text.len());
    Some(String::from_utf16_lossy(&text[..end]))
}

fn set_autostart_for(exe: &std::path::Path, enabled: bool) {
    if enabled {
        // Windows asks programs not to write here while it is starting them,
        // so leave an entry that is already right alone.
        let wanted = format!("\"{}\"", exe.display());
        if run_entry().as_deref() != Some(wanted.as_str()) {
            set_reg_string(RUN_KEY, RUN_VALUE, &wanted);
        }
    } else {
        unsafe {
            let value = HSTRING::from(RUN_VALUE);
            let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, &HSTRING::from(RUN_KEY), PCWSTR(value.as_ptr()));
        }
    }
}

pub fn start_menu_shortcut() -> PathBuf {
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(data_dir);
    base.join("Microsoft\\Windows\\Start Menu\\Programs\\one thing.lnk")
}

/// Make the installed copy findable: an entry in Windows' installed-apps
/// list (with a working Uninstall button) and a Start menu shortcut. Safe to
/// call on every start; it repairs whatever is missing.
pub fn register() {
    let exe = installed_exe();
    if !exe.exists() {
        return;
    }
    // Earlier versions registered the downloaded file to start with Windows.
    // Point it at the installed copy.
    if autostart_registered() {
        set_autostart_for(&exe, true);
    }
    let exe_text = exe.display().to_string();
    set_reg_string(UNINSTALL_KEY, "DisplayName", "one thing");
    set_reg_string(UNINSTALL_KEY, "DisplayVersion", env!("CARGO_PKG_VERSION"));
    set_reg_string(UNINSTALL_KEY, "Publisher", "one thing");
    set_reg_string(UNINSTALL_KEY, "InstallLocation", &data_dir().display().to_string());
    set_reg_string(UNINSTALL_KEY, "DisplayIcon", &exe_text);
    set_reg_string(UNINSTALL_KEY, "UninstallString", &format!("\"{exe_text}\" --uninstall"));
    set_reg_number(UNINSTALL_KEY, "NoModify", 1);
    set_reg_number(UNINSTALL_KEY, "NoRepair", 1);
    if let Ok(meta) = std::fs::metadata(&exe) {
        set_reg_number(UNINSTALL_KEY, "EstimatedSize", (meta.len() / 1024) as u32);
    }

    let shortcut = start_menu_shortcut();
    if !shortcut.exists() {
        let quote = |p: &std::path::Path| p.display().to_string().replace('\'', "''");
        let script = format!(
            "$s = (New-Object -ComObject WScript.Shell).CreateShortcut('{}'); \
             $s.TargetPath = '{}'; $s.WorkingDirectory = '{}'; \
             $s.Description = 'Keeps music out of your Twitch VOD'; $s.Save()",
            quote(&shortcut),
            quote(&exe),
            quote(&data_dir())
        );
        if let Err(e) = crate::win::cable::run_hidden(
            "WindowsPowerShell\\v1.0\\powershell.exe",
            &["-NoProfile", "-NonInteractive", "-Command", &script],
        ) {
            logln!("could not create the Start menu shortcut: {e}");
        }
    }
}

const UNINSTALL_ASK: &str = "Uninstall one thing?";

/// `one-thing.exe --uninstall`: remove everything this program put on the
/// PC. With `--quiet` nothing is asked; add `--remove-cable` to take
/// VB-Cable out too.
pub fn uninstall(args: &[String]) {
    let quiet = args.iter().any(|a| a == "--quiet");
    if !quiet && !crate::win::ask_box(UNINSTALL_ASK) {
        return;
    }
    // The normal log is about to be deleted; keep a record elsewhere.
    crate::win::log::init(&std::env::temp_dir().join("one-thing-uninstall.log"));
    logln!("uninstalling one thing {}", env!("CARGO_PKG_VERSION"));
    // Only offer to remove a cable this program installed.
    let config = crate::config::Config::load(&data_dir().join("config.json")).unwrap_or_default();
    let _ = wasapi::initialize_mta();
    let main_present =
        matches!(crate::win::audio::find_device("CABLE Input", wasapi::Direction::Render), Ok(Some(_)));
    let music_present = matches!(crate::win::audio::find_music_device(), Ok(Some(_)));
    let all = quiet && args.iter().any(|a| a == "--remove-cable");
    // Take out the cables too if this program put them there. Windows asks
    // for permission; saying no there just leaves them installed.
    let remove_main = main_present && (all || (!quiet && config.installed_cable));
    let remove_music = music_present && (all || (!quiet && config.installed_music_cable));

    // Stop the copy in the tray and give it a moment to go.
    ask_running_copy_to_quit();
    std::thread::sleep(Duration::from_secs(2));

    set_autostart_for(&installed_exe(), false);
    clear_task_manager_switch();
    unsafe {
        let _ = RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(UNINSTALL_KEY));
    }
    let _ = std::fs::remove_file(start_menu_shortcut());

    if (main_present && !remove_main) || (music_present && !remove_music) {
        // A cable stays: give its devices their own names back.
        crate::win::audio::restore_cable_names(config.hidden_device.as_deref());
    }
    let mut restart = "";
    if remove_main || remove_music {
        match crate::win::cable::uninstall(remove_main, remove_music) {
            Ok(()) => restart = " Restart Windows to finish removing the audio drivers.",
            Err(crate::win::cable::InstallError::Cancelled) => logln!("driver removal cancelled"),
            Err(crate::win::cable::InstallError::Failed(e)) => logln!("driver removal failed: {e}"),
        }
    }
    crate::win::cable::clean_temp();

    // This exe lives in the folder being removed and cannot be deleted while
    // it runs, but it can be moved. Then the folder goes now, however long
    // the message below stays open.
    let dir = data_dir();
    let parked = std::env::temp_dir().join(format!("one-thing-removed-{}.exe", std::process::id()));
    let _ = std::env::set_current_dir(std::env::temp_dir());
    if dir.ends_with("one thing") {
        let _ = std::fs::rename(installed_exe(), &parked);
        for _ in 0..20 {
            if std::fs::remove_dir_all(&dir).is_ok() || !dir.exists() {
                break;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        if dir.exists() {
            logln!("could not remove {} yet; leaving it to a later command", dir.display());
        }
    }
    let leftover = dir.ends_with("one thing") && dir.exists();

    if !quiet {
        crate::win::info_box(&format!(
            "one thing has been removed.{restart}\n\n\
             In Streamlabs, set Desktop Audio Device back to Default and remove the two \"sound -\" sources."
        ));
    }

    // What is left goes once this program has exited. The folder only if it
    // could not go above and has not been installed into again since.
    let folder = if leftover && !key_exists(UNINSTALL_KEY) {
        // Looked at again at the last moment.
        format!(" & reg query \"HKCU\\{UNINSTALL_KEY}\" >nul 2>&1 || rmdir /s /q \"{}\"", dir.display())
    } else {
        String::new()
    };
    {
        use std::os::windows::process::CommandExt;
        let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
        let _ = std::process::Command::new(PathBuf::from(root).join("System32\\cmd.exe"))
            .raw_arg(format!("/c ping -n 4 127.0.0.1 >nul & del /q \"{}\"{folder}", parked.display()))
            .current_dir(std::env::temp_dir())
            .creation_flags(0x0800_0000)
            .spawn();
    }
}
