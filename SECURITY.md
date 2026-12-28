# Security policy

## Reporting a vulnerability

Please **don't open a public issue** for security problems.
Report them privately through GitHub: **Security → Report a vulnerability** on this repository.
Include what you found, how to reproduce it, and which version you used. You'll get a reply as soon as possible,
and a fix will ship as a new release with credit to you (if you want it).

## Supported versions

Only the [latest release](https://github.com/m-afnan-ali/Music-Notch/releases/latest) receives security fixes.
The installer upgrades in place, so updating is just running the newest setup.

## What Music Notch does (and doesn't) do

- **No network access.** It never connects to the internet and has no telemetry or auto-updater.
  *Check for updates* only opens a page in your browser.
- **No admin rights.** It runs as your normal user and installs per user. Nothing runs elevated.
- **Reads what Windows shares**: the playing app's title, artist, cover and position (from the
  Windows media controls), and the output volume level.
- **Listens only for the screen glow.** While *All around* or *From the notch* follows music, or the glow shows because
  a music app you chose fills the screen, it reads the sound your PC plays to tell bass, voice and highs apart.
  That happens in memory and leaves six loudness numbers. No sound is saved or sent, and the microphone is
  never used.
- **Looks at windows and the pointer, never at what you type.** To step aside in time it checks which app is in
  front, where windows are and Windows' list of games. While it is tucked into a strip, and until the pointer leaves
  after that, it checks where the pointer is and whether a mouse button was pressed. At start it checks if a keyboard
  layout needs AltGr+N. None of this is saved, except apps you choose to hide over.
- **Writes only** its own settings (`%APPDATA%\MusicNotch\settings.ini`), its own startup entry when you turn
  *Start with Windows* on, and the playing app's volume when you scroll over the notch or click to mute (the system
  volume if the app has none of its own).
  The settings include which media apps it has seen (such as Spotify or Chrome), never what they played.

## Hardening

- **DLLs load from System32 only.** The exe is linked with `/DEPENDENTLOADFLAG:0x800` and calls
  `SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32)`, so a malicious DLL placed next to the exe
  (for example in a Downloads folder) is never loaded.
- **Exploit mitigations**: ASLR (high entropy), DEP/NX, Control Flow Guard and CET shadow-stack compatibility.
  CI fails the build if any of these go missing.
- **No runtime dependencies to plant**: the C runtime is linked statically.
- **Untrusted input is bounded**: song text from other apps is stripped of control and text-direction-spoofing
  characters and capped in length; cover art is size- and dimension-limited, and only Windows' built-in decoders
  for JPEG, PNG, GIF, BMP and WebP ever see it (never codecs other software installed); the settings file
  is size-limited and every value is clamped. Unit tests feed it corrupted images and damaged settings files.
- **Nothing for developers ships**: screenshot and recording tools are only in builds made with `--features dev`.
- **Written in Rust**, with `unsafe` limited to Windows API calls.

## Verifying a download

Every release includes `SHA256SUMS.txt` and signed **build provenance** that proves the files were built by this
repository's GitHub Actions workflow from a specific commit.

```powershell
# Compare with the matching line in SHA256SUMS.txt
Get-FileHash .\Music-Notch-Setup-2.1.1.exe
```

```bash
# With the GitHub CLI
gh attestation verify Music-Notch-Setup-2.1.1.exe --repo m-afnan-ali/Music-Notch
```

The exe isn't code-signed yet, so Windows SmartScreen may warn the first time you run it.

## Build pipeline

- Third-party GitHub Actions are pinned to exact commits; Dependabot proposes updates.
- The job that builds can only read the repository. A separate job, for version tags only, signs and publishes the files.
- Release builds use no shared cache.
- The build fails if networking crates, networking features or networking DLLs turn up in the app.
- Downloaded build tools are verified by SHA-256 hash and Authenticode signature.
- Every build runs `cargo audit` against the RustSec advisory database, plus lint and unit tests.
