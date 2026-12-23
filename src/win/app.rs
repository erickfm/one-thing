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
use tray_icon::{Icon, TrayIcon, TrayIconBuilder, TrayIconEvent};
use windows::core::{w, HSTRING};
use windows::Win32::Foundation::{CloseHandle, GetLastError, HWND, ERROR_ALREADY_EXISTS};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetMessageW, PeekMessageW, RegisterWindowMessageW, SendMessageW, SetTimer,
    TranslateMessage, MSG, PM_NOREMOVE, WM_COMMAND,
};

fn help_text() -> String {
    let _ = wasapi::initialize_mta();
    let (main, music) = audio::source_device_names();
    let has_music_device = matches!(audio::find_music_device(), Ok(Some(_)));
    let music_source = if has_music_device {
        format!("sound - music: Audio Output Capture, device \"{music}\"")
    } else {
        "sound - music: Application Audio Capture, pick your music app".to_string()
    };
    format!(
        "Streamlabs setup (one time)\n\n\
1. Settings > Audio: set Desktop Audio Device to Disabled.\n\
2. Add two sources:\n\
      sound - main: Audio Output Capture, device \"{main}\"\n\
      {music_source}\n\
3. Gear above the mixer:\n\
      sound - main: tracks 1 and 2\n\
      sound - music: track 1 only\n\
      Mic: tracks 1 and 2\n\
4. Tick your music apps in the one thing menu.\n\n\
Track 1 is the stream, track 2 is the Twitch VOD."
    )
}

const READY: &str = "one thing is ready.\n\n\
Click the round icon next to the clock (it may be behind the ^ arrow) to pick your music apps and see the Streamlabs steps.";

const CABLE_PROMPT: &str = "one thing needs two free audio drivers from VB-Audio (VB-Cable and Hi-Fi Cable). \
Install what is missing now?";

const CABLE_RESTART: &str = "Restart Windows to finish installing the audio drivers.";

const CABLE_MANUAL: &str = "The audio drivers could not be installed automatically.\n\n\
VB-Audio's page will open: install VB-CABLE and Hi-Fi Cable from it (run each setup as administrator), \
then restart Windows.";

/// Everything the menu shows. The menu is rebuilt only when this changes.
#[derive(Clone, PartialEq)]
struct View {
    status: Status,
    music: BTreeSet<String>,
    /// Proper names remembered from earlier, for apps not running now.
    remembered: BTreeMap<String, String>,
    autostart: bool,
    installing: bool,
    /// A newer version that can be installed.
    update: Option<String>,
    updating: bool,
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

/// One line saying whether the two mixes can be trusted right now. Problems
/// come first, most serious first.
fn status_line(view: &View) -> String {
    let status = &view.status;
    if status.paused {
        return "⚠  Paused: tick your music apps again, then Resume".to_string();
    }
    match status.output {
        Output::Missing => return "⚠  VB-Cable is not installed: nothing reaches Streamlabs".to_string(),
        Output::Error => return "⚠  VB-Cable is not responding: restart Windows".to_string(),
        Output::Starting => return "Starting…".to_string(),
        Output::Ok => {}
    }
    match status.music_output {
        Output::Missing => return "⚠  The second audio driver (Hi-Fi Cable) is not installed".to_string(),
        Output::Error => return "⚠  The sound - music device is not responding: restart Windows".to_string(),
        Output::Starting => return "Starting…".to_string(),
        Output::Ok => {}
    }
    if status.cable_is_default {
        return "⚠  Windows output is set to a \"sound -\" device: switch it to your headphones".to_string();
    }
    if status.cable_is_default_mic {
        return "⚠  Windows microphone is set to a \"sound -\" device: switch it to your real mic".to_string();
    }
    if !status.on_cable.is_empty() {
        return format!("⚠  {} is set to play into a \"sound -\" device: set it to your headphones", view.labels(&status.on_cable));
    }
    if view.music.is_empty() {
        return "⚠  No music apps ticked yet: everything is in sound - main".to_string();
    }
    if !status.failed.is_empty() {
        return format!("⚠  {} is not reaching Streamlabs", view.labels(&status.failed));
    }
    let music = if view.music.len() > 3 {
        format!("{} music apps", view.music.len())
    } else {
        view.labels(&view.music)
    };
    format!("✓  {music} → sound - music, everything else → sound - main")
}

fn build_menu(view: &View) -> Menu {
    let status = &view.status;
    let menu = Menu::new();
    let label = |text: &str| MenuItem::new(text, false, None);
    let _ = menu.append(&label(&status_line(view)));
    if status.paused {
        let _ = menu.append(&MenuItem::with_id("resume", "Resume", true, None));
    }
    if status.output == Output::Ok && (status.cable_is_default || status.cable_is_default_mic) {
        let _ = menu.append(&MenuItem::with_id("sound", "Open sound settings…", true, None));
    }
    let _ = menu.append(&PredefinedMenuItem::separator());
    let _ = menu.append(&label("Music apps (tick them to send them to sound - music)"));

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
            Some("set to play into a \"sound -\" device")
        } else if !status.apps.contains(exe) {
            Some("not playing")
        } else if status.skipped.contains(exe) {
            Some("silent on stream: a music app was opened from it")
        } else if status.under_music.contains(exe) {
            Some("counts as music: a music app opened it")
        } else if status.failed.contains(exe) {
            Some("not reaching Streamlabs")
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
    let broken = |o: Output| matches!(o, Output::Missing | Output::Error);
    if broken(status.output) || broken(status.music_output) {
        let missing = status.output == Output::Missing || status.music_output == Output::Missing;
        let text = match (view.installing, missing) {
            (true, _) => "Installing audio drivers…",
            (false, true) => "Install audio drivers…",
            (false, false) => "Reinstall audio drivers…",
        };
        let _ = menu.append(&MenuItem::with_id("install", text, !view.installing, None));
    }
    if status.names_pending {
        let _ = menu.append(&MenuItem::with_id("names", "Rename the devices to sound - main / sound - music…", true, None));
    }
    let _ = menu.append(&MenuItem::with_id("help", "Streamlabs setup…", true, None));
    let _ = menu.append(&MenuItem::with_id("song", "MixItUp song command…", true, None));
    let _ = menu.append(&CheckMenuItem::with_id(
        "autostart",
        "Start with Windows",
        true,
        view.autostart,
        None,
    ));
    let update_item = match (&view.update, view.updating) {
        (_, true) => MenuItem::with_id("update", "Updating…", false, None),
        (Some(version), false) => MenuItem::with_id("update", format!("Update to {version}"), true, None),
        (None, false) => MenuItem::with_id("update", "Check for updates", true, None),
    };
    let _ = menu.append(&update_item);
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

fn build_tray(view: &View) -> Option<TrayIcon> {
    TrayIconBuilder::new()
        .with_menu(Box::new(build_menu(view)))
        .with_menu_on_left_click(true)
        .with_tooltip(tooltip(view))
        .with_icon(icon(view.healthy()))
        .build()
        .map_err(|e| logln!("could not create the tray icon: {e}"))
        .ok()
}

/// The icon next to the clock. While Windows is still starting, the taskbar
/// can refuse or lose an icon. The library does not report that, and the app
/// would then run unseen, so this looks for the icon and adds it again.
struct TraySlot {
    icon: Option<TrayIcon>,
    /// Windows refused a change, so what it shows may be out of date.
    stale: bool,
    missing: bool,
    checked: Instant,
}

impl TraySlot {
    const CHECK_EVERY: Duration = Duration::from_secs(2);

    fn new(view: &View) -> TraySlot {
        TraySlot { icon: build_tray(view), stale: false, missing: false, checked: Instant::now() }
    }

    fn show(&mut self, before: &View, now: &View) {
        let Some(tray) = &self.icon else { return };
        tray.set_menu(Some(Box::new(build_menu(now))));
        if tray.set_tooltip(Some(tooltip(now))).is_err() {
            self.stale = true;
        }
        if now.healthy() != before.healthy() && tray.set_icon(Some(icon(now.healthy()))).is_err() {
            self.stale = true;
        }
    }

    fn on_taskbar(&self, view: &View) -> bool {
        // Asking where the icon is changes nothing. If Windows cannot say,
        // confirm with a change, which only works on an icon that exists.
        self.icon
            .as_ref()
            .is_some_and(|tray| tray.rect().is_some() || tray.set_tooltip(Some(tooltip(view))).is_ok())
    }

    fn keep_alive(&mut self, view: &View) {
        if self.checked.elapsed() < Self::CHECK_EVERY {
            return;
        }
        self.checked = Instant::now();
        if self.on_taskbar(view) && !self.stale {
            if self.missing {
                logln!("the tray icon is back");
                self.missing = false;
            }
            return;
        }
        if !self.missing {
            logln!("the tray icon is missing or out of date; adding it again");
            self.missing = true;
        }
        let Some(tray) = &self.icon else {
            self.icon = build_tray(view);
            return;
        };
        // Have the library add the same icon again, as when the taskbar
        // restarts. A new icon would lose its pinned place by the clock.
        unsafe {
            let created = RegisterWindowMessageW(w!("TaskbarCreated"));
            SendMessageW(HWND(tray.window_handle() as _), created, None, None);
        }
        // It adds what it last managed to show, so bring that up to date.
        self.stale = tray.set_tooltip(Some(tooltip(view))).is_err()
            || tray.set_icon(Some(icon(view.healthy()))).is_err();
    }
}

/// Wait until both outputs have left "starting" (or, with `want_ok`, are
/// working), up to `limit`. Returns (main, music).
fn wait_for_outputs(shared: &Shared, limit: Duration, want_ok: bool) -> (Output, Output) {
    let started = Instant::now();
    loop {
        let (main, music) = {
            let status = lock(&shared.status);
            (status.output, status.music_output)
        };
        let settled = |o: Output| if want_ok { o == Output::Ok } else { o != Output::Starting };
        if (settled(main) && settled(music)) || started.elapsed() >= limit {
            return (main, music);
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

/// Install whichever cables are not working. Says nothing when it simply
/// works, unless `announce`. Runs on its own thread.
fn install_cable(shared: &Shared, installing: &AtomicBool, announce: bool) {
    if installing.swap(true, Ordering::SeqCst) {
        return;
    }
    let (main, music) = wait_for_outputs(shared, Duration::from_secs(1), false);
    let (need_main, need_music) = match (main != Output::Ok, music != Output::Ok) {
        (false, false) => (true, true),
        needs => needs,
    };
    // Windows tends to make a new audio device the default. Remember what
    // she had, and put it back afterwards.
    let defaults = crate::win::defaults::current();
    let result = cable::install(need_main, need_music);
    crate::win::defaults::restore(&defaults);
    match result {
        Ok(()) => {
            {
                let mut config = lock(&shared.config);
                config.installed_cable |= need_main;
                config.installed_music_cable |= need_music;
                let _ = config.save(&shared.config_path);
            }
            // The output threads retry every two seconds.
            let (main, music) = wait_for_outputs(shared, Duration::from_secs(40), true);
            // The devices can appear a little after the installer exits.
            crate::win::defaults::restore(&defaults);
            if main != Output::Ok || music != Output::Ok {
                info_box(CABLE_RESTART);
            } else if announce {
                info_box(READY);
            }
        }
        // She said no at Windows' permission prompt; the menu still offers it.
        Err(InstallError::Cancelled) => logln!("driver install cancelled at the permission prompt"),
        Err(InstallError::Failed(e)) => {
            logln!("driver install failed: {e}");
            warn_box(CABLE_MANUAL);
            cable::open(crate::packurl::CABLE_PAGE);
        }
    }
    installing.store(false, Ordering::SeqCst);
}

/// The only messages shown at start: at most one question and one answer,
/// one after the other. An ordinary start or an update shows nothing.
fn first_run(shared: Arc<Shared>, installing: Arc<AtomicBool>, installed: bool, broken: bool) {
    if broken {
        warn_box("one thing lost its settings and has paused. Tick your music apps again, then choose Resume in its menu.");
        return;
    }
    // Right after sign-in the drivers' devices can be late. Only a fresh
    // install takes "not there" at its word quickly.
    let (main, music) = if installed {
        wait_for_outputs(&shared, Duration::from_secs(8), false)
    } else {
        wait_for_outputs(&shared, Duration::from_secs(60), true)
    };
    let (main_missing, music_missing) = (main == Output::Missing, music == Output::Missing);
    if main_missing || music_missing {
        // Ask once per install about each cable; after that the red icon and
        // the menu say it.
        let ask = {
            let mut config = lock(&shared.config);
            let ask = installed
                || (main_missing && !config.asked_cable)
                || (music_missing && !config.asked_music_cable);
            config.asked_cable |= main_missing;
            config.asked_music_cable |= music_missing;
            let _ = config.save(&shared.config_path);
            ask
        };
        if ask && ask_box(CABLE_PROMPT) {
            install_cable(&shared, &installing, installed);
        }
    } else if installed {
        info_box(READY);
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

/// The menu's update item: install the newer version if one is known,
/// otherwise look for one now and say what was found.
fn run_update(update: &std::sync::Mutex<Option<crate::update::Release>>, updating: &AtomicBool) {
    use crate::win::update;
    if updating.swap(true, Ordering::SeqCst) {
        return;
    }
    let known = lock(update).clone();
    let found = match known {
        Some(release) => Ok(Some(release)),
        None => update::available(),
    };
    match found {
        Ok(Some(release)) => {
            *lock(update) = Some(release.clone());
            // On success the new version takes over and this one quits.
            if let Err(e) = update::install(&release) {
                logln!("update failed: {e}");
                warn_box("The update could not be installed. Details are in the log (Open log).");
            } else {
                std::thread::sleep(Duration::from_secs(30));
            }
        }
        Ok(None) => info_box(&format!("one thing {} is the latest version.", update::CURRENT)),
        Err(e) => {
            logln!("update check failed: {e}");
            warn_box("Could not check for updates. Is the internet connection working?");
        }
    }
    updating.store(false, Ordering::SeqCst);
}

fn song_command_text() -> String {
    format!(
        "MixItUp > External Program action\n\nProgram:\n{}\n\nArguments:\n--song\n\n(Ctrl+C copies this.)",
        install::installed_exe().display()
    )
}

pub fn run(args: &[String]) {
    let dir = data_dir();
    crate::win::log::init(&dir.join("one-thing.log"));
    crate::win::log::log_crashes();
    logln!(
        "starting {} {} (options: {}; starts with Windows: {})",
        APP_NAME,
        env!("CARGO_PKG_VERSION"),
        args.join(" "),
        install::autostart_state()
    );
    let has = |flag: &str| args.iter().any(|a| a == flag);

    if !has("--portable") && install::ensure_installed() {
        return;
    }

    // Only one copy at a time. The handle is kept for the life of the process.
    let mutex_name = HSTRING::from("Local\\one-thing-instance");
    let already_running = unsafe {
        match CreateMutexW(None, false, &mutex_name) {
            Ok(mutex) if GetLastError() == ERROR_ALREADY_EXISTS => {
                // Let go of it before showing a message: held open, it would
                // make the next start think a copy is still running.
                let _ = CloseHandle(mutex);
                true
            }
            Ok(_) => false,
            // It exists but belongs to a copy run as administrator.
            Err(_) => true,
        }
    };
    if already_running {
        logln!("another copy is already running; this one is closing");
        info_box("one thing is already running: look next to the clock.");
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
    std::thread::spawn(move || audio::render_loop(render_shared, false));
    let music_shared = shared.clone();
    std::thread::spawn(move || audio::render_loop(music_shared, true));
    let manager_shared = shared.clone();
    let manager = std::thread::spawn(move || audio::manager_loop(manager_shared));
    let song_shared = shared.clone();
    std::thread::spawn(move || crate::win::song::song_loop(song_shared));

    let installing = Arc::new(AtomicBool::new(false));
    // Look for a newer release shortly after starting and a few times a day.
    // It only changes a menu item; nothing pops up.
    let update: Arc<std::sync::Mutex<Option<crate::update::Release>>> = Arc::default();
    let updating = Arc::new(AtomicBool::new(false));
    if !has("--portable") {
        let update = update.clone();
        std::thread::spawn(move || loop {
            std::thread::sleep(Duration::from_secs(20));
            match crate::win::update::available() {
                Ok(found) => *lock(&update) = found,
                Err(e) => logln!("update check failed: {e}"),
            }
            std::thread::sleep(Duration::from_secs(6 * 60 * 60));
        });
    }
    let view_update = update.clone();
    let view_updating = updating.clone();
    let make_view = move |shared: &Shared, installing: &AtomicBool| {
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
            update: lock(&view_update).as_ref().map(|r| r.version.clone()),
            updating: view_updating.load(Ordering::SeqCst),
        }
    };

    // Nothing listens for clicks on the icon itself; without a handler the
    // library would queue every mouse movement over it forever.
    TrayIconEvent::set_event_handler(Some(|_event: TrayIconEvent| {}));

    let mut view = make_view(&shared, &installing);
    let mut tray = TraySlot::new(&view);

    {
        let (shared, installing) = (shared.clone(), installing.clone());
        let installed = has("--installed");
        std::thread::spawn(move || first_run(shared, installing, installed, broken));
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
                        std::thread::spawn(move || install_cable(&shared, &installing, false));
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
                    "quit" => quit = true,
                    "sound" => cable::open("ms-settings:sound"),
                    "update" => {
                        let (update, updating) = (update.clone(), updating.clone());
                        std::thread::spawn(move || run_update(&update, &updating));
                    }
                    "names" => {
                        let manager = manager.thread().clone();
                        std::thread::spawn(move || {
                            if let Err(InstallError::Failed(e)) = cable::name_devices_elevated() {
                                logln!("could not rename the devices as administrator: {e}");
                            }
                            manager.unpark();
                        });
                    }
                    _ => {}
                }
            }
        }
        if quit {
            break;
        }

        let now = make_view(&shared, &installing);
        // A click in the menu arrives as a message after the menu closes.
        // Changing the menu before reading it would lose the click.
        let click_waiting = unsafe {
            PeekMessageW(&mut MSG::default(), None, WM_COMMAND, WM_COMMAND, PM_NOREMOVE).as_bool()
        };
        if click_waiting {
            continue;
        }
        if now != view {
            tray.show(&view, &now);
            view = now;
        }
        tray.keep_alive(&view);
    }

    logln!("quitting");
    shared.quit.store(true, Ordering::Relaxed);
    drop(tray);
    std::process::exit(0);
}
