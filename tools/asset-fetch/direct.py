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

Several clips of one recording (the steps of a walk) share its download:
the first entry has the url, and the others name that entry instead, with
its licence, source, author and title theirs too:

    [[asset]]
    id = "step_2"
    from = "step_1"                     # an earlier entry with a url
    [asset.clip]
    start = 1.86
    ...

A model made of several files (a mesh, its textures, clips on its rig)
is one entry with `[[asset.file]]` tables instead of a `url`, converted
to one glTF in headless Blender (`blender_convert.py`, ADR-0061):

    [[asset]]
    id = "hiker"
    license = "MIT"
    base = "https://raw.githubusercontent.com/<owner>/<repo>/<commit>/"
    [[asset.file]]
    url = "Assets/.../Male_Adult_05.fbx"  # relative to `base`
    path = "Male_Adult_05.fbx"           # where it's cached; the url's name by default
    sha256 = "..."
    [asset.convert]
    input = "Male_Adult_05.fbx"          # the file Blender opens; the first by default
    hook = "../../../tools/asset-fetch/rigs/rocketbox.py"   # relative to the manifest
    out = "glb"                          # glb (the default) | gltf
    [asset.convert.args]                 # optional: JSON, for apply(context, args)
    clips = [{ name = "walk", file = "clips/m_walk_neutral.max.fbx" }]

An entry can also have `like`, a directory relative to the manifest: an
asset store holding the skeleton and clips of the import the scenes name
(`engine import --like`, ADR-0097). Another Blender's floats differ in
their last bits; what is the same within the stored precision keeps the
hash it has there.

A model entry can have `lod = true` (`engine import --lod`: levels of
detail, ADR-0068 and ADR-0102), and a model or image `max_texture_size`,
the most texels a texture is stored with on its longest side (ADR-0103):

    lod = true
    max_texture_size = 1024

Either can have `compress_textures = true`, which stores textures as BC7
with their mips (ADR-0106), and an image `texture_use`, what it holds
("color", the default, "data" or "normal"), for either of the two:

    compress_textures = true
    texture_use = "normal"

The hook's args also get `dir`, the directory the files were fetched to.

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
numpy; conversions need Blender (`--blender`).

Downloads are cached next to the manifest in `.cache/` (gitignored).
Prints one JSON object per asset: its id and the import output.
"""

import argparse
import hashlib
import json
import os
import shutil
import subprocess
import sys
import tomllib
import urllib.parse
import urllib.request

USER_AGENT = "weft-asset-fetch"
SAMPLE_RATE = 48000
# What `engine import --texture-use` takes.
TEXTURE_USES = ("color", "data", "normal")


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


CONVERTER = os.path.join(os.path.dirname(os.path.abspath(__file__)), "blender_convert.py")


def convert_files(entry, cache, manifest_dir, blender):
    """Fetches an entry's `[[asset.file]]`s and converts them to one glTF
    in headless Blender, through its `[asset.convert]` hook. Returns the
    glTF's path."""
    aid = entry["id"]
    src = os.path.join(cache, aid, "files")
    paths = []
    for f in entry["file"]:
        for key in ("url", "sha256"):
            if key not in f:
                sys.exit(f"error: asset {aid}: a [[asset.file]] is missing '{key}'")
        rel = f.get("path", os.path.basename(f["url"].split("?")[0]))
        if os.path.isabs(rel) or ".." in rel.split("/"):
            sys.exit(f"error: asset {aid}: file path {rel} must stay inside the cache")
        url = urllib.parse.urljoin(entry.get("base", ""), f["url"])
        paths.append(fetch(url, os.path.join(src, rel), f["sha256"]))
    conv = entry.get("convert")
    if conv is None:
        sys.exit(f"error: asset {aid}: [[asset.file]]s need an [asset.convert] to make one model")
    fmt = conv.get("out", "glb")
    if fmt not in ("glb", "gltf"):
        sys.exit(f"error: asset {aid}: [asset.convert] out must be glb or gltf")
    path = os.path.join(src, conv["input"]) if "input" in conv else paths[0]
    if path not in paths:
        sys.exit(f"error: asset {aid}: [asset.convert] input {conv['input']} isn't one of its files")
    out = os.path.join(cache, aid, "converted", f"{aid}.{fmt}")
    cmd = [blender, "-b", "--factory-startup", "--python-exit-code", "1", "--python", CONVERTER,
           "--", path, "--out", out]
    if "hook" in conv:
        hook = os.path.normpath(os.path.join(manifest_dir, conv["hook"]))
        if not os.path.isfile(hook):
            sys.exit(f"error: asset {aid}: [asset.convert] hook {hook} doesn't exist")
        cmd += ["--hook", hook, "--hook-args", json.dumps({**conv.get("args", {}), "dir": src})]
    r = subprocess.run(cmd, capture_output=True, text=True)
    if r.returncode != 0 or not os.path.isfile(out):
        sys.exit(f"error: asset {aid}: converting {path} in Blender failed:\n{r.stdout[-3000:]}{r.stderr[-2000:]}")
    return out


SHARED = ("url", "sha256", "license", "source", "author", "title")


def share_downloads(assets):
    """Entries with `from` take on the download of the one they name, and
    where it's cached (`download`)."""
    by_id = {}
    for entry in assets:
        aid = entry.get("id", entry)
        if "from" in entry:
            first = by_id.get(entry["from"])
            if first is None or "url" not in first:
                sys.exit(f"error: asset {aid}: from = \"{entry['from']}\" names no earlier entry with a url")
            own = [key for key in SHARED if key in entry]
            if own:
                sys.exit(f"error: asset {aid}: {', '.join(own)} come from \"{entry['from']}\"; leave them out")
            entry = {**entry, **{key: first[key] for key in SHARED if key in first},
                     "download": first.get("download", first["id"])}
        if "id" in entry:
            by_id[entry["id"]] = entry
        yield entry


def fetch_asset(entry, cache, manifest_dir, blender):
    if "file" in entry:
        for key in ("id", "license"):
            if key not in entry:
                sys.exit(f"error: asset {entry.get('id', entry)}: missing '{key}'")
        return convert_files(entry, cache, manifest_dir, blender)
    for key in ("id", "url", "sha256", "license"):
        if key not in entry:
            sys.exit(f"error: asset {entry.get('id', entry)}: missing '{key}'")
    aid = entry["id"]
    first = entry.get("download", aid)
    name = first + os.path.splitext(entry["url"].split("?")[0])[1]
    path = fetch(entry["url"], os.path.join(cache, first, name), entry["sha256"])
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


def keep_reference(store, assets_dir):
    """Copies the blobs of `store`, an entry's `like`, that `assets_dir`
    lacks. A scene names those. The import stores a skeleton or clip that
    only drifted as the one there, but not a mesh: another Blender's last
    bits give a level of detail other triangles (ADR-0097)."""
    for shard in sorted(os.listdir(store)):
        for name in sorted(os.listdir(os.path.join(store, shard))):
            out = os.path.join(assets_dir, shard, name)
            if not os.path.exists(out):
                os.makedirs(os.path.dirname(out), exist_ok=True)
                shutil.copyfile(os.path.join(store, shard, name), out)


def import_options(entry, manifest_dir):
    """The `engine import` flags an entry asks for."""
    aid = entry["id"]
    options = []
    if "like" in entry:
        options += ["--like", os.path.normpath(os.path.join(manifest_dir, entry["like"]))]
    lod = entry.get("lod", False)
    if not isinstance(lod, bool):
        sys.exit(f"error: asset {aid}: lod must be true or false, not {lod!r}")
    if lod:
        options.append("--lod")
    size = entry.get("max_texture_size")
    if size is not None:
        if isinstance(size, bool) or not isinstance(size, int) or size < 1:
            sys.exit(f"error: asset {aid}: max_texture_size must be a whole number of texels, at least 1, not {size!r}")
        options += ["--max-texture-size", str(size)]
    compress = entry.get("compress_textures", False)
    if not isinstance(compress, bool):
        sys.exit(f"error: asset {aid}: compress_textures must be true or false, not {compress!r}")
    if compress:
        options.append("--compress-textures")
    use = entry.get("texture_use")
    if use is not None:
        if use not in TEXTURE_USES:
            sys.exit(f"error: asset {aid}: texture_use must be one of {TEXTURE_USES}, not {use!r}")
        options += ["--texture-use", use]
    return options


def main():
    p = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    p.add_argument("manifest")
    p.add_argument("--assets-dir", required=True)
    p.add_argument("--engine", default="target/debug/engine")
    p.add_argument("--blender", default="blender", help="for entries with [[asset.file]]s")
    args = p.parse_args()

    with open(args.manifest, "rb") as f:
        manifest = tomllib.load(f)
    manifest_dir = os.path.dirname(os.path.abspath(args.manifest))
    cache = os.path.join(manifest_dir, ".cache")

    for entry in share_downloads(manifest.get("asset", [])):
        path = fetch_asset(entry, cache, manifest_dir, args.blender)
        cmd = [args.engine, "import", path, "--assets-dir", args.assets_dir, "--format", "json"]
        cmd += import_options(entry, manifest_dir)
        r = subprocess.run(cmd, capture_output=True, text=True)
        if r.returncode != 0:
            sys.exit(f"error: importing {path}: {r.stderr.strip()}")
        if "like" in entry:
            keep_reference(os.path.join(manifest_dir, entry["like"]), args.assets_dir)
        print(json.dumps({"id": entry["id"], "file": os.path.basename(path),
                          "import": json.loads(r.stdout)}))


if __name__ == "__main__":
    main()
