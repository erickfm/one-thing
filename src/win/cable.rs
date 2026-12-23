//! Downloads and installs VB-Cable, the virtual audio device the mix is
//! played into. The driver is fetched from VB-Audio's own site; it is not
//! shipped inside this program.

use crate::logln;
use crate::packurl::{latest_pack_url, signature_is_vb_audio, CABLE_PAGE, FALLBACK_PACK, HIFI_PACK};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};
use windows::core::{HRESULT, HSTRING, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, ERROR_CANCELLED};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject, INFINITE};
use windows::Win32::UI::Shell::{
    ShellExecuteExW, ShellExecuteW, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
};
use windows::Win32::UI::WindowsAndMessaging::{SW_HIDE, SW_SHOWNORMAL};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub enum InstallError {
    /// The user said no to the administrator prompt.
    Cancelled,
    Failed(String),
}

impl From<String> for InstallError {
    fn from(s: String) -> Self {
        InstallError::Failed(s)
    }
}

fn system_tool(relative: &str) -> PathBuf {
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
    PathBuf::from(root).join("System32").join(relative)
}

pub fn run_hidden(tool: &str, args: &[&str]) -> Result<String, String> {
    let output = Command::new(system_tool(tool))
        .args(args)
        // If we were started from PowerShell 7, its module path would stop
        // Windows PowerShell from loading its own commands.
        .env_remove("PSModulePath")
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("could not run {tool}: {e}"))?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
    } else {
        let said: String = String::from_utf8_lossy(&output.stderr).trim().chars().take(300).collect();
        Err(format!("{tool} failed ({}) {said}", output.status))
    }
}

pub fn download(url: &str, to: &Path) -> Result<(), String> {
    let to = to.to_string_lossy();
    run_hidden("curl.exe", &["-sSL", "--fail", "-A", "Mozilla/5.0", "-o", &to, url]).map(|_| ())
}

/// Refuse to run anything as administrator that is not signed by VB-Audio.
fn verify_signature(exe: &Path) -> Result<(), String> {
    let path = exe.to_string_lossy().replace('\'', "''");
    let script = format!(
        "$s = Get-AuthenticodeSignature -LiteralPath '{path}'; \
         Write-Output ($s.Status.ToString() + '|' + $s.SignerCertificate.Subject)"
    );
    let report = run_hidden(
        "WindowsPowerShell\\v1.0\\powershell.exe",
        &["-NoProfile", "-NonInteractive", "-Command", &script],
    )?;
    logln!("VB-Cable installer signature: {report}");
    if signature_is_vb_audio(&report) {
        Ok(())
    } else {
        Err(format!("the downloaded installer is not signed by VB-Audio ({report})"))
    }
}

/// Open a file or web page with whatever Windows uses for it.
pub fn open(target: &str) {
    unsafe {
        ShellExecuteW(
            None,
            &HSTRING::from("open"),
            &HSTRING::from(target),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

/// Run a program as administrator and wait for it to finish. Returns its
/// exit code.
fn run_elevated(exe: &Path, params: &str, dir: &Path, hide: bool) -> Result<u32, InstallError> {
    let verb = HSTRING::from("runas");
    let file = HSTRING::from(exe.as_os_str());
    let params = HSTRING::from(params);
    let dir = HSTRING::from(dir.as_os_str());
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        lpVerb: PCWSTR(verb.as_ptr()),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(params.as_ptr()),
        lpDirectory: PCWSTR(dir.as_ptr()),
        nShow: if hide { SW_HIDE.0 } else { SW_SHOWNORMAL.0 },
        ..Default::default()
    };
    unsafe {
        if let Err(e) = ShellExecuteExW(&mut info) {
            if e.code() == HRESULT::from_win32(ERROR_CANCELLED.0) {
                return Err(InstallError::Cancelled);
            }
            return Err(InstallError::Failed(format!("could not start the installer: {e}")));
        }
        let mut code = 0u32;
        if !info.hProcess.is_invalid() {
            WaitForSingleObject(info.hProcess, INFINITE);
            let _ = GetExitCodeProcess(info.hProcess, &mut code);
            let _ = CloseHandle(info.hProcess);
        }
        Ok(code)
    }
}

const TEMP_PREFIX: &str = "one-thing-vbcable-";

pub fn new_temp_dir() -> Result<PathBuf, String> {
    // An unpredictable folder name, so nothing can be waiting to swap files.
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let dir = std::env::temp_dir().join(format!("{TEMP_PREFIX}{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir).map_err(|e| format!("could not create a temp folder: {e}"))?;
    Ok(dir)
}

/// Download one installer from VB-Audio into its own folder under `dir`,
/// unpack it and check its signature.
fn fetch(dir: &Path, sub: &str, url: &str, exe: &str) -> Result<PathBuf, String> {
    let folder = dir.join(sub);
    std::fs::create_dir_all(&folder).map_err(|e| format!("could not create a temp folder: {e}"))?;
    logln!("downloading {url}");
    let zip = folder.join("download.zip");
    download(url, &zip)?;
    run_hidden("tar.exe", &["-xf", &zip.to_string_lossy(), "-C", &folder.to_string_lossy()])?;
    let setup = folder.join(exe);
    if !setup.exists() {
        return Err(format!("the download did not contain {exe}"));
    }
    verify_signature(&setup)?;
    Ok(setup)
}

/// The installers asked for: VB-Cable (the main cable) and/or the Hi-Fi
/// Cable (the music one).
fn fetch_setups(dir: &Path, main: bool, music: bool) -> Result<Vec<PathBuf>, String> {
    let mut setups = Vec::new();
    if main {
        let page = dir.join("page.html");
        let url = download(CABLE_PAGE, &page)
            .ok()
            .and_then(|_| std::fs::read(&page).ok())
            .and_then(|bytes| latest_pack_url(&String::from_utf8_lossy(&bytes)))
            .unwrap_or_else(|| FALLBACK_PACK.to_string());
        setups.push(fetch(dir, "main", &url, "VBCABLE_Setup_x64.exe")?);
    }
    if music {
        setups.push(fetch(dir, "music", HIFI_PACK, "HiFiCableAsioBridgeSetup.exe")?);
    }
    Ok(setups)
}

/// Delete the temp folders left by earlier installs.
pub fn clean_temp() {
    let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) else { return };
    for entry in entries.flatten() {
        if entry.file_name().to_string_lossy().starts_with(TEMP_PREFIX) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

fn run_setups(params: &str, main: bool, music: bool) -> Result<(), InstallError> {
    unsafe {
        // The shell wants a single-threaded apartment on the calling thread.
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    let dir = new_temp_dir()?;
    let setups = match fetch_setups(&dir, main, music) {
        Ok(setups) => setups,
        Err(e) => {
            clean_temp();
            return Err(e.into());
        }
    };
    // One administrator prompt for everything, by having the command prompt
    // run the steps one after the other. After an install, the devices are
    // renamed in the same go, which an ordinary account may not do.
    let mut steps: Vec<String> = setups.iter().map(|s| format!("\"{}\" {params}", s.display())).collect();
    if params.starts_with("-i") {
        if let Ok(exe) = std::env::current_exe() {
            steps.push(format!("\"{}\" --name-devices", exe.display()));
        }
    }
    let result = if setups.is_empty() {
        Ok(0)
    } else {
        run_elevated(&system_tool("cmd.exe"), &format!("/c \"{}\"", steps.join(" & ")), &dir, true)
    };
    let _ = std::fs::remove_dir_all(&dir);
    let code = result?;
    logln!("driver installer ({params}; main {main}, music {music}) finished with exit code {code}");
    Ok(())
}

/// Download the virtual cables asked for from VB-Audio, check their
/// signatures, and install them. Windows will ask for administrator approval
/// and to trust each driver.
pub fn install(main: bool, music: bool) -> Result<(), InstallError> {
    // -i installs, -h hides the installer's own window.
    run_setups("-i -h", main, music)
}

/// Rename the devices as administrator (one permission prompt).
pub fn name_devices_elevated() -> Result<(), InstallError> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    run_elevated(&exe, "--name-devices", &std::env::temp_dir(), true).map(|_| ())
}

/// Remove the cables asked for, using VB-Audio's own installers.
pub fn uninstall(main: bool, music: bool) -> Result<(), InstallError> {
    // -u uninstalls, -h hides the installer's own window.
    run_setups("-u -h", main, music)
}
