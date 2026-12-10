"""Records docs/demo.gif, the animation in the README. Needs ffmpeg.

    cargo build --release --features record --target-dir target/record
    python tools/make_gif.py
"""

import pathlib
import subprocess
import tempfile

ROOT = pathlib.Path(__file__).resolve().parent.parent
EXE = ROOT / "target/record/release/music-notch.exe"
OUT = ROOT / "docs/demo.gif"

with tempfile.TemporaryDirectory() as tmp:
    subprocess.run([EXE, "--snapshot", tmp, "--record"], check=True)
    # One palette for the whole clip, so colors don't flicker between frames.
    graph = (
        "split[a][b];[a]palettegen=max_colors=256:stats_mode=full[p];"
        "[b][p]paletteuse=dither=bayer:bayer_scale=5:diff_mode=rectangle"
    )
    subprocess.run(
        ["ffmpeg", "-v", "error", "-y", "-framerate", "100/3", "-i", f"{tmp}/frame-%04d.png", "-vf", graph, OUT],
        check=True,
    )
print(f"{OUT}: {OUT.stat().st_size / 1e6:.1f} MB")
