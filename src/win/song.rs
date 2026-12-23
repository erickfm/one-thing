//! Reads "now playing" from Windows' media controls, which Spotify, Tidal
//! and browsers (YouTube Music) all report to.

use crate::config::{data_dir, Config};
use crate::logln;
use crate::song::{line, pick, Track, NOTHING};
use crate::util::{lock, write_atomic};
use crate::win::audio::Shared;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSessionManager as SessionManager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as PlaybackStatus,
};
use windows::Win32::System::Console::{
    AttachConsole, GetStdHandle, ATTACH_PARENT_PROCESS, STD_OUTPUT_HANDLE,
};

/// A media app that never answers must not hang MixItUp or the tray app.
const TIMEOUT: Duration = Duration::from_secs(3);
/// When the lookup now under way began.
static LOOKUP: Mutex<Option<Instant>> = Mutex::new(None);
/// After this long a stuck lookup is given up on and a new one may start.
/// Each leaves a thread waiting, so the time doubles, up to half an hour.
const GIVE_UP: Duration = Duration::from_secs(30);
static GIVEN_UP: AtomicU32 = AtomicU32::new(0);

fn tracks_blocking() -> windows::core::Result<Vec<Track>> {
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

/// Everything Windows' media controls know about, or an error message.
/// Gives up after a few seconds.
pub fn tracks() -> Result<Vec<Track>, String> {
    {
        let mut running = lock(&LOOKUP);
        if let Some(since) = *running {
            let tries = GIVEN_UP.load(Ordering::Relaxed);
            if since.elapsed() < GIVE_UP * (1 << tries.min(6)) {
                return Err("the previous lookup has not finished".to_string());
            }
            GIVEN_UP.fetch_add(1, Ordering::Relaxed);
        }
        *running = Some(Instant::now());
    }
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = wasapi::initialize_mta();
        let result = tracks_blocking().map_err(|e| e.to_string());
        *lock(&LOOKUP) = None;
        GIVEN_UP.store(0, Ordering::Relaxed);
        let _ = tx.send(result);
    });
    rx.recv_timeout(TIMEOUT).unwrap_or_else(|_| Err("Windows did not answer in time".to_string()))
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

/// `one-thing.exe --song`: print the current song and exit. Problems go to
/// the error stream, so the normal output is always one clean line.
pub fn print_song() {
    attach_console();
    let music = Config::load(&data_dir().join("config.json")).map(|c| c.music).unwrap_or_default();
    match tracks() {
        Ok(tracks) => println!("{}", line(pick(&tracks, &music))),
        Err(e) => {
            eprintln!("Error fetching current track: {e}");
            println!("{NOTHING}");
        }
    }
    // Do not wait for a lookup thread that may be stuck.
    std::process::exit(0);
}

/// Keeps `now-playing.txt` up to date while the tray app runs.
pub fn song_loop(shared: Arc<Shared>) {
    let path = data_dir().join("now-playing.txt");
    let mut last = String::new();
    let mut last_error = String::new();
    while !shared.quit.load(Ordering::Relaxed) {
        let music = lock(&shared.config).music.clone();
        // An overlay reads this file, so it never gets an error message.
        let now = match tracks() {
            Ok(tracks) => {
                last_error.clear();
                line(pick(&tracks, &music))
            }
            Err(e) => {
                if e != last_error {
                    logln!("could not read the current song: {e}");
                    last_error = e;
                }
                NOTHING.to_string()
            }
        };
        if now != last {
            let _ = write_atomic(&path, &now);
            last = now;
        }
        std::thread::sleep(Duration::from_secs(2));
    }
}
