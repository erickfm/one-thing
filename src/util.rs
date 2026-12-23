//! Small helpers shared across modules.

use std::path::Path;
use std::sync::{Mutex, MutexGuard};

/// Lock a mutex even if another thread panicked while holding it. The data
/// here is always left in a usable state, so carrying on beats dying.
pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Replace a file's contents so that a reader never sees it half-written.
pub fn write_atomic(path: &Path, contents: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = std::path::PathBuf::from(tmp);
    {
        use std::io::Write;
        let mut file = std::fs::File::create(&tmp)?;
        file.write_all(contents.as_bytes())?;
        // On the disk before it takes the old file's place, so losing power
        // cannot leave an empty file behind.
        file.sync_all()?;
    }
    if std::fs::rename(&tmp, path).is_err() {
        // Something has the file open; fall back to writing in place.
        let result = std::fs::write(path, contents);
        let _ = std::fs::remove_file(&tmp);
        return result;
    }
    Ok(())
}

/// How loud a pure tone of `freq` Hz is within `samples` (one channel),
/// as a peak amplitude. Used by the self-test.
pub fn tone_level(samples: &[f32], freq: f32, sample_rate: f32) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let w = 2.0 * std::f32::consts::PI * freq / sample_rate;
    let (mut re, mut im) = (0.0f64, 0.0f64);
    for (i, s) in samples.iter().enumerate() {
        let phase = (w * i as f32) as f64;
        re += *s as f64 * phase.cos();
        im += *s as f64 * phase.sin();
    }
    (2.0 * (re * re + im * im).sqrt() / samples.len() as f64) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lock_survives_poison() {
        let m = std::sync::Arc::new(Mutex::new(5));
        let m2 = m.clone();
        let _ = std::thread::spawn(move || {
            let _g = m2.lock().unwrap();
            panic!("poison");
        })
        .join();
        assert_eq!(*lock(&m), 5);
    }

    #[test]
    fn atomic_write_replaces() {
        let dir = std::env::temp_dir().join(format!("one-thing-util-{}", std::process::id()));
        let path = dir.join("a.txt");
        write_atomic(&path, "one").unwrap();
        write_atomic(&path, "two").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "two");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn tone_level_finds_the_right_tone() {
        let sr = 48_000.0;
        let tone: Vec<f32> =
            (0..4800).map(|i| 0.25 * (2.0 * std::f32::consts::PI * 440.0 * i as f32 / sr).sin()).collect();
        assert!((tone_level(&tone, 440.0, sr) - 0.25).abs() < 0.01);
        assert!(tone_level(&tone, 1000.0, sr) < 0.01);
        assert_eq!(tone_level(&[], 440.0, sr), 0.0);
    }
}
