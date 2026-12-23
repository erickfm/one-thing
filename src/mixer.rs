//! Mixes several captured app streams into one output stream.
//!
//! Every stream is 48 kHz stereo f32, interleaved. Each capture thread pushes
//! into its own [`StreamBuf`]; the render thread pulls a mixed block from the
//! [`Mixer`] whenever the output device asks for more audio.
//!
//! Capture and output run on separate clocks, so each stream keeps a small
//! cushion of audio and nudges itself back toward it: one frame dropped when
//! it is running long, one frame repeated when it is running short. A single
//! frame is 1/48000 s, which is not audible.

use crate::util::lock;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

pub const CHANNELS: usize = 2;
pub const SAMPLE_RATE: usize = 48_000;

const MS: usize = SAMPLE_RATE / 1000 * CHANNELS;
/// Audio a stream must hold before it starts playing.
const PRIME_SAMPLES: usize = 40 * MS;
/// Below this cushion the stream is stretched by a frame per block.
const LOW_SAMPLES: usize = 20 * MS;
/// Above this cushion the stream is shortened by a frame per block.
const HIGH_SAMPLES: usize = 60 * MS;
/// A stream this far behind is cut back to the starting cushion in one go.
const MAX_SAMPLES: usize = 200 * MS;
/// Length of the fade used when a stream starts or runs dry.
const FADE_SAMPLES: usize = 5 * MS;

#[derive(Default)]
struct Inner {
    queue: VecDeque<f32>,
    primed: bool,
    /// Samples of fade-in still to apply.
    fade_in: usize,
}

/// Counters for spotting trouble in the log and the self-test.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Stats {
    /// Times the stream ran dry while playing.
    pub underruns: u64,
    /// Single frames dropped to catch up.
    pub dropped: u64,
    /// Single frames repeated to slow down.
    pub repeated: u64,
    /// Times a large backlog was thrown away.
    pub trims: u64,
}

/// One captured app's audio, waiting to be mixed.
#[derive(Default)]
pub struct StreamBuf {
    inner: Mutex<Inner>,
    underruns: AtomicU64,
    dropped: AtomicU64,
    repeated: AtomicU64,
    trims: AtomicU64,
}

impl StreamBuf {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn stats(&self) -> Stats {
        Stats {
            underruns: self.underruns.load(Ordering::Relaxed),
            dropped: self.dropped.load(Ordering::Relaxed),
            repeated: self.repeated.load(Ordering::Relaxed),
            trims: self.trims.load(Ordering::Relaxed),
        }
    }

    /// Add captured samples (interleaved stereo).
    pub fn push(&self, samples: &[f32]) {
        let mut inner = lock(&self.inner);
        inner.queue.extend(samples.iter().copied());
        if inner.queue.len() > MAX_SAMPLES {
            let drop = inner.queue.len() - PRIME_SAMPLES;
            inner.queue.drain(..drop);
            self.trims.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Throw away what piled up while nothing was playing the mix. Left to
    /// the one-frame nudges, a backlog takes up to a minute to work off.
    fn catch_up(&self) {
        let mut inner = lock(&self.inner);
        if inner.queue.len() > PRIME_SAMPLES {
            let drop = inner.queue.len() - PRIME_SAMPLES;
            inner.queue.drain(..drop);
        }
        // Start with the usual fade-in.
        inner.primed = false;
    }

    /// Add this stream's next samples onto `out` (whole frames). A stream
    /// that has run dry fades out, contributes silence, and waits to refill.
    pub fn mix_into(&self, out: &mut [f32]) {
        let want = out.len();
        let mut inner = lock(&self.inner);
        if !inner.primed {
            if inner.queue.len() < PRIME_SAMPLES {
                return;
            }
            inner.primed = true;
            inner.fade_in = FADE_SAMPLES;
        }

        if inner.queue.len() >= want + HIGH_SAMPLES {
            inner.queue.drain(..CHANNELS);
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
        let avail = inner.queue.len();

        if avail < want {
            // Underrun: play what is left, fading to silence.
            let fade = avail.min(FADE_SAMPLES);
            for (i, (dst, src)) in out.iter_mut().zip(inner.queue.drain(..)).enumerate() {
                let left = (avail - i) / CHANNELS;
                let gain = if fade == 0 || avail - i > fade {
                    1.0
                } else {
                    left as f32 / (fade / CHANNELS).max(1) as f32
                };
                *dst += src * gain;
            }
            inner.primed = false;
            inner.fade_in = 0;
            self.underruns.fetch_add(1, Ordering::Relaxed);
            return;
        }

        // Running short of cushion: play one frame twice.
        let stretch = avail - want < LOW_SAMPLES && want >= 2 * CHANNELS;
        let take = if stretch { want - CHANNELS } else { want };
        let mut fade_in = inner.fade_in;
        let mut last = [0.0f32; CHANNELS];
        for (i, (dst, src)) in out.iter_mut().zip(inner.queue.drain(..take)).enumerate() {
            let gain = if fade_in > 0 {
                let g = 1.0 - fade_in as f32 / FADE_SAMPLES as f32;
                // Step once per frame so both channels share a gain.
                if i % CHANNELS == CHANNELS - 1 {
                    fade_in = fade_in.saturating_sub(CHANNELS);
                }
                g
            } else {
                1.0
            };
            let v = src * gain;
            last[i % CHANNELS] = v;
            *dst += v;
        }
        inner.fade_in = fade_in;
        if stretch {
            for (dst, v) in out[take..].iter_mut().zip(last) {
                *dst += v;
            }
            self.repeated.fetch_add(1, Ordering::Relaxed);
        }
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        lock(&self.inner).queue.len()
    }
}

/// Keep the mix within [-1, 1] without the harsh edge of a hard clip.
fn soft_limit(x: f32) -> f32 {
    const KNEE: f32 = 0.8;
    let a = x.abs();
    if a <= KNEE {
        x
    } else {
        x.signum() * (KNEE + (1.0 - KNEE) * ((a - KNEE) / (1.0 - KNEE)).tanh())
    }
}

/// The set of streams currently being mixed.
#[derive(Default)]
pub struct Mixer {
    streams: Mutex<Vec<Arc<StreamBuf>>>,
}

impl Mixer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&self) -> Arc<StreamBuf> {
        let buf = Arc::new(StreamBuf::new());
        lock(&self.streams).push(buf.clone());
        buf
    }

    pub fn remove(&self, buf: &Arc<StreamBuf>) {
        lock(&self.streams).retain(|b| !Arc::ptr_eq(b, buf));
    }

    pub fn clear(&self) {
        lock(&self.streams).clear();
    }

    /// Call when an output starts playing the mix.
    pub fn catch_up(&self) {
        for stream in lock(&self.streams).iter() {
            stream.catch_up();
        }
    }

    /// Fill `out` with the mix of all streams.
    pub fn mix(&self, out: &mut [f32]) {
        out.fill(0.0);
        let streams = lock(&self.streams);
        for stream in streams.iter() {
            stream.mix_into(out);
        }
        for sample in out.iter_mut() {
            *sample = soft_limit(*sample);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BLOCK: usize = 10 * MS;

    #[test]
    fn a_backlog_from_before_the_output_started_is_dropped_at_once() {
        let mixer = Mixer::new();
        let stream = mixer.add();
        // Nothing played for a while: 150 ms is waiting, under the hard limit.
        stream.push(&vec![0.25; 150 * MS]);
        mixer.catch_up();
        let mut out = vec![0.0; BLOCK];
        for _ in 0..200 {
            mixer.mix(&mut out);
            stream.push(&vec![0.25; BLOCK]);
        }
        assert_eq!(stream.stats(), Stats::default());
        assert_eq!(stream.len(), PRIME_SAMPLES);
        assert!(out.iter().all(|s| (s - 0.25).abs() < 1e-6));
    }

    #[test]
    fn stream_waits_until_primed_then_fades_in() {
        let buf = StreamBuf::new();
        buf.push(&vec![0.5; PRIME_SAMPLES - 2]);
        let mut out = vec![0.0; BLOCK];
        buf.mix_into(&mut out);
        assert!(out.iter().all(|s| *s == 0.0));

        buf.push(&[0.5; 2]);
        buf.mix_into(&mut out);
        assert_eq!(out[0], 0.0, "starts from silence");
        assert!(out[FADE_SAMPLES / 2] > 0.0 && out[FADE_SAMPLES / 2] < 0.5);
        assert_eq!(out[BLOCK - 1], 0.5, "full level after the fade");
        assert_eq!(out[0], out[1], "both channels share a gain");
    }

    #[test]
    fn underrun_fades_out_then_reprimes() {
        let buf = StreamBuf::new();
        buf.push(&vec![0.25; PRIME_SAMPLES]);
        let mut out = vec![0.0; PRIME_SAMPLES + BLOCK];
        buf.mix_into(&mut out);
        assert_eq!(out[PRIME_SAMPLES / 2], 0.25);
        assert!(out[PRIME_SAMPLES - 2] < 0.25, "fades toward the end");
        assert_eq!(out[PRIME_SAMPLES], 0.0);
        assert_eq!(buf.stats().underruns, 1);

        // A little audio is not enough to start again.
        buf.push(&vec![0.25; BLOCK]);
        let mut out = vec![0.0; BLOCK];
        buf.mix_into(&mut out);
        assert!(out.iter().all(|s| *s == 0.0));
    }

    #[test]
    fn backlog_is_trimmed() {
        let buf = StreamBuf::new();
        buf.push(&vec![0.1; MAX_SAMPLES + 2]);
        assert_eq!(buf.len(), PRIME_SAMPLES);
        assert_eq!(buf.stats().trims, 1);
    }

    /// Feed and drain at the given rates and return the stats.
    fn run(push_per_block: usize, pull_per_block: usize, blocks: usize) -> (Stats, usize) {
        let buf = StreamBuf::new();
        buf.push(&vec![0.1; PRIME_SAMPLES]);
        let mut out = vec![0.0; pull_per_block];
        for _ in 0..blocks {
            buf.push(&vec![0.1; push_per_block]);
            out.fill(0.0);
            buf.mix_into(&mut out);
        }
        (buf.stats(), buf.len())
    }

    #[test]
    fn steady_stream_is_left_alone() {
        let (stats, len) = run(BLOCK, BLOCK, 2_000);
        assert_eq!(stats, Stats::default());
        assert_eq!(len, PRIME_SAMPLES);
    }

    #[test]
    fn fast_capture_is_absorbed_a_frame_at_a_time() {
        // Capture delivers one extra frame every block (0.2% fast).
        let (stats, len) = run(BLOCK + CHANNELS, BLOCK, 5_000);
        assert_eq!(stats.underruns, 0);
        assert_eq!(stats.trims, 0, "never needs the big jump");
        assert!(stats.dropped > 0);
        assert!(len <= HIGH_SAMPLES + BLOCK);
    }

    #[test]
    fn slow_capture_is_absorbed_a_frame_at_a_time() {
        // Capture delivers one frame too few every block (0.2% slow).
        let (stats, len) = run(BLOCK - CHANNELS, BLOCK, 5_000);
        assert_eq!(stats.underruns, 0, "never runs dry");
        assert!(stats.repeated > 0);
        assert!(len >= LOW_SAMPLES - BLOCK);
    }

    #[test]
    fn mixer_sums_and_limits() {
        let mixer = Mixer::new();
        let a = mixer.add();
        let b = mixer.add();
        a.push(&vec![0.75; PRIME_SAMPLES + BLOCK]);
        b.push(&vec![0.75; PRIME_SAMPLES + BLOCK]);
        let mut out = vec![9.0; BLOCK];
        mixer.mix(&mut out);
        let loud = out[BLOCK - 1];
        assert!(loud > 0.95 && loud <= 1.0, "1.5 is limited to just under 1, got {loud}");

        mixer.remove(&a);
        b.push(&vec![0.75; BLOCK]);
        let mut out = vec![9.0; BLOCK];
        mixer.mix(&mut out);
        assert_eq!(out[BLOCK - 1], 0.75, "quiet audio passes untouched");

        mixer.clear();
        mixer.mix(&mut out);
        assert!(out.iter().all(|s| *s == 0.0));
    }

    #[test]
    fn soft_limit_is_bounded_and_monotonic() {
        let mut prev = -2.0;
        for i in -400..=400 {
            let y = soft_limit(i as f32 / 100.0);
            assert!((-1.0..=1.0).contains(&y));
            assert!(y >= prev);
            prev = y;
        }
        assert_eq!(soft_limit(0.5), 0.5);
    }
}
