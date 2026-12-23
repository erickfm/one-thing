# one thing

Keeps music out of your Twitch VOD while live viewers still hear it.

A small Windows tray app. Tick the apps that play music. One thing then gives
your streaming app a sound device called **sound - main** that carries every
app except the ticked ones. You put that on the stream and VOD tracks, and add
your music app as a second source on the stream track only.

You hear everything as normal, with no added delay; nothing about how your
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
3. It installs itself and asks one question: whether to install
   [VB-Cable](https://vb-audio.com/Cable/), the free audio driver it plays
   into. Say yes and approve Windows' permission prompts. It checks the
   download is signed by VB-Audio, and puts your default output and
   microphone back if Windows switches them to the cable.
4. When it says it is ready, click the round icon next to the clock (it may be
   behind the **^** arrow). Your microphone and headphones work as before.

To update, download the new exe and run it; it replaces the running copy and
keeps your settings.

Requires Windows 10 version 2004 or later. Windows 11 24H2 or later is
recommended, because earlier versions have a Windows bug that can make
per-app capture turn noisy during long sessions.

## Streamlabs Desktop setup (one time)

With two audio tracks, track 1 as the streaming track and track 2 as the
Twitch VOD track (Settings > Output):

1. **Settings > Audio**: set **Desktop Audio Device** to **Disabled**.
   Otherwise everything is heard twice.
2. Add two sources:
   - **sound - main**: Audio Output Capture, device
     "sound - main (VB-Audio Virtual Cable)".
   - **sound - music**: Application Audio Capture, and pick your music app.
3. Open **Advanced Audio Settings** (the gear above the mixer):
   | Source | Track 1 (stream) | Track 2 (VOD) |
   |---|---|---|
   | sound - main | on | on |
   | sound - music | on | **off** |
   | Mic | on | on |
4. Click the tray icon and tick every app that plays music. Tick the same app
   you picked for "sound - music".
5. Check it: play only a song and only the "sound - music" meter moves. Play
   a game or a video and only "sound - main" moves. A local recording with
   both tracks shows what each one gets.

One thing renames VB-Cable's devices to "sound - main" itself and hides
VB-Cable's spare "16ch" input.

**Why "sound - music" is not a device too:** VB-Cable is one cable, and its
second input cannot be open at the same time as the first (measured in the
self-test). If a second virtual cable from VB-Audio (the "Hi-Fi Cable") is
installed, one thing plays the ticked music apps into it and renames it
"sound - music", so it can be an Audio Output Capture as well. That path has
not been tested end to end.

OBS Studio works the same way.

## Using it

Click the tray icon. Apps that are playing audio are listed by name; tick the
ones that are music. The choice is remembered. You can tick more than one.
"Streamlabs setup…" in the same menu shows the steps above.

- **Green icon with a 1**: working, and at least one music app is ticked.
- **Red icon with a !**: something needs attention. The top line of the menu
  says what: no music app is ticked yet, VB-Cable or one of its devices is
  missing, Windows is using one of the "sound -" devices as its output or
  microphone, an app is set to play straight into one, an app is not being
  captured, or one thing is paused.

Things to know:

- **An app only appears once it has played some audio.**
- **Browsers are all or nothing.** Ticking Chrome keeps every tab out of the
  VOD, not just the music tab.
- **A new app takes about a quarter of a second to join the mix.**
- **Apps on any output device are included**, not only the default one. To
  include only apps playing on the default device, set
  `"only_default_device": true` in the settings file.
- **Anything a music app starts counts as music too.**
- **An app that launched a music app is left out of both mixes.** Windows can
  only capture "an app together with whatever it started", so capturing the
  launcher would bring the music with it. The menu says when this happens.
  Start the music app from the Start menu to avoid it.
- **A music app opened from an app already in the main mix** (a link clicked
  in a browser, say) can be heard there for up to a quarter of a second
  before it is noticed.
- **The streaming app itself is never captured**, because its own sources
  already go to both tracks.
- **"sound - main" runs roughly 50 to 80 milliseconds late.** If you notice,
  give the source a negative sync offset.
- **Everything except music reaches the stream through one thing**, so it has
  to be running while you stream.
- **If the settings file is damaged**, one thing pauses the mix and asks you
  to tick your music apps again, rather than guess that nothing is music.
- **This only affects the VOD.** Music played live can still get a DMCA
  notice against the live stream.

## Current song (for MixItUp and overlays)

One thing can report the song that is playing. It reads Windows' own media
controls, so it works with Tidal, Spotify, YouTube Music in a browser, and
most other players, and it replaces the old `getSpotifySong.js` script.

- **MixItUp:** tray menu > **MixItUp song command…** shows the exact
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
entry, the installed-apps entry, and VB-Cable if one thing installed it
(Windows asks for permission; restart afterwards).

Afterwards, in Streamlabs, set Desktop Audio Device back to Default and remove
the two "sound -" sources.

To reinstall, run the downloaded `one-thing.exe` again. It starts from
scratch, so tick your music apps again; the Streamlabs setup does not need
redoing if you left it in place.

## How it works

Windows can capture the audio of one process and the processes it started
directly ("process loopback"). One thing lists every process with an audio
session, leaves out the music apps, the streaming app and itself, captures
each remaining app, mixes them at 48 kHz stereo, and plays the mix into
VB-Cable. A streaming app's capture of that device gets exactly that mix.
Music apps are never captured into it in the first place. The list is
re-checked four times a second.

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
