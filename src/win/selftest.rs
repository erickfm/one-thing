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

/// `--tone <seconds> [freq]`: play a tone on the default playback device.
pub fn play_tone(secs: f32, freq: f32) -> audio::Res<()> {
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
    worker.join().map_err(|_| "capture thread crashed".to_string())??;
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
        audio::render_to(&cable_in, &render_mixer, &|| render_stop.load(Ordering::Relaxed), &|| {})
            .map_err(|e| e.to_string())
    });

    std::thread::sleep(Duration::from_secs(1));
    let collector = Collector::default();
    let c = collector.clone();
    let recorded = (|| -> audio::Res<u64> {
        let mut client = cable_out.get_iaudioclient()?;
        let mode = StreamMode::EventsShared { autoconvert: true, buffer_duration_hns: 0 };
        client.initialize_client(&audio::format(), Direction::Capture, mode, None)?;
        let started = Instant::now();
        audio::pump_capture(&client, &mut |s| c.push(s), &|| {
            started.elapsed() >= Duration::from_secs(8)
        })
    })();
    stop.store(true, Ordering::Relaxed);
    let _ = feeder.join();
    let render_result = renderer.join().unwrap_or_else(|_| Err("render thread crashed".into()));

    if let Err(e) = recorded {
        report.line("FAIL", NAME, &format!("could not record CABLE Output: {e}"));
        return;
    }
    if let Err(e) = render_result {
        report.line("FAIL", NAME, &format!("could not play into CABLE Input: {e}"));
        return;
    }
    let samples = collector.take();
    let level = tone_level(&samples, FREQ, SR);
    // The tone should be steady: compare 100 ms slices.
    let window = SAMPLE_RATE / 10;
    let levels: Vec<f32> = samples.chunks_exact(window).map(|w| tone_level(w, FREQ, SR)).collect();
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
             {weak_slices}/{} slices weak {weak:?}, {stats:?}",
            levels.len()
        ),
    );
}

/// Pull the mixer in real time into a collector, standing in for the cable.
fn spawn_fake_output(shared: Arc<Shared>, collector: Collector) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let started = Instant::now();
        let mut pulled = 0u64;
        let mut block = Vec::new();
        while !shared.quit.load(Ordering::Relaxed) {
            let due = (started.elapsed().as_secs_f64() * SR as f64) as u64;
            if due > pulled {
                block.resize((due - pulled) as usize * CHANNELS, 0.0);
                shared.mixer.mix(&mut block);
                collector.push(&block);
                pulled = due;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    })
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
    let manager_shared = shared.clone();
    let manager = std::thread::spawn(move || audio::manager_loop(manager_shared));
    let collector = Collector::default();
    let output = spawn_fake_output(shared.clone(), collector.clone());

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
    std::thread::sleep(Duration::from_secs(3));
    let samples = collector.take();
    let level = tone_level(&samples, FREQ, SR);
    let peak = samples.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    let status = lock(&shared.status).clone();
    report.check(
        "ticked app is kept out of the mix",
        level < SILENT && !status.captured.contains("tonegen.exe"),
        &format!("tone level {level:.4}, loudest sample {peak:.4}, capturing {:?}", status.captured),
    );

    shared.quit.store(true, Ordering::Relaxed);
    manager.thread().unpark();
    let _ = manager.join();
    let _ = output.join();
}

/// 4. Does capturing "a process and everything it started" include a
/// grandchild whose parent has exited? The plan's safety rules assume we
/// cannot tell, so this is reported for information.
fn test_orphan_semantics(report: &mut Report) {
    const FREQ: f32 = 660.0;
    let Ok(exe) = std::env::current_exe() else { return };
    let me = std::process::id();
    let spawn = |mode: &str, secs: &str| {
        std::process::Command::new(&exe).args([mode, secs, &FREQ.to_string()]).spawn()
    };

    // Control: a direct child must be heard, or the method proves nothing.
    let control = match spawn("--tone", "5") {
        Ok(mut child) => {
            std::thread::sleep(Duration::from_millis(1500));
            let heard = listen_to_tree(me, Duration::from_secs(2)).map(|s| tone_level(&s, FREQ, SR));
            let _ = child.wait();
            heard
        }
        Err(e) => Err(e.to_string()),
    };
    let control_level = match control {
        Ok(level) => level,
        Err(e) => {
            report.line("INFO", "tree capture includes a direct child", &format!("could not test: {e}"));
            return;
        }
    };
    report.check(
        "tree capture includes a direct child",
        control_level > HEARD,
        &format!("tone level {control_level:.3}"),
    );

    // The middle process exits immediately, orphaning the tone process.
    if let Ok(mut middle) = spawn("--tone-orphan", "5") {
        let _ = middle.wait();
        std::thread::sleep(Duration::from_millis(1500));
        match listen_to_tree(me, Duration::from_secs(2)) {
            Ok(samples) => {
                let level = tone_level(&samples, FREQ, SR);
                let answer = if level > HEARD {
                    "YES, it is still captured"
                } else if level < SILENT {
                    "NO, it is not captured"
                } else {
                    "UNCLEAR"
                };
                report.line(
                    "INFO",
                    "tree capture includes a grandchild whose parent exited",
                    &format!("{answer} (tone level {level:.4})"),
                );
            }
            Err(e) => report.line("INFO", "orphan test", &format!("could not test: {e}")),
        }
        std::thread::sleep(Duration::from_secs(3));
    }

    // The same, but the capture is already running when the grandchild
    // starts (its parent is alive for a moment, as with an app's updater).
    let collector = Collector::default();
    let c = collector.clone();
    let started = Instant::now();
    let listener = std::thread::spawn(move || {
        audio::capture_loop(me, &mut |s| c.push(s), &|| started.elapsed() >= Duration::from_secs(5))
            .map_err(|e| e.to_string())
    });
    std::thread::sleep(Duration::from_secs(1));
    if let Ok(mut middle) = spawn("--tone-orphan", "3.5") {
        let _ = middle.wait();
    }
    let result = listener.join().unwrap_or_else(|_| Err("capture thread crashed".into()));
    let samples = collector.take();
    // Listen to seconds 2.5 to 4, when the tone is certainly playing.
    let (from, to) = (SAMPLE_RATE * 5 / 2, SAMPLE_RATE * 4);
    match result {
        Ok(_) if samples.len() >= to => {
            let level = tone_level(&samples[from..to], FREQ, SR);
            let answer = if level > HEARD {
                "YES, it is captured"
            } else if level < SILENT {
                "NO, it is not captured"
            } else {
                "UNCLEAR"
            };
            report.line(
                "INFO",
                "running tree capture picks up a grandchild started through a short-lived parent",
                &format!("{answer} (tone level {level:.4})"),
            );
        }
        Ok(_) => report.line("INFO", "running-capture orphan test", "too little audio captured"),
        Err(e) => report.line("INFO", "running-capture orphan test", &format!("could not test: {e}")),
    }
    std::thread::sleep(Duration::from_secs(1));

    // Last case: the grandchild is already playing, and being captured,
    // when its parent exits. Is it dropped from the capture?
    let collector = Collector::default();
    let c = collector.clone();
    let started = Instant::now();
    let listener = std::thread::spawn(move || {
        audio::capture_loop(me, &mut |s| c.push(s), &|| started.elapsed() >= Duration::from_secs(7))
            .map_err(|e| e.to_string())
    });
    std::thread::sleep(Duration::from_millis(500));
    // Tone for 6 s; the middle process stays alive for the first 3 s.
    let middle = std::process::Command::new(&exe)
        .args(["--tone-orphan", "6", &FREQ.to_string(), "3"])
        .spawn();
    if let Ok(mut middle) = middle {
        let _ = middle.wait();
    }
    let result = listener.join().unwrap_or_else(|_| Err("capture thread crashed".into()));
    let samples = collector.take();
    // Parent alive: seconds 2 to 3. Parent gone: seconds 5 to 6.
    match result {
        Ok(_) if samples.len() >= SAMPLE_RATE * 6 => {
            let before = tone_level(&samples[SAMPLE_RATE * 2..SAMPLE_RATE * 3], FREQ, SR);
            let after = tone_level(&samples[SAMPLE_RATE * 5..SAMPLE_RATE * 6], FREQ, SR);
            let answer = if before < HEARD {
                "UNCLEAR, it was never captured"
            } else if after > HEARD {
                "NO, it stays in the capture"
            } else if after < SILENT {
                "YES, it is dropped"
            } else {
                "UNCLEAR"
            };
            report.line(
                "INFO",
                "a grandchild already being captured is dropped when its parent exits",
                &format!("{answer} (tone level {before:.4} with parent alive, {after:.4} after)"),
            );
        }
        Ok(_) => report.line("INFO", "late-orphan test", "too little audio captured"),
        Err(e) => report.line("INFO", "late-orphan test", &format!("could not test: {e}")),
    }
}

pub fn run(out_path: &str) {
    let _ = initialize_mta();
    let mut report = Report { text: String::new(), failed: false };
    let _ = writeln!(report.text, "one thing {} self-test", env!("CARGO_PKG_VERSION"));
    test_cable_round_trip(&mut report);
    test_music_exclusion(&mut report);
    test_orphan_semantics(&mut report);
    let _ = writeln!(report.text, "{}", if report.failed { "RESULT: FAILED" } else { "RESULT: ok" });
    print!("{}", report.text);
    let _ = std::fs::write(out_path, &report.text);
    std::process::exit(if report.failed { 1 } else { 0 });
}
