//! Capturing apps and playing the mix into the cable.

use crate::config::Config;
use crate::logln;
use crate::mixer::{Mixer, StreamBuf, CHANNELS, SAMPLE_RATE};
use crate::plan;
use crate::win::procs;
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use wasapi::{
    initialize_mta, AudioClient, Device, DeviceEnumerator, Direction, SampleType, SessionState,
    StreamMode, WaveFormat,
};

pub type Res<T> = Result<T, Box<dyn std::error::Error>>;

/// What the tray menu shows.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Status {
    /// The mix is playing into the cable.
    pub cable_ok: bool,
    /// Apps with audio right now.
    pub apps: BTreeSet<String>,
    /// Apps being sent to the mix.
    pub captured: BTreeSet<String>,
    /// Apps left out because they launched a music app.
    pub skipped: BTreeSet<String>,
    /// Apps Windows refused to let us capture.
    pub failed: BTreeSet<String>,
}

pub struct Shared {
    pub config: Mutex<Config>,
    pub config_path: PathBuf,
    pub status: Mutex<Status>,
    pub mixer: Mixer,
    pub quit: AtomicBool,
}

fn format() -> WaveFormat {
    WaveFormat::new(32, 32, SampleType::Float, SAMPLE_RATE, CHANNELS, None)
}

fn name_matches(name: &str, prefix: &str) -> bool {
    name.to_lowercase().starts_with(&prefix.to_lowercase())
}

/// Names of all active playback devices.
pub fn output_names() -> Res<Vec<String>> {
    let enumerator = DeviceEnumerator::new()?;
    let mut names = Vec::new();
    for device in &enumerator.get_device_collection(Direction::Render)? {
        names.push(device?.get_friendlyname()?);
    }
    Ok(names)
}

/// The playback device whose name starts with `prefix`.
pub fn find_output(prefix: &str) -> Res<Option<Device>> {
    let enumerator = DeviceEnumerator::new()?;
    for device in &enumerator.get_device_collection(Direction::Render)? {
        let device = device?;
        if name_matches(&device.get_friendlyname()?, prefix) {
            return Ok(Some(device));
        }
    }
    Ok(None)
}

/// Processes with an audio session on any playback device other than the
/// cable itself. (An app playing straight into the cable is already there.)
pub fn session_pids(cable_prefix: &str) -> Res<Vec<u32>> {
    let enumerator = DeviceEnumerator::new()?;
    let mut pids = HashSet::new();
    for device in &enumerator.get_device_collection(Direction::Render)? {
        let Ok(device) = device else { continue };
        if device.get_friendlyname().map(|n| name_matches(&n, cable_prefix)).unwrap_or(false) {
            continue;
        }
        let Ok(manager) = device.get_iaudiosessionmanager() else { continue };
        let Ok(sessions) = manager.get_audiosessionenumerator() else { continue };
        for control in &sessions {
            let Ok(control) = control else { continue };
            if matches!(control.get_state(), Ok(SessionState::Expired)) {
                continue;
            }
            if let Ok(pid) = control.get_process_id() {
                if pid != 0 {
                    pids.insert(pid);
                }
            }
        }
    }
    Ok(pids.into_iter().collect())
}

// ---------------------------------------------------------------- capture --

struct Capture {
    name: String,
    stop: Arc<AtomicBool>,
    done: Arc<AtomicBool>,
    buf: Arc<StreamBuf>,
    started: Instant,
}

/// Capture one process tree until told to stop. Returns frames captured.
pub fn capture_loop(pid: u32, buf: &StreamBuf, stop: &AtomicBool) -> Res<u64> {
    let _ = initialize_mta();
    let fmt = format();
    let mut client = AudioClient::new_application_loopback_client(pid, true)?;
    let mode = StreamMode::EventsShared { autoconvert: true, buffer_duration_hns: 0 };
    client.initialize_client(&fmt, Direction::Capture, mode, None)?;
    let event = client.set_get_eventhandle()?;
    let capture = client.get_audiocaptureclient()?;
    client.start_stream()?;

    let mut bytes: VecDeque<u8> = VecDeque::new();
    let mut samples: Vec<f32> = Vec::new();
    let mut frames = 0u64;
    while !stop.load(Ordering::Relaxed) {
        // A timeout just means the app is silent; keep waiting.
        if event.wait_for_event(200).is_err() {
            continue;
        }
        while capture.get_next_packet_size()?.unwrap_or(0) > 0 {
            capture.read_from_device_to_deque(&mut bytes)?;
        }
        if bytes.is_empty() {
            continue;
        }
        samples.clear();
        let data = bytes.make_contiguous();
        samples.extend(
            data.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])),
        );
        bytes.clear();
        frames += (samples.len() / CHANNELS) as u64;
        buf.push(&samples);
    }
    let _ = client.stop_stream();
    Ok(frames)
}

fn spawn_capture(pid: u32, name: String, shared: &Arc<Shared>) -> Capture {
    let stop = Arc::new(AtomicBool::new(false));
    let done = Arc::new(AtomicBool::new(false));
    let buf = shared.mixer.add();
    let capture = Capture {
        name: name.clone(),
        stop: stop.clone(),
        done: done.clone(),
        buf: buf.clone(),
        started: Instant::now(),
    };
    std::thread::spawn(move || {
        logln!("capture start: {name} (pid {pid})");
        match capture_loop(pid, &buf, &stop) {
            Ok(frames) => logln!("capture stop: {name} (pid {pid}), {frames} frames"),
            Err(e) => logln!("capture error: {name} (pid {pid}): {e}"),
        }
        done.store(true, Ordering::Relaxed);
    });
    capture
}

/// Keeps the set of captures matching the plan. Runs until quit.
pub fn manager_loop(shared: Arc<Shared>) {
    let _ = initialize_mta();
    let self_pid = std::process::id();
    // Keyed by (pid, creation time) so a reused pid counts as a new process.
    let mut captures: HashMap<(u32, u64), Capture> = HashMap::new();
    let mut retry_at: HashMap<(u32, u64), Instant> = HashMap::new();

    while !shared.quit.load(Ordering::Relaxed) {
        let (music, ignore, prefix) = {
            let c = shared.config.lock().unwrap();
            (
                c.music.iter().cloned().collect::<HashSet<_>>(),
                c.ignore.iter().cloned().collect::<HashSet<_>>(),
                c.output_device.clone(),
            )
        };
        let procs = procs::snapshot();
        let sessions = match session_pids(&prefix) {
            Ok(s) => s,
            Err(e) => {
                logln!("could not list audio sessions: {e}");
                Vec::new()
            }
        };
        let plan = plan::plan(&procs, &sessions, &music, &ignore, self_pid);
        let wanted: HashMap<(u32, u64), String> = plan
            .capture
            .iter()
            .filter_map(|pid| procs.get(pid).map(|p| ((p.pid, p.created), p.name.clone())))
            .collect();

        // Stop what is no longer wanted. Taking the stream out of the mixer
        // first silences it at once; the thread then winds down by itself.
        captures.retain(|key, c| {
            let finished = c.done.load(Ordering::Relaxed);
            if wanted.contains_key(key) && !finished {
                return true;
            }
            shared.mixer.remove(&c.buf);
            c.stop.store(true, Ordering::Relaxed);
            if finished && wanted.contains_key(key) {
                // It died while still wanted: Windows refused or the stream
                // broke. Try again, but not in a tight loop.
                let wait = if c.started.elapsed() < Duration::from_secs(5) { 10 } else { 1 };
                retry_at.insert(*key, Instant::now() + Duration::from_secs(wait));
            }
            false
        });
        retry_at.retain(|key, _| wanted.contains_key(key));

        for (key, name) in &wanted {
            if captures.contains_key(key) {
                continue;
            }
            if retry_at.get(key).is_some_and(|t| Instant::now() < *t) {
                continue;
            }
            captures.insert(*key, spawn_capture(key.0, name.clone(), &shared));
        }

        {
            let mut status = shared.status.lock().unwrap();
            status.apps = plan.apps;
            status.skipped = plan.skipped;
            status.captured = captures.values().map(|c| c.name.clone()).collect();
            status.failed = retry_at.keys().filter_map(|k| wanted.get(k).cloned()).collect();
        }

        // The tray thread unparks us when the music list changes.
        std::thread::park_timeout(Duration::from_secs(1));
    }
}

// ----------------------------------------------------------------- render --

fn render_once(shared: &Shared) -> Res<()> {
    let prefix = shared.config.lock().unwrap().output_device.clone();
    let device = find_output(&prefix)?.ok_or_else(|| format!("no playback device named '{prefix}…'"))?;
    let fmt = format();
    let mut client = device.get_iaudioclient()?;
    // 20 ms of buffer: enough to ride out scheduling hiccups.
    let mode = StreamMode::EventsShared { autoconvert: true, buffer_duration_hns: 200_000 };
    client.initialize_client(&fmt, Direction::Render, mode, None)?;
    let event = client.set_get_eventhandle()?;
    let render = client.get_audiorenderclient()?;
    client.start_stream()?;
    logln!("playing the mix into '{}'", device.get_friendlyname().unwrap_or_default());
    shared.status.lock().unwrap().cable_ok = true;

    let mut samples: Vec<f32> = Vec::new();
    let mut bytes: Vec<u8> = Vec::new();
    while !shared.quit.load(Ordering::Relaxed) {
        event.wait_for_event(2000)?;
        let frames = client.get_available_space_in_frames()? as usize;
        if frames == 0 {
            continue;
        }
        samples.resize(frames * CHANNELS, 0.0);
        shared.mixer.mix(&mut samples);
        bytes.clear();
        bytes.extend(samples.iter().flat_map(|s| s.to_le_bytes()));
        render.write_to_device(&bytes, None)?;
    }
    let _ = client.stop_stream();
    Ok(())
}

/// Plays the mix into the cable, reconnecting whenever the device goes away.
pub fn render_loop(shared: Arc<Shared>) {
    let _ = initialize_mta();
    let mut last_error = String::new();
    while !shared.quit.load(Ordering::Relaxed) {
        if let Err(e) = render_once(&shared) {
            shared.status.lock().unwrap().cable_ok = false;
            let e = e.to_string();
            if e != last_error {
                logln!("output unavailable: {e}");
                last_error = e;
            }
            std::thread::sleep(Duration::from_secs(2));
        } else {
            last_error.clear();
        }
    }
}
