//! Installs this program into the user's profile, and start-with-Windows.

use crate::config::data_dir;
use crate::logln;
use std::path::PathBuf;
use std::time::Duration;
use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Registry::{
    RegDeleteKeyValueW, RegDeleteTreeW, RegGetValueW, RegSetKeyValueW, HKEY_CURRENT_USER,
    REG_DWORD, REG_SZ, RRF_RT_REG_SZ,
};
use windows::Win32::System::Threading::{
    CreateEventW, OpenEventW, SetEvent, WaitForSingleObject, EVENT_MODIFY_STATE,
};

const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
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
    // The installed copy if there is one; a --portable copy registers itself.
    let installed = installed_exe();
    let exe = if installed.exists() {
        installed
    } else {
        std::env::current_exe().unwrap_or(installed)
    };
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

fn set_autostart_for(exe: &std::path::Path, enabled: bool) {
    if enabled {
        set_reg_string(RUN_KEY, RUN_VALUE, &format!("\"{}\"", exe.display()));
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
    if autostart_enabled() {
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

const UNINSTALL_ASK: &str = "Remove one thing from this PC?\n\n\
Its settings, including your list of music apps, will be deleted.";

const UNINSTALL_CABLE_ASK: &str = "Also remove VB-Cable, the audio driver one thing installed?\n\n\
Choose No if anything else on this PC uses VB-Cable, or if you plan to install one thing again.\n\n\
Removing it needs administrator permission and a restart of Windows.";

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
    let we_installed_cable = crate::config::Config::load(&data_dir().join("config.json"))
        .map(|c| c.installed_cable)
        .unwrap_or(false);
    let _ = wasapi::initialize_mta();
    let cable_present = matches!(
        crate::win::audio::find_device("CABLE Input", wasapi::Direction::Render),
        Ok(Some(_))
    );
    let remove_cable = if quiet {
        args.iter().any(|a| a == "--remove-cable")
    } else {
        cable_present && we_installed_cable && crate::win::ask_box(UNINSTALL_CABLE_ASK)
    };

    // Stop the copy in the tray and give it a moment to go.
    ask_running_copy_to_quit();
    std::thread::sleep(Duration::from_secs(2));

    set_autostart_for(&installed_exe(), false);
    unsafe {
        let _ = RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(UNINSTALL_KEY));
    }
    let _ = std::fs::remove_file(start_menu_shortcut());

    let mut cable_note = "";
    if remove_cable {
        cable_note = match crate::win::cable::uninstall() {
            Ok(()) => "\n\nVB-Cable was removed too. Restart Windows to finish removing it.",
            Err(e) => {
                match e {
                    crate::win::cable::InstallError::Cancelled => logln!("VB-Cable removal cancelled"),
                    crate::win::cable::InstallError::Failed(e) => logln!("VB-Cable removal failed: {e}"),
                }
                "\n\nVB-Cable could not be removed automatically. You can remove \
                 \"VB-Audio Virtual Cable\" from Windows' installed apps list."
            }
        };
    }
    crate::win::cable::clean_temp();

    // This exe lives in the folder being removed, so hand the deletion to a
    // command that runs after we have exited.
    let dir = data_dir();
    if dir.ends_with("one thing") {
        use std::os::windows::process::CommandExt;
        let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
        let _ = std::process::Command::new(PathBuf::from(root).join("System32\\cmd.exe"))
            .raw_arg(format!("/c ping -n 4 127.0.0.1 >nul & rmdir /s /q \"{}\"", dir.display()))
            .current_dir(std::env::temp_dir())
            .creation_flags(0x0800_0000)
            .spawn();
    }

    if !quiet {
        crate::win::info_box(&format!(
            "one thing has been removed.{cable_note}\n\n\
             In Streamlabs, turn the VOD track back ON for Desktop Audio, and delete the \
             \"VOD audio (no music)\" source. Otherwise your VODs will have no game or desktop sound.\n\n\
             If MixItUp uses the song command, remove that too.\n\n\
             To install one thing again, just run the downloaded one-thing.exe."
        ));
    }
}
