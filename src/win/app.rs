//! The tray icon, its menu, and the main loop.

use crate::config::{data_dir, display_name, Config};
use crate::logln;
use crate::win::audio::{self, Shared, Status};
use crate::win::install::{self, QuitEvent};
use crate::win::{ask_box, cable, info_box, warn_box, APP_NAME};
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIconBuilder};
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
Always check a test VOD before trusting it, and again after Streamlabs updates.";

const WELCOME: &str = "one thing is installed and running.\n\n\
Look for its round icon in the system tray, next to the clock (it may be behind the ^ arrow). \
Click it to tick your music apps and to see the Streamlabs setup steps.\n\n\
It will start with Windows. You can delete the file you downloaded.";

const CABLE_PROMPT: &str = "one thing needs VB-Cable, a free virtual audio device from VB-Audio.\n\n\
Download and install it now? Windows will ask for administrator approval and to trust the driver.";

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

fn status_line(view: &View) -> String {
    if !view.status.cable_ok {
        return "VB-Cable not found: the VOD mix is OFF".to_string();
    }
    match view.status.captured.len() {
        0 => "On. Nothing to send to the VOD mix right now".to_string(),
        1 => "On. Sending 1 app to the VOD mix".to_string(),
        n => format!("On. Sending {n} apps to the VOD mix"),
    }
}

fn build_menu(view: &View) -> Menu {
    let menu = Menu::new();
    let label = |text: &str| MenuItem::new(text, false, None);
    let _ = menu.append(&label(&format!("{APP_NAME} {}", env!("CARGO_PKG_VERSION"))));
    let _ = menu.append(&label(&status_line(view)));
    let _ = menu.append(&PredefinedMenuItem::separator());
    let _ = menu.append(&label("Tick your music apps (kept out of the VOD):"));

    let mut names: BTreeSet<String> = view.status.apps.clone();
    names.extend(view.music.iter().cloned());
    if names.is_empty() {
        let _ = menu.append(&label("   (no apps are playing audio yet)"));
    }
    for name in &names {
        let mut text = display_name(name);
        let is_music = view.music.contains(name);
        if !view.status.apps.contains(name) {
            text.push_str("  (not playing)");
        } else if view.status.skipped.contains(name) {
            text.push_str("  (left out: it launched a music app)");
        } else if view.status.failed.contains(name) {
            text.push_str("  (could not capture)");
        }
        let _ = menu.append(&CheckMenuItem::with_id(format!("app:{name}"), text, true, is_music, None));
    }

    let _ = menu.append(&PredefinedMenuItem::separator());
    if !view.status.cable_ok {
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
    let music: Vec<String> = view.music.iter().map(|m| display_name(m)).collect();
    let music = if music.is_empty() { "none ticked".to_string() } else { music.join(", ") };
    let state = if view.status.cable_ok { "on" } else { "OFF (no VB-Cable)" };
    format!("{APP_NAME}: {state}. Music: {music}")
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
                 If the tray icon does not turn green within a minute, restart Windows.",
            ),
            Err(e) => {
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

pub fn run(args: &[String]) {
    let dir = data_dir();
    crate::win::log::init(&dir.join("one-thing.log"));
    logln!("starting {} {}", APP_NAME, env!("CARGO_PKG_VERSION"));

    if !args.iter().any(|a| a == "--portable") && install::ensure_installed() {
        return;
    }

    // Only one copy at a time.
    let already_running = unsafe {
        let _mutex = CreateMutexW(None, false, &HSTRING::from("Local\\one-thing-instance"));
        GetLastError() == ERROR_ALREADY_EXISTS
    };
    if already_running {
        info_box("one thing is already running. Look for its icon in the system tray, next to the clock.");
        return;
    }
    let quit_event = QuitEvent::create();

    let config_path = dir.join("config.json");
    let shared = Arc::new(Shared {
        config: Mutex::new(Config::load(&config_path)),
        config_path,
        status: Mutex::new(Status::default()),
        mixer: crate::mixer::Mixer::new(),
        quit: AtomicBool::new(false),
    });

    let render_shared = shared.clone();
    std::thread::spawn(move || audio::render_loop(render_shared));
    let manager_shared = shared.clone();
    let manager = std::thread::spawn(move || audio::manager_loop(manager_shared));

    let song_shared = shared.clone();
    std::thread::spawn(move || crate::win::song::song_loop(song_shared));

    let installing = Arc::new(AtomicBool::new(false));
    let make_view = |shared: &Shared, installing: &AtomicBool| View {
        status: shared.status.lock().unwrap().clone(),
        music: shared.config.lock().unwrap().music.clone(),
        autostart: install::autostart_enabled(),
        installing: installing.load(Ordering::SeqCst),
    };

    let mut view = make_view(&shared, &installing);
    let tray = TrayIconBuilder::new()
        .with_menu(Box::new(build_menu(&view)))
        .with_menu_on_left_click(true)
        .with_tooltip(tooltip(&view))
        .with_icon(icon(view.status.cable_ok))
        .build();
    let tray = match tray {
        Ok(tray) => tray,
        Err(e) => {
            logln!("could not create the tray icon: {e}");
            warn_box(&format!("one thing could not create its tray icon: {e}"));
            return;
        }
    };

    if args.iter().any(|a| a == "--installed") {
        std::thread::spawn(|| info_box(WELCOME));
    }

    let started = Instant::now();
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
                let mut config = shared.config.lock().unwrap();
                config.toggle_music(name);
                if let Err(e) = config.save(&shared.config_path) {
                    logln!("could not save settings: {e}");
                }
                logln!("music apps: {:?}", config.music);
                drop(config);
                manager.thread().unpark();
            } else {
                match id {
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

        // Offer to install the cable once, a few seconds after first launch.
        if started.elapsed() > Duration::from_secs(4) {
            let ask = {
                let mut config = shared.config.lock().unwrap();
                let ask = !config.asked_cable && !shared.status.lock().unwrap().cable_ok;
                if !config.asked_cable {
                    config.asked_cable = true;
                    let _ = config.save(&shared.config_path);
                }
                ask
            };
            if ask && ask_box(CABLE_PROMPT) {
                start_cable_install(&installing);
            }
        }

        let now = make_view(&shared, &installing);
        if now != view {
            tray.set_menu(Some(Box::new(build_menu(&now))));
            let _ = tray.set_tooltip(Some(tooltip(&now)));
            if now.status.cable_ok != view.status.cable_ok {
                let _ = tray.set_icon(Some(icon(now.status.cable_ok)));
            }
            view = now;
        }
    }

    logln!("quitting");
    shared.quit.store(true, Ordering::Relaxed);
    drop(tray);
    std::process::exit(0);
}
