<div align="center">

<img src="assets/icon.png" width="88" alt="">

# Music Notch

A now-playing notch for Windows.

<img src="docs/notch-collapsed.png" width="400" alt="The notch, closed">

<img src="docs/notch-expanded.png" width="540" alt="The notch, open">

<img src="docs/notch-visualizer.png" width="400" alt="The notch with the visualizer on">

</div>

Shows what's playing at the top of your screen and lets you control it from there. Works with Spotify, Apple Music, YouTube in your browser, and anything else that shows up in the Windows media controls.

It's a small native app written in Rust. It never goes online, and it hides itself when you're in a game or fullscreen.

## Download

Get the installer or the portable exe from [Releases](https://github.com/m-afnan-ali/Music-Notch/releases/latest). Needs 64-bit Windows 10 (1809+) or 11.

The app isn't signed, so SmartScreen might complain. Click **More info > Run anyway**.

## Build

```
cargo build --release
```

Needs Rust 1.84+ (MSVC) and the Windows SDK.

## License

[MIT](LICENSE)
