//! The tray icon, its menu, and the main loop.

use crate::config::{data_dir, display_name, Config};
use crate::logln;
use crate::util::lock;
use crate::win::audio::{self, Output, Shared, Status};
use crate::win::cable::InstallError;
use crate::win::install::{self, QuitEvent};
use crate::win::{ask_box, cable, info_box, warn_box, APP_NAME};
use std::collections::{BTreeMap, BTreeSet};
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

/// What the Streamlabs source is called in every text.
const SOURCE_NAME: &str = "VOD audio (no music)";

fn help_text() -> String {
    format!(
        "Streamlabs Desktop setup (one time, about 5 minutes):\n\n\
1. Settings > Output: turn on \"Twitch VOD\". (In Simple mode, turn on \"Advanced encoder settings\" first. \
It is not available when multistreaming.)\n\n\
2. Add a source: Audio Input Capture, device \"CABLE Output (VB-Audio Virtual Cable)\". \
Name it \"{SOURCE_NAME}\". Add the same source to every scene you stream with (Add Source > add existing).\n\n\
3. Click the gear above the audio mixer:\n\
   - Desktop Audio: Stream ON, VOD OFF. This is the one that keeps music out.\n\
   - {SOURCE_NAME}: Stream OFF, VOD ON.\n\
   - Mic: both ON.\n\n\
4. In the one thing menu, tick every app that plays music.\n\n\
5. Check it: play only a song. The \"{SOURCE_NAME}\" meter must stay still while Desktop Audio moves. \
Then play a game or a video: both meters must move.\n\n\
6. Do a two-minute test stream with a song playing, then watch the VOD. \
Do this again after Streamlabs updates.\n\n\
Keep your headphones or speakers as the Windows output device, never CABLE Input."
    )
}

const WELCOME: &str = "one thing is installed and running.\n\n\
It lives next to the clock: a round icon, green with a 1 when all is well, red with a ! when it needs you. \
Windows may hide it behind the ^ arrow; drag it out onto the taskbar so you can always see it.\n\n\
It starts with Windows, and it is in the Start menu if you ever quit it. \
You can delete the file you downloaded.";

const CABLE_PROMPT: &str = "one thing needs VB-Cable, a free audio driver from VB-Audio. \
It takes about a minute to install.\n\n\
Install it now?\n\n\
Windows will ask for permission, possibly twice. The publisher shown is VB-Audio or Vincent Burel.";

const CABLE_LATER: &str = "VB-Cable was not installed, and one thing cannot work without it.\n\n\
You can install it any time: click the one thing icon and choose \"Install VB-Cable…\".";

const CABLE_MANUAL: &str = "one thing could not install VB-Cable by itself.\n\n\
The VB-Audio page will open now. On that page:\n\
1. Download VB-CABLE Driver (a ZIP file).\n\
2. Open the ZIP and choose \"Extract all\".\n\
3. Right-click VBCABLE_Setup_x64 and choose \"Run as administrator\".\n\
4. Click \"Install Driver\", then restart Windows.\n\n\
one thing picks it up by itself after that.";

const OUTPUT_IS_CABLE: &str = "Windows is playing all sound into VB-Cable instead of your headphones or speakers.\n\n\
That sends every app, music included, straight into the VOD, and you hear nothing.\n\n\
Open Windows sound settings now, so you can choose your headphones or speakers as the output?";

const MIC_IS_CABLE: &str = "Windows is using VB-Cable (\"CABLE Output\") as your microphone.\n\n\
Discord, and anything else set to the default microphone, would send desktop sound in place of your voice.\n\n\
Open Windows sound settings now, so you can choose your real microphone as the input?";

const QUIT_ASK: &str = "Quit one thing?\n\n\
While it is not running, your VOD has no game or desktop sound.\n\n\
To start it again: Start menu > one thing.";

/// Everything the menu shows. The menu is rebuilt only when this changes.
#[derive(Clone, PartialEq)]
struct View {
    status: Status,
    music: BTreeSet<String>,
    /// Proper names remembered from earlier, for apps not running now.
    remembered: BTreeMap<String, String>,
    autostart: bool,
    installing: bool,
}

impl View {
    /// What to call an app: its own proper name if known, else a tidied
    /// file name.
    fn label(&self, exe: &str) -> String {
        self.status
            .labels
            .get(exe)
            .or_else(|| self.remembered.get(exe))
            .cloned()
            .unwrap_or_else(|| display_name(exe))
    }

    fn labels(&self, set: &BTreeSet<String>) -> String {
        set.iter().map(|n| self.label(n)).collect::<Vec<_>>().join(", ")
    }

    /// Green icon: everything works AND at least one music app is ticked.
    /// With nothing ticked, music would be going to the VOD.
    fn healthy(&self) -> bool {
        self.status.healthy() && !self.music.is_empty()
    }
}

fn icon(ok: bool) -> Icon {
    let size = crate::icon::SIZE as u32;
    Icon::from_rgba(crate::icon::rgba(ok), size, size).expect("valid icon")
}

/// One line saying whether the VOD can be trusted right now. Problems come
/// first, most serious first.
fn status_line(view: &View) -> String {
    let status = &view.status;
    if status.paused {
        return "⚠  Paused: tick your music apps again, then Resume".to_string();
    }
    match status.output {
        Output::Missing => return "⚠  VB-Cable is not installed: the VOD gets no desktop sound".to_string(),
        Output::Error => return "⚠  VB-Cable is not responding: restart Windows".to_string(),
        Output::Starting => return "Starting…".to_string(),
        Output::Ok => {}
    }
    if status.cable_is_default {
        return "⚠  Windows is playing into VB-Cable: switch output to your headphones".to_string();
    }
    if status.cable_is_default_mic {
        return "⚠  Windows is using VB-Cable as your microphone: choose your real mic".to_string();
    }
    if !status.on_cable.is_empty() {
        return format!("⚠  {} is playing into VB-Cable, so it IS in the VOD", view.labels(&status.on_cable));
    }
    if view.music.is_empty() {
        return "⚠  No music apps ticked yet: everything is going to the VOD".to_string();
    }
    if !status.failed.is_empty() {
        return format!("⚠  {} is not reaching the VOD", view.labels(&status.failed));
    }
    let playing: BTreeSet<String> = view.music.intersection(&status.apps).cloned().collect();
    let music = if view.music.len() > 3 {
        format!("{} music apps", view.music.len())
    } else {
        view.labels(&view.music)
    };
    if playing.is_empty() {
        format!("✓  Ready: {music} will be kept out of the VOD")
    } else {
        format!("✓  Keeping {music} out of the VOD")
    }
}

fn build_menu(view: &View) -> Menu {
    let status = &view.status;
    let menu = Menu::new();
    let label = |text: &str| MenuItem::new(text, false, None);
    let _ = menu.append(&label(&status_line(view)));
    if status.paused {
        let _ = menu.append(&MenuItem::with_id("resume", "Resume", true, None));
    }
    let _ = menu.append(&PredefinedMenuItem::separator());
    let _ = menu.append(&label("Music apps (kept out of the VOD)"));

    let mut all: BTreeSet<String> = status.apps.clone();
    all.extend(view.music.iter().cloned());
    if all.is_empty() {
        let _ = menu.append(&label("Play a song in your music app and it will appear here"));
    }
    // Listed by the name shown, not the file name.
    let mut rows: Vec<(String, &String)> = all.iter().map(|exe| (view.label(exe), exe)).collect();
    rows.sort_by_key(|(shown, _)| shown.to_lowercase());
    for (shown, exe) in rows {
        let note = if status.on_cable.contains(exe) {
            Some("playing into VB-Cable, so it IS in the VOD")
        } else if !status.apps.contains(exe) {
            Some("not playing")
        } else if status.skipped.contains(exe) {
            Some("silent in the VOD: a music app was opened from it")
        } else if status.under_music.contains(exe) {
            Some("kept out too: a music app opened it")
        } else if status.failed.contains(exe) {
            Some("not reaching the VOD")
        } else {
            None
        };
        let text = match note {
            Some(note) => format!("{shown}   ·   {note}"),
            None => shown,
        };
        let _ = menu.append(&CheckMenuItem::with_id(
            format!("app:{exe}"),
            text,
            true,
            view.music.contains(exe),
            None,
        ));
    }

    let _ = menu.append(&PredefinedMenuItem::separator());
    if matches!(status.output, Output::Missing | Output::Error) {
        let text = match (view.installing, status.output) {
            (true, _) => "Installing VB-Cable…",
            (false, Output::Error) => "Reinstall VB-Cable…",
            (false, _) => "Install VB-Cable…",
        };
        let _ = menu.append(&MenuItem::with_id("install", text, !view.installing, None));
    }
    let _ = menu.append(&MenuItem::with_id("help", "How to set up Streamlabs…", true, None));
    let _ = menu.append(&MenuItem::with_id("song", "Song command for MixItUp…", true, None));
    let _ = menu.append(&CheckMenuItem::with_id(
        "autostart",
        "Start with Windows",
        true,
        view.autostart,
        None,
    ));
    let _ = menu.append(&MenuItem::with_id("log", "Open log", true, None));
    let _ = menu.append(&MenuItem::with_id("uninstall", "Uninstall…", true, None));
    let _ = menu.append(&PredefinedMenuItem::separator());
    let _ = menu.append(&label(&format!("{APP_NAME} {}", env!("CARGO_PKG_VERSION"))));
    let _ = menu.append(&MenuItem::with_id("quit", "Quit", true, None));
    menu
}

fn tooltip(view: &View) -> String {
    let music =
        if view.music.is_empty() { "none ticked".to_string() } else { view.labels(&view.music) };
    let state = if view.healthy() { "working" } else { "needs attention" };
    // Windows cuts tray tooltips off at 127 characters.
    format!("{APP_NAME}: {state}\nMusic apps: {music}").chars().take(120).collect()
}

/// Wait for the output thread to settle on a state other than "starting".
fn wait_for_output(shared: &Shared, limit: Duration, want_ok: bool) -> Output {
    let started = Instant::now();
    loop {
        let output = lock(&shared.status).output;
        let settled = if want_ok { output == Output::Ok } else { output != Output::Starting };
        if settled || started.elapsed() >= limit {
            return output;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

/// Install VB-Cable and tell her how it went. Runs on its own thread.
fn install_cable(shared: &Shared, installing: &AtomicBool) {
    if installing.swap(true, Ordering::SeqCst) {
        return;
    }
    match cable::install() {
        Ok(()) => {
            {
                let mut config = lock(&shared.config);
                config.installed_cable = true;
                let _ = config.save(&shared.config_path);
            }
            // The output thread retries every two seconds.
            if wait_for_output(shared, Duration::from_secs(30), true) == Output::Ok {
                info_box("VB-Cable is working.\n\nNext: set up Streamlabs. The steps are on the next screen, \
                          and always in the one thing menu under \"How to set up Streamlabs…\".");
                info_box(&help_text());
            } else {
                info_box("VB-Cable was installed, but Windows needs a restart before it works.\n\n\
                          Restart Windows. one thing starts by itself afterwards, and its icon shows whether \
                          VB-Cable is working.");
            }
        }
        Err(InstallError::Cancelled) => {
            logln!("VB-Cable install cancelled at the permission prompt");
            info_box(CABLE_LATER);
        }
        Err(InstallError::Failed(e)) => {
            logln!("VB-Cable install failed: {e}");
            warn_box(CABLE_MANUAL);
            cable::open(crate::packurl::CABLE_PAGE);
        }
    }
    installing.store(false, Ordering::SeqCst);
}

/// The messages shown at start, one after another so they never pile up.
fn first_run(shared: Arc<Shared>, installing: Arc<AtomicBool>, installed: bool, updated: bool, broken: bool) {
    if broken {
        warn_box(
            "one thing could not read its saved settings, so it no longer knows which apps are music.\n\n\
             It has PAUSED so that no music can slip into the VOD. Click the one thing icon, \
             tick your music apps again, then choose \"Resume\".",
        );
        return;
    }
    if updated {
        info_box(&format!(
            "one thing was updated to version {}. Your music apps were kept.",
            env!("CARGO_PKG_VERSION")
        ));
    }
    if installed {
        info_box(WELCOME);
    }
    // Ask about VB-Cable whenever it is missing: nothing works without it.
    match wait_for_output(&shared, Duration::from_secs(8), false) {
        Output::Missing => {
            if ask_box(CABLE_PROMPT) {
                install_cable(&shared, &installing);
            } else {
                info_box(CABLE_LATER);
            }
        }
        Output::Ok if installed => info_box(&help_text()),
        _ => {}
    }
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

fn song_command_text() -> String {
    format!(
        "To show the current song from MixItUp, add an \"External Program\" action:\n\n\
         Program:\n{}\n\n\
         Arguments:\n--song\n\n\
         It answers with \"Now playing: SONG by ARTIST\", using your ticked music apps.\n\n\
         Tip: press Ctrl+C on this window to copy the text.",
        install::installed_exe().display()
    )
}

pub fn run(args: &[String]) {
    let dir = data_dir();
    crate::win::log::init(&dir.join("one-thing.log"));
    logln!("starting {} {}", APP_NAME, env!("CARGO_PKG_VERSION"));
    let has = |flag: &str| args.iter().any(|a| a == flag);

    if !has("--portable") && install::ensure_installed() {
        return;
    }

    // Only one copy at a time. The handle is kept for the life of the process.
    let mutex_name = HSTRING::from("Local\\one-thing-instance");
    let already_running = unsafe {
        let _mutex = CreateMutexW(None, false, &mutex_name);
        GetLastError() == ERROR_ALREADY_EXISTS
    };
    if already_running {
        info_box("one thing is already running. Look for its round icon next to the clock (it may be behind the ^ arrow).");
        return;
    }
    let quit_event = QuitEvent::create();
    if !has("--portable") {
        // Keep the installed-apps entry and Start menu shortcut in place.
        std::thread::spawn(|| {
            install::register();
            cable::clean_temp();
        });
    }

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
        let (music, remembered) = {
            let config = lock(&shared.config);
            (config.music.clone(), config.labels.clone())
        };
        View {
            status,
            music,
            remembered,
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
        .with_icon(icon(view.healthy()))
        .build();
    let tray = match tray {
        Ok(tray) => tray,
        Err(e) => {
            logln!("could not create the tray icon: {e}");
            warn_box(&format!("one thing could not create its tray icon: {e}"));
            return;
        }
    };

    {
        let (shared, installing) = (shared.clone(), installing.clone());
        let (installed, updated) = (has("--installed"), has("--updated"));
        std::thread::spawn(move || first_run(shared, installing, installed, updated, broken));
    }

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

        // An update or uninstall asks us to go without a question.
        let mut quit = quit_event.as_ref().is_some_and(|e| e.is_signaled());
        while let Ok(event) = MenuEvent::receiver().try_recv() {
            let id = event.id.0.as_str();
            if let Some(name) = id.strip_prefix("app:") {
                let mut config = lock(&shared.config);
                config.toggle_music(name);
                // Remember what the app calls itself for when it is closed.
                if let Some(label) = view.status.labels.get(name) {
                    config.labels.insert(name.to_string(), label.clone());
                }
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
                    "install" => {
                        let (shared, installing) = (shared.clone(), installing.clone());
                        std::thread::spawn(move || install_cable(&shared, &installing));
                    }
                    "help" => {
                        std::thread::spawn(|| info_box(&help_text()));
                    }
                    "song" => {
                        std::thread::spawn(|| info_box(&song_command_text()));
                    }
                    "autostart" => install::set_autostart(!install::autostart_enabled()),
                    "log" => cable::open(&data_dir().join("one-thing.log").to_string_lossy()),
                    "uninstall" => {
                        // A separate copy asks and does the work; it tells
                        // this one to quit if she goes ahead.
                        if let Ok(exe) = std::env::current_exe() {
                            let _ = std::process::Command::new(exe).arg("--uninstall").spawn();
                        }
                    }
                    "quit" => quit = ask_box(QUIT_ASK),
                    _ => {}
                }
            }
        }
        if quit {
            break;
        }

        let now = make_view(&shared, &installing);
        if now != view {
            // Device mix-ups Windows causes when VB-Cable is installed.
            for (is_now, was, text, what) in [
                (now.status.cable_is_default, view.status.cable_is_default, OUTPUT_IS_CABLE, "output"),
                (now.status.cable_is_default_mic, view.status.cable_is_default_mic, MIC_IS_CABLE, "microphone"),
            ] {
                if is_now && !was {
                    logln!("Windows' default {what} is the cable");
                    std::thread::spawn(move || {
                        if ask_box(text) {
                            cable::open("ms-settings:sound");
                        }
                    });
                }
            }
            tray.set_menu(Some(Box::new(build_menu(&now))));
            let _ = tray.set_tooltip(Some(tooltip(&now)));
            if now.healthy() != view.healthy() {
                let _ = tray.set_icon(Some(icon(now.healthy())));
            }
            view = now;
        }
    }

    logln!("quitting");
    shared.quit.store(true, Ordering::Relaxed);
    drop(tray);
    std::process::exit(0);
}
