//! `--icon-check <file> [remove]`: for the automated test. Says whether a
//! running copy's icon is on the taskbar, and can take it away from outside,
//! as a taskbar that is still starting does.

use windows::core::w;
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Shell::{
    Shell_NotifyIconGetRect, Shell_NotifyIconW, NIM_DELETE, NOTIFYICONDATAW, NOTIFYICONIDENTIFIER,
};
use windows::Win32::UI::WindowsAndMessaging::FindWindowExW;

/// The tray library numbers its icons from a small counter.
const MAX_ID: u32 = 500;

fn icons() -> (usize, Vec<(HWND, u32)>) {
    let (mut windows, mut found) = (0, Vec::new());
    let mut after = None;
    while let Ok(hwnd) = unsafe { FindWindowExW(None, after, w!("tray_icon_app"), None) } {
        windows += 1;
        for id in 0..MAX_ID {
            let which = NOTIFYICONIDENTIFIER {
                cbSize: std::mem::size_of::<NOTIFYICONIDENTIFIER>() as u32,
                hWnd: hwnd,
                uID: id,
                ..Default::default()
            };
            if unsafe { Shell_NotifyIconGetRect(&which) }.is_ok() {
                found.push((hwnd, id));
            }
        }
        after = Some(hwnd);
    }
    (windows, found)
}

pub fn run(out_path: &str, remove: bool) {
    let (windows, found) = icons();
    let mut text = format!("windows {windows}, icons {}\n", found.len());
    for (_, id) in &found {
        text += &format!("icon number {id}\n");
    }
    if remove {
        for (hwnd, id) in found {
            let data = NOTIFYICONDATAW {
                cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: hwnd,
                uID: id,
                ..Default::default()
            };
            let ok = unsafe { Shell_NotifyIconW(NIM_DELETE, &data) }.as_bool();
            text += &format!("removed icon {id}: {ok}\n");
        }
        text += &format!("icons left {}\n", icons().1.len());
    }
    let _ = std::fs::write(out_path, text);
}
