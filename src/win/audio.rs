//! Capturing apps and playing the mix into the cable.

use crate::config::Config;
use crate::devices::{Keeper, Present};
use crate::logln;
use crate::mixer::{Mixer, StreamBuf, CHANNELS, SAMPLE_RATE};
use crate::plan;
use crate::util::lock;
use crate::win::procs;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use wasapi::{
    initialize_mta, AudioClient, Device, DeviceEnumerator, Direction, SampleType, SessionState,
    StreamMode, WaveFormat,
};
use windows::core::w;
use windows::Win32::System::Threading::AvSetMmThreadCharacteristicsW;

pub type Res<T> = Result<T, Box<dyn std::error::Error>>;

/// How often the set of captured apps is re-checked. This bounds how long a
/// music app started by an already-captured app can be heard in the mix.
const POLL: Duration = Duration::from_millis(250);

/// Capture buffer size, in 100 ns units (100 ms).
pub const CAPTURE_BUFFER_HNS: i64 = 1_000_000;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Output {
    /// Not connected yet.
    #[default]
    Starting,
    /// The mix is playing into the cable.
    Ok,
    /// No playback device with the configured name exists.
    Missing,
    /// The device exists but playing into it failed.
    Error,
}

/// What the tray menu shows.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Status {
    pub output: Output,
    /// Windows' default output device is the cable, so every app, music
    /// included, is playing straight into the VOD source.
    pub cable_is_default: bool,
    /// Windows' default microphone is the cable, so calls and "default mic"
    /// sources would carry desktop audio in place of her voice.
    pub cable_is_default_mic: bool,
    /// Capturing is off until the user confirms the music list.
    pub paused: bool,
    /// Apps with audio right now.
    pub apps: BTreeSet<String>,
    /// Apps being sent to the mix.
    pub captured: BTreeSet<String>,
    /// The music device ("sound - music"), if a second virtual cable is
    /// installed. Without one the app still works: music is simply left out
    /// of the main mix.
    pub music_output: Output,
    /// Apps left out because they launched a music app.
    pub skipped: BTreeSet<String>,
    /// Apps that count as music because a music app started them.
    pub under_music: BTreeSet<String>,
    /// Apps being captured into the music mix right now.
    pub music_captured: BTreeSet<String>,
    /// Apps Windows refused to let us capture.
    pub failed: BTreeSet<String>,
    /// Music apps playing straight into the cable, bypassing this program.
    pub on_cable: BTreeSet<String>,
    /// The devices still have VB-Audio's names because this account is not
    /// allowed to rename them.
    pub names_pending: bool,
    /// Proper names for the apps listed (`chrome.exe` -> `Google Chrome`).
    pub labels: BTreeMap<String, String>,
}

impl Status {
    /// Everything is working and nothing is bypassing the mix.
    pub fn healthy(&self) -> bool {
        self.output == Output::Ok
            && self.music_output == Output::Ok
            && !self.cable_is_default
            && !self.cable_is_default_mic
            && !self.paused
            && self.on_cable.is_empty()
            && self.failed.is_empty()
    }
}

/// Counters from the thread that plays into the cable.
#[derive(Default)]
pub struct RenderStats {
    /// Times the device ran completely out of audio (an audible gap).
    pub underruns: AtomicU64,
    /// Longest wait between two refills, in milliseconds.
    pub max_gap_ms: AtomicU64,
}

impl RenderStats {
    pub fn summary(&self) -> String {
        format!(
            "output ran dry {} times, longest wait between refills {} ms",
            self.underruns.load(Ordering::Relaxed),
            self.max_gap_ms.load(Ordering::Relaxed)
        )
    }
}

/// What a capture saw.
#[derive(Clone, Copy, Debug, Default)]
pub struct CaptureStats {
    pub frames: u64,
    /// Times Windows reported that captured audio was lost.
    pub lost: u64,
}

pub struct Shared {
    pub render_stats: RenderStats,
    pub music_render_stats: RenderStats,
    /// The mix of the ticked music apps.
    pub music_mixer: Mixer,
    pub config: Mutex<Config>,
    pub config_path: PathBuf,
    pub status: Mutex<Status>,
    pub mixer: Mixer,
    pub quit: AtomicBool,
    /// Capture nothing. Set when the settings file could not be read.
    pub paused: AtomicBool,
    /// Bumped when the manager restarts, to retire its old capture threads.
    pub generation: AtomicU64,
}

impl Shared {
    pub fn mixer_for(&self, music: bool) -> &Mixer {
        if music { &self.music_mixer } else { &self.mixer }
    }

    pub fn new(config: Config, config_path: PathBuf) -> Shared {
        Shared {
            render_stats: RenderStats::default(),
            music_render_stats: RenderStats::default(),
            music_mixer: Mixer::new(),
            config: Mutex::new(config),
            config_path,
            status: Mutex::new(Status::default()),
            mixer: Mixer::new(),
            quit: AtomicBool::new(false),
            paused: AtomicBool::new(false),
            generation: AtomicU64::new(0),
        }
    }
}

pub fn format() -> WaveFormat {
    WaveFormat::new(32, 32, SampleType::Float, SAMPLE_RATE, CHANNELS, None)
}

fn name_matches(name: &str, prefix: &str) -> bool {
    name.to_lowercase().starts_with(&prefix.to_lowercase())
}

/// Any of VB-Cable's devices ("CABLE Input", "CABLE In 16ch", "CABLE Output").
fn is_any_cable(name: &str, prefix: &str) -> bool {
    let lower = name.to_lowercase();
    (!prefix.is_empty() && name_matches(name, prefix)) || lower.contains(CABLE_MAKER) || lower.contains(MUSIC_MAKER)
}

/// Ask Windows to schedule this thread as real-time audio, so a busy game or
/// encoder does not make it late.
pub fn pro_audio_priority() {
    unsafe {
        let mut task_index = 0u32;
        if AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &mut task_index).is_err() {
            logln!("could not raise audio thread priority");
        }
    }
}

/// Names of all active devices in one direction.
pub fn device_names(direction: Direction) -> Res<Vec<String>> {
    let enumerator = DeviceEnumerator::new()?;
    let mut names = Vec::new();
    for device in &enumerator.get_device_collection(direction)? {
        names.push(device?.get_friendlyname()?);
    }
    Ok(names)
}

pub fn default_output_name() -> Res<String> {
    Ok(DeviceEnumerator::new()?.get_default_device(Direction::Render)?.get_friendlyname()?)
}

/// The device whose name starts with `prefix`.
/// What VB-Cable's devices are renamed to, so the things to pick in the
/// streaming app say what they are.
pub const MAIN_NAME: &str = "sound - main";
pub const MUSIC_NAME: &str = "sound - music";
const CABLE_MAKER: &str = "vb-audio virtual cable";
/// VB-Audio's second, separate virtual cable, which carries the music mix.
const MUSIC_MAKER: &str = "vb-audio hi-fi cable";

/// The Hi-Fi Cable's devices, whatever they are currently called.
fn is_music_cable(name: &str) -> bool {
    name.to_lowercase().contains(MUSIC_MAKER)
}

/// VB-Cable's spare 16-channel input. It cannot be open at the same time as
/// the main one, so it is of no use here.
fn is_spare_cable(name: &str) -> bool {
    let name = name.to_lowercase();
    name.contains(CABLE_MAKER) && name.contains("16")
}

/// VB-Cable's main device of one kind, whatever it is currently called.
fn is_main_cable(name: &str) -> bool {
    name.to_lowercase().contains(CABLE_MAKER) && !is_spare_cable(name)
}

/// Is this the device named by `prefix`? "CABLE Input" and "CABLE Output"
/// also mean VB-Cable's devices after they have been renamed.
fn is_output_cable(name: &str, prefix: &str) -> bool {
    name_matches(name, prefix) || (prefix.to_lowercase().starts_with("cable") && is_main_cable(name))
}

/// The playback device the music mix goes to.
pub fn find_music_device() -> Res<Option<Device>> {
    let enumerator = DeviceEnumerator::new()?;
    for device in &enumerator.get_device_collection(Direction::Render)? {
        // One unreadable device must not hide the others.
        let Ok(device) = device else { continue };
        if device.get_friendlyname().is_ok_and(|name| is_music_cable(&name)) {
            return Ok(Some(device));
        }
    }
    Ok(None)
}

pub fn find_device(prefix: &str, direction: Direction) -> Res<Option<Device>> {
    let enumerator = DeviceEnumerator::new()?;
    let mut renamed = None;
    for device in &enumerator.get_device_collection(direction)? {
        let Ok(device) = device else { continue };
        let Ok(name) = device.get_friendlyname() else { continue };
        if name_matches(&name, prefix) {
            return Ok(Some(device));
        }
        if is_output_cable(&name, prefix) {
            renamed = Some(device);
        }
    }
    Ok(renamed)
}

fn cable_devices(direction: Direction, prefix: &str) -> Vec<(String, String)> {
    let mut found = Vec::new();
    let Ok(enumerator) = DeviceEnumerator::new() else { return found };
    let Ok(devices) = enumerator.get_device_collection(direction) else { return found };
    for device in &devices {
        let Ok(device) = device else { continue };
        if let (Ok(id), Ok(name)) = (device.get_id(), device.get_friendlyname()) {
            if is_any_cable(&name, prefix) {
                found.push((id, name));
            }
        }
    }
    found
}

/// The name a virtual device should have, or None for the spare one.
fn wanted_name(name: &str) -> Option<&'static str> {
    if is_spare_cable(name) {
        None
    } else if is_music_cable(name) {
        Some(MUSIC_NAME)
    } else {
        Some(MAIN_NAME)
    }
}

/// Do the virtual devices all carry their clear names already?
pub fn names_ok() -> bool {
    [Direction::Render, Direction::Capture].into_iter().all(|direction| {
        cable_devices(direction, "")
            .iter()
            .all(|(_, name)| wanted_name(name).is_none_or(|w| name.starts_with(&format!("{w} ("))))
    })
}

/// Give the virtual devices names that say what they are for and, with
/// `hide`, hide VB-Cable's spare input. Returns true once nothing is left to
/// do, and the id of a device it hid.
pub fn name_cable_devices(hide: bool) -> (bool, Option<String>) {
    let mut done = true;
    let mut hidden = None;
    for direction in [Direction::Render, Direction::Capture] {
        for (id, name) in cable_devices(direction, "") {
            let Some(wanted) = wanted_name(&name) else {
                if hide {
                    match crate::win::defaults::set_visible(&id, false) {
                        Ok(()) => {
                            logln!("hid the spare device '{name}'");
                            hidden = Some(id);
                        }
                        Err(e) => logln!("could not hide '{name}': {e}"),
                    }
                }
                continue;
            };
            if name.starts_with(&format!("{wanted} (")) {
                continue;
            }
            match crate::win::defaults::rename(&id, wanted) {
                Ok(()) => logln!("renamed '{name}' to '{wanted}'"),
                Err(e) => {
                    logln!("could not rename '{name}': {e}");
                    done = false;
                }
            }
        }
    }
    (done, hidden)
}

/// `one-thing.exe --name-devices`, run as administrator: rename the devices
/// where an ordinary account is not allowed to. Waits a little for devices
/// that were only just installed.
pub fn name_devices_command() {
    let _ = initialize_mta();
    for _ in 0..20 {
        let both = matches!(find_device("CABLE Input", Direction::Render), Ok(Some(_)))
            && matches!(find_music_device(), Ok(Some(_)));
        let (done, _) = name_cable_devices(false);
        if both && done {
            break;
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

/// Undo `name_cable_devices`, for an uninstall that leaves the drivers.
pub fn restore_cable_names(hidden: Option<&str>) {
    for direction in [Direction::Render, Direction::Capture] {
        let render = matches!(direction, Direction::Render);
        for (id, name) in cable_devices(direction, "") {
            let original = match (is_music_cable(&name), render) {
                (true, true) => "Hi-Fi Cable Input",
                (true, false) => "Hi-Fi Cable Output",
                (false, true) => "CABLE Input",
                (false, false) => "CABLE Output",
            };
            if !is_spare_cable(&name) && !name.starts_with(original) {
                let _ = crate::win::defaults::rename(&id, original);
            }
        }
    }
    if let Some(id) = hidden {
        let _ = crate::win::defaults::set_visible(id, true);
    }
}

/// The full names of the two devices to pick in the streaming app, as they
/// read on this PC right now: (main, music).
pub fn source_device_names() -> (String, String) {
    let name = |device: Res<Option<Device>>, fallback: &str| {
        device.ok().flatten().and_then(|d| d.get_friendlyname().ok()).unwrap_or_else(|| fallback.to_string())
    };
    (name(find_device("CABLE Input", Direction::Render), MAIN_NAME), name(find_music_device(), MUSIC_NAME))
}

/// Ids of the working devices of one kind that are not VB-Cable's.
fn real_devices(direction: Direction, cable_prefix: &str) -> Vec<String> {
    let mut ids = Vec::new();
    let Ok(enumerator) = DeviceEnumerator::new() else { return ids };
    let Ok(devices) = enumerator.get_device_collection(direction) else { return ids };
    for device in &devices {
        let Ok(device) = device else { continue };
        let Ok(name) = device.get_friendlyname() else { continue };
        if !is_any_cable(&name, cable_prefix) {
            if let Ok(id) = device.get_id() {
                ids.push(id);
            }
        }
    }
    ids
}

/// Keep Windows' default devices off the cables. Returns whether a cable is
/// the default for (output, microphone) in any of its uses.
fn keep_defaults(keeper: &mut Keeper, cable_prefix: &str) -> (bool, bool) {
    let current = crate::win::defaults::current();
    let cables: HashSet<String> = [Direction::Render, Direction::Capture]
        .into_iter()
        .flat_map(|direction| cable_devices(direction, cable_prefix))
        .map(|(id, _)| id)
        .collect();
    let outputs = real_devices(Direction::Render, cable_prefix);
    let mics = real_devices(Direction::Capture, cable_prefix);
    let present = Present { current: &current, cables: &cables, outputs: &outputs, mics: &mics };
    for (slot, id) in keeper.step(Instant::now(), &present) {
        crate::win::defaults::set_slot(slot, &id);
    }
    let on_cable = |slots: &[Option<String>]| slots.iter().flatten().any(|id| cables.contains(id));
    (on_cable(&current[..3]), on_cable(&current[3..]))
}

#[derive(Clone, Default)]
pub struct Sessions {
    /// Processes with an audio session on a real playback device.
    pub pids: Vec<u32>,
    /// Processes playing straight into the cable. They are not captured (the
    /// audio is already there), but a music app doing this is a problem.
    pub cable_pids: Vec<u32>,
    pub cable_is_default: bool,
    pub cable_is_default_mic: bool,
}

pub fn sessions(cable_prefix: &str, only_default: bool) -> Res<Sessions> {
    let enumerator = DeviceEnumerator::new()?;
    let default = enumerator.get_default_device(Direction::Render).ok();
    let default_id = default.as_ref().and_then(|d| d.get_id().ok());
    let mut out = Sessions {
        cable_is_default: default
            .as_ref()
            .and_then(|d| d.get_friendlyname().ok())
            .is_some_and(|n| is_any_cable(&n, cable_prefix)),
        cable_is_default_mic: enumerator
            .get_default_device(Direction::Capture)
            .ok()
            .and_then(|d| d.get_friendlyname().ok())
            .is_some_and(|n| is_any_cable(&n, cable_prefix)),
        ..Default::default()
    };
    let mut pids = HashSet::new();
    let mut cable_pids = HashSet::new();
    for device in &enumerator.get_device_collection(Direction::Render)? {
        let Ok(device) = device else { continue };
        let is_cable =
            device.get_friendlyname().map(|n| is_output_cable(&n, cable_prefix) || (cable_prefix.to_lowercase().starts_with("cable") && is_music_cable(&n))).unwrap_or(false);
        if !is_cable && only_default && device.get_id().ok() != default_id {
            continue;
        }
        let Ok(manager) = device.get_iaudiosessionmanager() else { continue };
        let Ok(list) = manager.get_audiosessionenumerator() else { continue };
        for control in &list {
            let Ok(control) = control else { continue };
            if matches!(control.get_state(), Ok(SessionState::Expired)) {
                continue;
            }
            // An app that once played into the cable keeps an idle session
            // there; only one playing right now counts.
            if is_cable && !matches!(control.get_state(), Ok(SessionState::Active)) {
                continue;
            }
            if let Ok(pid) = control.get_process_id() {
                if pid != 0 {
                    if is_cable { &mut cable_pids } else { &mut pids }.insert(pid);
                }
            }
        }
    }
    out.pids = pids.into_iter().collect();
    out.cable_pids = cable_pids.into_iter().collect();
    Ok(out)
}

// ---------------------------------------------------------------- capture --

/// Read from a started, event-driven capture client until told to stop,
/// handing each batch of interleaved stereo samples to `sink`.
pub fn pump_capture(
    client: &AudioClient,
    sink: &mut dyn FnMut(&[f32]),
    should_stop: &dyn Fn() -> bool,
) -> Res<CaptureStats> {
    let event = client.set_get_eventhandle()?;
    let capture = client.get_audiocaptureclient()?;
    client.start_stream()?;

    let mut bytes: VecDeque<u8> = VecDeque::new();
    let mut samples: Vec<f32> = Vec::new();
    let mut stats = CaptureStats::default();
    let mut first_packet = true;
    while !should_stop() {
        // A timeout usually just means nothing is playing. Ask the stream
        // anyway: one that has died (the sound service restarted, the PC
        // slept) goes quiet too, and only says so when asked.
        let _ = event.wait_for_event(200);
        while capture.get_next_packet_size()?.unwrap_or(0) > 0 {
            let info = capture.read_from_device_to_deque(&mut bytes)?;
            // The first packet of a stream is always marked as a break.
            if info.flags.data_discontinuity && !first_packet {
                stats.lost += 1;
            }
            first_packet = false;
        }
        if bytes.is_empty() {
            continue;
        }
        samples.clear();
        let data = bytes.make_contiguous();
        samples
            .extend(data.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])));
        bytes.clear();
        stats.frames += (samples.len() / CHANNELS) as u64;
        sink(&samples);
    }
    let _ = client.stop_stream();
    Ok(stats)
}

/// Capture one process and everything it started, until told to stop.
pub fn capture_loop(
    pid: u32,
    sink: &mut dyn FnMut(&[f32]),
    should_stop: &dyn Fn() -> bool,
) -> Res<CaptureStats> {
    let _ = initialize_mta();
    // Ask for 100 ms of buffer so a late wake-up loses nothing. This adds no
    // delay: audio is read as soon as it arrives. If Windows refuses the
    // size, fall back to its default.
    let mut last_error = None;
    for buffer_duration_hns in [CAPTURE_BUFFER_HNS, 0] {
        let mut client = AudioClient::new_application_loopback_client(pid, true)?;
        let mode = StreamMode::EventsShared { autoconvert: true, buffer_duration_hns };
        match client.initialize_client(&format(), Direction::Capture, mode, None) {
            Ok(()) => return pump_capture(&client, sink, should_stop),
            Err(e) => last_error = Some(e),
        }
    }
    Err(last_error.expect("tried at least once").into())
}

struct Capture {
    name: String,
    stop: Arc<AtomicBool>,
    done: Arc<AtomicBool>,
    /// Set once Windows has actually started the stream.
    live: Arc<AtomicBool>,
    buf: Arc<StreamBuf>,
    started: Instant,
}

/// Windows can fail to answer a request to capture, for good. Ask again
/// after this long.
const START_LIMIT: Duration = Duration::from_secs(10);

fn spawn_capture(pid: u32, name: String, shared: &Arc<Shared>, music: bool) -> Capture {
    let stop = Arc::new(AtomicBool::new(false));
    let done = Arc::new(AtomicBool::new(false));
    let live = Arc::new(AtomicBool::new(false));
    let buf = shared.mixer_for(music).add();
    let capture = Capture {
        name: name.clone(),
        stop: stop.clone(),
        done: done.clone(),
        live: live.clone(),
        buf: buf.clone(),
        started: Instant::now(),
    };
    let shared = shared.clone();
    let generation = shared.generation.load(Ordering::Relaxed);
    std::thread::spawn(move || {
        let name = if music { format!("{name} [music]") } else { name };
        logln!("capture start: {name} (pid {pid})");
        pro_audio_priority();
        let should_stop = || {
            // First asked once the stream is running.
            live.store(true, Ordering::Relaxed);
            stop.load(Ordering::Relaxed)
                || shared.quit.load(Ordering::Relaxed)
                || shared.generation.load(Ordering::Relaxed) != generation
        };
        let result = catch_unwind(AssertUnwindSafe(|| {
            capture_loop(pid, &mut |samples| buf.push(samples), &should_stop)
                .map_err(|e| e.to_string())
        }));
        match result {
            Ok(Ok(stats)) => {
                logln!("capture stop: {name} (pid {pid}), {stats:?}, {:?}", buf.stats())
            }
            Ok(Err(e)) => logln!("capture error: {name} (pid {pid}): {e}"),
            Err(_) => logln!("capture crashed: {name} (pid {pid})"),
        }
        shared.mixer_for(music).remove(&buf);
        done.store(true, Ordering::Relaxed);
    });
    capture
}

/// Keeps the set of captures matching the plan, until quit.
fn manage(shared: &Arc<Shared>) {
    let self_pid = std::process::id();
    // Keyed by (pid, creation time) so a reused pid counts as a new process.
    // The third part says which mix it feeds: true for music.
    let mut captures: HashMap<(u32, u64, bool), Capture> = HashMap::new();
    let mut retry_at: HashMap<(u32, u64, bool), Instant> = HashMap::new();
    // Proper app names, looked up once per exe name (None = has none).
    let mut labels: HashMap<String, Option<String>> = HashMap::new();
    let mut keeper = Keeper::new(lock(&shared.config).usual_devices.clone());
    let mut defaults_checked: Option<Instant> = None;
    let (mut cable_is_default, mut cable_is_default_mic) = (false, false);
    let mut listing_failed = false;
    let mut stuck_tries: HashMap<(u32, u64, bool), u32> = HashMap::new();
    let mut last_found = Sessions::default();
    // Renaming VB-Cable's devices: a few tries, then leave them be.
    let mut naming_tries = 0u32;
    let mut naming_tried: Option<Instant> = None;
    let mut named_at: Option<Instant> = None;
    let mut logged_underruns = 0u64;
    let mut last_stats_log = Instant::now();

    while !shared.quit.load(Ordering::Relaxed) {
        let (music, ignore, prefix, only_default) = {
            let c = lock(&shared.config);
            (
                c.music.iter().cloned().collect::<HashSet<_>>(),
                c.ignore.iter().cloned().collect::<HashSet<_>>(),
                c.output_device.clone(),
                c.only_default_device,
            )
        };
        let paused = shared.paused.load(Ordering::Relaxed);
        let procs = procs::snapshot();
        let found = match sessions(&prefix, only_default) {
            Ok(s) => {
                listing_failed = false;
                s
            }
            Err(e) => {
                if !listing_failed {
                    logln!("could not list audio sessions: {e}");
                    listing_failed = true;
                }
                // Carry on with what was playing a moment ago.
                last_found
            }
        };
        last_found = found.clone();
        // The self-test runs without a settings file and must not have its
        // devices changed under it.
        let real_run = !shared.config_path.as_os_str().is_empty();
        if real_run
            && matches!(lock(&shared.status).output, Output::Ok | Output::Error)
            && named_at.is_none_or(|at| at.elapsed() > Duration::from_secs(15))
        {
            named_at = Some(Instant::now());
            // A few tries, then only now and then for a device added later.
            if naming_tries < 3 || naming_tried.is_none_or(|at| at.elapsed() > Duration::from_secs(600)) {
                naming_tried = Some(Instant::now());
                let (_, hidden) = name_cable_devices(true);
                naming_tries += 1;
                if let Some(id) = hidden {
                    let mut config = lock(&shared.config);
                    config.hidden_device = Some(id);
                    if !shared.paused.load(Ordering::Relaxed) {
                        let _ = config.save(&shared.config_path);
                    }
                }
                // Names take a moment to show.
                std::thread::sleep(Duration::from_millis(300));
            }
            let pending = !names_ok();
            lock(&shared.status).names_pending = pending && naming_tries >= 2;
        }
        if !real_run {
            cable_is_default = found.cable_is_default;
            cable_is_default_mic = found.cable_is_default_mic;
        } else if defaults_checked.is_none_or(|at| at.elapsed() >= Duration::from_secs(1)) {
            defaults_checked = Some(Instant::now());
            (cable_is_default, cable_is_default_mic) = keep_defaults(&mut keeper, &prefix);
            let mut config = lock(&shared.config);
            if config.usual_devices != keeper.usual && !paused {
                config.usual_devices = keeper.usual.clone();
                let _ = config.save(&shared.config_path);
            }
        }
        let mut plan = plan::plan(&procs, &found.pids, &music, &ignore, self_pid);
        // Music is only captured when there is a device to play it into.
        if paused || lock(&shared.status).music_output != Output::Ok {
            plan.music_capture.clear();
        }
        if paused {
            plan.capture.clear();
        }
        let targets = plan
            .capture
            .iter()
            .map(|pid| (pid, false))
            .chain(plan.music_capture.iter().map(|pid| (pid, true)));
        let wanted: HashMap<(u32, u64, bool), String> = targets
            .filter_map(|(pid, music)| procs.get(pid).map(|p| ((p.pid, p.created, music), p.name.clone())))
            .collect();

        // Music apps that are playing into the cable directly.
        let mut on_cable = BTreeSet::new();
        for pid in &found.cable_pids {
            let chain = std::iter::once(*pid).chain(plan::ancestors(&procs, *pid));
            if let Some(name) = chain.filter_map(|p| procs.get(&p)).map(|p| &p.name).find(|n| music.contains(*n)) {
                on_cable.insert(name.clone());
            }
        }

        // Stop what is no longer wanted. Taking the stream out of the mixer
        // first silences it at once; the thread then winds down by itself.
        captures.retain(|key, c| {
            let stuck = !c.live.load(Ordering::Relaxed) && c.started.elapsed() > START_LIMIT;
            let finished = c.done.load(Ordering::Relaxed) || stuck;
            if stuck && wanted.contains_key(key) {
                logln!("capture did not start: {} (pid {}); trying again", c.name, key.0);
            }
            if wanted.contains_key(key) && !finished {
                return true;
            }
            shared.mixer_for(key.2).remove(&c.buf);
            c.stop.store(true, Ordering::Relaxed);
            if finished && wanted.contains_key(key) {
                // It died while still wanted: Windows refused or the stream
                // broke. Try again, but not in a tight loop.
                let wait = if stuck {
                    // Each try can leave a thread waiting, so ease off.
                    let tries = stuck_tries.entry(*key).or_insert(0u32);
                    *tries += 1;
                    (30u64 << (*tries - 1).min(6)).min(1800)
                } else if c.started.elapsed() < Duration::from_secs(5) { 10 } else { 1 };
                retry_at.insert(*key, Instant::now() + Duration::from_secs(wait));
            }
            false
        });
        retry_at.retain(|key, _| wanted.contains_key(key));
        stuck_tries.retain(|key, _| wanted.contains_key(key));

        for (key, name) in &wanted {
            if captures.contains_key(key) {
                continue;
            }
            if retry_at.get(key).is_some_and(|t| Instant::now() < *t) {
                continue;
            }
            retry_at.remove(key);
            captures.insert(*key, spawn_capture(key.0, name.clone(), shared, key.2));
        }

        for pid in found.pids.iter().chain(&found.cable_pids) {
            if let Some(p) = procs.get(pid) {
                if !labels.contains_key(&p.name) {
                    labels.insert(p.name.clone(), procs::description(*pid));
                }
            }
        }

        {
            let mut status = lock(&shared.status);
            status.labels = plan
                .apps
                .iter()
                .filter_map(|name| Some((name.clone(), labels.get(name)?.clone()?)))
                .collect();
            status.paused = paused;
            status.cable_is_default = cable_is_default;
            status.cable_is_default_mic = cable_is_default_mic;
            status.apps = plan.apps;
            status.skipped = plan.skipped;
            status.under_music = plan.under_music;
            status.on_cable = on_cable;
            status.captured =
                captures.iter().filter(|(key, _)| !key.2).map(|(_, c)| c.name.clone()).collect();
            status.music_captured =
                captures.iter().filter(|(key, _)| key.2).map(|(_, c)| c.name.clone()).collect();
            // Only apps that are waiting to be retried, not ones recovered.
            status.failed = retry_at.keys().filter_map(|k| wanted.get(k).cloned()).collect();
        }

        // Note output trouble in the log as it happens.
        let dry = shared.render_stats.underruns.load(Ordering::Relaxed);
        if dry != logged_underruns && last_stats_log.elapsed() > Duration::from_secs(30) {
            logln!("{}", shared.render_stats.summary());
            logged_underruns = dry;
            last_stats_log = Instant::now();
        }

        // The tray thread unparks us when the music list changes.
        std::thread::park_timeout(POLL);
    }
}

/// Runs [`manage`], restarting it if it ever crashes.
pub fn manager_loop(shared: Arc<Shared>) {
    let _ = initialize_mta();
    while !shared.quit.load(Ordering::Relaxed) {
        if catch_unwind(AssertUnwindSafe(|| manage(&shared))).is_err() {
            logln!("capture manager crashed; restarting");
            // Retire every capture the dead manager owned.
            shared.generation.fetch_add(1, Ordering::Relaxed);
            shared.mixer.clear();
            lock(&shared.status).captured.clear();
            std::thread::sleep(Duration::from_secs(1));
        }
    }
}

// ----------------------------------------------------------------- render --

/// Play `mixer` into `device` until told to stop or the device fails.
pub fn render_to(
    device: &Device,
    mixer: &Mixer,
    should_stop: &dyn Fn() -> bool,
    on_started: &dyn Fn(),
    stats: &RenderStats,
) -> Res<()> {
    let mut client = device.get_iaudioclient()?;
    // 20 ms of device buffer: enough to ride out scheduling hiccups.
    let mode = StreamMode::EventsShared { autoconvert: true, buffer_duration_hns: 200_000 };
    client.initialize_client(&format(), Direction::Render, mode, None)?;
    let event = client.set_get_eventhandle()?;
    let render = client.get_audiorenderclient()?;
    let buffer_frames = client.get_buffer_size()? as usize;
    client.start_stream()?;
    on_started();

    let mut samples: Vec<f32> = Vec::new();
    let mut bytes: Vec<u8> = Vec::new();
    let mut last_fill: Option<Instant> = None;
    mixer.catch_up();
    while !should_stop() {
        event.wait_for_event(2000)?;
        let frames = client.get_available_space_in_frames()? as usize;
        if frames == 0 {
            continue;
        }
        if let Some(last) = last_fill {
            stats.max_gap_ms.fetch_max(last.elapsed().as_millis() as u64, Ordering::Relaxed);
            // The whole buffer being free means the device had nothing left.
            if frames >= buffer_frames {
                stats.underruns.fetch_add(1, Ordering::Relaxed);
            }
        }
        last_fill = Some(Instant::now());
        samples.resize(frames * CHANNELS, 0.0);
        mixer.mix(&mut samples);
        bytes.clear();
        bytes.extend(samples.iter().flat_map(|s| s.to_le_bytes()));
        render.write_to_device(&bytes, None)?;
    }
    let _ = client.stop_stream();
    Ok(())
}

fn render_once(shared: &Shared, music: bool) -> Result<(), (Output, String)> {
    let prefix = lock(&shared.config).output_device.clone();
    let found = if music { find_music_device() } else { find_device(&prefix, Direction::Render) };
    let device = found.map_err(|e| (Output::Error, e.to_string()))?.ok_or_else(|| {
        let what = if music { "no music device (VB-Audio Hi-Fi Cable)".to_string() } else { format!("no playback device named '{prefix}…'") };
        (Output::Missing, what)
    })?;
    let name = device.get_friendlyname().unwrap_or_default();
    let what = if music { "music mix" } else { "main mix" };
    render_to(
        &device,
        shared.mixer_for(music),
        &|| shared.quit.load(Ordering::Relaxed),
        &|| {
            logln!("playing the {what} into '{name}'");
            let mut status = lock(&shared.status);
            if music { status.music_output = Output::Ok } else { status.output = Output::Ok }
        },
        if music { &shared.music_render_stats } else { &shared.render_stats },
    )
    .map_err(|e| (Output::Error, e.to_string()))
}

/// Plays the mix into the cable, reconnecting whenever the device goes away.
pub fn render_loop(shared: Arc<Shared>, music: bool) {
    let _ = initialize_mta();
    pro_audio_priority();
    let mut last_error = String::new();
    while !shared.quit.load(Ordering::Relaxed) {
        let result = catch_unwind(AssertUnwindSafe(|| render_once(&shared, music)))
            .unwrap_or_else(|_| Err((Output::Error, "the output thread crashed".to_string())));
        match result {
            Ok(()) => last_error.clear(),
            Err((state, e)) => {
                {
                    let mut status = lock(&shared.status);
                    if music { status.music_output = state } else { status.output = state }
                }
                if e != last_error {
                    let what = if music { "music output" } else { "output" };
                    logln!("{what} unavailable: {e}");
                    last_error = e;
                }
                std::thread::sleep(Duration::from_secs(2));
            }
        }
    }
}
