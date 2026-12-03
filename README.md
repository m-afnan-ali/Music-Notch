<div align="center">

<img src="assets/icon.png" width="96" alt="Music Notch icon">

# Music Notch

[![Build](https://github.com/m-afnan-ali/Music-Notch/actions/workflows/release.yml/badge.svg)](https://github.com/m-afnan-ali/Music-Notch/actions/workflows/release.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

**A tiny, notch-style "now playing" widget for Windows.**
Always on top, buttery animations, and so light you'll forget it's running.

Made by **[USRNME](https://github.com/m-afnan-ali)**

<img src="docs/notch-collapsed.png" width="440" alt="Music Notch, collapsed">

<img src="docs/notch-expanded.png" width="560" alt="Music Notch, expanded on hover">

<img src="docs/notch-visualizer.png" width="440" alt="Music Notch, visualizer mode">

<img src="docs/notch-volume.png" width="440" alt="Scrolling over the notch changes the app's volume">

</div>

---

## Features

- **Shows what's playing**: cover art, title and artist in a sleek black notch.
- **Works with almost any player**: Spotify, YouTube and other sites in Chrome, Edge or Firefox, Apple Music, VLC, Windows Media Player, Tidal… anything that appears in the Windows volume flyout.
- **Hover to expand**: a bigger cover, previous / play-pause / next controls, and a One UI 9-style timeline where soft, album-colored hills sway with the music.
- **Visualizer mode**: the collapsed notch can show soft, layered hills that sway with the music instead of the title. Each new song still shows its name for a few seconds first.
- **Fits wherever you put it**: flush into a top corner, a classic notch along the top, or along the bottom edge. In the lower half of the screen it expands upward, so it never goes off-screen.
- **Control it without opening anything**:
  - **Scroll** over the notch to turn the playing app's own volume up or down (its slider in the Windows Volume Mixer, so the rest of your PC isn't affected). A volume bar shows on the notch while you scroll.
  - **Click** the notch to play or pause when *Expand on hover* is off.
  - **Swipe** left or right to skip when *Lock position* is on and *Expand on hover* is off.
  - **Drag the timeline** to jump anywhere in the song, and toggle **shuffle** and **repeat** from the expanded notch.
  - **Click the cover** to bring the player to the front. A small badge on the cover shows which app is playing.
  - **Ctrl+Alt+N** shows or hides the notch from anywhere.
- **Peeks when the song changes**: the notch briefly opens to show the new cover and title, then tucks itself away.
- **Switch players**: when more than one app is playing (say Spotify and a browser), pick which one the notch shows from the right-click menu, or scroll sideways on a touchpad.
- **Reacts to real sound**: the bars follow your actual output level, read from Windows' own volume meter. No audio is recorded.
- **Smooth, physical animations**: spring-based morphing, crossfades between songs, scrolling titles, and colors taken from the album art.
- **Multi-monitor and high-DPI aware**: pick any display, and the notch stays crisp at any scaling.
- **Stays out of your way**: it never steals focus, and clicks pass straight through everything around the pill. It steps aside for fullscreen games and videos, for games Windows recognizes even when they run in a window, and for any app you add with *Always hide over …* in the right-click menu.
- **Single ~550 KB `.exe`**: no runtime to install, nothing else needed.

## Featherweight by design

| | Music Notch |
|---|---|
| Memory (private) | **~11.5 MB** |
| CPU while music plays, song-name view | **~1–2% of one core** |
| CPU while music plays, visualizer view | **~1% of one core** |
| CPU with animation off, or when paused | **0%** (the process sleeps) |
| Download size | **~550 KB** (no runtime to install) |

*Measured on Windows 11 at 200% display scaling.*

How it gets there:

- **Native Rust + Win32**, with no web view, no Electron and no .NET.
- **Software Direct2D** renders into a small bitmap pushed with `UpdateLayeredWindow`, so no GPU device or swap chain is created.
- **Event driven**: Windows notifies the app when the track changes, so it never polls.
- **Animates only when needed**: the frame timer stops the moment nothing is moving.
- **Repaints only the pixels that change.** When only the bars or a scrolling title move, just that strip is redrawn, and the visualizer is drawn straight into the bitmap without Direct2D.
- **The settings window is built on demand** and fully freed when you close it.
- **Trims its working set when idle**, handing unused memory back to Windows.

## Settings

<img src="docs/settings.png" width="640" alt="Settings window">

Open it by **left-clicking the tray icon**, or right-click the notch and choose **Settings…**

- **Position**: left corner, center or right corner; offset from the center or edge; distance from the top (all the way down to the bottom edge); which monitor.
- **Appearance**: size (70–160%), opacity, collapsed view (song name or visualizer) and timeline style (waveform hills or a classic bar).
- **Behavior**: expand on hover, hide when nothing is playing, album-color tint, animated equalizer, lock position, and start with Windows.

Settings are saved to `%APPDATA%\MusicNotch\settings.ini`.

## Install

1. Download **`Music-Notch-Setup-<version>.exe`** from the [latest release](https://github.com/m-afnan-ali/Music-Notch/releases/latest).
2. Run it. No admin rights are needed: it installs just for you, adds Music Notch to the Start menu, and can start it when you sign in.
3. The notch appears at the top of your screen, and an icon appears in the system tray.

> **Windows SmartScreen** may warn you the first time, because the app isn't code-signed. Click **More info → Run anyway**.

**Updating:** run the newer setup. It replaces the old version and keeps your settings.

**Uninstalling:** *Settings → Apps → Installed apps → Music Notch → Uninstall*. It removes the app, its shortcuts and its startup entry, and asks whether to keep your settings.

**Portable:** each release also has `Music-Notch-<version>-portable.exe`, a single file you can run from anywhere without installing.

## Usage

| Action | What it does |
|---|---|
| Hover the notch | Expand it to show the cover, progress and controls |
| Drag the notch | Move it (it snaps to the top and bottom edges, the corners and the center) |
| Scroll over the notch | Turn the playing app's volume up / down |
| Click the notch | Play / pause (when hover-expand is off) |
| Swipe left / right | Previous / next song (when locked with hover-expand off) |
| Drag the timeline | Jump to that point in the song |
| Click the cover (expanded) | Bring the playing app to the front |
| Scroll sideways (touchpad) | Switch between players |
| Ctrl+Alt+N | Show / hide the notch |
| Right-click the notch or tray icon | Settings, snap to center, lock, hide, choose player, always hide over the current app, quit |
| Left-click the tray icon | Open Settings |

## Security

Music Notch has no network access and needs no admin rights. DLLs load from System32 only, so a malicious DLL dropped next to the exe can't hijack it. The exe has full exploit mitigations (ASLR, DEP, Control Flow Guard and CET), and everything it reads from other apps is cleaned and size-limited. Every release ships with SHA-256 checksums and signed build provenance, so you can verify your download. Details, and how to report a vulnerability privately, are in [SECURITY.md](SECURITY.md).

## Privacy

Music Notch never connects to the internet and has no telemetry. It only reads what Windows already shares about the current track (title, artist, cover and position) and the output volume level. No audio is captured or recorded.

## Troubleshooting

- **Nothing shows up for my player**: the player has to publish to the Windows media controls, the same panel that appears under the volume flyout. Most do. For browsers, the tab has to be playing.
- **The cover is missing for a moment after skipping**: some players publish the new title before the new art. The notch keeps checking for a few seconds and fades the art in when it arrives.
- **It disappeared**: right-click the tray icon and choose *Show notch*, or *Snap to top center*.
- **A fullscreen game stutters, goes black or freezes**: make sure you're on v1.1.1 or newer and *Hide for games and fullscreen* is on (the default). The notch then steps aside while any fullscreen game or video covers its screen.
- **The notch shows over a windowed game or another app**: switch to that app, right-click the tray icon and choose *Always hide over …*. Games that Windows' Game Bar recognizes are handled automatically.
- **I want it even lighter**: turn off *Animated equalizer*. The notch then only redraws when something changes.

## Build from source

Requirements: [Rust](https://rustup.rs) 1.84+ (MSVC toolchain) and the Visual Studio Build Tools with the Windows SDK.

```bash
git clone https://github.com/m-afnan-ali/Music-Notch.git
cd Music-Notch
cargo build --release
```

The binary ends up in `target/release/music-notch.exe`.

Developer helpers:

```bash
# Render the README screenshots with a demo track
target/release/music-notch.exe --snapshot docs --demo
# Open the settings window on launch
target/release/music-notch.exe --settings
```

To build the installer too, install [Inno Setup 6](https://jrsoftware.org/isinfo.php) and run
`iscc /DAppVersion=1.0.0 /DAppVersionNum=1.0.0.0 installer\music-notch.iss` (output in `target\installer`).
Releases are built automatically. See [RELEASING.md](RELEASING.md).

`tools/make_icon.py` regenerates `assets/icon.ico` (it needs `pip install PySide6-Essentials`).

### Project layout

```
src/
  main.rs      windows, tray icon, menu, message loop
  notch.rs     the notch: layout, animation, rendering, input
  settings.rs  the custom-drawn settings window
  media.rs     Windows media session reader (background thread)
  audio.rs     output level meter for the visualizer
  gfx.rs       Direct2D / DirectWrite / WIC helpers, colors, monitors
  anim.rs      spring physics
  config.rs    settings file and "start with Windows"
assets/        icon, manifest, version resource template
installer/     Inno Setup script for the installer
docs/          README screenshots (generated with --snapshot --demo)
tools/         icon generator
```

Before opening a pull request, run `cargo fmt` and `cargo clippy --release`. CI checks both.

## Requirements

Windows 10 (version 1809 or later) or Windows 11, 64-bit.

## Author

Designed and built by **[USRNME](https://github.com/m-afnan-ali)**.
If you like it, a ⭐ on the repo is appreciated!

## License

[MIT](LICENSE) © 2026 USRNME
