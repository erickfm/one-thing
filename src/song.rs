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

/// Does this player (as Windows names it, e.g. `Spotify.exe` or
/// `com.squirrel.TIDAL.TIDAL`) belong to one of the ticked apps? Some apps
/// play sound from a helper program with a longer name: TIDAL reports songs
/// as "TIDAL" but plays them from `TIDALPlayer.exe`, so a ticked name that
/// starts with a part of the player's name counts too.
fn is_music_app(app: &str, music: &BTreeSet<String>) -> bool {
    let app = app.to_lowercase();
    music.iter().any(|m| {
        let stem = m.strip_suffix(".exe").unwrap_or(m);
        !stem.is_empty()
            && (app.contains(stem)
                || app
                    .split(|c: char| !c.is_alphanumeric())
                    .any(|part| part.len() >= 4 && part != "player" && stem.starts_with(part)))
    })
}

/// The track to report. Once music apps are ticked, only they count, so a
/// video playing in another app is never announced as the song. With nothing
/// ticked, anything that is playing will do.
pub fn pick<'a>(tracks: &'a [Track], music: &BTreeSet<String>) -> Option<&'a Track> {
    let mut playing = tracks.iter().filter(|t| t.playing && !t.title.trim().is_empty());
    if music.is_empty() {
        playing.next()
    } else {
        playing.find(|t| is_music_app(&t.app, music))
    }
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
    fn other_apps_are_not_reported_once_music_apps_are_ticked() {
        let tracks = [
            track("Paused song", "Artist", "Spotify.exe", false),
            track("Video", "Channel", "Chrome", true),
        ];
        assert_eq!(line(pick(&tracks, &music(&["spotify.exe"]))), NOTHING);
    }

    #[test]
    fn a_helper_program_counts_as_its_app() {
        let tracks = [
            track("Video", "Channel", "Chrome", true),
            track("Song", "Artist", "com.squirrel.TIDAL.TIDAL", true),
        ];
        assert_eq!(line(pick(&tracks, &music(&["tidalplayer.exe"]))), "Now playing: Song by Artist");
        assert_eq!(line(pick(&tracks[..1], &music(&["tidalplayer.exe"]))), NOTHING);
    }

    #[test]
    fn anything_playing_is_reported_when_nothing_is_ticked() {
        let tracks = [track("Video", "Channel", "Chrome", true)];
        assert_eq!(line(pick(&tracks, &music(&[]))), "Now playing: Video by Channel");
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
