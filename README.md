<div align="center">

<img src="assets/icon.png" width="88" alt="">

# Music Notch

A now-playing notch for Windows.

<img src="docs/demo.gif" width="480" alt="Opening the notch, seeking, skipping a song and changing the volume">

</div>

Shows what's playing at the top of your screen and lets you control it from there. Works with Spotify, Apple Music, YouTube in your browser, and anything else that shows up in the Windows media controls.

If you want, it can also light up the edges of your screen in the cover's colors, moving with the bass and the voices. For that it listens to what your PC plays. The sound is never saved or sent.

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

[MIT](LICENSE). The bundled fonts, Bricolage Grotesque and JetBrains Mono, are under the [SIL Open Font License 1.1](assets/fonts).
