# one thing

Keeps music out of your Twitch VOD while live viewers still hear it.

A small Windows tray app. Tick the apps that play music; one thing sends
**every other app's audio** to a virtual cable. Your streaming app uses that
cable as the desktop audio for the Twitch VOD track, and normal Desktop Audio
for the live track.

- Live viewers hear everything.
- The VOD gets everything except the ticked apps.
- You hear everything as normal, with no added delay. Nothing about how your
  apps play sound is changed.

> **Status: untested on real hardware.** This was written on a Mac and has only
> been compiled and unit-tested, not run against real audio. Do a test stream
> and listen to the VOD before relying on it.

## Install

1. Download `one-thing.exe` from the
   [latest release](../../releases/latest) and run it.
2. Windows may show "Windows protected your PC" because the file is not
   signed. Click **More info**, then **Run anyway**.
3. It copies itself to `%LOCALAPPDATA%\one thing`, starts with Windows, and
   shows a round icon in the system tray.
4. It offers to download and install
   [VB-Cable](https://vb-audio.com/Cable/), the free virtual audio device it
   plays into. Approve the administrator and driver prompts. If the icon does
   not turn green within a minute, restart Windows.

To update, download the new exe and run it; it replaces the running copy.

Requires Windows 10 version 2004 or later. Windows 11 24H2 or later is
recommended, because earlier versions have a Windows bug that can make
per-app capture turn noisy during long sessions.

## Streamlabs Desktop setup (one time)

1. **Settings > Output**: turn on **Twitch VOD** (in Simple mode, turn on
   "Advanced encoder settings" first).
2. Add a source: **Audio Input Capture**, device
   **CABLE Output (VB-Audio Virtual Cable)**. Name it "VOD desktop audio".
3. Open **Advanced Audio Settings** (the gear above the mixer):
   | Source | Stream track | VOD track |
   |---|---|---|
   | Desktop Audio | on | **off** |
   | VOD desktop audio | **off** | on |
   | Mic | on | on |
4. Click the tray icon and tick every app that plays music.

OBS Studio works the same way: enable **Twitch VOD Track** in Settings >
Output, and use tracks 1 (stream) and 2 (VOD) in Advanced Audio Properties.

If Streamlabs will not let you turn the stream track off for a source, use
this instead: disable Desktop Audio in Settings > Audio, leave "VOD desktop
audio" on both tracks, and add the music app with Streamlabs' own
**Application Audio Capture** source with its VOD track off.

## Using it

Click the tray icon. Apps that are playing audio are listed; tick the ones
that are music. The choice is remembered. You can tick more than one.

- **Green icon**: the mix is playing into VB-Cable.
- **Red icon**: VB-Cable was not found, so the VOD mix is off.

Things to know:

- **An app only appears once it has played some audio.**
- **Browsers are all or nothing.** Ticking Chrome keeps every tab out of the
  VOD, not just the music tab.
- **A new app takes up to a second to join the mix.**
- **An app that launched a music app is left out too.** Windows can only
  capture "an app and everything it started", so one thing drops the
  launcher rather than risk capturing the music. The menu says when this
  happens. Start the music app from the Start menu to avoid it.
- **The streaming app itself is never captured**, because its own sources
  already go to both tracks.
- **The VOD's desktop audio runs a few hundredths of a second late.** If you
  notice, give the "VOD desktop audio" source a negative sync offset.
- **This only affects the VOD.** Music played live can still get a DMCA
  notice against the live stream.

## Current song (for MixItUp and overlays)

One thing can report the song that is playing. It reads Windows' own media
controls, so it works with Tidal, Spotify, YouTube Music in a browser, and
most other players, and it replaces the old `getSpotifySong.js` script.

- **MixItUp:** in the External Program action, run
  `%LOCALAPPDATA%\one thing\one-thing.exe` with the argument `--song`. It
  prints `Now playing: SONG by ARTIST`, or `No track is currently playing.`,
  the same wording as the old script.
- **Text file:** while the tray app runs it keeps
  `%LOCALAPPDATA%\one thing\now-playing.txt` up to date, for a text source
  that reads from a file.

If several things are playing, the apps ticked as music win.

## If something is wrong

- Tray menu > **Open log** shows what was captured and any errors.
- `one-thing.exe --diagnose report.txt` writes the playback devices, the apps
  it can see, and whether Windows per-app capture works on this PC.
- Settings live in `%LOCALAPPDATA%\one thing\config.json` (`music`, `ignore`,
  and `output_device`, the start of the playback device name to play into).

## Uninstall

Untick **Start with Windows**, choose **Quit**, and delete
`%LOCALAPPDATA%\one thing`. VB-Cable is removed separately from Windows'
installed apps list.

## How it works

Windows can capture the audio of one process and its children ("process
loopback"). One thing lists every process with an audio session, drops the
music apps, the streaming app and itself, captures each remaining app, mixes
them at 48 kHz stereo, and plays the mix into VB-Cable. Because music apps are
never captured in the first place, a music app restarting cannot leak into
the mix.

## Building

```
cargo test                                         # any OS
cargo check --target x86_64-pc-windows-msvc        # type-check from macOS/Linux
cargo build --release                              # on Windows
```

Pushing a `v*` tag builds the exe on GitHub Actions and attaches it to a
release.
