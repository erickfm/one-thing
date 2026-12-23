# one thing

Keeps music out of your Twitch VOD while live viewers still hear it.

A small Windows tray app. Tick the apps that play music; one thing sends
**every other app's audio** to a virtual cable. Your streaming app uses that
cable as the desktop audio for the Twitch VOD track, and normal Desktop Audio
for the live track.

- Live viewers hear everything.
- The VOD gets every app that is playing audio, except the ticked ones.
- You hear everything as normal, with no added delay. Nothing about how your
  apps play sound is changed.

> **Status: tested automatically, not yet on a streaming PC.** Every build
> runs an end-to-end check on a Windows build machine with VB-Cable installed
> (see [Testing](#testing)). It has not been run alongside a game, an encoder
> and Streamlabs. Do a test stream and listen to the VOD before relying on it.

## Install

1. Download `one-thing.exe` from the
   [latest release](../../releases/latest) and run it.
2. Windows may show "Windows protected your PC" because the file is not
   signed. Click **More info**, then **Run anyway**.
3. It installs itself: it starts with Windows, appears in the Start menu and
   in Windows' installed apps list, and shows a round icon next to the clock.
   Windows may hide the icon behind the **^** arrow; drag it onto the taskbar.
   You can delete the downloaded file afterwards.
4. It offers to download and install
   [VB-Cable](https://vb-audio.com/Cable/), the free virtual audio device it
   plays into. It checks the download is signed by VB-Audio first. Approve the
   permission prompts. It then tells you whether VB-Cable is working or
   Windows needs a restart, and shows the Streamlabs steps below.
5. **Keep your headphones or speakers as the Windows output device.** If
   Windows switches the output to "CABLE Input" after the install, switch it
   back. The same goes for the microphone and "CABLE Output". One thing warns
   you about either and offers to open Windows' sound settings.

To update, download the new exe and run it; it replaces the running copy and
keeps your settings.

Requires Windows 10 version 2004 or later. Windows 11 24H2 or later is
recommended, because earlier versions have a Windows bug that can make
per-app capture turn noisy during long sessions.

## Streamlabs Desktop setup (one time)

1. **Settings > Output**: turn on **Twitch VOD** (in Simple mode, turn on
   "Advanced encoder settings" first). It is not available when multistreaming.
2. Add a source: **Audio Input Capture**, device
   **CABLE Output (VB-Audio Virtual Cable)**. Name it
   **VOD audio (no music)**. Add the same source to every scene you stream
   with (Add Source > add existing).
3. Open **Advanced Audio Settings** (the gear above the mixer):
   | Source | Stream track | VOD track |
   |---|---|---|
   | Desktop Audio | on | **off** (this is what keeps music out) |
   | VOD audio (no music) | **off** | on |
   | Mic | on | on |
4. Click the tray icon and tick every app that plays music.
5. Check it: play only a song. The "VOD audio (no music)" meter must stay
   still while Desktop Audio moves. Then play a game or a video: both move.
6. Do a two-minute test stream with a song playing, then watch the VOD.

So in the Streamlabs mixer you end up with **Desktop Audio** (everything, live
only), **VOD audio (no music)** (everything except music, VOD only) and your
**Mic**. The name of the second one is yours to choose; the device behind it
is always "CABLE Output (VB-Audio Virtual Cable)", which is VB-Cable's own
name.

OBS Studio works the same way: enable **Twitch VOD Track** in Settings >
Output, and use tracks 1 (stream) and 2 (VOD) in Advanced Audio Properties.

If Streamlabs will not let you turn the stream track off for a source, use
this instead: disable Desktop Audio in Settings > Audio, leave "VOD audio (no
music)" on both tracks, and add the music app with Streamlabs' own
**Application Audio Capture** source with its VOD track off.

## Using it

Click the tray icon. Apps that are playing audio are listed by name; tick the
ones that are music. The choice is remembered. You can tick more than one.
"How to set up Streamlabs…" in the same menu shows the steps above.

- **Green icon with a 1**: working, and at least one music app is ticked.
- **Red icon with a !**: something needs attention. The top line of the menu
  says what: no music app is ticked yet, VB-Cable is missing or not
  responding, Windows is using the cable as its output or microphone, a music
  app is playing straight into the cable, an app is not reaching the VOD, or
  one thing is paused.

Things to know:

- **An app only appears once it has played some audio.**
- **Browsers are all or nothing.** Ticking Chrome keeps every tab out of the
  VOD, not just the music tab.
- **A new app takes about a quarter of a second to join the mix.**
- **Apps on any output device are included**, not only the default one. To
  send only apps playing on the default device, set `"only_default_device":
  true` in the settings file.
- **An app that launched a music app is left out too.** Windows can only
  capture "an app together with whatever it started", so one thing drops the
  launcher rather than risk capturing the music. The same goes for an app
  that a music app started. The menu says when either happens. Start the
  music app from the Start menu to avoid it.
- **A music app opened from an app already in the mix** (a link clicked in a
  browser, say) can be heard for up to a quarter of a second before it is
  noticed and its launcher dropped.
- **The streaming app itself is never captured**, because its own sources
  already go to both tracks.
- **The VOD's desktop audio runs roughly 50 to 80 milliseconds late.** If you
  notice, give the "VOD audio (no music)" source a negative sync offset.
- **If the settings file is damaged**, one thing pauses the mix and asks you
  to tick your music apps again, rather than guess that nothing is music.
- **This only affects the VOD.** Music played live can still get a DMCA
  notice against the live stream.

## Current song (for MixItUp and overlays)

One thing can report the song that is playing. It reads Windows' own media
controls, so it works with Tidal, Spotify, YouTube Music in a browser, and
most other players, and it replaces the old `getSpotifySong.js` script.

- **MixItUp:** tray menu > **Song command for MixItUp…** shows the exact
  program path and argument (`--song`) to put in an External Program action.
  It prints `Now playing: SONG by ARTIST`, or `No track is currently
  playing.`, the same wording as the old script.
- **Text file:** while the tray app runs it keeps
  `%LOCALAPPDATA%\one thing\now-playing.txt` up to date, for a text source
  that reads from a file.

Once music apps are ticked, only they are reported, so a video playing in
another app is never announced as the song.

## If something is wrong

- Tray menu > **Open log** shows what was captured and any errors.
- `one-thing.exe --diagnose report.txt` writes the playback devices, the apps
  it can see, and whether Windows per-app capture works on this PC.
- Settings live in `%LOCALAPPDATA%\one thing\config.json` (`music`, `ignore`,
  `only_default_device`, and `output_device`, the start of the playback
  device name to play into). Quit one thing before editing it by hand.

## Uninstall and reinstall

Tray menu > **Uninstall…**, or Windows Settings > Apps > Installed apps >
**one thing** > Uninstall. It asks once, then removes everything it added: the
program, its settings and log, the Start menu shortcut, the start-with-Windows
entry and the installed-apps entry. If one thing installed VB-Cable it also
offers to remove that (needs administrator permission and a restart).

Afterwards, in Streamlabs, turn Desktop Audio's VOD track back **on** and
delete the "VOD audio (no music)" source, or your VODs will have no desktop
sound.

To reinstall, run the downloaded `one-thing.exe` again. It starts from
scratch, so tick your music apps again; the Streamlabs setup does not need
redoing if you left it in place.

## How it works

Windows can capture the audio of one process and the processes it started
directly ("process loopback"). One thing lists every process with an audio session, drops the
music apps, the streaming app and itself, captures each remaining app, mixes
them at 48 kHz stereo, and plays the mix into VB-Cable. Music apps are never
captured in the first place, so a music app restarting does not put it in the
mix. The list is re-checked four times a second.

## Testing

`cargo test` covers the rules for what gets captured, the mixer, and the
settings file. In addition, every build installs VB-Cable on a Windows build
machine and runs `one-thing.exe --selftest`, which checks against real
Windows audio that:

- a tone sent through the mixer arrives on "CABLE Output" at the right level
  with no dropouts;
- another app's tone is captured and reaches the mix;
- the same app, once ticked as music, is silent in the mix;
- Windows' per-app capture covers an app and the processes it started
  directly, and nothing deeper, which is what the capture rules assume.

That machine has no game, encoder or streaming app running, so it does not
show how the audio holds up under load.

## Building

```
cargo test                                         # any OS
cargo check --target x86_64-pc-windows-msvc        # type-check from macOS/Linux
cargo build --release                              # on Windows
```

Pushing a `v*` tag builds the exe on GitHub Actions and attaches it to a
release.
