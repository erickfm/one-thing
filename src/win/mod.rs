//! Everything that talks to Windows.

mod app;
mod audio;
mod cable;
mod defaults;
mod diag;
mod install;
pub mod log;
mod procs;
mod selftest;
mod song;
mod traycheck;
mod update;

use windows::core::HSTRING;
use windows::Win32::UI::WindowsAndMessaging::{
    MessageBoxW, IDYES, MB_ICONINFORMATION, MB_ICONQUESTION, MB_ICONWARNING, MB_OK,
    MB_SETFOREGROUND, MB_YESNO,
};

pub const APP_NAME: &str = "one thing";

pub fn run() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(i) = args.iter().position(|a| a == "--diagnose") {
        let out = args.get(i + 1).cloned().unwrap_or_else(|| "one-thing-diagnose.txt".into());
        song::attach_console();
        diag::run(&out);
        return;
    }
    // Used by the automated end-to-end test.
    let number = |i: usize, default: f32| args.get(i).and_then(|a| a.parse().ok()).unwrap_or(default);
    if let Some(i) = args.iter().position(|a| a == "--selftest") {
        song::attach_console();
        selftest::run(args.get(i + 1).map(String::as_str).unwrap_or("one-thing-selftest.txt"));
        return;
    }
    if let Some(i) = args.iter().position(|a| a == "--tone") {
        let _ = selftest::play_tone(number(i + 1, 5.0), number(i + 2, 440.0));
        return;
    }
    if let Some(i) = args.iter().position(|a| a == "--tone-orphan") {
        selftest::spawn_orphan_tone(number(i + 1, 5.0), number(i + 2, 440.0), number(i + 3, 0.0));
        return;
    }
    if let Some(i) = args.iter().position(|a| a == "--icon-check") {
        let out = args.get(i + 1).map(String::as_str).unwrap_or("icon.txt");
        traycheck::run(out, args.iter().any(|a| a == "remove"));
        return;
    }
    if args.iter().any(|a| a == "--uninstall") {
        install::uninstall(&args);
        return;
    }
    if let Some(i) = args.iter().position(|a| a == "--check-update") {
        update::report(args.get(i + 1).map(String::as_str).unwrap_or("update.txt"));
        return;
    }
    if args.iter().any(|a| a == "--update-now") {
        update::force();
        return;
    }
    if args.iter().any(|a| a == "--name-devices") {
        audio::name_devices_command();
        return;
    }
    if args.iter().any(|a| a == "--song") {
        song::print_song();
        return;
    }
    app::run(&args);
}

pub fn info_box(text: &str) {
    unsafe {
        MessageBoxW(
            None,
            &HSTRING::from(text),
            &HSTRING::from(APP_NAME),
            MB_OK | MB_ICONINFORMATION | MB_SETFOREGROUND,
        );
    }
}

pub fn warn_box(text: &str) {
    unsafe {
        MessageBoxW(
            None,
            &HSTRING::from(text),
            &HSTRING::from(APP_NAME),
            MB_OK | MB_ICONWARNING | MB_SETFOREGROUND,
        );
    }
}

pub fn ask_box(text: &str) -> bool {
    unsafe {
        MessageBoxW(
            None,
            &HSTRING::from(text),
            &HSTRING::from(APP_NAME),
            MB_YESNO | MB_ICONQUESTION | MB_SETFOREGROUND,
        ) == IDYES
    }
}
