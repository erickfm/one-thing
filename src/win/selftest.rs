//! `one-thing.exe --selftest out.txt`: an end-to-end check against real
//! Windows audio, used by the automated build. It needs VB-Cable installed.
//!
//! For the "ticked app stays out" checks, a copy of this program named
//! `tonegen.exe` must already be running `--tone` (started by something
//! other than this process, so that it counts as a separate app).

use crate::config::Config;
use crate::mixer::{Mixer, CHANNELS, SAMPLE_RATE};
use crate::util::{lock, tone_level};
use crate::win::audio::{self, Shared};
use crate::win::procs;
use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use wasapi::{initialize_mta, DeviceEnumerator, Direction, StreamMode};

const SR: f32 = SAMPLE_RATE as f32;
const TONE_AMPLITUDE: f32 = 0.25;
/// A tone at least this strong counts as "heard".
const HEARD: f32 = 0.05;
/// A tone no stronger than this counts as "silent".
const SILENT: f32 = 0.005;

fn sine(freq: f32, start_frame: u64, frames: usize) -> Vec<f32> {
    let mut out = Vec::with_capacity(frames * CHANNELS);
    for i in 0..frames {
        let t = (start_frame + i as u64) as f32 / SR;
        let v = TONE_AMPLITUDE * (2.0 * std::f32::consts::PI * freq * t).sin();
        for _ in 0..CHANNELS {
            out.push(v);
        }
    }
    out
}

/// `--tone <seconds> [freq]`: play a tone on the default playback device,
/// reconnecting as a real player would if the sound service goes away.
pub fn play_tone(secs: f32, freq: f32) -> audio::Res<()> {
    let started = Instant::now();
    loop {
        let left = secs - started.elapsed().as_secs_f32();
        if left <= 0.0 {
            return Ok(());
        }
        if play_tone_once(left, freq).is_err() {
            std::thread::sleep(Duration::from_millis(500));
        }
    }
}

fn play_tone_once(secs: f32, freq: f32) -> audio::Res<()> {
    let _ = initialize_mta();
    let device = DeviceEnumerator::new()?.get_default_device(Direction::Render)?;
    let mut client = device.get_iaudioclient()?;
    let mode = StreamMode::EventsShared { autoconvert: true, buffer_duration_hns: 200_000 };
    client.initialize_client(&audio::format(), Direction::Render, mode, None)?;
    let event = client.set_get_eventhandle()?;
    let render = client.get_audiorenderclient()?;
    client.start_stream()?;
    let started = Instant::now();
    let mut frame = 0u64;
    while started.elapsed().as_secs_f32() < secs {
        event.wait_for_event(2000)?;
        let frames = client.get_available_space_in_frames()? as usize;
        if frames == 0 {
            continue;
        }
        let bytes: Vec<u8> = sine(freq, frame, frames).iter().flat_map(|s| s.to_le_bytes()).collect();
        frame += frames as u64;
        render.write_to_device(&bytes, None)?;
    }
    Ok(())
}

/// `--tone-orphan <seconds> [freq] [linger]`: start a tone in a child
/// process, then exit after `linger` seconds, leaving the child without a
/// living parent.
pub fn spawn_orphan_tone(secs: f32, freq: f32, linger: f32) {
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::process::Command::new(exe)
            .args(["--tone", &secs.to_string(), &freq.to_string()])
            .spawn();
    }
    std::thread::sleep(Duration::from_secs_f32(linger));
}

/// Left-channel samples collected from some audio source.
#[derive(Clone, Default)]
struct Collector(Arc<Mutex<Vec<f32>>>);

impl Collector {
    fn push(&self, interleaved: &[f32]) {
        lock(&self.0).extend(interleaved.iter().step_by(CHANNELS));
    }
    fn clear(&self) {
        lock(&self.0).clear();
    }
    fn take(&self) -> Vec<f32> {
        std::mem::take(&mut *lock(&self.0))
    }
}

/// Capture a process tree for `dur` and return what was heard.
fn listen_to_tree(pid: u32, dur: Duration) -> Result<Vec<f32>, String> {
    let collector = Collector::default();
    let c = collector.clone();
    let started = Instant::now();
    let worker = std::thread::spawn(move || {
        audio::capture_loop(pid, &mut |s| c.push(s), &|| started.elapsed() >= dur)
            .map_err(|e| e.to_string())
    });
    let stats = worker.join().map_err(|_| "capture thread crashed".to_string())??;
    if stats.lost > 0 {
        return Err(format!("capture lost audio {} times", stats.lost));
    }
    Ok(collector.take())
}

struct Report {
    text: String,
    failed: bool,
}

impl Report {
    fn line(&mut self, verdict: &str, name: &str, detail: &str) {
        let _ = writeln!(self.text, "{verdict:5} {name}: {detail}");
        if verdict == "FAIL" {
            self.failed = true;
        }
    }
    fn check(&mut self, name: &str, ok: bool, detail: &str) {
        self.line(if ok { "PASS" } else { "FAIL" }, name, detail);
    }
}

/// 1. Mix -> VB-Cable -> record "CABLE Output": does our audio arrive clean?
fn test_cable_round_trip(report: &mut Report) {
    const NAME: &str = "mix reaches CABLE Output";
    const FREQ: f32 = 1000.0;
    let cable_out = match (
        audio::find_device("CABLE Input", Direction::Render),
        audio::find_device("CABLE Output", Direction::Capture),
    ) {
        (Ok(Some(_)), Ok(Some(o))) => o,
        _ => {
            report.line("FAIL", NAME, "VB-Cable devices not found");
            return;
        }
    };

    let mixer = Arc::new(Mixer::new());
    let stream = mixer.add();
    let stop = Arc::new(AtomicBool::new(false));

    // Feed a steady tone into the mixer in real time, like a capture would.
    let (feed_stream, feed_stop) = (stream.clone(), stop.clone());
    let feeder = std::thread::spawn(move || {
        let started = Instant::now();
        let mut pushed = 0u64;
        while !feed_stop.load(Ordering::Relaxed) {
            let due = (started.elapsed().as_secs_f64() * SR as f64) as u64;
            if due > pushed {
                feed_stream.push(&sine(FREQ, pushed, (due - pushed) as usize));
                pushed = due;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    });

    let (render_mixer, render_stop) = (mixer.clone(), stop.clone());
    let renderer = std::thread::spawn(move || {
        let _ = initialize_mta();
        audio::pro_audio_priority();
        // Device handles belong to the thread that uses them.
        let cable_in = audio::find_device("CABLE Input", Direction::Render)
            .map_err(|e| e.to_string())?
            .ok_or("CABLE Input disappeared")?;
        let stats = audio::RenderStats::default();
        audio::render_to(&cable_in, &render_mixer, &|| render_stop.load(Ordering::Relaxed), &|| {}, &stats)
            .map(|_| stats.summary())
            .map_err(|e| e.to_string())
    });

    std::thread::sleep(Duration::from_secs(1));
    let collector = Collector::default();
    let c = collector.clone();
    let recorded = (|| -> audio::Res<audio::CaptureStats> {
        let mut client = cable_out.get_iaudioclient()?;
        let mode = StreamMode::EventsShared {
            autoconvert: true,
            buffer_duration_hns: audio::CAPTURE_BUFFER_HNS,
        };
        client.initialize_client(&audio::format(), Direction::Capture, mode, None)?;
        let started = Instant::now();
        audio::pump_capture(&client, &mut |s| c.push(s), &|| {
            started.elapsed() >= Duration::from_secs(8)
        })
    })();
    stop.store(true, Ordering::Relaxed);
    let _ = feeder.join();
    let render_result = renderer.join().unwrap_or_else(|_| Err("render thread crashed".into()));

    let recorder = match recorded {
        Ok(stats) => stats,
        Err(e) => {
            report.line("FAIL", NAME, &format!("could not record CABLE Output: {e}"));
            return;
        }
    };
    let render_summary = match render_result {
        Ok(summary) => summary,
        Err(e) => {
            report.line("FAIL", NAME, &format!("could not play into CABLE Input: {e}"));
            return;
        }
    };
    let samples = collector.take();
    let level = tone_level(&samples, FREQ, SR);
    // The tone should be steady: compare 100 ms slices.
    let window = SAMPLE_RATE / 10;
    // The first half second is left out: a recording takes a moment to
    // settle, more on some runs than others.
    let levels: Vec<f32> =
        samples.chunks_exact(window).skip(5).map(|w| tone_level(w, FREQ, SR)).collect();
    let weakest = levels.iter().copied().fold(f32::MAX, f32::min);
    let weak: Vec<String> = levels
        .iter()
        .enumerate()
        .filter(|(_, l)| **l < 0.8 * level)
        .map(|(i, l)| format!("#{i}={l:.3}"))
        .collect();
    let weak_slices = weak.len();
    let stats = stream.stats();
    report.check(
        NAME,
        level > HEARD && stats.underruns == 0 && stats.trims == 0 && weak_slices == 0,
        &format!(
            "tone level {level:.3} (sent {TONE_AMPLITUDE}), weakest 100 ms slice {weakest:.3}, \
             {weak_slices}/{} slices weak {weak:?}; mixer {stats:?}; {render_summary}; \
             recorder lost audio {} times",
            levels.len(),
            recorder.lost
        ),
    );
}

/// Pull both mixes in real time into collectors, standing in for the devices.
fn spawn_fake_output(shared: Arc<Shared>, main: Collector, music: Collector) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let started = Instant::now();
        let mut pulled = 0u64;
        let mut block = Vec::new();
        while !shared.quit.load(Ordering::Relaxed) {
            let due = (started.elapsed().as_secs_f64() * SR as f64) as u64;
            if due > pulled {
                for (mixer, collector) in [(&shared.mixer, &main), (&shared.music_mixer, &music)] {
                    block.clear();
                    block.resize((due - pulled) as usize * CHANNELS, 0.0);
                    mixer.mix(&mut block);
                    collector.push(&block);
                }
                pulled = due;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    })
}

/// Loopback-record a playback device: what a streaming app's "Audio Output
/// Capture" of that device would get.
fn record_playback_device(music: bool, dur: Duration) -> Result<Vec<f32>, String> {
    let _ = initialize_mta();
    let found = if music { audio::find_music_device() } else { audio::find_device("CABLE Input", Direction::Render) };
    let device = found.map_err(|e| e.to_string())?.ok_or("device not found")?;
    let collector = Collector::default();
    let c = collector.clone();
    let mut client = device.get_iaudioclient().map_err(|e| e.to_string())?;
    let mode = StreamMode::EventsShared { autoconvert: true, buffer_duration_hns: audio::CAPTURE_BUFFER_HNS };
    client
        .initialize_client(&audio::format(), Direction::Capture, mode, None)
        .map_err(|e| e.to_string())?;
    let started = Instant::now();
    audio::pump_capture(&client, &mut |s| c.push(s), &|| started.elapsed() >= dur).map_err(|e| e.to_string())?;
    Ok(collector.take())
}

/// Can both of VB-Cable's playback devices be open at once, in either order?
fn probe_two_devices(report: &mut Report) {
    let open = |music: bool, stop: Arc<AtomicBool>| {
        let (tx, rx) = std::sync::mpsc::channel::<String>();
        let handle = std::thread::spawn(move || {
            let _ = initialize_mta();
            let found = if music { audio::find_music_device() } else { audio::find_device("CABLE Input", Direction::Render) };
            let result = (|| -> Result<(), String> {
                let device = found.map_err(|e| e.to_string())?.ok_or("not found")?;
                let mixer = Mixer::new();
                let stats = audio::RenderStats::default();
                let started = tx.clone();
                audio::render_to(&device, &mixer, &|| stop.load(Ordering::Relaxed), &move || {
                    let _ = started.send("started".into());
                }, &stats)
                .map_err(|e| e.to_string())
            })();
            if let Err(e) = result {
                let _ = tx.send(e);
            }
        });
        let said = rx.recv_timeout(Duration::from_secs(5)).unwrap_or_else(|_| "no answer".into());
        (handle, said)
    };
    let tonegen = procs::snapshot().values().any(|p| p.name == "tonegen.exe");
    let mut lines = vec![format!("tonegen running: {tonegen}")];
    for order in [[false, true], [true, false]] {
        let stop = Arc::new(AtomicBool::new(false));
        let mut handles = Vec::new();
        for music in order {
            let (handle, said) = open(music, stop.clone());
            lines.push(format!("{}: {said}", if music { "music" } else { "main" }));
            handles.push(handle);
        }
        for music in order {
            let heard = record_playback_device(music, Duration::from_millis(500)).map(|v| v.len());
            lines.push(format!("listen {}: {heard:?}", if music { "music" } else { "main" }));
        }
        stop.store(true, Ordering::Relaxed);
        for h in handles {
            let _ = h.join();
        }
        lines.push("--".into());
        std::thread::sleep(Duration::from_secs(1));
    }
    report.line("INFO", "opening both devices", &lines.join("; "));
}

/// The two mixes go to two devices. Does each device carry only its own mix,
/// as a streaming app capturing that device would hear it?
fn test_two_devices(report: &mut Report) {
    const NAME: &str = "main and music devices stay separate";
    const MAIN_FREQ: f32 = 1000.0;
    const MUSIC_FREQ: f32 = 700.0;
    let stop = Arc::new(AtomicBool::new(false));
    let mut threads = Vec::new();
    for (music, freq) in [(false, MAIN_FREQ), (true, MUSIC_FREQ)] {
        let mixer = Arc::new(Mixer::new());
        let stream = mixer.add();
        let feed_stop = stop.clone();
        threads.push(std::thread::spawn(move || {
            let started = Instant::now();
            let mut pushed = 0u64;
            while !feed_stop.load(Ordering::Relaxed) {
                let due = (started.elapsed().as_secs_f64() * SR as f64) as u64;
                if due > pushed {
                    stream.push(&sine(freq, pushed, (due - pushed) as usize));
                    pushed = due;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            Ok(())
        }));
        let render_stop = stop.clone();
        threads.push(std::thread::spawn(move || {
            let _ = initialize_mta();
            let found = if music { audio::find_music_device() } else { audio::find_device("CABLE Input", Direction::Render) };
            let device = found.map_err(|e| e.to_string())?.ok_or("playback device not found")?;
            let stats = audio::RenderStats::default();
            audio::render_to(&device, &mixer, &|| render_stop.load(Ordering::Relaxed), &|| {}, &stats)
                .map_err(|e| e.to_string())
        }));
    }
    std::thread::sleep(Duration::from_secs(1));
    let listeners: Vec<_> = [false, true]
        .into_iter()
        .map(|music| std::thread::spawn(move || record_playback_device(music, Duration::from_secs(3))))
        .collect();
    let heard: Vec<Result<Vec<f32>, String>> =
        listeners.into_iter().map(|t| t.join().unwrap_or_else(|_| Err("listener crashed".into()))).collect();
    stop.store(true, Ordering::Relaxed);
    let play_errors: Vec<String> = threads
        .into_iter()
        .filter_map(|t| t.join().unwrap_or_else(|_| Err("thread crashed".to_string())).err())
        .collect();
    match (&heard[0], &heard[1]) {
        (Ok(main), Ok(music)) if play_errors.is_empty() => {
            let level = |samples: &[f32], freq| tone_level(samples, freq, SR);
            let (main_own, main_other) = (level(main, MAIN_FREQ), level(main, MUSIC_FREQ));
            let (music_own, music_other) = (level(music, MUSIC_FREQ), level(music, MAIN_FREQ));
            report.check(
                NAME,
                main_own > HEARD && music_own > HEARD && main_other < SILENT && music_other < SILENT,
                &format!(
                    "main device: main tone {main_own:.3}, music tone {main_other:.4}; \
                     music device: music tone {music_own:.3}, main tone {music_other:.4}"
                ),
            );
        }
        _ => report.line("FAIL", NAME, &format!("heard {:?}, playing {play_errors:?}", heard.iter().map(|h| h.as_ref().map(|v| v.len())).collect::<Vec<_>>())),
    }
}

/// 2 and 3. A separate app playing a 440 Hz tone: heard when unticked,
/// silent when ticked as music.
fn test_music_exclusion(report: &mut Report) {
    const FREQ: f32 = 440.0;
    let table = procs::snapshot();
    let Some(tonegen) = table.values().find(|p| p.name == "tonegen.exe") else {
        report.line("SKIP", "per-app capture hears another app", "tonegen.exe is not running");
        report.line("SKIP", "unticked app reaches the mix", "tonegen.exe is not running");
        report.line("SKIP", "ticked app is kept out of the mix", "tonegen.exe is not running");
        return;
    };

    match listen_to_tree(tonegen.pid, Duration::from_secs(2)) {
        Ok(samples) => {
            let level = tone_level(&samples, FREQ, SR);
            report.check(
                "per-app capture hears another app",
                level > HEARD,
                &format!("tone level {level:.3} from {} samples", samples.len()),
            );
        }
        Err(e) => report.line("FAIL", "per-app capture hears another app", &e),
    }

    // Run the real capture manager. The output name matches no device, so
    // apps playing on VB-Cable (the only device on a build machine) count
    // as ordinary apps.
    let config = Config { output_device: "(self-test: none)".into(), ..Config::default() };
    let shared = Arc::new(Shared::new(config, PathBuf::new()));
    // Stand in for a music device, so the music mix is exercised too.
    lock(&shared.status).music_output = audio::Output::Ok;
    let manager_shared = shared.clone();
    let manager = std::thread::spawn(move || audio::manager_loop(manager_shared));
    let collector = Collector::default();
    let music_collector = Collector::default();
    let output = spawn_fake_output(shared.clone(), collector.clone(), music_collector.clone());

    std::thread::sleep(Duration::from_secs(2));
    collector.clear();
    std::thread::sleep(Duration::from_secs(3));
    let samples = collector.take();
    let level = tone_level(&samples, FREQ, SR);
    let status = lock(&shared.status).clone();
    report.check(
        "unticked app reaches the mix",
        level > HEARD && status.captured.contains("tonegen.exe"),
        &format!("tone level {level:.3}, capturing {:?}", status.captured),
    );

    lock(&shared.config).toggle_music("tonegen.exe");
    manager.thread().unpark();
    std::thread::sleep(Duration::from_millis(1500));
    collector.clear();
    music_collector.clear();
    std::thread::sleep(Duration::from_secs(3));
    let samples = collector.take();
    let music_level = tone_level(&music_collector.take(), FREQ, SR);
    let level = tone_level(&samples, FREQ, SR);
    let peak = samples.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    let status = lock(&shared.status).clone();
    report.check(
        "ticked app is kept out of the mix",
        level < SILENT && !status.captured.contains("tonegen.exe"),
        &format!("tone level {level:.4}, loudest sample {peak:.4}, capturing {:?}", status.captured),
    );

    report.check(
        "ticked app goes to the music mix",
        music_level > HEARD && status.music_captured.contains("tonegen.exe"),
        &format!("tone level {music_level:.3}, capturing for music {:?}", status.music_captured),
    );

    shared.quit.store(true, Ordering::Relaxed);
    manager.thread().unpark();
    let _ = manager.join();
    let _ = output.join();
}

/// 4. What exactly does "a process and everything it started" cover?
/// Each case plays a tone from a process related to this one in a different
/// way and listens to this process's capture. The capture rules in plan.rs
/// depend on every one of these answers, so a change in any of them fails.
fn test_tree_semantics(report: &mut Report) {
    const FREQ: f32 = 660.0;
    let Ok(exe) = std::env::current_exe() else { return };
    let me = std::process::id();
    let freq = FREQ.to_string();

    // (description, arguments, started before the capture?, expected heard?)
    let cases: [(&str, [&str; 4], bool, bool); 5] = [
        ("includes a child started before the capture", ["--tone", "4", &freq, "0"], true, true),
        ("includes a child started during the capture", ["--tone", "4", &freq, "0"], false, true),
        (
            "excludes a grandchild (parent still running) started before the capture",
            ["--tone-orphan", "4", &freq, "4.5"],
            true,
            false,
        ),
        (
            "excludes a grandchild (parent still running) started during the capture",
            ["--tone-orphan", "4", &freq, "4.5"],
            false,
            false,
        ),
        (
            "excludes a grandchild whose parent exited",
            ["--tone-orphan", "4", &freq, "0"],
            true,
            false,
        ),
    ];

    for (what, args, before, expect_heard) in cases {
        let spawn = || std::process::Command::new(&exe).args(args).spawn();
        let heard: Result<f32, String> = if before {
            match spawn() {
                Ok(_) => {
                    std::thread::sleep(Duration::from_millis(1500));
                    listen_to_tree(me, Duration::from_secs(2)).map(|s| tone_level(&s, FREQ, SR))
                }
                Err(e) => Err(e.to_string()),
            }
        } else {
            let collector = Collector::default();
            let c = collector.clone();
            let started = Instant::now();
            let listener = std::thread::spawn(move || {
                audio::capture_loop(me, &mut |s| c.push(s), &|| {
                    started.elapsed() >= Duration::from_secs(5)
                })
                .map_err(|e| e.to_string())
            });
            std::thread::sleep(Duration::from_secs(1));
            let spawned = spawn().map_err(|e| e.to_string());
            let result = listener.join().unwrap_or_else(|_| Err("capture thread crashed".into()));
            let samples = collector.take();
            // Listen to seconds 2.5 to 4, when the tone is certainly playing.
            let (from, to) = (SAMPLE_RATE * 5 / 2, SAMPLE_RATE * 4);
            match (spawned, result) {
                (Err(e), _) | (_, Err(e)) => Err(e),
                _ if samples.len() < to => Err("too little audio captured".to_string()),
                _ => Ok(tone_level(&samples[from..to], FREQ, SR)),
            }
        };
        // Let the tone and any lingering parent finish before the next case.
        std::thread::sleep(Duration::from_secs(3));

        let name = format!("capturing a process {what}");
        match heard {
            Ok(level) => {
                let ok = if expect_heard { level > HEARD } else { level < SILENT };
                report.check(&name, ok, &format!("tone level {level:.4}"));
            }
            Err(e) => report.line("FAIL", &name, &format!("could not test: {e}")),
        }
    }
}

/// Restart Windows' sound service under a running capture and output, as
/// happens around sleep and driver changes. Both must come back unaided.
fn test_sound_restart(report: &mut Report) {
    const APP: &str = "captured app is heard again after a sound restart";
    const OUT: &str = "output plays again after a sound restart";
    const APP_FREQ: f32 = 440.0;
    const OUT_FREQ: f32 = 1000.0;
    let table = procs::snapshot();
    let Some(pid) = table.values().find(|p| p.name == "tonegen.exe").map(|p| p.pid) else {
        report.line("FAIL", APP, "tonegen.exe is not running");
        return;
    };
    let config = Config { output_device: "(self-test: none)".into(), ..Config::default() };
    let shared = Arc::new(Shared::new(config, PathBuf::new()));
    let manager_shared = shared.clone();
    let manager = std::thread::spawn(move || audio::manager_loop(manager_shared));
    let collector = Collector::default();
    let output = spawn_fake_output(shared.clone(), collector.clone(), Collector::default());

    let out_shared = Arc::new(Shared::new(Config::default(), PathBuf::new()));
    let stream = out_shared.mixer.add();
    let out_stream = stream.clone();
    let notes = std::cell::RefCell::new(Vec::<String>::new());
    let feed = out_shared.clone();
    let feeder = std::thread::spawn(move || {
        let (started, mut pushed) = (Instant::now(), 0u64);
        while !feed.quit.load(Ordering::Relaxed) {
            let due = (started.elapsed().as_secs_f64() * SR as f64) as u64;
            if due > pushed {
                stream.push(&sine(OUT_FREQ, pushed, (due - pushed) as usize));
                pushed = due;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    });
    let render_shared = out_shared.clone();
    let render = std::thread::spawn(move || audio::render_loop(render_shared, false));

    let measure = || {
        collector.clear();
        let recorded = record_playback_device(false, Duration::from_secs(3));
        let app = tone_level(&collector.take(), APP_FREQ, SR);
        let device = recorded.clone().unwrap_or_default();
        // Slice by slice: a break in the tone would cancel out over 3 s.
        let slices: Vec<String> = device
            .chunks_exact(SAMPLE_RATE / 5)
            .map(|w| format!("{:.2}", tone_level(w, OUT_FREQ, SR)))
            .collect();
        notes.borrow_mut().push(format!(
            "device: whole {:.3}, 200 ms slices [{}], error {:?}, output {:?}, {:?}, {}",
            tone_level(&device, OUT_FREQ, SR),
            slices.join(" "),
            recorded.err(),
            lock(&out_shared.status).output,
            out_stream.stats(),
            out_shared.render_stats.summary(),
        ));
        (app, tone_level(&device, OUT_FREQ, SR))
    };
    std::thread::sleep(Duration::from_secs(3));
    let before = measure();
    let service = |verb| crate::win::cable::run_hidden("net.exe", &[verb, "audiosrv", "/y"]).map(|_| ());
    let (stopped, began) = (service("stop"), service("start"));
    std::thread::sleep(Duration::from_secs(15));
    let after = measure();
    std::thread::sleep(Duration::from_secs(5));
    let _ = measure();
    for (when, note) in ["before", "15 s after", "23 s after"].iter().zip(notes.borrow().iter()) {
        report.line("INFO", &format!("sound restart, {when}"), note);
    }
    let same_app = procs::snapshot().contains_key(&pid);
    let restarted = stopped.is_ok() && began.is_ok() && same_app;
    let detail = |b: f32, a: f32| {
        format!("before {b:.3}, after {a:.3}; stop {stopped:?}, start {began:?}, same app still running {same_app}")
    };
    report.check(APP, restarted && before.0 > HEARD && after.0 > HEARD, &detail(before.0, after.0));
    report.check(OUT, restarted && before.1 > HEARD && after.1 > HEARD, &detail(before.1, after.1));
    shared.quit.store(true, Ordering::Relaxed);
    out_shared.quit.store(true, Ordering::Relaxed);
    manager.thread().unpark();
    for t in [manager, output, feeder, render] {
        let _ = t.join();
    }
}

pub fn run(out_path: &str) {
    let _ = initialize_mta();
    let mut report = Report { text: String::new(), failed: false };
    let _ = writeln!(report.text, "one thing {} self-test", env!("CARGO_PKG_VERSION"));
    test_cable_round_trip(&mut report);
    test_music_exclusion(&mut report);
    test_tree_semantics(&mut report);
    // Last, because it moves the default device the tests above play on.
    match crate::win::defaults::switch_test() {
        Ok(detail) => report.check("default device can be put back", true, &detail),
        Err(detail) => report.check("default device can be put back", false, &detail),
    }
    // Only with a second virtual cable installed for the music mix.
    let music_device = matches!(audio::find_music_device(), Ok(Some(_)));
    if music_device {
        probe_two_devices(&mut report);
        test_two_devices(&mut report);
    }
    // Very last: it renames the devices.
    let (done, hidden) = audio::name_cable_devices(true);
    std::thread::sleep(Duration::from_secs(1));
    let names = |d| audio::device_names(d).unwrap_or_default();
    let (playback, recording) = (names(Direction::Render), names(Direction::Capture));
    let has = |list: &[String], start: &str| list.iter().any(|n| n.starts_with(&format!("{start} (")));
    report.check(
        "virtual devices get clear names",
        done && hidden.is_some()
            && [&playback, &recording].iter().all(|l| {
                has(l, audio::MAIN_NAME) && (!music_device || has(l, audio::MUSIC_NAME)) && l.len() == 1 + music_device as usize
            }),
        &format!("playback {playback:?}, recording {recording:?}"),
    );
    let name_of = |d: audio::Res<Option<wasapi::Device>>| d.ok().flatten().and_then(|d| d.get_friendlyname().ok()).unwrap_or_default();
    let main = name_of(audio::find_device("CABLE Input", Direction::Render));
    let music = name_of(audio::find_music_device());
    report.check(
        "renamed devices are still found",
        main.starts_with(audio::MAIN_NAME) && (!music_device || music.starts_with(audio::MUSIC_NAME)),
        &format!("main '{main}', music '{music}'"),
    );
    audio::restore_cable_names(hidden.as_deref());
    std::thread::sleep(Duration::from_secs(1));
    let (playback, recording) = (names(Direction::Render), names(Direction::Capture));
    report.check(
        "names can be put back",
        has(&playback, "CABLE Input")
            && has(&playback, "CABLE In 16ch")
            && (!music_device || has(&playback, "Hi-Fi Cable Input"))
            && has(&recording, "CABLE Output"),
        &format!("playback {playback:?}, recording {recording:?}"),
    );
    test_sound_restart(&mut report);
    let _ = writeln!(report.text, "{}", if report.failed { "RESULT: FAILED" } else { "RESULT: ok" });
    print!("{}", report.text);
    let _ = std::fs::write(out_path, &report.text);
    std::process::exit(if report.failed { 1 } else { 0 });
}
