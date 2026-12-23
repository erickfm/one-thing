//! Checking GitHub for a newer release and installing it.

use crate::logln;
use crate::update::{
    find_sha256, is_newer, parse_release, version_from_url, Release, LATEST_EXE, LATEST_PAGE,
    LATEST_RELEASE_API, LATEST_SHA,
};
use crate::win::cable;

pub const CURRENT: &str = env!("CARGO_PKG_VERSION");

fn from_api() -> Result<Release, String> {
    let dir = cable::new_temp_dir()?;
    let file = dir.join("latest.json");
    let fetched = cable::download(LATEST_RELEASE_API, &file).and_then(|_| {
        std::fs::read_to_string(&file).map_err(|e| format!("could not read GitHub's answer: {e}"))
    });
    let _ = std::fs::remove_dir_all(&dir);
    parse_release(&fetched?).ok_or_else(|| "GitHub's answer did not describe a release".to_string())
}

/// Without the API (it limits how often it answers): where the "latest
/// release" page leads gives the version, and a small file published next
/// to the exe gives the checksum.
fn from_pages() -> Result<Release, String> {
    let url = cable::run_hidden("curl.exe", &["-sSL", "-A", "Mozilla/5.0", "-o", "NUL", "-w", "%{url_effective}", LATEST_PAGE])?;
    let version = version_from_url(&url).ok_or("could not find the latest version")?;
    let dir = cable::new_temp_dir()?;
    let file = dir.join("sha.txt");
    let sha256 = cable::download(LATEST_SHA, &file)
        .ok()
        .and_then(|_| std::fs::read_to_string(&file).ok())
        .and_then(|text| find_sha256(&text));
    let _ = std::fs::remove_dir_all(&dir);
    Ok(Release { version, sha256 })
}

/// Ask GitHub what the latest release is.
pub fn latest() -> Result<Release, String> {
    from_api().or_else(|api_error| {
        from_pages().map_err(|pages_error| format!("{api_error}; then {pages_error}"))
    })
}

/// The newer version, if there is one.
pub fn available() -> Result<Option<Release>, String> {
    let release = latest()?;
    Ok(is_newer(&release.version, CURRENT).then_some(release))
}

fn sha256_of(path: &std::path::Path) -> Result<String, String> {
    let said = cable::run_hidden("certutil.exe", &["-hashfile", &path.to_string_lossy(), "SHA256"])?;
    said.lines()
        .map(|line| line.trim().replace(' ', "").to_lowercase())
        .find(|line| line.len() == 64 && line.chars().all(|c| c.is_ascii_hexdigit()))
        .ok_or_else(|| "could not work out the download's checksum".to_string())
}

/// Download the latest release, check it against the checksum in its release
/// notes, and start it. The new copy then tells this one to quit, replaces
/// the installed program and starts itself: the same path as running a
/// downloaded exe by hand. Settings are untouched.
pub fn install(release: &Release) -> Result<(), String> {
    let dir = cable::new_temp_dir()?;
    let exe = dir.join("one-thing.exe");
    logln!("downloading version {}", release.version);
    cable::download(LATEST_EXE, &exe)?;
    let Some(expected) = &release.sha256 else {
        return Err("the release does not list a checksum to check the download against".to_string());
    };
    let actual = sha256_of(&exe)?;
    if &actual != expected {
        return Err(format!("the download's checksum is wrong (got {actual}, expected {expected})"));
    }
    logln!("download checked; starting version {}", release.version);
    std::process::Command::new(&exe)
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("could not start the new version: {e}"))
}

/// `--check-update <file>`: write what an update check finds.
pub fn report(out_path: &str) {
    let text = match latest() {
        Ok(release) => format!(
            "current {CURRENT}, latest {}, checksum {:?}, newer: {}\n",
            release.version,
            release.sha256,
            is_newer(&release.version, CURRENT)
        ),
        Err(e) => format!("update check failed: {e}\n"),
    };
    print!("{text}");
    let _ = std::fs::write(out_path, text);
}

/// `--update-now`: install the latest release whatever its version. For
/// testing the update path.
pub fn force() {
    crate::win::log::init(&crate::config::data_dir().join("one-thing.log"));
    let result = latest().and_then(|release| install(&release));
    if let Err(e) = &result {
        logln!("forced update failed: {e}");
    }
    std::process::exit(result.is_err() as i32);
}
