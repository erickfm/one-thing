//! Choosing which "now playing" entry to report.

use std::collections::BTreeSet;

#[derive(Clone, Debug, PartialEq)]
pub struct Track {
    pub title: String,
    pub artist: String,
    /// The app's id as Windows reports it, e.g. `Spotify.exe`,
    /// `com.squirrel.TIDAL.TIDAL` or `Chrome`.
    pub app: String,
    pub playing: bool,
}

pub const NOTHING: &str = "No track is currently playing.";

fn is_music_app(app: &str, music: &BTreeSet<String>) -> bool {
    let app = app.to_lowercase();
    music.iter().any(|m| {
        let stem = m.strip_suffix(".exe").unwrap_or(m);
        !stem.is_empty() && app.contains(stem)
    })
}

/// The track to report: something that is playing, preferring the apps
/// ticked as music.
pub fn pick<'a>(tracks: &'a [Track], music: &BTreeSet<String>) -> Option<&'a Track> {
    let playing = || tracks.iter().filter(|t| t.playing && !t.title.trim().is_empty());
    playing().find(|t| is_music_app(&t.app, music)).or_else(|| playing().next())
}

/// Same wording as the old getSpotifySong.js script.
pub fn line(track: Option<&Track>) -> String {
    match track {
        Some(t) if t.artist.trim().is_empty() => format!("Now playing: {}", t.title.trim()),
        Some(t) => format!("Now playing: {} by {}", t.title.trim(), t.artist.trim()),
        None => NOTHING.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(title: &str, artist: &str, app: &str, playing: bool) -> Track {
        Track { title: title.into(), artist: artist.into(), app: app.into(), playing }
    }

    fn music(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn prefers_ticked_music_app() {
        let tracks = [
            track("Some video", "A channel", "Chrome", true),
            track("Song", "Artist", "com.squirrel.TIDAL.TIDAL", true),
        ];
        let t = pick(&tracks, &music(&["tidal.exe"]));
        assert_eq!(line(t), "Now playing: Song by Artist");
    }

    #[test]
    fn falls_back_to_anything_playing() {
        let tracks = [
            track("Paused song", "Artist", "Spotify.exe", false),
            track("Video", "Channel", "Chrome", true),
        ];
        assert_eq!(line(pick(&tracks, &music(&["spotify.exe"]))), "Now playing: Video by Channel");
    }

    #[test]
    fn nothing_when_paused_or_empty() {
        let tracks = [track("Song", "Artist", "Spotify.exe", false), track(" ", "", "Chrome", true)];
        assert_eq!(line(pick(&tracks, &music(&[]))), NOTHING);
        assert_eq!(line(pick(&[], &music(&[]))), NOTHING);
    }

    #[test]
    fn missing_artist_is_left_out() {
        let tracks = [track("Song", "", "Chrome", true)];
        assert_eq!(line(pick(&tracks, &music(&[]))), "Now playing: Song");
    }
}
