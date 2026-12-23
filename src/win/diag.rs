//! `one-thing.exe --diagnose out.txt`: writes what the program can see and
//! whether the Windows audio calls it depends on work on this PC.

use crate::config::{data_dir, Config};
use crate::mixer::StreamBuf;
use crate::plan;
use crate::win::{audio, procs};
use std::collections::HashSet;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

pub fn run(out_path: &str) {
    let _ = wasapi::initialize_mta();
    let mut out = String::new();
    let config = Config::load(&data_dir().join("config.json"));
    let _ = writeln!(out, "one thing {} diagnostics", env!("CARGO_PKG_VERSION"));
    let _ = writeln!(out, "music apps: {:?}", config.music);

    let _ = writeln!(out, "\nplayback devices:");
    match audio::output_names() {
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
    let cable = audio::find_output(&config.output_device);
    let _ = writeln!(
        out,
        "cable ('{}…'): {}",
        config.output_device,
        match &cable {
            Ok(Some(_)) => "found".to_string(),
            Ok(None) => "NOT FOUND".to_string(),
            Err(e) => format!("ERROR: {e}"),
        }
    );

    let table = procs::snapshot();
    let _ = writeln!(out, "\nprocesses: {}", table.len());
    let sessions = audio::session_pids(&config.output_device).unwrap_or_else(|e| {
        let _ = writeln!(out, "audio sessions: ERROR: {e}");
        Vec::new()
    });
    let _ = writeln!(out, "apps with audio sessions:");
    for pid in &sessions {
        let name = table.get(pid).map(|p| p.name.as_str()).unwrap_or("?");
        let _ = writeln!(out, "  {pid} {name}");
    }
    let music: HashSet<String> = config.music.iter().cloned().collect();
    let ignore: HashSet<String> = config.ignore.iter().cloned().collect();
    let p = plan::plan(&table, &sessions, &music, &ignore, std::process::id());
    let _ = writeln!(out, "would capture: {:?}", p.capture);
    let _ = writeln!(out, "skipped: {:?}", p.skipped);

    // Try the per-app capture call on ourselves for half a second.
    let buf = Arc::new(StreamBuf::new());
    let stop = Arc::new(AtomicBool::new(false));
    let (b, s) = (buf.clone(), stop.clone());
    let pid = std::process::id();
    let worker = std::thread::spawn(move || {
        audio::capture_loop(pid, &b, &s).map_err(|e| e.to_string())
    });
    std::thread::sleep(Duration::from_millis(500));
    stop.store(true, Ordering::Relaxed);
    let _ = writeln!(
        out,
        "\nper-app capture test: {}",
        match worker.join() {
            Ok(Ok(frames)) => format!("OK ({frames} frames)"),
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
            let _ = writeln!(out, "would report: {}", crate::song::line(crate::song::pick(&tracks, &config.music)));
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
