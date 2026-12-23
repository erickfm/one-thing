//! Downloads and installs VB-Cable, the virtual audio device the mix is
//! played into. The driver is fetched from VB-Audio's own site; it is not
//! shipped inside this program.

use crate::logln;
use crate::packurl::{latest_pack_url, CABLE_PAGE, FALLBACK_PACK};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Threading::{WaitForSingleObject, INFINITE};
use windows::Win32::UI::Shell::{
    ShellExecuteExW, ShellExecuteW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn system_tool(name: &str) -> PathBuf {
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
    PathBuf::from(root).join("System32").join(name)
}

fn run_hidden(tool: &str, args: &[&str]) -> Result<(), String> {
    let status = Command::new(system_tool(tool))
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .map_err(|e| format!("could not run {tool}: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{tool} failed ({status})"))
    }
}

fn download(url: &str, to: &Path) -> Result<(), String> {
    let to = to.to_string_lossy();
    run_hidden("curl.exe", &["-sSL", "--fail", "-A", "Mozilla/5.0", "-o", &to, url])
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

/// Run a program as administrator and wait for it to finish.
fn run_elevated(exe: &Path, params: &str, dir: &Path) -> Result<(), String> {
    let verb = HSTRING::from("runas");
    let file = HSTRING::from(exe.as_os_str());
    let params = HSTRING::from(params);
    let dir = HSTRING::from(dir.as_os_str());
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        lpVerb: PCWSTR(verb.as_ptr()),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(params.as_ptr()),
        lpDirectory: PCWSTR(dir.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    unsafe {
        ShellExecuteExW(&mut info).map_err(|e| format!("could not start the installer: {e}"))?;
        if !info.hProcess.is_invalid() {
            WaitForSingleObject(info.hProcess, INFINITE);
            let _ = CloseHandle(info.hProcess);
        }
    }
    Ok(())
}

/// Download VB-Cable from VB-Audio and run its installer. Windows will ask
/// for administrator approval and to trust the driver.
pub fn install() -> Result<(), String> {
    let dir = std::env::temp_dir().join("one-thing-vbcable");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).map_err(|e| format!("could not create a temp folder: {e}"))?;

    let page = dir.join("page.html");
    let url = download(CABLE_PAGE, &page)
        .ok()
        .and_then(|_| std::fs::read(&page).ok())
        .and_then(|bytes| latest_pack_url(&String::from_utf8_lossy(&bytes)))
        .unwrap_or_else(|| FALLBACK_PACK.to_string());
    logln!("downloading VB-Cable from {url}");

    let zip = dir.join("vbcable.zip");
    download(&url, &zip)?;
    run_hidden("tar.exe", &["-xf", &zip.to_string_lossy(), "-C", &dir.to_string_lossy()])?;

    let setup = dir.join("VBCABLE_Setup_x64.exe");
    if !setup.exists() {
        return Err("the VB-Cable download did not contain VBCABLE_Setup_x64.exe".into());
    }
    // -i installs, -h hides the installer's own window.
    run_elevated(&setup, "-i -h", &dir)?;
    logln!("VB-Cable installer finished");
    Ok(())
}
