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

- model:   the glTF plus its .bin and textures, imported as one glTF.
- texture: the diffuse / ARM / normal (GL) maps, each imported as an image.
- hdri:    the .hdr, imported as an environment map.

Downloads are cached next to the manifest in `.cache/` (gitignored). The
store is content-addressed and import is deterministic, so the same
manifest always produces the same hashes; a pinned md5 that no longer
matches upstream fails loudly instead of silently changing them.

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


def fetch_asset(entry, cache):
    aid, kind, res = entry["id"], entry["kind"], entry.get("res", "1k")
    files = json.loads(get(f"{API}/files/{aid}"))
    out = os.path.join(cache, aid, res)
    if kind == "model":
        g = files["gltf"][res]["gltf"]
        main = fetch(g["url"], os.path.join(out, f"{aid}.gltf"), entry.get("md5"))
        for rel, f in g["include"].items():
            fetch(f["url"], os.path.join(out, rel), f["md5"])
        return [main]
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
