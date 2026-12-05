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

Four checks, all reported, none fixing anything (alley P19, P39, P43):

1. Walls: places each wall prefab of scenes/walls.toml at the origin in
   a scratch scene, so `alley inspect` gives every piece in its wall's
   frame (front +Z), rasterizes each placed module's front-facing
   surface on a 1 cm grid, and reports pairs of modules whose visible
   surfaces overlap within 1.5 cm of depth over more than 5 cm2: they
   z-fight, unless a third module's surface is in front of both there
   (a pier's foot behind its pedestal). A dado's bevelled top meeting
   its wall leaves a harmless 1 cm strip, filtered out. The buildings
   past the alley's ends (scenes/street.toml) are checked the same way.
2. Props: every meshed entity's world bounding box, from `alley inspect`
   of the real scene and its mesh's bounds. Reports props whose boxes
   overlap each other, or a wall piece that isn't a flat wall plane (a
   sill, a surround, a dado: boxes are loose, so read each hit against a
   render), and each prop instance's lowest point when it isn't on the
   street.
3. Collision (`--only collision`, about a minute): where the player's
   capsule is stopped, against what's seen. Top-down on a 1 cm grid over
   the alley, in slabs of the capsule's height (its round ends narrower,
   nothing under the 9 cm it rides over), standing and at a jump's top:
   the visible footprint (every mesh's surface) and the physical one
   (every static collider), the area the capsule can reach from the
   start, and where in it the body would be inside a visible surface, or
   is stopped short of one (an invisible wall), by over 3, 5, 10 and 20
   cm, named after the nearest mesh or collider. scenes/solids.toml was
   fitted with it.
4. Fittings: places each wall with its fittings (scenes/fittings.toml:
   gutters, downpipes, the fire escape) at the origin, rasterizes the
   wall's visible front surface on a 1 cm grid, and reports every fitting
   whose surface goes behind it (into a wall, a window's frame, a trim)
   by over 5 mm, or faces forward within 5 mm of it over more than 5 cm2
   (they'd z-fight). A fixing (a gutter hook's strap, a pipe clip's
   plate) may go up to 10 cm into what it's fixed to: the hooks' straps
   rise behind the cornices. Then the overhead line (scenes/wires.toml):
   its lowest point, and every mesh but its poles' within 30 cm of it.

`--only walls|props|collision|fittings` runs one check; `--scene` checks
a scratch copy of the scene instead of the real one. Props are what isn't
a wall, a wall's fittings or the overhead line; the poles are props.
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
WALLS = {"west_facade": "west_wall", "east_facade": "east_wall", "end_wall": "end_wall", "end_wall_back": "end_wall_back"}
# The buildings past the alley's ends (scenes/street.toml), checked like
# the walls. yard_side is placed twice (yard_west, yard_east).
STREET = {
    "west_frontage": "west_frontage",
    "east_frontage": "east_frontage",
    "across_east": "across_east",
    "across_middle": "across_middle",
    "across_west": "across_west",
    "west_end": "west_end",
    "east_end": "east_end",
    "yard_back": "yard_back",
    "yard_side": "yard_west",
    "yard_south_west": "yard_south_west",
    "yard_south_east": "yard_south_east",
}
BUILDINGS = tuple(WALLS.values()) + tuple(STREET.values()) + ("yard_east",)
SIDEWALKS = "sidewalks"  # street.toml: the ground the street's lamps stand on
# Each wall's fittings (scenes/fittings.toml), placed with their wall.
FITTINGS = {"west_fittings": "west_facade", "east_fittings": "east_facade"}
LINE = "overhead_line"  # scenes/wires.toml
POLES = ("gate_pole/", "mouth_pole/")  # the line's ends (scenes/poles.toml)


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
    """The glTF the fetch imports: Blender's conversion if the entry has
    one (`[asset.convert]`), else the alpha-restored file, else the
    download."""
    converted = os.path.join(CACHE, asset, "1k", "converted", f"{asset}.gltf")
    if os.path.exists(converted):
        return converted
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
        v = accessor(prim["attributes"]["POSITION"], np.float32, 3).astype(np.float64)
        if not mesh["kit"]:
            # A plain import bakes the node's global transform into the
            # mesh (ADR-0005); a kit keeps node space (ADR-0057).
            m = node_matrix(g, mesh["node_index"])
            v = v @ m[:3, :3].T + m[:3, 3]
        ct = g["accessors"][prim["indices"]]["componentType"]
        idx = accessor(prim["indices"], {5121: np.uint8, 5123: np.uint16, 5125: np.uint32}[ct], 1).reshape(-1, 3)
        return v[idx]
    sys.exit(f"error: no primitive with material {mesh['material']} on node {mesh['node']}")


def node_matrix(g, index):
    """A glTF node's global transform."""
    parents = {c: i for i, n in enumerate(g["nodes"]) for c in n.get("children", [])}
    m = np.eye(4)
    while index is not None:
        n = g["nodes"][index]
        if "matrix" in n:
            local = np.array(n["matrix"]).reshape(4, 4).T
        else:
            local = np.eye(4)
            local[:3, :3] = rotation(n.get("rotation", [0, 0, 0, 1])) * np.array(n.get("scale", [1, 1, 1]))
            local[:3, 3] = n.get("translation", [0, 0, 0])
        m = local @ m
        index = parents.get(index)
    return m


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


def at_origin(alley, files, placements):
    """`alley inspect` of a scratch scene listing `files` and placing each
    (prefab, instance) at the origin, so the dump is in their own frames."""
    with tempfile.NamedTemporaryFile("w", suffix=".toml", dir=SCENES, delete=False) as f:
        f.write(f"prefab_files = {json.dumps(files)}\n")
        for prefab, instance in placements:
            f.write(f'\n[[entity]]\nname = "{instance}"\nprefab = "{prefab}"\n')
        scratch = f.name
    try:
        return run(alley, "inspect", "--scene", scratch, "--ticks", "1", "--format", "json")
    finally:
        os.remove(scratch)


def placed(c):
    """An entity's Transform, defaults filled in."""
    t = c.get("Transform", {})
    return (
        np.array(t.get("position", [0, 0, 0]), float),
        rotation(t.get("rotation", [0, 0, 0, 1])),
        np.array(t.get("scale", [1, 1, 1]), float),
    )


def check_walls(alley, found):
    multi_part = set()
    for path in glob.glob(os.path.join(SCENES, "kit", "*.toml")):
        with open(path, "rb") as f:
            multi_part |= {n for n, p in tomllib.load(f).get("prefab", {}).items() if "part" in p}
    placements = list(WALLS.items()) + list(STREET.items())
    world = at_origin(alley, ["walls.toml", "street.toml"], placements)
    for _, instance in placements:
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
            # A turned piece (the mouth's corner piers) is turned into the
            # wall's frame; the raster sees its faces that face +Z.
            tris = (triangles(mesh) * np.array(t["scale"])) @ rotation(t["rotation"]).T + np.array(t["position"])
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
        # The front-most surface over the whole wall: a fight behind a
        # third module's surface (a pier's foot behind its pedestal) can't
        # show.
        base = np.min([o for _, _, o, _ in rasters], axis=0)
        top = np.full(np.max([o + d.shape for _, _, o, d in rasters], axis=0) - base, -np.inf)
        for _, _, o, d in rasters:
            sub = top[o[0] - base[0] : o[0] - base[0] + d.shape[0], o[1] - base[1] : o[1] - base[1] + d.shape[1]]
            np.maximum(sub, np.where(np.isfinite(d), d, -np.inf), out=sub)
        bad = 0
        for (la, ma, oa, da), (lb, mb, ob, db) in itertools.combinations(rasters, 2):
            lo = np.maximum(oa, ob)
            hi = np.minimum(oa + da.shape, ob + db.shape)
            if (hi <= lo).any():
                continue
            sa = da[lo[0] - oa[0] : hi[0] - oa[0], lo[1] - oa[1] : hi[1] - oa[1]]
            sb = db[lo[0] - ob[0] : hi[0] - ob[0], lo[1] - ob[1] : hi[1] - ob[1]]
            front = top[lo[0] - base[0] : hi[0] - base[0], lo[1] - base[1] : hi[1] - base[1]]
            fight = np.isfinite(sa) & np.isfinite(sb) & (np.abs(sa - sb) < EPS)
            fight &= front <= np.maximum(sa, sb) + EPS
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


def check_props(alley, found, scene):
    world = run(alley, "inspect", "--scene", scene, "--ticks", "1", "--format", "json")
    ents = []
    for e in world["entities"]:
        c = e["components"]
        if "MeshRef" not in c:
            continue
        # The rat runs along the west wall: tests/rat.rs checks its path
        # against the colliders, at its width and height.
        if "Rat" in c:
            continue
        if c["MeshRef"]["mesh"] == "cube":  # the sidewalks' slabs and curbs
            mesh = {"bounds": {"min": [-0.5] * 3, "max": [0.5] * 3}, "node": "cube"}
        elif isinstance(c["MeshRef"]["mesh"], dict):
            mesh = found[c["MeshRef"]["mesh"]["asset"]]
        else:
            continue
        t = c.get("Transform", {"position": [0, 0, 0], "rotation": [0, 0, 0, 1], "scale": [1, 1, 1]})
        lo, hi = np.array(mesh["bounds"]["min"]), np.array(mesh["bounds"]["max"])
        corners = np.array([[a, b, d] for a in (lo[0], hi[0]) for b in (lo[1], hi[1]) for d in (lo[2], hi[2])])
        wc = (rotation(t["rotation"]) @ (corners * np.array(t["scale"])).T).T + np.array(t["position"])
        ents.append(dict(name=c["SceneName"], lo=wc.min(0), hi=wc.max(0), node=mesh["node"]))
    walls = tuple(i + "/" for i in BUILDINGS)
    hung = tuple(i + "/" for i in FITTINGS) + (LINE + "/",)
    ground = [e for e in ents if e["name"].startswith(SIDEWALKS + "/")]
    props = [
        e for e in ents if not e["name"].startswith(walls + hung + (SIDEWALKS + "/",)) and e["name"] != "street"
    ]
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
        mine = [e for e in props if inst(e) == i]
        m = min(e["lo"][1] for e in mine)
        # Or on a sidewalk: its footprint inside a slab's, on its top.
        lo = np.min([e["lo"] for e in mine], axis=0)
        hi = np.max([e["hi"] for e in mine], axis=0)
        on = [
            g for g in ground if (g["lo"][[0, 2]] <= lo[[0, 2]]).all() and (hi[[0, 2]] <= g["hi"][[0, 2]]).all()
        ]
        if not (abs(m) <= 0.01 or (on and abs(m - on[0]["hi"][1]) <= 0.01)):
            print(f"  {i}: lowest point y = {m:.3f}")


# --- 3. collision: what the player feels against what they see ----------------------

GRID = 0.01
X0, X1, Z0, Z1 = -3.8, 3.8, -22.0, 22.0
RADIUS, HALF_HEIGHT = 0.3, 0.6  # the player's capsule
BOTTOM = 0.015  # its lowest point standing on the street (rapier's skin)
JUMP = 0.4  # engine-controller's jump height
RIDE = 0.09  # it rides over anything lower (no step-up)
START = (0.0, 17.0)
DELTAS = (0.03, 0.05, 0.1, 0.2)


def capsule_slices(bottom):
    """The capsule with its tip at `bottom` as (y0, y1, radius) slabs: its
    round ends in three slabs each, at each slab's widest; nothing below
    RIDE."""
    r, c0 = RADIUS, bottom + RADIUS
    c1 = c0 + 2 * HALF_HEIGHT
    out = []
    for a, b in itertools.pairwise([bottom, bottom + 0.1, bottom + 0.2, c0]):
        a = max(a, RIDE)
        if b > a:
            out.append((a, b, np.sqrt(max(r * r - (c0 - b) ** 2, 0.0))))
    out.append((max(c0, RIDE), c1, r))
    for a, b in itertools.pairwise([c1, c1 + 0.1, c1 + 0.2, c1 + r]):
        out.append((a, b, np.sqrt(max(r * r - (a - c1) ** 2, 0.0))))
    return out


SHAPE = (int(round((X1 - X0) / GRID)), int(round((Z1 - Z0) / GRID)))


def surface_points(tris, spacing=0.015):
    """Points over each triangle, about `spacing` apart."""
    e = np.max(np.linalg.norm(tris - np.roll(tris, 1, axis=1), axis=2), axis=1)
    k = np.ceil(e / spacing).astype(int) + 1
    out = []
    for n in np.unique(k):
        sel = tris[k == n]
        u, v = np.meshgrid(np.linspace(0, 1, n), np.linspace(0, 1, n))
        m = (u + v) <= 1 + 1e-9
        u, v = u[m][None, :, None], v[m][None, :, None]
        for chunk in range(0, len(sel), max(1, 2_000_000 // len(u[0]))):
            t = sel[chunk : chunk + max(1, 2_000_000 // len(u[0]))]
            pts = t[:, None, 0] + u * (t[:, None, 1] - t[:, None, 0]) + v * (t[:, None, 2] - t[:, None, 0])
            out.append(pts.reshape(-1, 3))
    return np.concatenate(out)


def cells(x, z):
    return ((x - X0) / GRID).astype(int), ((z - Z0) / GRID).astype(int)


def dilate(mask, radius):
    """`mask` grown by a disc of `radius` metres."""
    rc = radius / GRID
    if rc <= 0:
        return mask.copy()
    out = np.zeros_like(mask)
    c = np.pad(np.cumsum(mask, axis=0, dtype=np.int32), ((1, 0), (0, 0)))
    n = mask.shape[0]
    idx = np.arange(n)
    for dz in range(-int(rc), int(rc) + 1):
        w = int(np.sqrt(max(rc * rc - dz * dz, 0.0)))
        row = (c[np.minimum(idx + w + 1, n)] - c[np.maximum(idx - w, 0)]) > 0
        if dz >= 0:
            out[:, dz:] |= row[:, : mask.shape[1] - dz]
        else:
            out[:, :dz] |= row[:, -dz:]
    return out


def flood(free, seed):
    """The 4-connected component of `free` holding `seed`, by sweeping
    whole runs along each axis until nothing changes."""
    reach = np.zeros_like(free)
    reach[seed] = free[seed]
    while True:
        before = reach.sum()
        for axis in (0, 1):
            f = np.moveaxis(free, axis, 0)
            r = np.moveaxis(reach, axis, 0)
            starts = np.vstack([f[:1], f[1:] & ~f[:-1]])
            label = np.cumsum(starts, axis=0) * f
            hit = np.zeros((label.max() + 1, f.shape[1]), bool)
            cols = np.broadcast_to(np.arange(f.shape[1]), f.shape)
            hit[label[r], cols[r]] = True
            hit[0] = False
            r |= hit[label, cols]
        if reach.sum() == before:
            return reach


def check_collision(alley, found, scene):
    world = run(alley, "inspect", "--scene", scene, "--ticks", "1", "--format", "json")
    standing, jumping = capsule_slices(BOTTOM), capsule_slices(BOTTOM + JUMP)
    slabs = standing + jumping
    vis = [np.zeros(SHAPE, bool) for _ in slabs]
    col = [np.zeros(SHAPE, bool) for _ in slabs]
    vis_owner = np.full(SHAPE, -1, np.int32)
    col_owner = np.full(SHAPE, -1, np.int32)
    names = []
    top = slabs[-1][1]
    for e in world["entities"]:
        c = e["components"]
        t = c.get("Transform", {"position": [0, 0, 0], "rotation": [0, 0, 0, 1], "scale": [1, 1, 1]})
        R, pos = rotation(t["rotation"]), np.array(t["position"])
        if "MeshRef" in c and isinstance(c["MeshRef"]["mesh"], dict):
            tris = triangles(found[c["MeshRef"]["mesh"]["asset"]])
            tris = (tris * np.array(t["scale"])) @ R.T + pos
            y = tris[:, :, 1]
            tris = tris[(y.max(1) >= RIDE) & (y.min(1) <= top)]
            if len(tris):
                names.append(c["SceneName"])
                p = surface_points(tris)
                i, k = cells(p[:, 0], p[:, 2])
                ok = (i >= 0) & (i < SHAPE[0]) & (k >= 0) & (k < SHAPE[1])
                for s, (y0, y1, _) in enumerate(slabs):
                    m = ok & (p[:, 1] >= y0) & (p[:, 1] <= y1)
                    vis[s][i[m], k[m]] = True
                    vis_owner[i[m], k[m]] = len(names) - 1
        shape = c.get("Collider", {}).get("shape")
        # A sensor (a key's, for the click's ray) doesn't block.
        if shape is None or shape["kind"] == "half_space" or "FirstPerson" in c or c["Collider"].get("sensor"):
            continue
        if abs(R[1, 1] - 1) > 1e-6:
            sys.exit(f"error: {c['SceneName']}'s collider is tilted; this check assumes turns about Y")
        names.append(c["SceneName"])
        centre = R @ np.array(c["Collider"]["offset"]) + pos
        kind = shape["kind"]
        if kind == "box":
            half = np.array(shape["half_extents"])
        elif kind in ("cylinder", "capsule"):
            hh = shape["half_height"] + (shape["radius"] if kind == "capsule" else 0)
            half = np.array([shape["radius"], hh, shape["radius"]])
        else:
            sys.exit(f"error: {c['SceneName']}: no rasterizer for a {kind} collider")
        reach = np.linalg.norm(half[[0, 2]])
        i0, k0 = cells(np.array([centre[0] - reach]), np.array([centre[2] - reach]))
        i1, k1 = cells(np.array([centre[0] + reach]), np.array([centre[2] + reach]))
        i0, k0 = max(i0[0], 0), max(k0[0], 0)
        i1, k1 = min(i1[0] + 2, SHAPE[0]), min(k1[0] + 2, SHAPE[1])
        if i1 <= i0 or k1 <= k0:
            continue
        X, Z = np.meshgrid(X0 + (np.arange(i0, i1) + 0.5) * GRID, Z0 + (np.arange(k0, k1) + 0.5) * GRID, indexing="ij")
        dx, dz = X - centre[0], Z - centre[2]
        lx, lz = R[0, 0] * dx + R[2, 0] * dz, R[0, 2] * dx + R[2, 2] * dz
        if kind == "box":
            inside = (np.abs(lx) <= half[0]) & (np.abs(lz) <= half[2])
        else:
            inside = lx * lx + lz * lz <= half[0] ** 2
        for s, (y0, y1, _) in enumerate(slabs):
            if centre[1] - half[1] <= y1 and centre[1] + half[1] >= y0:
                col[s][i0:i1, k0:k1] |= inside
        col_owner[i0:i1, k0:k1][inside] = len(names) - 1

    def grown(masks, which, delta):
        out = np.zeros(SHAPE, bool)
        for s in which:
            out |= dilate(masks[s], slabs[s][2] + delta)
        return out

    S, J = range(len(standing)), range(len(standing), len(slabs))
    blocked = grown(col, S, 0.0)
    seed = tuple(int(v) for v in np.concatenate(cells(np.array([START[0]]), np.array([START[1]]))))
    area = flood(~blocked, seed)
    ii, kk = np.nonzero(area)
    print("== collision: where the player's capsule is stopped, against what's seen")
    print(
        f"  the player can stand on {area.sum() * GRID * GRID:.1f} m2: "
        f"x {X0 + ii.min() * GRID:.2f}..{X0 + (ii.max() + 1) * GRID:.2f}, "
        f"z {Z0 + kk.min() * GRID:.2f}..{Z0 + (kk.max() + 1) * GRID:.2f}"
    )

    def touching(region, wall):
        """Cells of `region` with a 4-neighbour in `wall`."""
        n = np.zeros(SHAPE, bool)
        n[1:] |= wall[:-1]
        n[:-1] |= wall[1:]
        n[:, 1:] |= wall[:, :-1]
        n[:, :-1] |= wall[:, 1:]
        return region & n

    def owner_near(grid, i, k, within):
        w = int(within / GRID) + 1
        sub = grid[max(i - w, 0) : i + w + 1, max(k - w, 0) : k + w + 1]
        hits = np.argwhere(sub >= 0)
        if len(hits) == 0:
            return "?"
        d = np.linalg.norm(hits - [min(i, w), min(k, w)], axis=1)
        return names[sub[tuple(hits[d.argmin()])]]

    def report(title, levels, grid, within):
        """levels: cell -> how many DELTAS it exceeds (0 = fine)."""
        print(f"  {title}:")
        found_any = {}
        for i, k in np.argwhere(levels > 0):
            key = (owner_near(grid, i, k, within), i // 10, k // 10)
            found_any[key] = max(found_any.get(key, 0), levels[i, k])
        by_owner = {}
        for (name, bi, bk), lv in found_any.items():
            o = by_owner.setdefault(name, [0, [], []])
            o[0] = max(o[0], lv)
            o[1].append(X0 + bi * 10 * GRID)
            o[2].append(Z0 + bk * 10 * GRID)
        if not by_owner:
            print(f"    none over {DELTAS[0] * 100:.0f} cm")
        for name, (lv, xs, zs) in sorted(by_owner.items()):
            print(
                f"    {name}: over {DELTAS[lv - 1] * 100:.0f} cm, "
                f"x {min(xs):.1f}..{max(xs) + 0.2:.1f}, z {min(zs):.1f}..{max(zs) + 0.2:.1f}"
            )

    for label, which, region, stop in (
        ("standing", S, area, blocked),
        ("at a jump's top", J, None, None),
    ):
        if region is None:
            stop = grown(col, which, 0.0)
            region = area & ~stop
            wall = area & stop
        else:
            wall = ~region
        clip = np.zeros(SHAPE, np.int8)
        gap = np.zeros(SHAPE, np.int8)
        edge = touching(region, wall)
        for n, d in enumerate(DELTAS, 1):
            clip[region & grown(vis, which, -d)] = n
            gap[edge & ~grown(vis, which, d)] = n
        print(f" {label} (capsule {slabs[which[0]][0]:.2f}..{slabs[which[-1]][1]:.2f} m):")
        report("the body inside what's seen by", clip, vis_owner, RADIUS)
        report("stopped short of what's seen by (an invisible wall)", gap, col_owner, RADIUS + 0.05)


# --- 4. fittings: against the walls' visible surfaces --------------------------------

FIXINGS = ("gutter_modular_metal_gutter_gutter_bracing", "gutter_modular_metal_gutter_bracing")
TOUCH = 0.005


def wall_surface(world, instance, found):
    """The wall's front-most visible surface on a CELL grid, every module
    together: (grid origin, depth, owner index, owner names)."""
    tris, owners = [], []
    for e in world["entities"]:
        c = e["components"]
        if not c["SceneName"].startswith(instance + "/") or "MeshRef" not in c:
            continue
        pos, rot, scale = placed(c)
        t = (triangles(found[c["MeshRef"]["mesh"]["asset"]]) * scale) @ rot.T + pos
        tris.append(t)
        owners.append(c["SceneName"][len(instance) + 1 :])
    rasters = [raster(t) for t in tris]
    lo = np.min([r[0] for r in rasters if r is not None], axis=0)
    hi = np.max([r[0] + r[1].shape for r in rasters if r is not None], axis=0)
    depth = np.full(tuple(hi - lo), -np.inf)
    owner = np.full(tuple(hi - lo), -1, np.int32)
    for k, r in enumerate(rasters):
        if r is None:
            continue
        o = r[0] - lo
        sub = depth[o[0] : o[0] + r[1].shape[0], o[1] : o[1] + r[1].shape[1]]
        osub = owner[o[0] : o[0] + r[1].shape[0], o[1] : o[1] + r[1].shape[1]]
        better = r[1] > sub
        sub[better] = r[1][better]
        osub[better] = k
    return lo, depth, owner, owners


def check_fittings(alley, found, scene):
    print("== fittings: into the walls' visible surfaces, or within 5 mm of them")
    placements = [(p, WALLS[p]) for p in FITTINGS.values()] + [(f, f) for f in FITTINGS]
    world = at_origin(alley, ["walls.toml", "fittings.toml"], placements)
    for fittings, facade in FITTINGS.items():
        lo, depth, owner, owners = wall_surface(world, WALLS[facade], found)
        bad = 0
        leaves = 0
        for e in world["entities"]:
            c = e["components"]
            name = c["SceneName"]
            if not name.startswith(fittings + "/") or "MeshRef" not in c:
                continue
            leaves += 1
            pos, rot, scale = placed(c)
            t = (triangles(found[c["MeshRef"]["mesh"]["asset"]]) * scale) @ rot.T + pos
            n = np.cross(t[:, 1] - t[:, 0], t[:, 2] - t[:, 0])
            front = n[:, 2] / np.maximum(np.linalg.norm(n, axis=1), 1e-12) > 0.5
            pts = [surface_points(t, 0.01), surface_points(t[front], 0.01) if front.any() else np.zeros((0, 3))]
            hits = []
            for p in pts:
                i = np.floor(p[:, 0] / CELL).astype(int) - lo[0]
                k = np.floor(p[:, 1] / CELL).astype(int) - lo[1]
                ok = (i >= 0) & (i < depth.shape[0]) & (k >= 0) & (k < depth.shape[1])
                i, k, z = i[ok], k[ok], p[ok, 2]
                d = depth[i, k]
                ok = np.isfinite(d)
                hits.append((i[ok], k[ok], d[ok] - z[ok]))
            (i, k, into), (fi, fk, finto) = hits
            allowed = 0.10 if c["ScenePrefab"] in FIXINGS else TOUCH
            deep = into > allowed
            touch = np.abs(finto) <= TOUCH
            cells_touching = len({(a, b) for a, b in zip(fi[touch], fk[touch])})
            if deep.any() or cells_touching > MIN_CELLS:
                bad += 1
                hit = {owners[o] for o in owner[i[deep], k[deep]] if o >= 0}
                hit |= {owners[o] for o in owner[fi[touch], fk[touch]] if o >= 0}
                print(
                    f"  {name} ({c['ScenePrefab']}): {deep.sum()} points into the wall, "
                    f"by up to {max(into.max(), 0) * 100:.1f} cm; {cells_touching} cm2 within 5 mm; "
                    f"at {sorted(hit)[:4]}"
                )
        print(f"  {fittings}: {leaves} meshes, {bad} into or touching {WALLS[facade]}")

    # The overhead line: its segments' axes, against every other mesh's box.
    world = run(alley, "inspect", "--scene", scene, "--ticks", "1", "--format", "json")
    wire, boxes = [], []
    for e in world["entities"]:
        c = e["components"]
        if "MeshRef" not in c:
            continue
        pos, rot, scale = placed(c)
        if c["SceneName"].startswith(LINE + "/"):
            axis = rot[:, 2] * scale[2] / 2
            wire += [pos + axis * s for s in np.linspace(-1, 1, 21)]
            continue
        if not isinstance(c["MeshRef"]["mesh"], dict) or c["SceneName"] == "street":
            continue
        b = found[c["MeshRef"]["mesh"]["asset"]]["bounds"]
        blo, bhi = np.array(b["min"]), np.array(b["max"])
        corners = np.array([[a, y, z] for a in (blo[0], bhi[0]) for y in (blo[1], bhi[1]) for z in (blo[2], bhi[2])])
        w = (corners * scale) @ rot.T + pos
        boxes.append((c["SceneName"], w.min(0), w.max(0)))
    wire = np.array(wire)
    print(f"  {LINE}: lowest point {wire[:, 1].min():.2f} m")
    near = []
    for name, blo, bhi in boxes:
        d = np.linalg.norm(np.maximum(np.maximum(blo - wire, wire - bhi), 0), axis=1).min()
        if d < 0.3 and not name.startswith(POLES):
            near.append((d, name))
    for d, name in sorted(near)[:12]:
        print(f"  {LINE} within {d * 100:.0f} cm of {name}'s box")
    if not near:
        print(f"  {LINE}: nothing within 30 cm but its poles")


def main():
    p = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    p.add_argument("--profile", default="debug", help="the cargo profile the binaries were built with")
    p.add_argument("--only", choices=["walls", "props", "collision", "fittings"], help="run one check")
    p.add_argument("--scene", default=SCENE, help="the scene for the props and collision checks")
    args = p.parse_args()
    target = os.path.join(REPO, "target", args.profile)
    engine, alley = os.path.join(target, "engine"), os.path.join(target, "alley")
    for binary in (engine, alley):
        if not os.path.exists(binary):
            sys.exit(f"error: {binary} not found; cargo build -p engine-cli --bin engine && cargo build -p alley")
    np.seterr(invalid="ignore")
    found = meshes(engine)
    if args.only in (None, "walls"):
        print("== walls: surfaces z-fighting")
        check_walls(alley, found)
    if args.only in (None, "props"):
        check_props(alley, found, args.scene)
    if args.only in (None, "fittings"):
        check_fittings(alley, found, args.scene)
    if args.only in (None, "collision"):
        check_collision(alley, found, args.scene)


if __name__ == "__main__":
    main()
