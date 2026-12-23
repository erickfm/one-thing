//! `one-thing.exe --diagnose out.txt`: writes what the program can see and
//! whether the Windows audio calls it depends on work on this PC.

use crate::config::{data_dir, Config};
use crate::plan;
use crate::win::{audio, procs};
use std::collections::HashSet;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use wasapi::Direction;

/// What format each playback device runs at, and whether VB-Cable's
/// 16-channel device can be switched to plain stereo.
fn probe_formats(out: &mut String) {
    use wasapi::{DeviceEnumerator, SampleType, ShareMode, WaveFormat};
    let describe = |device: &wasapi::Device| match device.get_iaudioclient().and_then(|c| c.get_mixformat()) {
        Ok(f) => format!("{} ch, {} Hz, {} bit", f.get_nchannels(), f.get_samplespersec(), f.get_bitspersample()),
        Err(e) => format!("ERROR {e}"),
    };
    let _ = writeln!(out, "\nplayback formats:");
    let Ok(enumerator) = DeviceEnumerator::new() else { return };
    let Ok(devices) = enumerator.get_device_collection(Direction::Render) else { return };
    for device in &devices {
        let Ok(device) = device else { continue };
        let name = device.get_friendlyname().unwrap_or_default();
        let _ = writeln!(out, "  {name}: {}", describe(&device));
        for (bits, channels) in [(16, 2), (24, 2), (16, 16), (24, 16)] {
            let format = WaveFormat::new(bits, bits, SampleType::Int, 48000, channels, None);
            let verdict = match device.get_iaudioclient().and_then(|c| c.is_supported(&format, ShareMode::Exclusive)) {
                Ok(_) => "yes".to_string(),
                Err(e) => format!("no ({e})"),
            };
            let _ = writeln!(out, "    can run at {channels} ch {bits} bit: {verdict}");
        }
        if name.contains("16") {
            let stereo = WaveFormat::new(16, 16, SampleType::Int, 48000, 2, None);
            let result = device.get_id().map_err(|e| e.to_string()).and_then(|id| {
                crate::win::defaults::set_format(&id, &stereo).map_err(|e| e.to_string())
            });
            std::thread::sleep(Duration::from_secs(2));
            let _ = writeln!(out, "    switch to stereo: {result:?}; now {}", describe(&device));
        }
    }
}

pub fn run(out_path: &str) {
    let _ = wasapi::initialize_mta();
    let mut out = String::new();
    let _ = writeln!(out, "one thing {} diagnostics", env!("CARGO_PKG_VERSION"));
    let config = match Config::load(&data_dir().join("config.json")) {
        Ok(config) => config,
        Err(e) => {
            let _ = writeln!(out, "SETTINGS UNREADABLE: {e}");
            Config::default()
        }
    };
    let _ = writeln!(out, "music apps: {:?}", config.music);

    probe_formats(&mut out);
    for (label, direction) in [("playback", Direction::Render), ("recording", Direction::Capture)] {
        let _ = writeln!(out, "\n{label} devices:");
        match audio::device_names(direction) {
            Ok(names) if names.is_empty() => {
                let _ = writeln!(out, "  (none)");
            }
            Ok(names) => {
                for n in names {
                    let _ = writeln!(out, "  {n}");
                }
            }
            Err(e) => {
                let _ = writeln!(out, "  ERROR: {e}");
            }
        }
    }
    let _ = writeln!(
        out,
        "\ndefault playback device: {}",
        audio::default_output_name().unwrap_or_else(|e| format!("ERROR: {e}"))
    );
    let _ = writeln!(
        out,
        "cable ('{}…'): {}",
        config.output_device,
        match audio::find_device(&config.output_device, Direction::Render) {
            Ok(Some(_)) => "found".to_string(),
            Ok(None) => "NOT FOUND".to_string(),
            Err(e) => format!("ERROR: {e}"),
        }
    );

    let table = procs::snapshot();
    let _ = writeln!(out, "\nprocesses: {}", table.len());
    let found = audio::sessions(&config.output_device, config.only_default_device)
        .unwrap_or_else(|e| {
            let _ = writeln!(out, "audio sessions: ERROR: {e}");
            audio::Sessions::default()
        });
    if found.cable_is_default {
        let _ = writeln!(out, "WARNING: the default playback device is the cable");
    }
    let name = |pid: &u32| {
        let exe = table.get(pid).map(|p| p.name.clone()).unwrap_or_else(|| "?".into());
        match procs::description(*pid) {
            Some(label) => format!("{exe} ({label})"),
            None => exe,
        }
    };
    // A check that reading a program's proper name works on this PC.
    if let Some(explorer) = table.values().find(|p| p.name == "explorer.exe") {
        let _ = writeln!(out, "explorer.exe calls itself: {:?}", procs::description(explorer.pid));
    }
    let _ = writeln!(out, "apps with audio sessions:");
    for pid in &found.pids {
        let _ = writeln!(out, "  {pid} {}", name(pid));
    }
    let _ = writeln!(out, "apps playing straight into the cable:");
    for pid in &found.cable_pids {
        let _ = writeln!(out, "  {pid} {}", name(pid));
    }
    let music: HashSet<String> = config.music.iter().cloned().collect();
    let ignore: HashSet<String> = config.ignore.iter().cloned().collect();
    let p = plan::plan(&table, &found.pids, &music, &ignore, std::process::id());
    let _ = writeln!(out, "would capture: {:?}", p.capture);
    let _ = writeln!(out, "left out (launched a music app): {:?}", p.skipped);
    let _ = writeln!(out, "left out (started by a music app): {:?}", p.under_music);

    // Try the per-app capture call on ourselves for half a second.
    let stop = Arc::new(AtomicBool::new(false));
    let s = stop.clone();
    let pid = std::process::id();
    let worker = std::thread::spawn(move || {
        audio::capture_loop(pid, &mut |_| {}, &|| s.load(Ordering::Relaxed)).map_err(|e| e.to_string())
    });
    std::thread::sleep(Duration::from_millis(500));
    stop.store(true, Ordering::Relaxed);
    let _ = writeln!(
        out,
        "\nper-app capture test: {}",
        match worker.join() {
            Ok(Ok(stats)) => format!("OK ({} frames)", stats.frames),
            Ok(Err(e)) => format!("FAILED: {e}"),
            Err(_) => "FAILED: crashed".to_string(),
        }
    );

    let _ = writeln!(out, "\nnow playing (all apps Windows knows about):");
    match crate::win::song::tracks() {
        Ok(tracks) => {
            for t in &tracks {
                let _ = writeln!(out, "  {t:?}");
            }
            let _ = writeln!(
                out,
                "would report: {}",
                crate::song::line(crate::song::pick(&tracks, &config.music))
            );
        }
        Err(e) => {
            let _ = writeln!(out, "  ERROR: {e}");
        }
    }

    print!("{out}");
    if let Err(e) = std::fs::write(out_path, &out) {
        eprintln!("could not write {out_path}: {e}");
    }
}
