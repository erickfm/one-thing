//! Mixes several captured app streams into one output stream.
//!
//! Every stream is 48 kHz stereo f32, interleaved. Each capture thread pushes
//! into its own [`StreamBuf`]; the render thread pulls a mixed block from the
//! [`Mixer`] whenever the output device asks for more audio.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

pub const CHANNELS: usize = 2;
pub const SAMPLE_RATE: usize = 48_000;

/// Samples a stream must hold before it starts playing (20 ms). This absorbs
/// the timing jitter between a capture thread and the render thread.
const PRIME_SAMPLES: usize = SAMPLE_RATE / 50 * CHANNELS;
/// If a stream backs up past this (200 ms) the oldest audio is dropped so the
/// stream cannot drift further and further behind.
const MAX_SAMPLES: usize = SAMPLE_RATE / 5 * CHANNELS;

#[derive(Default)]
struct Inner {
    queue: VecDeque<f32>,
    primed: bool,
}

/// One captured app's audio, waiting to be mixed.
#[derive(Default)]
pub struct StreamBuf {
    inner: Mutex<Inner>,
}

impl StreamBuf {
    pub fn new() -> Self {
        Self::default()
    }

    /// Add captured samples (interleaved stereo).
    pub fn push(&self, samples: &[f32]) {
        let mut inner = self.inner.lock().unwrap();
        inner.queue.extend(samples.iter().copied());
        if inner.queue.len() > MAX_SAMPLES {
            let drop = inner.queue.len() - PRIME_SAMPLES;
            inner.queue.drain(..drop);
        }
    }

    /// Add this stream's next samples onto `out`. A stream that has run dry
    /// contributes silence and waits to refill before it plays again.
    pub fn mix_into(&self, out: &mut [f32]) {
        let mut inner = self.inner.lock().unwrap();
        if !inner.primed {
            if inner.queue.len() < PRIME_SAMPLES {
                return;
            }
            inner.primed = true;
        }
        let n = out.len().min(inner.queue.len());
        for (dst, src) in out.iter_mut().zip(inner.queue.drain(..n)) {
            *dst += src;
        }
        if n < out.len() {
            inner.primed = false;
        }
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.inner.lock().unwrap().queue.len()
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
        self.streams.lock().unwrap().push(buf.clone());
        buf
    }

    pub fn remove(&self, buf: &Arc<StreamBuf>) {
        self.streams.lock().unwrap().retain(|b| !Arc::ptr_eq(b, buf));
    }

    /// Fill `out` with the mix of all streams, limited to [-1, 1].
    pub fn mix(&self, out: &mut [f32]) {
        out.fill(0.0);
        let streams = self.streams.lock().unwrap();
        for stream in streams.iter() {
            stream.mix_into(out);
        }
        for sample in out.iter_mut() {
            *sample = sample.clamp(-1.0, 1.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_waits_until_primed() {
        let buf = StreamBuf::new();
        buf.push(&vec![0.5; PRIME_SAMPLES - 2]);
        let mut out = vec![0.0; 8];
        buf.mix_into(&mut out);
        assert!(out.iter().all(|s| *s == 0.0));

        buf.push(&[0.5; 2]);
        buf.mix_into(&mut out);
        assert!(out.iter().all(|s| *s == 0.5));
    }

    #[test]
    fn underrun_gives_silence_then_reprimes() {
        let buf = StreamBuf::new();
        buf.push(&vec![0.25; PRIME_SAMPLES]);
        let mut out = vec![0.0; PRIME_SAMPLES + 4];
        buf.mix_into(&mut out);
        assert_eq!(out[PRIME_SAMPLES - 1], 0.25);
        assert_eq!(out[PRIME_SAMPLES], 0.0);

        // A few samples are not enough to start again.
        buf.push(&[0.25; 4]);
        let mut out = vec![0.0; 4];
        buf.mix_into(&mut out);
        assert!(out.iter().all(|s| *s == 0.0));
    }

    #[test]
    fn backlog_is_trimmed() {
        let buf = StreamBuf::new();
        buf.push(&vec![0.1; MAX_SAMPLES + 2]);
        assert_eq!(buf.len(), PRIME_SAMPLES);
    }

    #[test]
    fn mixer_sums_and_limits() {
        let mixer = Mixer::new();
        let a = mixer.add();
        let b = mixer.add();
        a.push(&vec![0.75; PRIME_SAMPLES]);
        b.push(&vec![0.75; PRIME_SAMPLES]);
        let mut out = vec![9.0; 4];
        mixer.mix(&mut out);
        assert!(out.iter().all(|s| *s == 1.0));

        mixer.remove(&a);
        let mut out = vec![9.0; 4];
        mixer.mix(&mut out);
        assert!(out.iter().all(|s| *s == 0.75));
    }

    #[test]
    fn empty_mixer_is_silent() {
        let mixer = Mixer::new();
        let mut out = vec![9.0; 4];
        mixer.mix(&mut out);
        assert!(out.iter().all(|s| *s == 0.0));
    }
}
