//! Reads "now playing" from Windows' media controls, which Spotify, Tidal
//! and browsers (YouTube Music) all report to.

use crate::config::{data_dir, Config};
use crate::song::{line, pick, Track};
use crate::win::audio::Shared;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSessionManager as SessionManager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as PlaybackStatus,
};
use windows::Win32::System::Console::{
    AttachConsole, GetStdHandle, ATTACH_PARENT_PROCESS, STD_OUTPUT_HANDLE,
};

pub fn tracks() -> windows::core::Result<Vec<Track>> {
    let manager = SessionManager::RequestAsync()?.join()?;
    let sessions = manager.GetSessions()?;
    let mut out = Vec::new();
    for i in 0..sessions.Size()? {
        // One misbehaving app should not hide the others.
        let Ok(session) = sessions.GetAt(i) else { continue };
        let app = session.SourceAppUserModelId().map(|s| s.to_string()).unwrap_or_default();
        let playing = session
            .GetPlaybackInfo()
            .and_then(|info| info.PlaybackStatus())
            .map(|status| status == PlaybackStatus::Playing)
            .unwrap_or(false);
        let Ok(props) = session.TryGetMediaPropertiesAsync().and_then(|op| op.join()) else {
            continue;
        };
        out.push(Track {
            title: props.Title().map(|s| s.to_string()).unwrap_or_default(),
            artist: props.Artist().map(|s| s.to_string()).unwrap_or_default(),
            app,
            playing,
        });
    }
    Ok(out)
}

fn current_line(config: &Config) -> String {
    match tracks() {
        Ok(tracks) => line(pick(&tracks, &config.music)),
        Err(e) => format!("Error fetching current track: {e}"),
    }
}

/// If we were started from a terminal with no redirection, attach to it so
/// printed text shows up. When a program such as MixItUp has redirected our
/// output, leave that alone.
pub fn attach_console() {
    unsafe {
        let redirected = GetStdHandle(STD_OUTPUT_HANDLE).map(|h| !h.is_invalid() && !h.0.is_null());
        if !redirected.unwrap_or(false) {
            let _ = AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
}

/// `one-thing.exe --song`: print the current song and exit.
pub fn print_song() {
    let _ = wasapi::initialize_mta();
    attach_console();
    let config = Config::load(&data_dir().join("config.json"));
    println!("{}", current_line(&config));
}

/// Keeps `now-playing.txt` up to date while the tray app runs.
pub fn song_loop(shared: Arc<Shared>) {
    let _ = wasapi::initialize_mta();
    let path = data_dir().join("now-playing.txt");
    let mut last = String::new();
    while !shared.quit.load(Ordering::Relaxed) {
        let config = shared.config.lock().unwrap().clone();
        let now = current_line(&config);
        if now != last {
            let _ = std::fs::write(&path, &now);
            last = now;
        }
        std::thread::sleep(Duration::from_secs(2));
    }
}
