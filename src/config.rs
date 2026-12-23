//! Settings saved between runs.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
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
    /// Only send apps playing on Windows' default output device. Off by
    /// default: every app with audio goes to the mix, whatever it plays on.
    pub only_default_device: bool,
    /// Proper names of apps seen so far (`chrome.exe` -> `Google Chrome`),
    /// so a ticked app still reads well when it is not running.
    pub labels: BTreeMap<String, String>,
    /// True once this program has installed VB-Cable itself, so uninstall
    /// only offers to remove a cable that it put there.
    pub installed_cable: bool,
    /// The same for the second cable (Hi-Fi Cable), which carries the music.
    pub installed_music_cable: bool,
    /// The user has been asked once whether to install the second cable.
    pub asked_music_cable: bool,
    /// VB-Cable's spare "16ch" device, hidden so it cannot be picked by
    /// mistake. Remembered so uninstall can show it again.
    pub hidden_device: Option<String>,
    /// Her usual default sound devices, to go back to if Windows makes a
    /// cable the default.
    pub usual_devices: crate::devices::Slots,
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
            only_default_device: false,
            labels: BTreeMap::new(),
            installed_cable: false,
            installed_music_cable: false,
            asked_music_cable: false,
            hidden_device: None,
            usual_devices: Default::default(),
        }
    }
}

/// `Spotify` / ` SPOTIFY.EXE ` -> `spotify.exe`, the form process names take.
fn normalize(names: &BTreeSet<String>) -> BTreeSet<String> {
    names
        .iter()
        .map(|n| n.trim().to_lowercase())
        .filter(|n| !n.is_empty())
        .map(|n| if n.ends_with(".exe") { n } else { format!("{n}.exe") })
        .collect()
}

impl Config {
    /// Read the settings. A missing file gives the defaults. A file that
    /// exists but cannot be understood is an error: guessing "no music apps"
    /// would send music to the VOD.
    pub fn load(path: &Path) -> Result<Config, String> {
        // Right after sign-in another program (antivirus, a backup) can have
        // the file open. That passes; it does not mean it is damaged.
        let mut read = std::fs::read_to_string(path);
        for _ in 0..20 {
            match &read {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound && e.kind() != std::io::ErrorKind::InvalidData => {
                    std::thread::sleep(std::time::Duration::from_millis(500));
                    read = std::fs::read_to_string(path);
                }
                _ => break,
            }
        }
        let text = match read {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Config::default()),
            Err(e) => return Err(format!("could not read {}: {e}", path.display())),
        };
        let mut config: Config = serde_json::from_str(&text)
            .map_err(|e| format!("could not understand {}: {e}", path.display()))?;
        config.music = normalize(&config.music);
        config.ignore = normalize(&config.ignore);
        Ok(config)
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        let text = serde_json::to_string_pretty(self).expect("config serializes");
        crate::util::write_atomic(path, &text)
    }

    /// Tick or untick an app as music.
    pub fn toggle_music(&mut self, name: &str) {
        let name = name.trim().to_lowercase();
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

/// Tidy up the description a program gives itself, or reject it. Some are
/// empty, some are a sentence, and some are just the file name again.
pub fn clean_label(description: &str) -> Option<String> {
    let text = description.trim();
    let usable = !text.is_empty()
        && text.chars().count() <= 40
        && !text.to_lowercase().ends_with(".exe")
        && !text.chars().any(|c| c.is_control());
    usable.then(|| text.to_string())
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
        assert_eq!(Config::load(&path).unwrap(), c);

        std::fs::write(&path, r#"{"music":["spotify.exe"]}"#).unwrap();
        let loaded = Config::load(&path).unwrap();
        assert!(loaded.music.contains("spotify.exe"));
        assert_eq!(loaded.output_device, "CABLE Input");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn hand_edited_names_are_normalized() {
        let dir = std::env::temp_dir().join(format!("one-thing-norm-{}", std::process::id()));
        let path = dir.join("config.json");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, r#"{"music":["Spotify.exe"," TIDAL ",""],"ignore":["OBS64"]}"#).unwrap();
        let loaded = Config::load(&path).unwrap();
        assert_eq!(loaded.music, ["spotify.exe", "tidal.exe"].iter().map(|s| s.to_string()).collect());
        assert!(loaded.ignore.contains("obs64.exe"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn missing_file_gives_defaults_but_broken_file_is_an_error() {
        let dir = std::env::temp_dir().join(format!("one-thing-broken-{}", std::process::id()));
        let path = dir.join("config.json");
        assert_eq!(Config::load(&path).unwrap(), Config::default());

        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, r#"{"music":["spotify.exe""#).unwrap();
        assert!(Config::load(&path).is_err());
        std::fs::write(&path, "").unwrap();
        assert!(Config::load(&path).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn labels_are_cleaned_or_rejected() {
        assert_eq!(clean_label("  Google Chrome "), Some("Google Chrome".into()));
        assert_eq!(clean_label(""), None);
        assert_eq!(clean_label("game.exe"), None);
        assert_eq!(clean_label(&"x".repeat(41)), None);
        assert_eq!(clean_label("bad\u{7}name"), None);
    }

    #[test]
    fn display_names() {
        assert_eq!(display_name("spotify.exe"), "Spotify");
        assert_eq!(display_name("TIDAL"), "TIDAL");
    }
}
