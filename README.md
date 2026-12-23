# one thing

Keeps music out of your Twitch VOD while live viewers still hear it.

A small Windows tray app. Tick the apps that play music. One thing then gives
your streaming app two sound devices to capture:

- **sound - main**: every app except the ticked ones. New apps and games land
  here by themselves.
- **sound - music**: only the ticked ones.

Put "sound - main" on the stream and VOD tracks, and "sound - music" on the
stream track only. You hear everything as normal, with no added delay; nothing
about how your apps play sound is changed.

> **Status: tested automatically, not yet on a streaming PC.** Every build
> runs an end-to-end check on a Windows build machine with VB-Cable installed
> (see [Testing](#testing)). It has not been run alongside a game, an encoder
> and Streamlabs. Do a test stream and listen to the VOD before relying on it.

## Install

1. Download `one-thing.exe` from the
   [latest release](../../releases/latest) and run it.
2. Windows may show "Windows protected your PC" because the file is not
   signed. Click **More info**, then **Run anyway**.
3. It installs itself and asks one question: whether to install the two free
   audio drivers it plays into, [VB-Cable and Hi-Fi Cable](https://vb-audio.com/Cable/)
   from VB-Audio. Say yes and approve Windows' permission prompts (one for
   administrator rights, one per driver to trust the publisher, Vincent Burel
   of VB-Audio). It checks the downloads are signed by VB-Audio, renames the
   devices to "sound - main" and "sound - music", and puts your default output
   and microphone back if Windows switches them.
4. When it says it is ready, click the round icon next to the clock (it may be
   behind the **^** arrow). Your microphone and headphones work as before.

To update, choose **Check for updates** in the tray menu (it reads **Update
to …** when a newer version is out). It downloads the new version, checks it
against the checksum published with the release, and swaps itself over; your
settings are kept. Running a newly downloaded exe by hand does the same.

Requires Windows 10 version 2004 or later. Windows 11 24H2 or later is
recommended, because earlier versions have a Windows bug that can make
per-app capture turn noisy during long sessions.

## Streamlabs Desktop setup (one time)

With two audio tracks, track 1 as the streaming track and track 2 as the
Twitch VOD track (Settings > Output):

1. **Settings > Audio**: set **Desktop Audio Device** to **Disabled**.
   Otherwise everything is heard twice.
2. Add two **Audio Output Capture** sources (Audio Input Capture works too;
   the devices appear in both lists under the same names):
   - **sound - main**, device "sound - main (VB-Audio Virtual Cable)"
   - **sound - music**, device "sound - music (VB-Audio Hi-Fi Cable)"
3. Open **Advanced Audio Settings** (the gear above the mixer):
   | Source | Track 1 (stream) | Track 2 (VOD) |
   |---|---|---|
   | sound - main | on | on |
   | sound - music | on | **off** |
   | Mic | on | on |
4. Click the tray icon and tick every app that plays music.
5. Check it: play only a song and only the "sound - music" meter moves. Play
   a game or a video and only "sound - main" moves. A local recording with
   both tracks shows what each one gets.

If the devices still show VB-Audio's own names ("CABLE Input" is main,
"Hi-Fi Cable Input" is music), choose **Rename the devices…** in the tray
menu; Windows asks for administrator permission once.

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
- **Both mixes run roughly 50 to 80 milliseconds late.** If you notice, give
  the two sources a negative sync offset.
- **Everything the stream hears passes through one thing**, music included,
  so it has to be running while you stream.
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
session, leaves out the streaming app and itself, and captures each remaining
app into one of two mixes at 48 kHz stereo: the ticked music apps (and
whatever they started) into the music mix, everything else into the main mix.
It plays the main mix into VB-Cable and the music mix into the Hi-Fi Cable. A
streaming app capturing either device gets exactly that mix. The list is
re-checked four times a second.

Two separate cables are needed because VB-Cable's own second input cannot be
open at the same time as its first (measured in the self-test).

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
