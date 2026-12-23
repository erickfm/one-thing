//! The tray icon, its menu, and the main loop.

use crate::config::{data_dir, display_name, Config};
use crate::logln;
use crate::util::lock;
use crate::win::audio::{self, Output, Shared, Status};
use crate::win::cable::InstallError;
use crate::win::install::{self, QuitEvent};
use crate::win::{ask_box, cable, info_box, warn_box, APP_NAME};
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIconBuilder, TrayIconEvent};
use windows::core::HSTRING;
use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetMessageW, SetTimer, TranslateMessage, MSG,
};

const HELP: &str = "Streamlabs Desktop setup (one time):\n\n\
1. Settings > Output: turn on \"Twitch VOD\" (in Simple mode, turn on \"Advanced encoder settings\" first).\n\n\
2. Add a source: Audio Input Capture, device \"CABLE Output (VB-Audio Virtual Cable)\". Name it \"VOD desktop audio\".\n\n\
3. Open Advanced Audio Settings (the gear above the mixer):\n\
   - Desktop Audio: stream track ON, VOD track OFF.\n\
   - VOD desktop audio: stream track OFF, VOD track ON.\n\
   - Mic: both ON.\n\n\
4. In this menu, tick every app that plays music.\n\n\
Live viewers hear everything. The VOD gets everything except the ticked apps.\n\n\
Keep your headphones or speakers as the Windows output device, never CABLE Input.\n\n\
Always check a test VOD before trusting it, and again after Streamlabs updates.";

const WELCOME: &str = "one thing is installed and running.\n\n\
Look for its round icon in the system tray, next to the clock (it may be behind the ^ arrow). \
Click it to tick your music apps and to see the Streamlabs setup steps.\n\n\
It will start with Windows. You can delete the file you downloaded.";

const CABLE_PROMPT: &str = "one thing needs VB-Cable, a free virtual audio device from VB-Audio.\n\n\
Download and install it now? Windows will ask for administrator approval and to trust the driver.";

const CABLE_IS_DEFAULT: &str = "Windows is using \"CABLE Input\" as its output device.\n\n\
That sends every app, music included, straight into the VOD, and you will hear nothing.\n\n\
Open Windows sound settings and choose your headphones or speakers as the output device. \
The one thing icon turns green again when this is fixed.";

/// Everything the menu shows. The menu is rebuilt only when this changes.
#[derive(Clone, PartialEq)]
struct View {
    status: Status,
    music: BTreeSet<String>,
    autostart: bool,
    installing: bool,
}

fn icon(ok: bool) -> Icon {
    const SIZE: i32 = 32;
    let (r, g, b) = if ok { (30, 185, 84) } else { (200, 60, 50) };
    let mut rgba = vec![0u8; (SIZE * SIZE * 4) as usize];
    for y in 0..SIZE {
        for x in 0..SIZE {
            let (dx, dy) = (x - 16, y - 16);
            let inside = dx * dx + dy * dy <= 15 * 15;
            // A white "1": stem, flag and foot.
            let stem = (15..=17).contains(&x) && (8..=23).contains(&y);
            let flag = (y == 10 && x == 13) || (y == 9 && x == 14) || (y == 11 && x == 12) || (y == 10 && x == 14);
            let foot = (12..=20).contains(&x) && (22..=23).contains(&y);
            let px = ((y * SIZE + x) * 4) as usize;
            if inside {
                let white = stem || flag || foot;
                rgba[px] = if white { 255 } else { r };
                rgba[px + 1] = if white { 255 } else { g };
                rgba[px + 2] = if white { 255 } else { b };
                rgba[px + 3] = 255;
            }
        }
    }
    Icon::from_rgba(rgba, SIZE as u32, SIZE as u32).expect("valid icon")
}

fn names(set: &BTreeSet<String>) -> String {
    set.iter().map(|n| display_name(n)).collect::<Vec<_>>().join(", ")
}

/// One line saying whether the VOD mix can be trusted right now. Problems
/// come first, most serious first.
fn status_line(status: &Status) -> String {
    if status.paused {
        return "PAUSED: settings were unreadable. Re-tick music apps, then Resume".to_string();
    }
    match status.output {
        Output::Missing => return "VB-Cable not found: the VOD mix is OFF".to_string(),
        Output::Error => return "Cannot play into VB-Cable (see log): the VOD mix is OFF".to_string(),
        Output::Starting => return "Starting…".to_string(),
        Output::Ok => {}
    }
    if status.cable_is_default {
        return "WARNING: Windows' output device is VB-Cable. Switch it to your headphones".to_string();
    }
    if !status.on_cable.is_empty() {
        return format!("WARNING: {} is playing straight into VB-Cable", names(&status.on_cable));
    }
    match status.captured.len() {
        0 => "On. Nothing to send to the VOD mix right now".to_string(),
        1 => "On. Sending 1 app to the VOD mix".to_string(),
        n => format!("On. Sending {n} apps to the VOD mix"),
    }
}

fn build_menu(view: &View) -> Menu {
    let status = &view.status;
    let menu = Menu::new();
    let label = |text: &str| MenuItem::new(text, false, None);
    let _ = menu.append(&label(&format!("{APP_NAME} {}", env!("CARGO_PKG_VERSION"))));
    let _ = menu.append(&label(&status_line(status)));
    if status.paused {
        let _ = menu.append(&MenuItem::with_id("resume", "Resume VOD mix", true, None));
    }
    let _ = menu.append(&PredefinedMenuItem::separator());
    let _ = menu.append(&label("Tick your music apps (kept out of the VOD):"));

    let mut all: BTreeSet<String> = status.apps.clone();
    all.extend(view.music.iter().cloned());
    if all.is_empty() {
        let _ = menu.append(&label("   (no apps are playing audio yet)"));
    }
    for name in &all {
        let mut text = display_name(name);
        let is_music = view.music.contains(name);
        if status.on_cable.contains(name) {
            text.push_str("  (playing into VB-Cable: it WILL be in the VOD)");
        } else if !status.apps.contains(name) {
            text.push_str("  (not playing)");
        } else if status.skipped.contains(name) {
            text.push_str("  (left out: it launched a music app)");
        } else if status.under_music.contains(name) {
            text.push_str("  (left out: started by a music app)");
        } else if status.failed.contains(name) {
            text.push_str("  (could not capture)");
        }
        let _ = menu.append(&CheckMenuItem::with_id(format!("app:{name}"), text, true, is_music, None));
    }

    let _ = menu.append(&PredefinedMenuItem::separator());
    if status.output == Output::Missing {
        let text = if view.installing { "Installing VB-Cable…" } else { "Install VB-Cable…" };
        let _ = menu.append(&MenuItem::with_id("install", text, !view.installing, None));
    }
    let _ = menu.append(&MenuItem::with_id("help", "Streamlabs setup…", true, None));
    let _ = menu.append(&CheckMenuItem::with_id(
        "autostart",
        "Start with Windows",
        true,
        view.autostart,
        None,
    ));
    let _ = menu.append(&MenuItem::with_id("log", "Open log", true, None));
    let _ = menu.append(&MenuItem::with_id("quit", "Quit", true, None));
    menu
}

fn tooltip(view: &View) -> String {
    let music = if view.music.is_empty() { "none ticked".to_string() } else { names(&view.music) };
    let state = if view.status.healthy() { "on" } else { "NEEDS ATTENTION" };
    // Windows cuts tray tooltips off at 127 characters.
    format!("{APP_NAME}: {state}. Music: {music}").chars().take(120).collect()
}

fn start_cable_install(installing: &Arc<AtomicBool>) {
    if installing.swap(true, Ordering::SeqCst) {
        return;
    }
    let installing = installing.clone();
    std::thread::spawn(move || {
        match cable::install() {
            Ok(()) => info_box(
                "The VB-Cable installer has finished.\n\n\
                 If the tray icon does not turn green within a minute, restart Windows.\n\n\
                 If your sound stops, Windows has switched its output to CABLE Input: \
                 switch it back to your headphones or speakers in Windows sound settings.",
            ),
            Err(InstallError::Cancelled) => logln!("VB-Cable install cancelled at the admin prompt"),
            Err(InstallError::Failed(e)) => {
                logln!("VB-Cable install failed: {e}");
                warn_box(&format!(
                    "Could not install VB-Cable automatically ({e}).\n\n\
                     The VB-Audio page will open so you can download and install it by hand."
                ));
                cable::open(crate::packurl::CABLE_PAGE);
            }
        }
        installing.store(false, Ordering::SeqCst);
    });
}

/// Load the settings. If the file is damaged, keep a copy, start with an
/// empty music list, and capture nothing until the user has confirmed it.
fn load_config(path: &std::path::Path) -> (Config, bool) {
    match Config::load(path) {
        Ok(config) => (config, false),
        Err(e) => {
            logln!("settings unreadable: {e}");
            let _ = std::fs::copy(path, path.with_file_name("config.broken.json"));
            (Config::default(), true)
        }
    }
}

pub fn run(args: &[String]) {
    let dir = data_dir();
    crate::win::log::init(&dir.join("one-thing.log"));
    logln!("starting {} {}", APP_NAME, env!("CARGO_PKG_VERSION"));

    if !args.iter().any(|a| a == "--portable") && install::ensure_installed() {
        return;
    }

    // Only one copy at a time. The handle is kept for the life of the process.
    let mutex_name = HSTRING::from("Local\\one-thing-instance");
    let already_running = unsafe {
        let _mutex = CreateMutexW(None, false, &mutex_name);
        GetLastError() == ERROR_ALREADY_EXISTS
    };
    if already_running {
        info_box("one thing is already running. Look for its icon in the system tray, next to the clock.");
        return;
    }
    let quit_event = QuitEvent::create();

    let config_path = dir.join("config.json");
    let (config, broken) = load_config(&config_path);
    let shared = Arc::new(Shared::new(config, config_path));
    shared.paused.store(broken, Ordering::Relaxed);
    lock(&shared.status).paused = broken;

    let render_shared = shared.clone();
    std::thread::spawn(move || audio::render_loop(render_shared));
    let manager_shared = shared.clone();
    let manager = std::thread::spawn(move || audio::manager_loop(manager_shared));
    let song_shared = shared.clone();
    std::thread::spawn(move || crate::win::song::song_loop(song_shared));

    let installing = Arc::new(AtomicBool::new(false));
    let make_view = |shared: &Shared, installing: &AtomicBool| {
        let status = lock(&shared.status).clone();
        let music = lock(&shared.config).music.clone();
        View {
            status,
            music,
            autostart: install::autostart_enabled(),
            installing: installing.load(Ordering::SeqCst),
        }
    };

    // Nothing listens for clicks on the icon itself; without a handler the
    // library would queue every mouse movement over it forever.
    TrayIconEvent::set_event_handler(Some(|_event: TrayIconEvent| {}));

    let mut view = make_view(&shared, &installing);
    let tray = TrayIconBuilder::new()
        .with_menu(Box::new(build_menu(&view)))
        .with_menu_on_left_click(true)
        .with_tooltip(tooltip(&view))
        .with_icon(icon(view.status.healthy()))
        .build();
    let tray = match tray {
        Ok(tray) => tray,
        Err(e) => {
            logln!("could not create the tray icon: {e}");
            warn_box(&format!("one thing could not create its tray icon: {e}"));
            return;
        }
    };

    if broken {
        std::thread::spawn(|| {
            warn_box(
                "one thing could not read its settings file, so it no longer knows which apps are music.\n\n\
                 The VOD mix is PAUSED so that no music can slip through. Click the tray icon, \
                 tick your music apps again, then choose \"Resume VOD mix\".\n\n\
                 The damaged file was kept as config.broken.json.",
            )
        });
    } else if args.iter().any(|a| a == "--installed") {
        std::thread::spawn(|| info_box(WELCOME));
    }

    let started = Instant::now();
    let mut cable_prompt_done = false;
    unsafe {
        // Wake the loop twice a second even when nothing is clicked.
        SetTimer(None, 0, 500, None);
    }
    let mut msg = MSG::default();
    loop {
        let got = unsafe { GetMessageW(&mut msg, None, 0, 0) };
        if got.0 <= 0 {
            break;
        }
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        let mut quit = quit_event.as_ref().is_some_and(|e| e.is_signaled());
        while let Ok(event) = MenuEvent::receiver().try_recv() {
            let id = event.id.0.as_str();
            if let Some(name) = id.strip_prefix("app:") {
                let mut config = lock(&shared.config);
                config.toggle_music(name);
                if let Err(e) = config.save(&shared.config_path) {
                    logln!("could not save settings: {e}");
                }
                logln!("music apps: {:?}", config.music);
                drop(config);
                manager.thread().unpark();
            } else {
                match id {
                    "resume" => {
                        logln!("resumed by the user");
                        shared.paused.store(false, Ordering::Relaxed);
                        manager.thread().unpark();
                    }
                    "install" => start_cable_install(&installing),
                    "help" => {
                        std::thread::spawn(|| info_box(HELP));
                    }
                    "autostart" => install::set_autostart(!install::autostart_enabled()),
                    "log" => cable::open(&data_dir().join("one-thing.log").to_string_lossy()),
                    "quit" => quit = true,
                    _ => {}
                }
            }
        }
        if quit {
            break;
        }

        let now = make_view(&shared, &installing);

        // Offer to install the cable once, after the output thread has had
        // time to look for it. Asked on another thread so the tray stays live.
        if !cable_prompt_done && started.elapsed() > Duration::from_secs(8) {
            cable_prompt_done = true;
            let first_time = {
                let mut config = lock(&shared.config);
                let first_time = !config.asked_cable;
                if first_time {
                    config.asked_cable = true;
                    let _ = config.save(&shared.config_path);
                }
                first_time
            };
            if first_time && now.status.output == Output::Missing {
                let installing = installing.clone();
                std::thread::spawn(move || {
                    if ask_box(CABLE_PROMPT) {
                        start_cable_install(&installing);
                    }
                });
            }
        }

        if now != view {
            if now.status.cable_is_default && !view.status.cable_is_default {
                logln!("Windows' default output is the cable");
                std::thread::spawn(|| warn_box(CABLE_IS_DEFAULT));
            }
            tray.set_menu(Some(Box::new(build_menu(&now))));
            let _ = tray.set_tooltip(Some(tooltip(&now)));
            if now.status.healthy() != view.status.healthy() {
                let _ = tray.set_icon(Some(icon(now.status.healthy())));
            }
            view = now;
        }
    }

    logln!("quitting");
    shared.quit.store(true, Ordering::Relaxed);
    drop(tray);
    std::process::exit(0);
}
