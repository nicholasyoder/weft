"""Checks the alley's layout for placement mistakes. Dev-side tooling, run
after the fetch (it needs the download cache, the store and a built
`engine` and `alley`):

    cargo build -p engine-cli --bin engine && cargo build -p alley
    python3 games/alley/assets-src/check_layout.py [--profile release]

Every mesh is looked up through `engine import --format json`'s `parts`
(ADR-0057): each part's stored mesh hash, its `bounds` in the stored
mesh's space, and the glTF node and material it came from. The kits are
imported with `--kit`, as the fetch imports them, so their meshes are in
their nodes' own space, as the walls place them.

Two checks, both reported, neither fixing anything (alley P19):

1. Walls: places each wall prefab of scenes/walls.toml at the origin in
   a scratch scene, so `alley inspect` gives every piece in its wall's
   frame (front +Z), rasterizes each placed module's front-facing
   surface on a 1 cm grid, and reports pairs of modules whose visible
   surfaces overlap within 1.5 cm of depth over more than 5 cm2: they
   z-fight. A dado's bevelled top meeting its wall leaves a harmless
   1 cm strip, filtered out.
2. Props: every meshed entity's world bounding box, from `alley inspect`
   of the real scene and its mesh's bounds. Reports props whose boxes
   overlap each other, or a wall piece that isn't a flat wall plane (a
   sill, a surround, a dado: boxes are loose, so read each hit against a
   render), and each prop instance's lowest point when it isn't on the
   street.
"""

import argparse
import glob
import itertools
import json
import os
import subprocess
import sys
import tempfile
import tomllib

import numpy as np

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
REPO = os.path.dirname(os.path.dirname(ROOT))
CACHE = os.path.join(ROOT, "assets-src", ".cache")
ASSETS = os.path.join(ROOT, "assets")
SCENES = os.path.join(ROOT, "scenes")
SCENE = os.path.join(SCENES, "alley.toml")
WALLS = {"west_facade": "west_wall", "east_facade": "east_wall", "end_wall": "end_wall"}


def run(*args):
    r = subprocess.run(args, capture_output=True, text=True)
    if r.returncode != 0:
        sys.exit(f"error: {' '.join(args)}: {r.stderr.strip()}")
    return json.loads(r.stdout)


# --- meshes, from import -------------------------------------------------------


def kits():
    """The manifest's assets imported as kits."""
    with open(os.path.join(ROOT, "assets-src", "polyhaven.toml"), "rb") as f:
        return {a["id"] for a in tomllib.load(f)["asset"] if "kit" in a}


def gltf_path(asset):
    alpha = os.path.join(CACHE, asset, "1k", f"{asset}.alpha.gltf")
    return alpha if os.path.exists(alpha) else os.path.join(CACHE, asset, "1k", f"{asset}.gltf")


def meshes(engine):
    """Mesh hash -> {bounds, file, node_index, material}, for every glTF the
    fetch imports, kits in node space (as the fetch imports them)."""
    found = {}
    as_kit = kits()
    for asset in sorted(os.listdir(CACHE)):
        path = gltf_path(asset)
        if not os.path.exists(path):
            continue
        layouts = [[]] + ([["--kit"]] if asset in as_kit else [])
        for extra in layouts:
            out = run(engine, "import", path, *extra, "--assets-dir", ASSETS, "--format", "json")
            for p in out["parts"]:
                found[p["mesh_hash"]] = {
                    "bounds": p["bounds"],
                    "file": path,
                    "node": p["node_name"],
                    "node_index": p["node_index"],
                    "material": p["material_name"],
                    "kit": bool(extra),
                }
    return found


_gltfs = {}


def triangles(mesh):
    """A kit mesh's triangles in its node's own space: its glTF primitive's
    positions, untransformed (ADR-0057's node space)."""
    path = mesh["file"]
    if path not in _gltfs:
        g = json.load(open(path))
        bins = [open(os.path.join(os.path.dirname(path), b["uri"]), "rb").read() for b in g["buffers"]]
        _gltfs[path] = (g, bins)
    g, bins = _gltfs[path]

    def accessor(i, dtype, width):
        a = g["accessors"][i]
        bv = g["bufferViews"][a["bufferView"]]
        off = bv.get("byteOffset", 0) + a.get("byteOffset", 0)
        return np.frombuffer(bins[bv["buffer"]], dtype, a["count"] * width, off).reshape(-1, width)

    node = g["nodes"][mesh["node_index"]]
    for prim in g["meshes"][node["mesh"]]["primitives"]:
        if g["materials"][prim["material"]]["name"] != mesh["material"]:
            continue
        v = accessor(prim["attributes"]["POSITION"], np.float32, 3)
        ct = g["accessors"][prim["indices"]]["componentType"]
        idx = accessor(prim["indices"], {5121: np.uint8, 5123: np.uint16, 5125: np.uint32}[ct], 1).reshape(-1, 3)
        return v[idx].astype(np.float64)
    sys.exit(f"error: no primitive with material {mesh['material']} on node {mesh['node']}")


# --- 1. walls: overlapping surfaces ------------------------------------------------

EPS = 0.015
CELL = 0.01
MIN_CELLS = 50


def raster(t):
    """Front-facing (+Z) surface depth on a CELL grid: (grid origin, depth)."""
    n = np.cross(t[:, 1] - t[:, 0], t[:, 2] - t[:, 0])
    nl = np.linalg.norm(n, axis=1)
    t = t[(n[:, 2] / np.maximum(nl, 1e-12)) > 0.5]
    if len(t) == 0:
        return None
    lo = np.floor(t[:, :, :2].min((0, 1)) / CELL).astype(int)
    hi = np.ceil(t[:, :, :2].max((0, 1)) / CELL).astype(int)
    depth = np.full(tuple(hi - lo + 1), -np.inf)
    for tri in t:
        a, b, c = tri[:, :2]
        x0, y0 = np.floor(tri[:, :2].min(0) / CELL).astype(int)
        x1, y1 = np.ceil(tri[:, :2].max(0) / CELL).astype(int)
        X, Y = np.meshgrid((np.arange(x0, x1 + 1) + 0.5) * CELL, (np.arange(y0, y1 + 1) + 0.5) * CELL, indexing="ij")
        d = (b[1] - c[1]) * (a[0] - c[0]) + (c[0] - b[0]) * (a[1] - c[1])
        if abs(d) < 1e-12:
            continue
        l1 = ((b[1] - c[1]) * (X - c[0]) + (c[0] - b[0]) * (Y - c[1])) / d
        l2 = ((c[1] - a[1]) * (X - c[0]) + (a[0] - c[0]) * (Y - c[1])) / d
        l3 = 1 - l1 - l2
        m = (l1 >= -1e-6) & (l2 >= -1e-6) & (l3 >= -1e-6)
        z = l1 * tri[0, 2] + l2 * tri[1, 2] + l3 * tri[2, 2]
        sub = depth[x0 - lo[0] : x1 - lo[0] + 1, y0 - lo[1] : y1 - lo[1] + 1]
        sub[m] = np.maximum(sub[m], z[m])
    return lo, depth


def check_walls(alley, found):
    multi_part = set()
    for path in glob.glob(os.path.join(SCENES, "kit", "*.toml")):
        with open(path, "rb") as f:
            multi_part |= {n for n, p in tomllib.load(f).get("prefab", {}).items() if "part" in p}
    # Each wall at the origin, so the dump is in the walls' own frames.
    with tempfile.NamedTemporaryFile("w", suffix=".toml", dir=SCENES, delete=False) as f:
        f.write('prefab_files = ["walls.toml"]\n')
        for prefab, instance in WALLS.items():
            f.write(f'\n[[entity]]\nname = "{instance}"\nprefab = "{prefab}"\n')
        scratch = f.name
    try:
        world = run(alley, "inspect", "--scene", scratch, "--ticks", "1", "--format", "json")
    finally:
        os.remove(scratch)
    for instance in WALLS.values():
        # One placed module: its leaves (a multi-part module's materials)
        # rasterized together, in the wall's frame.
        modules = {}
        for e in world["entities"]:
            c = e["components"]
            name = c["SceneName"]
            if not name.startswith(instance + "/") or "MeshRef" not in c:
                continue
            mesh = found[c["MeshRef"]["mesh"]["asset"]]
            t = c.get("Transform", {"position": [0, 0, 0], "rotation": [0, 0, 0, 1], "scale": [1, 1, 1]})
            if any(abs(r - i) > 1e-6 for r, i in zip(t["rotation"], [0, 0, 0, 1])):
                sys.exit(f"error: {name} is turned in its wall; this check assumes it isn't")
            tris = triangles(mesh) * np.array(t["scale"]) + np.array(t["position"])
            label = name[len(instance) + 1 :]
            # A multi-part module's leaves are named <placement>/<part>.
            module = label.rsplit("/", 1)[0] if c["ScenePrefab"] in multi_part else label
            entry = modules.setdefault(module, [c["ScenePrefab"], []])
            entry[1].append(tris)
        rasters = []
        for module, (prefab, tris) in modules.items():
            r = raster(np.concatenate(tris))
            if r is not None:
                rasters.append((module, prefab, np.round(r[0]).astype(int), r[1]))
        bad = 0
        for (la, ma, oa, da), (lb, mb, ob, db) in itertools.combinations(rasters, 2):
            lo = np.maximum(oa, ob)
            hi = np.minimum(oa + da.shape, ob + db.shape)
            if (hi <= lo).any():
                continue
            sa = da[lo[0] - oa[0] : hi[0] - oa[0], lo[1] - oa[1] : hi[1] - oa[1]]
            sb = db[lo[0] - ob[0] : hi[0] - ob[0], lo[1] - ob[1] : hi[1] - ob[1]]
            fight = np.isfinite(sa) & np.isfinite(sb) & (np.abs(sa - sb) < EPS)
            n = fight.sum()
            if n > MIN_CELLS and np.ptp(np.argwhere(fight)[:, 1]) > 2:
                bad += 1
                ii = np.argwhere(fight)
                print(
                    f"{instance}: {la} ({ma}) ~ {lb} ({mb}): {n * CELL * CELL * 1e4:.0f} cm2, "
                    f"dz~{np.abs(sa - sb)[fight].mean() * 100:.1f} cm, "
                    f"local y {(ii[:, 1].min() + lo[1]) * CELL:.2f}..{(ii[:, 1].max() + lo[1]) * CELL:.2f}"
                )
        print(instance, "modules:", len(rasters), "pairs fighting:", bad)


# --- 2. props: bounding boxes --------------------------------------------------------


def rotation(q):
    x, y, z, w = q
    return np.array(
        [
            [1 - 2 * (y * y + z * z), 2 * (x * y - z * w), 2 * (x * z + y * w)],
            [2 * (x * y + z * w), 1 - 2 * (x * x + z * z), 2 * (y * z - x * w)],
            [2 * (x * z - y * w), 2 * (y * z + x * w), 1 - 2 * (x * x + y * y)],
        ]
    )


def check_props(alley, found):
    world = run(alley, "inspect", "--scene", SCENE, "--ticks", "1", "--format", "json")
    ents = []
    for e in world["entities"]:
        c = e["components"]
        if "MeshRef" not in c or not isinstance(c["MeshRef"]["mesh"], dict):
            continue
        mesh = found[c["MeshRef"]["mesh"]["asset"]]
        t = c.get("Transform", {"position": [0, 0, 0], "rotation": [0, 0, 0, 1], "scale": [1, 1, 1]})
        lo, hi = np.array(mesh["bounds"]["min"]), np.array(mesh["bounds"]["max"])
        corners = np.array([[a, b, d] for a in (lo[0], hi[0]) for b in (lo[1], hi[1]) for d in (lo[2], hi[2])])
        wc = (rotation(t["rotation"]) @ (corners * np.array(t["scale"])).T).T + np.array(t["position"])
        ents.append(dict(name=c["SceneName"], lo=wc.min(0), hi=wc.max(0), node=mesh["node"]))
    walls = tuple(i + "/" for i in WALLS.values())
    props = [e for e in ents if not e["name"].startswith(walls) and e["name"] != "street"]
    fac = [e for e in ents if e["name"].startswith(walls)]

    def inst(e):
        return e["name"].split("/")[0]

    def pen(a, b):
        return np.minimum(a["hi"], b["hi"]) - np.maximum(a["lo"], b["lo"])

    print("== prop vs prop")
    for i, a in enumerate(props):
        for b in props[i + 1 :]:
            if inst(a) == inst(b):
                continue
            p = pen(a, b)
            if (p > 0.01).all():
                print(f"  {a['name']} x {b['name']}: overlap {p.round(3)}")
    print("== prop vs wall (non-flat pieces, or > 2 cm into a wall plane)")
    for a in props:
        for b in fac:
            p = pen(a, b)
            if (p > 0.01).all():
                flat = (b["hi"] - b["lo"]).min() < 0.005
                if flat and p.min() < 0.02:
                    continue
                print(f"  {a['name']} x {b['name']} ({b['node']}): overlap {p.round(3)}")
    print("== props vs ground (min y)")
    seen = set()
    for a in props:
        i = inst(a)
        if i in seen:
            continue
        seen.add(i)
        m = min(e["lo"][1] for e in props if inst(e) == i)
        if abs(m) > 0.01:
            print(f"  {i}: lowest point y = {m:.3f}")


def main():
    p = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    p.add_argument("--profile", default="debug", help="the cargo profile the binaries were built with")
    args = p.parse_args()
    target = os.path.join(REPO, "target", args.profile)
    engine, alley = os.path.join(target, "engine"), os.path.join(target, "alley")
    for binary in (engine, alley):
        if not os.path.exists(binary):
            sys.exit(f"error: {binary} not found; cargo build -p engine-cli --bin engine && cargo build -p alley")
    np.seterr(invalid="ignore")
    found = meshes(engine)
    print("== walls: surfaces z-fighting")
    check_walls(alley, found)
    check_props(alley, found)


if __name__ == "__main__":
    main()
