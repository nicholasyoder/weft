"""Fetches files by URL listed in a manifest, checks them against pinned
hashes, optionally cuts a seamless loop from one, and imports each with
`engine import`. Dev-side tooling (ADR-0009, ADR-0023), not engine code;
the URL-pinned sibling of polyhaven.py, for sources without an API.

    python3 tools/asset-fetch/direct.py games/campsite/assets-src/audio.toml \
        --assets-dir games/campsite/assets [--engine target/debug/engine]

Manifest entries:

    [[asset]]
    id = "great_tit"                    # names the cached file
    url = "https://cdn.freesound.org/previews/429/429156_2056159-hq.ogg"
    sha256 = "..."                      # required: pins the download
    license = "CC0-1.0"                 # required, SPDX id; recorded, not fetched
    source = "https://freesound.org/people/isbeorn/sounds/429156/"
    author = "isbeorn"
    title = "great_tit.wav"

    [asset.loop]                        # optional: cut a seamless loop
    start = 0.0                         # seconds into the file
    length = 135.0                      # seconds, crossfade included
    crossfade = 4.0                     # seconds
    peak_db = -3.0                      # normalize the loop's peak to this
    sha256 = "..."                      # required: pins the processed WAV

    [asset.clip]                        # optional: cut a one-shot instead
    start = 31.65                       # seconds into the file
    length = 1.6                        # seconds
    fade_in = 0.01                      # seconds, from silence
    fade_out = 0.3                      # seconds, to silence
    peak_db = -3.0                      # normalize the clip's peak to this
    sha256 = "..."                      # required: pins the processed WAV

A clip is one moment of a longer recording (a rattle out of a minute of
them), mono, since a placed one-shot plays in mono anyway (ADR-0062),
with short fades so it starts and ends without a click.

A loop is decoded with ffmpeg, then numpy blends its last `crossfade`
seconds into its first with an equal-power fade, so playback wraps with
no click or jump in level, and writes 16-bit PCM WAV. Its sha256 is pinned
too: a different ffmpeg build could decode the source a bit differently,
which would silently change the store hash the scene names, so a mismatch
fails loudly instead (update the pin and the scene's hash together).
Plain files need only the Python standard library; loops need ffmpeg and
numpy.

Downloads are cached next to the manifest in `.cache/` (gitignored).
Prints one JSON object per asset: its id and the import output.
"""

import argparse
import hashlib
import json
import os
import subprocess
import sys
import tomllib
import urllib.request

USER_AGENT = "weft-asset-fetch"
SAMPLE_RATE = 48000


def sha256(path):
    with open(path, "rb") as f:
        return hashlib.sha256(f.read()).hexdigest()


def check(path, expected, what):
    actual = sha256(path)
    if actual != expected:
        sys.exit(f"error: {path}: {what} sha256 {actual} != pinned {expected}")


def fetch(url, path, expected):
    if not os.path.exists(path):
        os.makedirs(os.path.dirname(path), exist_ok=True)
        req = urllib.request.Request(url, headers={"User-Agent": USER_AGENT})
        with urllib.request.urlopen(req, timeout=300) as r:
            data = r.read()
        tmp = path + ".part"
        with open(tmp, "wb") as f:
            f.write(data)
        os.replace(tmp, path)
    check(path, expected, "download")
    return path


def make_loop(source, path, spec):
    import numpy as np  # only loops need numpy

    start, length, fade = spec["start"], spec["length"], spec["crossfade"]
    raw = subprocess.run(
        ["ffmpeg", "-v", "error", "-i", source, "-ss", str(start), "-t", str(length),
         "-ac", "2", "-ar", str(SAMPLE_RATE), "-f", "f64le", "-"],
        capture_output=True,
        check=True,
    ).stdout
    x = np.frombuffer(raw, dtype="<f8").reshape(-1, 2)
    n = int(round(fade * SAMPLE_RATE))
    if len(x) < 2 * n:
        sys.exit(f"error: {source}: a {length} s loop can't hold a {fade} s crossfade")
    # The tail fades out over the head as the head fades in; the result is
    # the body plus that blend, `crossfade` shorter than the cut, and its
    # last sample runs straight into its first.
    t = (np.arange(n) + 0.5) / n
    fade_in = np.sin(t * np.pi / 2)[:, None]
    fade_out = np.cos(t * np.pi / 2)[:, None]
    head = x[:n] * fade_in + x[-n:] * fade_out
    loop = np.concatenate([head, x[n:-n]])
    loop *= 10 ** (spec["peak_db"] / 20) / np.abs(loop).max()
    write_wav(np.round(loop * 32767).astype("<i2"), 2, path)
    check(path, spec["sha256"], "loop")
    return path


def write_wav(pcm, channels, path):
    """Writes 16-bit PCM at SAMPLE_RATE, atomically."""
    os.makedirs(os.path.dirname(path), exist_ok=True)
    tmp = path + ".part"
    with open(tmp, "wb") as f:
        data = pcm.tobytes()
        f.write(b"RIFF" + (36 + len(data)).to_bytes(4, "little") + b"WAVE")
        f.write(b"fmt " + (16).to_bytes(4, "little") + (1).to_bytes(2, "little"))
        f.write(channels.to_bytes(2, "little") + SAMPLE_RATE.to_bytes(4, "little"))
        f.write((SAMPLE_RATE * 2 * channels).to_bytes(4, "little") + (2 * channels).to_bytes(2, "little"))
        f.write((16).to_bytes(2, "little"))
        f.write(b"data" + len(data).to_bytes(4, "little") + data)
    os.replace(tmp, path)


def make_clip(source, path, spec):
    import numpy as np  # only clips and loops need numpy

    raw = subprocess.run(
        ["ffmpeg", "-v", "error", "-i", source, "-ss", str(spec["start"]), "-t", str(spec["length"]),
         "-ac", "1", "-ar", str(SAMPLE_RATE), "-f", "f64le", "-"],
        capture_output=True,
        check=True,
    ).stdout
    x = np.frombuffer(raw, dtype="<f8").copy()
    n_in = int(round(spec["fade_in"] * SAMPLE_RATE))
    n_out = int(round(spec["fade_out"] * SAMPLE_RATE))
    if len(x) < n_in + n_out or np.abs(x).max() == 0:
        sys.exit(f"error: {source}: the {spec['length']} s clip is too short for its fades, or silent")
    if n_in:
        x[:n_in] *= np.sin((np.arange(n_in) + 0.5) / n_in * np.pi / 2)
    if n_out:
        x[-n_out:] *= np.cos((np.arange(n_out) + 0.5) / n_out * np.pi / 2)
    x *= 10 ** (spec["peak_db"] / 20) / np.abs(x).max()
    write_wav(np.round(x * 32767).astype("<i2"), 1, path)
    check(path, spec["sha256"], "clip")
    return path


def fetch_asset(entry, cache):
    for key in ("id", "url", "sha256", "license"):
        if key not in entry:
            sys.exit(f"error: asset {entry.get('id', entry)}: missing '{key}'")
    aid = entry["id"]
    name = aid + os.path.splitext(entry["url"].split("?")[0])[1]
    path = fetch(entry["url"], os.path.join(cache, aid, name), entry["sha256"])
    if "loop" in entry and "clip" in entry:
        sys.exit(f"error: asset {aid}: give [asset.loop] or [asset.clip], not both")
    if "clip" in entry:
        for key in ("start", "length", "fade_in", "fade_out", "peak_db", "sha256"):
            if key not in entry["clip"]:
                sys.exit(f"error: asset {aid}: [asset.clip] missing '{key}'")
        return make_clip(path, os.path.join(cache, aid, f"{aid}_clip.wav"), entry["clip"])
    if "loop" not in entry:
        return path
    for key in ("start", "length", "crossfade", "peak_db", "sha256"):
        if key not in entry["loop"]:
            sys.exit(f"error: asset {aid}: [asset.loop] missing '{key}'")
    return make_loop(path, os.path.join(cache, aid, f"{aid}_loop.wav"), entry["loop"])


def main():
    p = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    p.add_argument("manifest")
    p.add_argument("--assets-dir", required=True)
    p.add_argument("--engine", default="target/debug/engine")
    args = p.parse_args()

    with open(args.manifest, "rb") as f:
        manifest = tomllib.load(f)
    cache = os.path.join(os.path.dirname(os.path.abspath(args.manifest)), ".cache")

    for entry in manifest.get("asset", []):
        path = fetch_asset(entry, cache)
        r = subprocess.run(
            [args.engine, "import", path, "--assets-dir", args.assets_dir, "--format", "json"],
            capture_output=True,
            text=True,
        )
        if r.returncode != 0:
            sys.exit(f"error: importing {path}: {r.stderr.strip()}")
        print(json.dumps({"id": entry["id"], "file": os.path.basename(path),
                          "import": json.loads(r.stdout)}))


if __name__ == "__main__":
    main()
