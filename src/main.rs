//! one thing: keeps music out of a Twitch VOD.
//!
//! It captures every app that is playing audio except the ones ticked as
//! music, mixes them, and plays the mix into VB-Cable. The streaming app then
//! uses that cable as the desktop audio for the VOD track.

#![cfg_attr(windows, windows_subsystem = "windows")]
#![cfg_attr(not(windows), allow(dead_code))]

mod config;
mod devices;
mod icon;
mod mixer;
mod packurl;
mod plan;
mod song;
mod update;
mod util;
#[cfg(windows)]
mod win;

fn main() {
    #[cfg(windows)]
    win::run();
    #[cfg(not(windows))]
    eprintln!("one thing only runs on Windows.");
}
