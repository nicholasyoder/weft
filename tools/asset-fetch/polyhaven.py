"""Fetches CC0 assets from Poly Haven listed in a manifest and imports them
with `engine import`. Dev-side tooling (ADR-0009, ADR-0023), not engine code.

    python3 tools/asset-fetch/polyhaven.py games/campsite/assets-src/polyhaven.toml \
        --assets-dir games/campsite/assets [--engine target/debug/engine]

Manifest entries:

    [[asset]]
    id = "stone_fire_pit"   # Poly Haven asset id
    kind = "model"          # model | texture | hdri
    res = "1k"              # Poly Haven resolution key
    md5 = "..."             # optional: md5 of the main file, to pin a version

- model:   the glTF plus its .bin and textures, imported as one glTF. If
           a translucent or cutout material lost its alpha map on export
           (see `restore_alpha`), the map is fetched and merged back in,
           and the repaired copy, `<id>.alpha.gltf`, is what's imported.
- texture: the diffuse / ARM / normal (GL) maps, each imported as an image.
- hdri:    the .hdr, imported as an environment map.

Downloads are cached next to the manifest in `.cache/` (gitignored). The
store is content-addressed and import is deterministic, so the same
manifest always produces the same hashes; a pinned md5 that no longer
matches upstream fails loudly instead of silently changing them.

Prints one JSON object per asset: its id and the import output.

Restoring alpha needs Pillow (`pip install pillow`); assets that don't
need it don't import it.
"""

import argparse
import hashlib
import json
import os
import subprocess
import sys
import tomllib
import urllib.request

API = "https://api.polyhaven.com"
USER_AGENT = "weft-asset-fetch"


def get(url):
    req = urllib.request.Request(url, headers={"User-Agent": USER_AGENT})
    with urllib.request.urlopen(req, timeout=120) as r:
        return r.read()


def fetch(url, path, md5=None):
    if not os.path.exists(path):
        os.makedirs(os.path.dirname(path), exist_ok=True)
        data = get(url)
        tmp = path + ".part"
        with open(tmp, "wb") as f:
            f.write(data)
        os.replace(tmp, path)
    if md5 is not None:
        with open(path, "rb") as f:
            actual = hashlib.md5(f.read()).hexdigest()
        if actual != md5:
            sys.exit(f"error: {path}: md5 {actual} != expected {md5}")
    return path


# The suffixes Poly Haven gives an alpha map's name.
ALPHA_MAPS = ("alpha", "opacity")


def map_file(files, aid, image_name, res, fmt):
    """The API's file entry for the map an image is named after
    (`<asset id>_<map>`), at `res` in `fmt`. The API's keys don't always
    match the image's spelling ("diff" is "Diffuse", "alpha" can be
    "Alpha"), so the match ignores case and knows that one alias."""
    if not image_name.startswith(aid + "_"):
        sys.exit(f"error: {aid}: can't tell which map image '{image_name}' is")
    key = image_name[len(aid) + 1 :]
    by_lower = {k.lower(): k for k in files}
    for candidate in (key, "diffuse" if key == "diff" else None):
        if candidate is not None and candidate.lower() in by_lower:
            return files[by_lower[candidate.lower()]][res][fmt]
    sys.exit(f"error: {aid}: no '{key}' map in the API's file list")


def restore_alpha(gltf_path, aid, res, files):
    """Poly Haven's glTFs lose their alpha maps. When Blender's exporter
    merges a diffuse and an alpha map into one base-color image it names
    it "<diffuse>-<alpha>", but the published file points that image at a
    plain JPEG (the diffuse, or for some assets the alpha map itself), so
    a BLEND or MASK material ends up with no alpha at all (alley P5). This
    fetches both maps at `res`, merges them into an RGBA PNG, and gives
    each such material that image as a new texture of its own (an opaque
    material sharing the atlas keeps the original). Writes the result as
    `<id>.alpha.gltf` beside the original and returns its path, or the
    original's when nothing needed restoring."""
    with open(gltf_path) as f:
        gltf = json.load(f)
    out_dir = os.path.dirname(gltf_path)
    restored = {}  # original texture index -> new texture index
    for material in gltf.get("materials", []):
        if material.get("alphaMode", "OPAQUE") == "OPAQUE":
            continue
        info = material.get("pbrMetallicRoughness", {}).get("baseColorTexture")
        if info is None:
            continue
        texture = gltf["textures"][info["index"]]
        name = gltf["images"][texture["source"]].get("name", "")
        color_name, _, alpha_name = name.partition("-")
        if alpha_name.rsplit("_", 1)[-1].lower() not in ALPHA_MAPS:
            continue
        if info["index"] not in restored:
            from PIL import Image  # only assets that need it

            color = fetch(
                map_file(files, aid, color_name, res, "jpg")["url"],
                os.path.join(out_dir, "textures", f"{color_name}_{res}.jpg"),
            )
            alpha_file = map_file(files, aid, alpha_name, res, "png")
            alpha = fetch(
                alpha_file["url"],
                os.path.join(out_dir, "textures", f"{alpha_name}_{res}.png"),
                alpha_file["md5"],
            )
            rgba = Image.open(color).convert("RGB")
            mask = Image.open(alpha)
            # 16-bit maps scale down to 8 bits, rounding; others are 8-bit.
            if mask.mode.startswith("I"):
                mask = mask.convert("I").point(lambda v: v * (1 / 257) + 0.5)
            rgba.putalpha(mask.convert("L"))
            uri = f"textures/{name}_{res}_rgba.png"
            rgba.save(os.path.join(out_dir, uri))
            gltf["images"].append({"mimeType": "image/png", "name": name, "uri": uri})
            gltf["textures"].append(dict(texture, source=len(gltf["images"]) - 1))
            restored[info["index"]] = len(gltf["textures"]) - 1
        info["index"] = restored[info["index"]]
    if not restored:
        return gltf_path
    path = os.path.join(out_dir, f"{aid}.alpha.gltf")
    with open(path, "w") as f:
        json.dump(gltf, f, indent=2)
    return path


def fetch_asset(entry, cache):
    aid, kind, res = entry["id"], entry["kind"], entry.get("res", "1k")
    files = json.loads(get(f"{API}/files/{aid}"))
    out = os.path.join(cache, aid, res)
    if kind == "model":
        g = files["gltf"][res]["gltf"]
        main = fetch(g["url"], os.path.join(out, f"{aid}.gltf"), entry.get("md5"))
        for rel, f in g["include"].items():
            fetch(f["url"], os.path.join(out, rel), f["md5"])
        return [restore_alpha(main, aid, res, files)]
    if kind == "texture":
        paths = []
        for key in ("Diffuse", "arm", "nor_gl"):
            f = files[key][res]["jpg"]
            paths.append(fetch(f["url"], os.path.join(out, f"{aid}_{key}_{res}.jpg"), f["md5"]))
        return paths
    if kind == "hdri":
        f = files["hdri"][res]["hdr"]
        return [fetch(f["url"], os.path.join(out, f"{aid}_{res}.hdr"), entry.get("md5", f["md5"]))]
    sys.exit(f"error: {aid}: unknown kind '{kind}' (model | texture | hdri)")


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
        results = []
        for path in fetch_asset(entry, cache):
            r = subprocess.run(
                [args.engine, "import", path, "--assets-dir", args.assets_dir, "--format", "json"],
                capture_output=True,
                text=True,
            )
            if r.returncode != 0:
                sys.exit(f"error: importing {path}: {r.stderr.strip()}")
            results.append({"file": os.path.basename(path), "import": json.loads(r.stdout)})
        print(json.dumps({"id": entry["id"], "kind": entry["kind"], "results": results}))


if __name__ == "__main__":
    main()
