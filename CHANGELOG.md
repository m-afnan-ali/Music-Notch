# Changelog

All notable changes to this project are documented here.
The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow [Semantic Versioning](https://semver.org/).

## [Unreleased]

## [2.4.1] - 2027-01-02

### Fixed
- The notch and the sliders in Settings no longer stick to the mouse when a Windows prompt comes up while you drag them.
- Changing the volume or muting works again right away after a music app restarts its sound.
- A hidden notch no longer keeps working in the background while music plays.

### Changed
- The code is smaller and simpler. Nothing looks or works differently.

## [2.4.0] - 2026-12-30

### Changed
- **Screen glow** follows the music instead of only its loudness. Six parts of the sound, from bass to highs, push the light out at their own places, which drift around the screen. To tell them apart, the app reads the sound your PC plays while the glow is on. No sound is saved or sent.
- It carries on smoothly from one song to the next.
- It reaches in less while a window is maximized or in a split screen.

### Added
- **Glow around my music app**: when an app you chose on the Apps page fills the screen, the glow comes on, even if it is off otherwise. Browsers don't count. Turn it off in Settings → Screen glow.
- The welcome tour shows the screen glow and the tucked notch, and leads to choosing your music apps.

### Fixed
- A tucked notch no longer opens and closes over and over while the mouse rests on it, or while its menu is open.
- The first scroll after a restart no longer jumps an app's volume to 100%.

## [2.3.0] - 2026-12-29

### Added
- **Screen glow**: light around the screen in the cover's colors. All around, From the notch, or New songs only. Off until you pick one in Settings → Screen glow.

### Removed
- The small glow under the notch.

## [2.2.1] - 2026-12-22

### Fixed
- The notch also tucks over split-screen windows, not only maximized ones.

## [2.2.0] - 2026-12-22

### Added
- **Tuck**: over a maximized window the notch shrinks to a thin strip that shows how far the song is, so your tabs stay free. Clicks go through the strip. Rest the pointer on it to get the notch back. A new song doesn't open the player while it's tucked. On by default; turn it off in Settings → General.
- **Only show my music apps**: choose which apps the notch follows in Settings → Apps. Apps you leave out never appear on it. Windows sees a browser as one app, so its sites can't be picked one by one. Until you turn this on, every app is followed as before.
- When a song plays again, the Writing timeline shows its shape ahead in grey. This is kept in memory only and forgotten when the app closes.
- *Check for updates* in Settings → About opens the latest release in your browser. The app itself still never goes online.
- Settings tell you when they can't be saved.
- When the cover changes in the open player, the record slips behind it and comes back with a label in the new cover's color. Another song from the same album gives the record one extra turn. The title fades over and the timeline runs back to the start.
- Small hints: an arrow when you point at the cover (click to open the music app), a speaker when you point at the equalizer (click to mute), and one time only, *Scroll for volume*. The arrow and the speaker stop after three clicks.
- With Windows' *Animation effects* turned off, the notch changes without movement.

### Changed
- Pointing at the equalizer on the closed notch no longer opens the player, so you can click it to mute.
- The record's label always has the cover's color, also with the orange accent.
- The open player uses much less CPU while a song plays.
- Nearly black covers have a thin, faint outline, so they no longer disappear into the notch.
- The volume and mute displays use the same paper white as the rest of the notch.

### Fixed
- The last song's cover no longer stays for about ten seconds when the next song has none.
- A short pause between two songs no longer clears the notch.
- A cover that arrives late fades in over the music note.
- On keyboards where AltGr+N types a letter, such as Polish ones, the shortcut is now Ctrl+Alt+Shift+N, so the letter works again.
- The timeline no longer runs while a song is still loading, or after pressing play when the player has nothing to play.

## [2.1.1] - 2026-12-18

### Fixed
- Song names and headings now use Bricolage Grotesque. 2.1.0 included the font but showed Segoe UI instead.
- The writing waveform shows the quiet and loud parts of loud songs instead of a nearly solid block.
- The cover stays in place between songs from the same album instead of turning into a music note for a few seconds.
- With the accent set to *From cover*, songs without a cover no longer keep the last song's colors.
- Dark cover colors are lightened so the buttons and timeline stay easy to see.
- The welcome tour can switch from *Plain bar* to *Writing*, and its practice notch keeps its glow.

## [2.1.0] - 2026-12-13

### Changed
- **New look.** Warm black, paper-white text and one orange. Song names use Bricolage Grotesque and times use JetBrains Mono, both built into the app.
- **New icon**: a record under the notch, with a bit of waveform on its label.
- When the player opens, a record slides out from behind the cover and turns while the song plays.
- The play button sits in an orange ring.
- The settings window and the welcome tour use the new colors.
- Saving settings can no longer leave a half-written file.

### Added
- **Writing waveform**: the new default timeline. It draws the song's sound as it plays, and the part still to come is a dotted line.
- *Timeline style* now has three choices: Writing, OG waveform (the 1.4 look, still in the cover's colors) and Plain bar.
- **Accent color**: Orange, or From cover, which takes the buttons, timeline and glow colors from the album art. Black and grey covers use white.
- **Glow under the notch**: a faint light in the accent color while music plays. Clicks pass through it. Turn it off in Settings → Appearance.

### Security
- Cover art is only read by Windows' own decoders for common image formats (JPEG, PNG, GIF, BMP, WebP), never by image codecs other software installed.
- Screenshot and recording tools for developers are no longer part of the app.

### Fixed
- Updating silently (for example with winget) now reopens the notch if it was running.

## [1.4.0] - 2026-12-10

### Changed
- The welcome tour is now hands-on. You try the controls on a practice notch with demo songs.
- You can compare the different styles in the tour and keep the ones you like.
- Shorter README.

## [1.3.0] - 2026-12-10

### Added
- **Hover controls** (when *Expand on hover* is off): hovering turns the song name into a track slider with elapsed and total time, and shuffle, repeat and play/pause pop out at its sides, spaced apart. The bar stays slim and only grows a little longer. The buttons only respond once they have fully appeared, to prevent accidental clicks.
- **Click the cover** in any state to open the player. Clicking was only possible in the expanded view before.
- **Mute** by middle-clicking the notch or clicking the visualizer, with a "Muted" / "Sound on" confirmation.
- **Welcome tour**: a five-step introduction on the first launch after a new install. Replay it from the tray menu or Settings → About. Existing installs aren't interrupted.
- **New app icon**: the notch playing a record, with a tonearm reaching out of it.
- **Redesigned settings**: a sidebar with General, Appearance, Position, Controls and About pages; settings grouped into cards with plain descriptions and On/Off labels; a list of every gesture and shortcut; app info and links on the About page.

### Changed
- Click versus drag: pressing a button, the cover or the visualizer and then moving the mouse now drags the notch (or swipes when locked) instead of clicking.
- With *Expand on hover* off, clicking empty space no longer toggles play/pause. Use the hover play button instead.
- **Smoother animation**: transitions now run at 60 fps, timed to the display's refresh (they were limited to about 32 fps by the Windows timer). The always-running bars and scrolling title stay at 30 fps, so CPU use is unchanged.
- Animations stop as soon as further movement would be invisible, so the notch goes idle sooner.

## [1.2.0] - 2026-12-03

### Added
- **Peek on song change**: the notch briefly expands to show the new cover and title, then tucks away. It stays open while the mouse is on it, and works even with *Expand on hover* off. A *Peek when the song changes* setting is on by default.
- **Seek**: drag the expanded timeline to jump anywhere in the song (when the player supports it).
- **Shuffle and repeat** buttons at the ends of the timeline row, for players that support them. Repeat cycles off → all → one song.
- **Which app is playing**: the app's icon is shown as a small badge on the cover, and clicking the cover brings that app to the front.
- **Switch players**: when several apps are playing, choose which one the notch shows from *Show player* in the right-click menu, or scroll sideways on a touchpad. *Automatic* follows Windows' choice.
- **Game hiding**: besides fullscreen apps, the notch now steps aside for games Windows recognizes (the Game Bar's list) even when they run in a window, and for any app added with *Always hide over …* in the right-click menu.
- **Ctrl+Alt+N** shows or hides the notch.

### Changed
- *Hide during fullscreen* is now *Hide for games and fullscreen*.

## [1.1.2] - 2026-12-03

### Security
- **Blocked "planted DLL" attacks.** Windows used to look for some of the DLLs Music Notch needs (such as `d2d1.dll`) in the app's own folder first, so a malicious DLL placed next to the exe (for example in a Downloads folder) would have run inside Music Notch. DLLs now load from System32 only.
- Full exploit mitigations: Control Flow Guard and CET shadow-stack compatibility, alongside ASLR and DEP. CI fails the build if any are missing.
- Song titles, artists and app ids from other apps are stripped of control and text-direction-spoofing characters and capped in length. Cover art is size- and dimension-limited before decoding. The settings file is size-limited and its values are clamped.
- Releases now include `SHA256SUMS.txt` and signed build provenance, so downloads can be verified.
- Build pipeline hardened: third-party actions pinned to exact commits, least-privilege token, the Inno Setup download is verified by hash and signature, and every build runs `cargo audit` and the unit tests. Dependabot keeps the pinned versions current.
- Added `SECURITY.md` with a private way to report vulnerabilities.

### Fixed
- Music Notch no longer needs the Visual C++ runtime (`VCRUNTIME140.dll`), so it starts on a clean Windows install.

## [1.1.1] - 2026-11-19

### Fixed
- Fullscreen games could hang or go black with Music Notch running (for example EA SPORTS FC 26 "stopped responding"). The notch re-asserted "always on top" every 2 seconds, which kept knocking fullscreen games out of their fullscreen mode. Now, while a fullscreen game or video covers the notch's screen, the notch steps aside completely: it hides, stops staying on top and stops animating, then comes back when you leave fullscreen. Maximized windows don't count.
- With *Hide when nothing is playing* on, the faded-out notch is now really hidden instead of an invisible window left on top of everything.

### Added
- *Hide during fullscreen* setting (on by default).

## [1.1.0] - 2026-11-18

### Added
- Scroll over the notch to change the playing app's volume: its own slider in the Windows Volume Mixer, so other apps and the system volume stay put. Falls back to the system volume if the app can't be identified. A volume bar shows on the notch while scrolling. Scrolling up also unmutes the app; scrolling down never does. Can be turned off in Settings (*Scroll to change volume*).
- Click the notch to play or pause when *Expand on hover* is off, with a short "Playing" / "Paused" confirmation on the notch.

### Changed
- The settings window has a new *Scroll to change volume* switch, and the *Expand on hover* description explains click-to-pause.

## [1.0.0] - 2026-11-18

First public release.

### Added
- Notch-style now-playing widget: cover art, title and artist, always on top, never steals focus.
- Hover to expand, showing previous / play-pause / next and a One UI 9-style timeline where translucent, album-colored hills sway with the music above the played part, with a ring knob at the playhead. A classic bar is also available.
- Collapsed view option: song name (scrolling when long, with a mini equalizer) or a live hills visualizer. Each new song shows its name for 4 seconds first.
- Visuals react to the real output level, read from Windows' endpoint peak meter. Nothing is recorded.
- Placement anywhere: a notch along the top, flush in a top corner, or along the bottom edge. In the lower half of the screen it expands upward.
- Drag to move, with snapping to edges, corners and the center. Multi-monitor and per-monitor DPI aware.
- Swipe left or right to skip when the notch is locked and hover-expand is off.
- Custom settings window: position, monitor, size, opacity, collapsed view, timeline style, behavior toggles, and start with Windows.
- System tray icon with quick actions, restored automatically if Explorer restarts.
- Installer: per-user install (no admin), Start menu shortcut, optional desktop shortcut, optional start at sign-in, and an uninstaller in Settings → Apps that can also remove your settings. A portable exe is published alongside it.

### Fixed
- "Start with Windows" now writes the Startup Apps approval flag, so Windows no longer skips Music Notch at sign-in, and a "disabled" choice in Task Manager is respected.

### Performance
- Native Rust + Win32 + software Direct2D: about 11.5 MB of memory, and a ~350 KB executable.
- Event-driven media updates; the frame timer only runs while something moves; idle working-set trimming.
- Partial redraws: bars-only and scrolling-title frames repaint just their strip, and the visualizer is rasterized straight into the bitmap.
