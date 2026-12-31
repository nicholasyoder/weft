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
    compress_textures = true # optional: store textures as BC7 (ADR-0106)

- model:   the glTF plus its .bin and textures, imported as one glTF. If
           a translucent or cutout material lost its alpha map on export
           (see `restore_alpha`), the map is fetched and merged back in,
           and the repaired copy, `<id>.alpha.gltf`, is what's imported.
- texture: the diffuse / ARM / normal (GL) maps, each imported as an image.
- hdri:    the .hdr, imported as an environment map.

A model can also be imported as a kit (`engine import --kit`, ADR-0057):
one prefab per glTF node, each module at its own origin, written as a
prefab library a scene lists in `prefab_files` (ADR-0056). The game's
policy for the kit's materials goes in the manifest, not in the
generated file, so the library is rebuilt from the manifest alone:

    [asset.kit]
    out = "../scenes/kit/factory.toml"   # relative to the manifest
    prefix = "factory_"                  # prefab names are one namespace
    arm_occlusion = true                 # the ARM map is the occlusion map too (ADR-0043)
    [asset.kit.components.MeshRef]      # merged into every part's component
    two_sided_shadow = true
    [asset.kit.parts.windows_glass.components.Material]   # into parts named so
    color = [0.4, 0.4, 0.4]

`lod = true` in `[asset.kit]` imports with `--lod` (ADR-0068): each part's
`MeshRef.lod` holds its generated levels of detail.

A key set in `components` or `parts` replaces the import's value. A
`parts` entry that names no part in the kit is an error. `exclude` lists
node-name prefixes to leave out of the library, such as a kit's
ready-assembled copies of its own modules (`exclude = ["preset_"]`); a
prefix that matches no module is an error.

A model Poly Haven's glTF doesn't serve as is can be converted from
another of its formats instead, in headless Blender (`blender_convert.py`,
ADR-0061), with an optional hook script that fixes the asset up before
export (a rig rebuilt, clips authored):

    [asset.convert]
    from = "blend"                       # blend | fbx | gltf: the format to fetch
    hook = "../../../tools/asset-fetch/rigs/street_rat.py"   # relative to the manifest

`md5` then pins that file. The converted glTF is what's imported.
`from = "gltf"` round-trips Poly Haven's own glTF through Blender, for a
hook that only reshapes the model (`hooks/rollershutter_door.py` splits
the shutter's curtain from its frame).

A model can also be written as a one-prefab library (`engine import
--prefab`), with the manifest's component settings merged in like a kit's.
An animated model's prefab carries one `Animator` with its clips by name
(ADR-0087), and the library lists them in a comment:

    [asset.prefab]
    out = "../scenes/rat.toml"           # relative to the manifest
    name = "rat"
    [asset.prefab.components.MeshRef]
    in_light_probes = false

A glTF Poly Haven serves with a part broken can instead be patched from
data in another of its formats, keeping the rest of the file (and so
every other mesh's hash) as it is. The hook runs in headless Blender with
that file open and the glTF given, and writes `<id>.patched.gltf`; the
maps it names are fetched into the glTF's textures/ first (JPEG):

    [asset.patch]
    from = "blend"                       # the format to open in Blender
    hook = "../../../tools/asset-fetch/hooks/fir_tree_01.py"   # relative to the manifest
    maps = ["trunk_c_diff", "trunk_c_arm", "trunk_c_nor_gl"]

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
import re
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


CONVERT_FORMATS = ("blend", "fbx", "gltf")
CONVERTER = os.path.join(os.path.dirname(os.path.abspath(__file__)), "blender_convert.py")


def convert_model(entry, files, out, manifest_dir, blender):
    """Fetches the model in `[asset.convert] from`'s format, with the
    textures it references at their relative paths, and converts it to a
    glTF in headless Blender, through the entry's hook if it has one.
    Returns the glTF's path."""
    aid, res, conv = entry["id"], entry.get("res", "1k"), entry["convert"]
    source = conv.get("from")
    if source not in CONVERT_FORMATS:
        sys.exit(f"error: {aid}: [asset.convert] from must be one of {CONVERT_FORMATS}")
    f = files[source][res][source]
    src_dir = os.path.join(out, source)
    path = fetch(f["url"], os.path.join(src_dir, f"{aid}.{source}"), entry.get("md5"))
    for rel, inc in f.get("include", {}).items():
        fetch(inc["url"], os.path.join(src_dir, rel), inc["md5"])
    gltf = os.path.join(out, "converted", f"{aid}.gltf")
    cmd = [blender, "-b", "--factory-startup", "--python-exit-code", "1", "--python", CONVERTER, "--", path, "--out", gltf]
    if "hook" in conv:
        hook = os.path.normpath(os.path.join(manifest_dir, conv["hook"]))
        if not os.path.isfile(hook):
            sys.exit(f"error: {aid}: [asset.convert] hook {hook} doesn't exist")
        cmd += ["--hook", hook]
    r = subprocess.run(cmd, capture_output=True, text=True)
    if r.returncode != 0 or not os.path.isfile(gltf):
        sys.exit(f"error: {aid}: converting {path} in Blender failed:\n{r.stdout[-2000:]}{r.stderr[-2000:]}")
    return gltf


def patch_model(entry, files, out, manifest_dir, blender, gltf):
    """Runs an `[asset.patch]` hook: fetches the model in `from`'s format
    and the hook's `maps` (beside the glTF's other textures), then runs
    the hook in headless Blender with that file open, which reads `gltf`
    and writes `<id>.patched.gltf` beside it. Returns its path."""
    aid, res, spec = entry["id"], entry.get("res", "1k"), entry["patch"]
    source = spec.get("from")
    if source not in CONVERT_FORMATS:
        sys.exit(f"error: {aid}: [asset.patch] from must be one of {CONVERT_FORMATS}")
    f = files[source][res][source]
    path = fetch(f["url"], os.path.join(out, source, f"{aid}.{source}"), f["md5"])
    for name in spec.get("maps", []):
        m = map_file(files, aid, f"{aid}_{name}", res, "jpg")
        fetch(m["url"], os.path.join(out, "textures", f"{aid}_{name}_{res}.jpg"), m["md5"])
    hook = os.path.normpath(os.path.join(manifest_dir, spec.get("hook", "")))
    if not os.path.isfile(hook):
        sys.exit(f"error: {aid}: [asset.patch] hook {hook} doesn't exist")
    patched = os.path.join(out, f"{aid}.patched.gltf")
    cmd = [blender, "-b", "--factory-startup", path, "--python-exit-code", "1", "--python", hook, "--", gltf, "--out", patched]
    r = subprocess.run(cmd, capture_output=True, text=True)
    if r.returncode != 0 or not os.path.isfile(patched):
        sys.exit(f"error: {aid}: patching {gltf} in Blender failed:\n{r.stdout[-2000:]}{r.stderr[-2000:]}")
    return patched


def fetch_asset(entry, cache, manifest_dir, blender):
    aid, kind, res = entry["id"], entry["kind"], entry.get("res", "1k")
    files = json.loads(get(f"{API}/files/{aid}"))
    out = os.path.join(cache, aid, res)
    if kind == "model" and "convert" in entry:
        return [convert_model(entry, files, out, manifest_dir, blender)]
    if kind == "model":
        g = files["gltf"][res]["gltf"]
        main = fetch(g["url"], os.path.join(out, f"{aid}.gltf"), entry.get("md5"))
        for rel, f in g["include"].items():
            fetch(f["url"], os.path.join(out, rel), f["md5"])
        path = restore_alpha(main, aid, res, files)
        if "patch" in entry:
            path = patch_model(entry, files, out, manifest_dir, blender, path)
        return [path]
    if kind == "texture":
        paths = []
        for key in MAP_USES:
            f = files[key][res]["jpg"]
            paths.append(fetch(f["url"], os.path.join(out, f"{aid}_{key}_{res}.jpg"), f["md5"]))
        return paths
    if kind == "hdri":
        f = files["hdri"][res]["hdr"]
        return [fetch(f["url"], os.path.join(out, f"{aid}_{res}.hdr"), entry.get("md5", f["md5"]))]
    sys.exit(f"error: {aid}: unknown kind '{kind}' (model | texture | hdri)")


# What each map of a texture asset holds, for `engine import --texture-use`.
MAP_USES = {"Diffuse": "color", "arm": "data", "nor_gl": "normal"}


def compress_options(entry, path):
    """The `engine import` flags that store the textures of `path`, one of
    `entry`'s files, compressed (ADR-0106): none unless it asks."""
    compress = entry.get("compress_textures", False)
    if not isinstance(compress, bool):
        sys.exit(f"error: {entry['id']}: compress_textures must be true or false, not {compress!r}")
    if not compress:
        return []
    if entry["kind"] == "hdri":
        sys.exit(f"error: {entry['id']}: compress_textures doesn't apply to an hdri")
    if entry["kind"] == "model":
        return ["--compress-textures"]
    name = os.path.basename(path)
    use = next(u for key, u in MAP_USES.items() if name.startswith(f"{entry['id']}_{key}_"))
    return ["--compress-textures", "--texture-use", use]


def fmt(value):
    """A TOML value on one line (tomllib reads, nothing in the standard
    library writes)."""
    if isinstance(value, bool):
        return "true" if value else "false"
    if isinstance(value, int):
        return str(value)
    if isinstance(value, float):
        return repr(value)
    if isinstance(value, str):
        return json.dumps(value)
    if isinstance(value, list):
        return "[" + ", ".join(fmt(v) for v in value) + "]"
    if isinstance(value, dict):
        return "{ " + ", ".join(f"{k} = {fmt(v)}" for k, v in value.items()) + " }"
    raise TypeError(value)


def patch(components, layers):
    """`components` with each layer's components merged in, key by key."""
    out = {name: dict(fields) for name, fields in components.items()}
    for layer in layers:
        for name, fields in layer.items():
            out.setdefault(name, {}).update(fields)
    return out


def kit_library(entry, imported, manifest_dir):
    """Writes the kit library an `[asset.kit]` entry asks for, from a
    `--kit` import's JSON: the import's fragment with every prefab renamed
    `<prefix><node>` and the manifest's component settings applied."""
    kit = entry["kit"]
    prefix = kit.get("prefix", "")
    shared = kit.get("components", {})
    by_part = {name: p.get("components", {}) for name, p in kit.get("parts", {}).items()}
    used = set()
    # The import's comment per prefab: its bounds and catalogue position.
    notes = dict(re.findall(r"^# (\S+): (bounds .*)$", imported["fragment"], re.M))
    prefabs = tomllib.loads(imported["fragment"])["prefab"]
    exclude = kit.get("exclude", [])
    for prefix_ in exclude:
        if not any(node.startswith(prefix_) for node in prefabs):
            sys.exit(f"error: {entry['id']}: [asset.kit] exclude: no module starts with {prefix_!r}")
    prefabs = {n: b for n, b in prefabs.items() if not any(n.startswith(x) for x in exclude)}

    def settle(components, part):
        layers = [shared]
        if part in by_part:
            used.add(part)
            layers.append(by_part[part])
        out = patch(components, layers)
        material = out.get("Material")
        if kit.get("arm_occlusion") and material and "metallic_roughness_texture" in material:
            material.setdefault("occlusion_texture", material["metallic_roughness_texture"])
        return out

    lines = [
        f"# GENERATED by tools/asset-fetch/polyhaven.py: Poly Haven's {entry['id']}",
        "# (CC0) imported as a kit (`engine import --kit`, ADR-0057), with the",
        "# [asset.kit] settings from its manifest entry. Re-run the fetch; don't",
        "# edit this file.",
        "#",
        f"# {len(prefabs)} prefabs, one per module, each `{prefix}<node>` at its own",
        "# origin: a wall module's origin is its bottom-right corner seen from",
        "# the front, which faces +Z.",
    ]
    for node, body in prefabs.items():
        name = prefix + node
        lines += ["", f"# {name}: {notes.get(node, '')}".rstrip()]
        if "part" in body:
            # A skinned module's Animator is the placement's (ADR-0087).
            if body.get("components"):
                lines.append(f"[prefab.{name}]")
                for c, fields in body["components"].items():
                    lines.append(f"components.{c} = {fmt(fields)}")
            for part in body["part"]:
                lines += [f"[[prefab.{name}.part]]", f"name = {fmt(part['name'])}"]
                for c, fields in settle(part["components"], part["name"]).items():
                    lines.append(f"components.{c} = {fmt(fields)}")
        else:
            lines.append(f"[prefab.{name}]")
            for c, fields in settle(body["components"], None).items():
                lines.append(f"components.{c} = {fmt(fields)}")
    unused = sorted(set(by_part) - used)
    if unused:
        sys.exit(f"error: {entry['id']}: [asset.kit.parts] names no part in the kit: {unused}")
    out = os.path.normpath(os.path.join(manifest_dir, kit["out"]))
    os.makedirs(os.path.dirname(out), exist_ok=True)
    with open(out, "w") as f:
        f.write("\n".join(lines) + "\n")
    return out


def prefab_library(entry, imported, manifest_dir):
    """Writes the one-prefab library an `[asset.prefab]` entry asks for,
    from a `--prefab` import's JSON, with the manifest's component
    settings merged into every part. A multi-part prefab's shared
    components (an animated model's Animator, ADR-0087) stay shared, with
    the manifest's settings for them merged in there."""
    spec = entry["prefab"]
    name = spec["name"]
    shared = spec.get("components", {})
    prefab = tomllib.loads(imported["fragment"])["prefab"][name]
    lines = [
        f"# GENERATED by tools/asset-fetch/polyhaven.py: Poly Haven's {entry['id']}",
        "# (CC0) imported as one prefab (`engine import --prefab`), with the",
        "# [asset.prefab] settings from its manifest entry. Re-run the fetch; don't",
        "# edit this file.",
    ]
    if "convert" in entry:
        hook = os.path.basename(entry["convert"].get("hook", ""))
        lines.append(f"# Converted from its .{entry['convert']['from']} in Blender{f' by {hook}' if hook else ''} (ADR-0061).")
    if imported.get("clips"):
        lines += ["#", "# Clips, by name for `Animator.clip` (ADR-0087); the prefab plays the first:"]
        for clip in imported["clips"]:
            lines.append(f"#   {clip['name']} ({clip['duration']:.3f} s)")
    lines.append("")
    if "part" in prefab:
        placement = prefab.get("components", {})
        if placement:
            lines.append(f"[prefab.{name}]")
            mine = {c: f for c, f in shared.items() if c in placement}
            for c, fields in patch(placement, [mine]).items():
                lines.append(f"components.{c} = {fmt(fields)}")
        rest = {c: f for c, f in shared.items() if c not in placement}
        for part in prefab["part"]:
            lines += [f"[[prefab.{name}.part]]", f"name = {fmt(part['name'])}"]
            for c, fields in patch(part["components"], [rest]).items():
                lines.append(f"components.{c} = {fmt(fields)}")
    else:
        lines.append(f"[prefab.{name}]")
        for c, fields in patch(prefab["components"], [shared]).items():
            lines.append(f"components.{c} = {fmt(fields)}")
    out = os.path.normpath(os.path.join(manifest_dir, spec["out"]))
    os.makedirs(os.path.dirname(out), exist_ok=True)
    with open(out, "w") as f:
        f.write("\n".join(lines) + "\n")
    return out


def main():
    p = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    p.add_argument("manifest")
    p.add_argument("--assets-dir", required=True)
    p.add_argument("--engine", default="target/debug/engine")
    p.add_argument("--blender", default="blender", help="for [asset.convert] entries")
    args = p.parse_args()

    with open(args.manifest, "rb") as f:
        manifest = tomllib.load(f)
    manifest_dir = os.path.dirname(os.path.abspath(args.manifest))
    cache = os.path.join(manifest_dir, ".cache")

    for entry in manifest.get("asset", []):
        results = []
        fetched = fetch_asset(entry, cache, manifest_dir, args.blender)
        for path in fetched:
            r = subprocess.run(
                [args.engine, "import", path, *compress_options(entry, path), "--assets-dir", args.assets_dir, "--format", "json"],
                capture_output=True,
                text=True,
            )
            if r.returncode != 0:
                sys.exit(f"error: importing {path}: {r.stderr.strip()}")
            results.append({"file": os.path.basename(path), "import": json.loads(r.stdout)})
        if "kit" in entry:
            if entry["kind"] != "model":
                sys.exit(f"error: {entry['id']}: only a model can be imported as a kit")
            path = fetched[0]
            lod = ["--lod"] if entry["kit"].get("lod") else []
            r = subprocess.run(
                [args.engine, "import", path, "--kit", *lod, *compress_options(entry, path), "--assets-dir", args.assets_dir, "--format", "json"],
                capture_output=True,
                text=True,
            )
            if r.returncode != 0:
                sys.exit(f"error: importing {path} as a kit: {r.stderr.strip()}")
            imported = json.loads(r.stdout)
            library = kit_library(entry, imported, manifest_dir)
            results.append({"file": os.path.basename(path), "kit": library, "import": imported})
        if "prefab" in entry:
            if entry["kind"] != "model" or "kit" in entry:
                sys.exit(f"error: {entry['id']}: only a model that isn't a kit can be imported as a prefab")
            path = fetched[0]
            r = subprocess.run(
                [args.engine, "import", path, "--prefab", entry["prefab"]["name"], *compress_options(entry, path), "--assets-dir", args.assets_dir, "--format", "json"],
                capture_output=True,
                text=True,
            )
            if r.returncode != 0:
                sys.exit(f"error: importing {path} as a prefab: {r.stderr.strip()}")
            imported = json.loads(r.stdout)
            library = prefab_library(entry, imported, manifest_dir)
            results.append({"file": os.path.basename(path), "prefab": library, "import": imported})
        print(json.dumps({"id": entry["id"], "kind": entry["kind"], "results": results}))


if __name__ == "__main__":
    main()
