//! Settings saved between runs.

use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Config {
    /// Exe names (lower case) treated as music and kept out of the mix.
    pub music: BTreeSet<String>,
    /// Exe names never captured and never listed. The streaming app is here
    /// because its own sources already reach both tracks.
    pub ignore: BTreeSet<String>,
    /// The start of the playback device name the mix is sent to.
    pub output_device: String,
    /// Whether the user has been asked about installing VB-Cable.
    pub asked_cable: bool,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            music: BTreeSet::new(),
            ignore: [
                "streamlabs obs.exe",
                "streamlabs desktop.exe",
                "obs64.exe",
                "obs32.exe",
                "obs.exe",
            ]
            .iter()
            .map(|s| s.to_string())
            .collect(),
            output_device: "CABLE Input".to_string(),
            asked_cable: false,
        }
    }
}

impl Config {
    pub fn load(path: &Path) -> Config {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let text = serde_json::to_string_pretty(self).expect("config serializes");
        std::fs::write(path, text)
    }

    /// Tick or untick an app as music.
    pub fn toggle_music(&mut self, name: &str) {
        let name = name.to_lowercase();
        if !self.music.remove(&name) {
            self.music.insert(name);
        }
    }
}

/// The folder the program installs itself and keeps its files in.
pub fn data_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("one thing")
}

/// `spotify.exe` -> `Spotify`.
pub fn display_name(exe: &str) -> String {
    let stem = exe.strip_suffix(".exe").unwrap_or(exe);
    let mut chars = stem.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toggle_adds_then_removes() {
        let mut c = Config::default();
        c.toggle_music("Spotify.exe");
        assert!(c.music.contains("spotify.exe"));
        c.toggle_music("spotify.exe");
        assert!(c.music.is_empty());
    }

    #[test]
    fn round_trips_and_tolerates_missing_fields() {
        let dir = std::env::temp_dir().join(format!("one-thing-test-{}", std::process::id()));
        let path = dir.join("config.json");
        let mut c = Config::default();
        c.toggle_music("tidal.exe");
        c.save(&path).unwrap();
        assert_eq!(Config::load(&path), c);

        std::fs::write(&path, r#"{"music":["spotify.exe"]}"#).unwrap();
        let loaded = Config::load(&path);
        assert!(loaded.music.contains("spotify.exe"));
        assert_eq!(loaded.output_device, "CABLE Input");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn missing_or_broken_file_gives_defaults() {
        let path = std::env::temp_dir().join("one-thing-does-not-exist.json");
        assert_eq!(Config::load(&path), Config::default());
    }

    #[test]
    fn display_names() {
        assert_eq!(display_name("spotify.exe"), "Spotify");
        assert_eq!(display_name("TIDAL"), "TIDAL");
    }
}
