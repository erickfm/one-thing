//! Everything that talks to Windows.

mod app;
mod audio;
mod cable;
mod diag;
mod install;
pub mod log;
mod procs;
mod song;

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
