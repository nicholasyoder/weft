"""Generates the trail's hillside: the terrain and the trail's tread as
meshes, the colliders that stand in for the ground, and the woodland
scattered over it. Dev-side tooling, like the alley's generators; the
engine has no terrain yet (trail P1, P2).

    python3 games/trail/assets-src/hillside.py [--engine target/release/engine]

Run it after the Poly Haven fetch (assets-src/polyhaven.toml): the meshes
reference the fetched ground textures. It writes

- `.cache/hillside/{terrain,tread}.gltf` (+ .bin), imported into the
  store with `engine import`, so the store holds them like any asset;
- `scenes/hillside.toml`, a generated prefab library: `terrain`, `tread`,
  `ground` (the colliders), `bounds`, `firs`, `understorey`, `rocks` and
  `deadwood`, which `scenes/trail.toml` places, each once;
- `trail.json`, the trail's centre line every 5 m (x, y, z) from the
  bottom to the top, which the walk tests follow.

Everything is a pure function of the constants below: the noise is a
fixed integer hash, the scatter draws from `random.Random(SEED).random()`
(whose sequence Python guarantees across versions), and the files are
written with fixed decimals, so a re-run reproduces them byte for byte,
and import, which is content-addressed, the same hashes. Needs numpy.

The layout: a hill 320 m (x) by 400 m (z), rising ~50 m toward -Z, gentle
at both ends and steepest (~28%) in the middle. The trail starts at the
bottom (z ~ +185) and climbs ~560 m to the top (z ~ -185), straight-ish
where the hill is gentle and in four switchbacks across the steep middle.
The ground along the trail is cut flat across its width (a bench), and the
tread is a separate mesh 3 cm above it.
"""

import argparse
import json
import math
import os
import random
import struct
import subprocess
import sys
import tomllib

import numpy as np

HERE = os.path.dirname(os.path.abspath(__file__))
GAME = os.path.dirname(HERE)
CACHE = os.path.join(HERE, ".cache")
OUT_DIR = os.path.join(CACHE, "hillside")
LIBRARY = os.path.join(GAME, "scenes", "hillside.toml")
PATH_JSON = os.path.join(HERE, "trail.json")

SEED = 72

# The terrain mesh: a 1 m grid over x in [X0, X1], z in [Z0, Z1].
X0, X1, Z0, Z1 = -160, 160, -200, 200
STEP = 1.0
# The walkable area, inside the walls (`bounds`): colliders cover it.
WX0, WX1, WZ0, WZ1 = -150, 150, -190, 190

# The trail's centre line, bottom to top, as control points of a
# Catmull-Rom spline (x, z). The hairpins are where the hill is steep.
TRAIL = [
    (0, 187), (0, 180), (-8, 160), (2, 135), (16, 112), (14, 88),
    (-20, 66), (-38, 56), (-34, 44), (20, 28), (34, 18), (30, 6),
    (-24, -10), (-36, -20), (-30, -32), (8, -48), (12, -66),
    (-4, -92), (2, -122), (16, -150), (8, -176), (6, -186),
]
TREAD_HALF = 0.8     # the tread mesh's half width (m)
BENCH_HALF = 1.4     # the ground is flat across the trail out to here
BENCH_BLEND = 5.0    # and back to the natural slope by here

# Colliders: tilted boxes fitted to the ground, 4 m cells split down to
# 2 m and 1 m where a plane misses the ground by more than this: the
# capsule rides over a step under ~9 cm (campsite P24).
FIT_TOLERANCE = 0.08
BOX_DEPTH = 0.5      # half thickness

# Firs: at most one per FIR_SPACING, all of them within FIR_NEAR of the
# trail and FIR_FAR_KEEP of them further out. Each costs ~0.15 ms of GPU a
# frame wherever it's in view (2.3 million triangles on average, no LOD),
# and the whole hill at the near density (1,370 firs) made 650 ms frames
# and once hung the GPU (P5, P6), so the far wood is thinned.
FIR_SPACING = 6.5
FIR_NEAR = 20.0
FIR_FAR_KEEP = 0.1
SAPLING_TRIES = 1500
# Fir trunks, measured from the glTF: ~0.13 m radius at chest height.
FIRS = ["fir_tree_01_a_LOD0", "fir_tree_01_b_LOD0", "fir_tree_01_c_LOD0"]
TRUNK_RADIUS = 0.16
SAPLINGS = ["fir_sapling_a", "fir_sapling_b", "fir_sapling_c"]
FERNS = ["fern_02_a", "fern_02_b", "fern_02_c", "fern_02_d"]
# (prefab, bounds min, bounds max) from the kit libraries' comments.
ROCKS = [
    ("rock_moss_set_01_rock01", (-1.1140, -0.6566, -1.7010), (1.1236, 0.8161, 1.6678)),
    ("rock_moss_set_01_rock02", (-1.2731, -0.4656, -1.6444), (1.3823, 0.7964, 1.6193)),
    ("rock_moss_set_01_rock03", (-1.0180, -0.4109, -1.0236), (1.0906, 0.6888, 1.0560)),
    ("rock_moss_set_01_rock04", (-0.9503, -0.6610, -0.8874), (1.1774, 1.1073, 1.0773)),
    ("rock_moss_set_01_rock05", (-0.8607, -0.5726, -1.3509), (0.9567, 0.6329, 1.6477)),
    ("rock_moss_set_01_rock06", (-1.2008, -0.5281, -1.4801), (0.9252, 0.7338, 1.2772)),
    ("rock_moss_set_02_rock07", (-1.3141, -0.4701, -0.9021), (1.1794, 0.6268, 0.8875)),
    ("rock_moss_set_02_rock08", (-0.5346, -0.0110, -0.4441), (0.6717, 0.5177, 0.5395)),
    ("rock_moss_set_02_rock09", (-0.7780, -0.0379, -0.5261), (0.8510, 0.5720, 0.4854)),
    ("rock_moss_set_02_rock10", (-1.0640, -0.0243, -0.7846), (1.1389, 0.7441, 0.7671)),
    ("rock_moss_set_02_rock11", (-0.9856, -0.2573, -0.9537), (0.9681, 1.0532, 0.5752)),
    ("rock_moss_set_02_rock12", (-0.7580, -0.0322, -0.7263), (0.8215, 0.7038, 0.7171)),
]
LOG = ("dead_tree_trunk", (-1.5391, -0.0277, -0.1708), (1.5119, 0.2627, 0.1067))
STUMP = ("tree_stump_01", 0.45, 0.38)  # radius, height (m)

# (texture set, the size of its scan in metres)
GROUND_TEXTURES = ("forest_leaves_04", 1.5)
TREAD_TEXTURES = ("forest_ground_04", 3.15)


# ---------------------------------------------------------------- terrain


def hash01(ix, iz, octave):
    """A fixed integer hash of a lattice point to [0, 1)."""
    h = (ix * 374761393 + iz * 668265263 + octave * 2147483647 + SEED * 1274126177) & 0xFFFFFFFF
    h = ((h ^ (h >> 13)) * 1274126177) & 0xFFFFFFFF
    h = (h ^ (h >> 16)) & 0xFFFFFFFF
    return h / 4294967296.0


def value_noise(x, z, wavelength, octave):
    """Smooth value noise in [-1, 1] over arrays x, z."""
    gx, gz = x / wavelength, z / wavelength
    ix, iz = np.floor(gx).astype(np.int64), np.floor(gz).astype(np.int64)
    fx, fz = gx - ix, gz - iz
    ux, uz = fx * fx * (3 - 2 * fx), fz * fz * (3 - 2 * fz)
    vhash = np.vectorize(lambda a, b: hash01(int(a), int(b), octave), otypes=[np.float64])
    c00, c10 = vhash(ix, iz), vhash(ix + 1, iz)
    c01, c11 = vhash(ix, iz + 1), vhash(ix + 1, iz + 1)
    v = (c00 * (1 - ux) + c10 * ux) * (1 - uz) + (c01 * (1 - ux) + c11 * ux) * uz
    return v * 2 - 1


def natural_height(x, z):
    """The hill before the trail is cut into it."""
    # Rise toward -Z: the grade along z, gentle (6%) at both ends and
    # steepest (28%) in the middle, integrated in closed form.
    t = (Z1 - z) / (Z1 - Z0)
    span = Z1 - Z0
    sigma = 0.18
    erf = np.vectorize(math.erf)
    rise = 0.06 * span * t + 0.22 * span * sigma * math.sqrt(math.pi) / 2 * (
        erf((t - 0.5) / sigma) - math.erf(-0.5 / sigma)
    )
    # A spur and a gully across the slope, then rougher ground.
    across = 3.0 * np.sin(x / 38.0 + 0.6) * (0.5 + 0.5 * t)
    rough = (
        4.0 * value_noise(x, z, 90.0, 1)
        + 1.5 * value_noise(x, z, 35.0, 2)
        + 0.45 * value_noise(x, z, 12.0, 3)
        + 0.12 * value_noise(x, z, 4.0, 4)
    )
    return rise + across + rough


def catmull_rom(points, per_segment=40):
    pts = [points[0]] + list(points) + [points[-1]]
    out = []
    for i in range(1, len(pts) - 2):
        p0, p1, p2, p3 = (np.array(p, float) for p in pts[i - 1 : i + 3])
        for k in range(per_segment):
            t = k / per_segment
            out.append(
                0.5
                * (
                    2 * p1
                    + (-p0 + p2) * t
                    + (2 * p0 - 5 * p1 + 4 * p2 - p3) * t * t
                    + (-p0 + 3 * p1 - 3 * p2 + p3) * t ** 3
                )
            )
    out.append(np.array(points[-1], float))
    return np.array(out)


def resample(line, spacing):
    seg = np.linalg.norm(np.diff(line, axis=0), axis=1)
    s = np.concatenate([[0], np.cumsum(seg)])
    n = int(s[-1] // spacing) + 1
    at = np.arange(n) * spacing
    return np.stack([np.interp(at, s, line[:, 0]), np.interp(at, s, line[:, 1])], axis=1)


def smooth(values, sigma_samples):
    r = int(3 * sigma_samples)
    k = np.exp(-0.5 * (np.arange(-r, r + 1) / sigma_samples) ** 2)
    k /= k.sum()
    padded = np.concatenate([np.full(r, values[0]), values, np.full(r, values[-1])])
    return np.convolve(padded, k, mode="valid")


def nearest_on_trail(px, pz, trail):
    """Distance from each point to the trail's 1 m samples and the index
    of the nearest one (exact enough at 1 m spacing for a 1.4 m bench)."""
    best_d = np.full(px.shape, np.inf)
    best_i = np.zeros(px.shape, np.int64)
    for i, (tx, tz) in enumerate(trail):
        d = (px - tx) ** 2 + (pz - tz) ** 2
        closer = d < best_d
        best_d = np.where(closer, d, best_d)
        best_i = np.where(closer, i, best_i)
    return np.sqrt(best_d), best_i


def smoothstep(e0, e1, x):
    t = np.clip((x - e0) / (e1 - e0), 0, 1)
    return t * t * (3 - 2 * t)


class Hill:
    """The final heightfield on the 1 m grid, and bilinear lookups of it
    (what the terrain mesh's triangles show, to within a centimetre)."""

    def __init__(self):
        self.xs = np.arange(X0, X1 + STEP / 2, STEP)
        self.zs = np.arange(Z0, Z1 + STEP / 2, STEP)
        gx, gz = np.meshgrid(self.xs, self.zs)
        natural = natural_height(gx, gz)
        self.trail = resample(catmull_rom(TRAIL), 1.0)
        tx, tz = self.trail[:, 0], self.trail[:, 1]
        raw = natural_height(tx, tz)
        self.trail_y = smooth(raw, 6.0)
        d, i = nearest_on_trail(gx, gz, self.trail)
        w = 1 - smoothstep(BENCH_HALF, BENCH_BLEND, d)
        self.h = natural * (1 - w) + self.trail_y[i] * w
        self.trail_d = d

    def height(self, x, z):
        fx = (np.asarray(x, float) - X0) / STEP
        fz = (np.asarray(z, float) - Z0) / STEP
        ix = np.clip(np.floor(fx).astype(int), 0, len(self.xs) - 2)
        iz = np.clip(np.floor(fz).astype(int), 0, len(self.zs) - 2)
        ux, uz = fx - ix, fz - iz
        h = self.h
        return (h[iz, ix] * (1 - ux) + h[iz, ix + 1] * ux) * (1 - uz) + (
            h[iz + 1, ix] * (1 - ux) + h[iz + 1, ix + 1] * ux
        ) * uz

    def normal(self, x, z):
        e = 0.5
        dx = (self.height(x + e, z) - self.height(x - e, z)) / (2 * e)
        dz = (self.height(x, z + e) - self.height(x, z - e)) / (2 * e)
        n = np.array([-dx, 1.0, -dz])
        return n / np.linalg.norm(n)

    def distance_to_trail(self, x, z):
        return float(np.sqrt(((self.trail - (x, z)) ** 2).sum(axis=1).min()))


# ---------------------------------------------------------------- glTF


def write_gltf(name, positions, normals, uvs, indices, textures):
    """A one-mesh glTF with the fetched texture set as its material, so
    `engine import` stores the textures under their usual hashes and
    generates tangents for the normal map."""
    os.makedirs(OUT_DIR, exist_ok=True)
    positions = np.asarray(positions, np.float32)
    normals = np.asarray(normals, np.float32)
    uvs = np.asarray(uvs, np.float32)
    indices = np.asarray(indices, np.uint32).reshape(-1)
    blobs = [positions.tobytes(), normals.tobytes(), uvs.tobytes(), indices.tobytes()]
    views, offset = [], 0
    for blob in blobs:
        views.append({"buffer": 0, "byteOffset": offset, "byteLength": len(blob)})
        offset += len(blob)
    with open(os.path.join(OUT_DIR, f"{name}.bin"), "wb") as f:
        f.write(b"".join(blobs))
    folder = f"../{textures[0]}/1k/{textures[0]}"
    gltf = {
        "asset": {"version": "2.0", "generator": "games/trail/assets-src/hillside.py"},
        "scene": 0,
        "scenes": [{"nodes": [0]}],
        "nodes": [{"name": name, "mesh": 0}],
        "meshes": [{"name": name, "primitives": [{
            "attributes": {"POSITION": 0, "NORMAL": 1, "TEXCOORD_0": 2},
            "indices": 3, "material": 0}]}],
        "materials": [{
            "name": name,
            "pbrMetallicRoughness": {
                "baseColorTexture": {"index": 0},
                "metallicFactor": 0.0,
                "metallicRoughnessTexture": {"index": 1},
            },
            "normalTexture": {"index": 2},
            "occlusionTexture": {"index": 1},
        }],
        "textures": [{"source": 0}, {"source": 1}, {"source": 2}],
        "images": [
            {"uri": f"{folder}_Diffuse_1k.jpg"},
            {"uri": f"{folder}_arm_1k.jpg"},
            {"uri": f"{folder}_nor_gl_1k.jpg"},
        ],
        "buffers": [{"uri": f"{name}.bin", "byteLength": offset}],
        "bufferViews": views,
        "accessors": [
            {"bufferView": 0, "componentType": 5126, "count": len(positions), "type": "VEC3",
             "min": positions.min(0).tolist(), "max": positions.max(0).tolist()},
            {"bufferView": 1, "componentType": 5126, "count": len(normals), "type": "VEC3"},
            {"bufferView": 2, "componentType": 5126, "count": len(uvs), "type": "VEC2"},
            {"bufferView": 3, "componentType": 5125, "count": len(indices), "type": "SCALAR"},
        ],
    }
    path = os.path.join(OUT_DIR, f"{name}.gltf")
    with open(path, "w") as f:
        json.dump(gltf, f, indent=1)
    return path


def grid_indices(rows, cols):
    """Two triangles per cell of a rows x cols vertex grid, wound
    counter-clockwise seen from +Y when rows run along +Z... and cols
    along +X."""
    out = []
    for r in range(rows - 1):
        for c in range(cols - 1):
            a = r * cols + c
            b, d, e = a + 1, a + cols, a + cols + 1
            out += [a, d, b, b, d, e]
    return out


def terrain_mesh(hill):
    gx, gz = np.meshgrid(hill.xs, hill.zs)
    pos = np.stack([gx, hill.h, gz], axis=-1).reshape(-1, 3)
    hz, hx = np.gradient(hill.h, STEP)
    n = np.stack([-hx, np.ones_like(hx), -hz], axis=-1)
    n /= np.linalg.norm(n, axis=-1, keepdims=True)
    size = GROUND_TEXTURES[1]
    uv = np.stack([gx / size, gz / size], axis=-1).reshape(-1, 2)
    idx = grid_indices(len(hill.zs), len(hill.xs))
    return write_gltf("terrain", pos, n.reshape(-1, 3), uv, idx, GROUND_TEXTURES)


def tread_mesh(hill):
    t = hill.trail
    tangent = np.gradient(t, axis=0)
    tangent /= np.linalg.norm(tangent, axis=1, keepdims=True)
    side = np.stack([-tangent[:, 1], tangent[:, 0]], axis=1)
    offsets = np.linspace(-TREAD_HALF, TREAD_HALF, 5)
    pos, uv = [], []
    for i in range(len(t)):
        for o in offsets:
            x, z = t[i] + side[i] * o
            pos.append((x, float(hill.height(x, z)) + 0.03, z))
            uv.append(((o + TREAD_HALF) / TREAD_TEXTURES[1], i * 1.0 / TREAD_TEXTURES[1]))
    pos = np.array(pos)
    rows, cols = len(t), len(offsets)
    tri = []
    for r in range(rows - 1):
        for c in range(cols - 1):
            a = r * cols + c
            tri += [(a, a + 1, a + cols), (a + 1, a + cols + 1, a + cols)]
    tri = np.array(tri)
    p = pos
    # Wind every triangle counter-clockwise seen from above (+Y).
    face = np.cross(p[tri[:, 1]] - p[tri[:, 0]], p[tri[:, 2]] - p[tri[:, 0]])
    down = face[:, 1] < 0
    tri[down] = tri[down][:, [0, 2, 1]]
    face[down] *= -1
    # Normals: the sum of the faces around each vertex.
    n = np.zeros_like(p)
    for k in range(3):
        np.add.at(n, tri[:, k], face)
    n /= np.linalg.norm(n, axis=1, keepdims=True)
    return write_gltf("tread", p, n, uv, tri.reshape(-1), TREAD_TEXTURES)


# ---------------------------------------------------------------- colliders


def fit_plane(xs, zs, hs):
    a = np.stack([xs, zs, np.ones_like(xs)], axis=1)
    coef, *_ = np.linalg.lstsq(a, hs, rcond=None)
    miss = np.abs(a @ coef - hs).max()
    return coef, miss


def quat_from_up(n):
    """The rotation taking +Y to the unit vector n, as [x, y, z, w]."""
    axis = np.array([n[2], 0.0, -n[0]])
    s = np.linalg.norm(axis)
    if s < 1e-9:
        return [0.0, 0.0, 0.0, 1.0]
    axis /= s
    angle = math.acos(max(-1.0, min(1.0, n[1])))
    return [*(axis * math.sin(angle / 2)), math.cos(angle / 2)]


def ground_boxes(hill):
    """Tilted boxes whose tops fit the ground, 4 m cells split to 2 m and
    1 m where one plane can't fit within FIT_TOLERANCE."""
    boxes, worst = [], 0.0

    def cell(x0, z0, size):
        nonlocal worst
        xs = np.arange(x0, x0 + size + STEP / 2, STEP)
        zs = np.arange(z0, z0 + size + STEP / 2, STEP)
        gx, gz = np.meshgrid(xs, zs)
        hs = hill.height(gx, gz).reshape(-1)
        coef, miss = fit_plane(gx.reshape(-1), gz.reshape(-1), hs)
        if miss > FIT_TOLERANCE and size > STEP:
            half = size / 2
            for dx in (0, half):
                for dz in (0, half):
                    cell(x0 + dx, z0 + dz, half)
            return
        worst = max(worst, miss)
        a, b, c = coef
        n = np.array([-a, 1.0, -b])
        n /= np.linalg.norm(n)
        cx, cz = x0 + size / 2, z0 + size / 2
        top = np.array([cx, a * cx + b * cz + c, cz])
        centre = top - n * BOX_DEPTH
        # The box's top is a square in its own tilted plane; widen it so
        # its footprint still covers the cell, and overlap 5 cm.
        half = size / 2 / max(n[1], 0.5) + 0.05
        boxes.append((centre, quat_from_up(n), (half, BOX_DEPTH, half), size, miss))

    for x0 in range(WX0, WX1, 4):
        for z0 in range(WZ0, WZ1, 4):
            cell(float(x0), float(z0), 4.0)
    return boxes, worst


# ---------------------------------------------------------------- scatter


class Scatter:
    """Dart throwing with a minimum spacing per layer and a grid lookup,
    drawing only from `random.Random(SEED).random()`."""

    def __init__(self, seed):
        self.r = random.Random(seed)

    def uniform(self, a, b):
        return a + (b - a) * self.r.random()

    def pick(self, items):
        return items[min(int(self.r.random() * len(items)), len(items) - 1)]

    def poisson(self, count_tries, spacing, accept, others=()):
        """Up to `count_tries` darts over the walkable area, kept when
        `accept(x, z)` and at least `spacing` from every kept point and
        from each (points, spacing) in `others`."""
        cell = spacing
        grid = {}
        kept = []
        for _ in range(count_tries):
            x = self.uniform(WX0 + 1, WX1 - 1)
            z = self.uniform(WZ0 + 1, WZ1 - 1)
            gx, gz = int(math.floor(x / cell)), int(math.floor(z / cell))
            ok = True
            for i in range(gx - 1, gx + 2):
                for k in range(gz - 1, gz + 2):
                    for (px, pz) in grid.get((i, k), ()):
                        if (px - x) ** 2 + (pz - z) ** 2 < spacing * spacing:
                            ok = False
            if not ok:
                continue
            for points, gap in others:
                if points.near(x, z, gap):
                    ok = False
                    break
            if not ok or not accept(x, z):
                continue
            grid.setdefault((gx, gz), []).append((x, z))
            kept.append((x, z))
        return Points(kept)


class Points:
    def __init__(self, points, cell=8.0):
        self.points = points
        self.cell = cell
        self.grid = {}
        for p in points:
            self.grid.setdefault((int(math.floor(p[0] / cell)), int(math.floor(p[1] / cell))), []).append(p)

    def near(self, x, z, gap):
        gx, gz = int(math.floor(x / self.cell)), int(math.floor(z / self.cell))
        reach = int(math.ceil(gap / self.cell))
        for i in range(gx - reach, gx + reach + 1):
            for k in range(gz - reach, gz + reach + 1):
                for (px, pz) in self.grid.get((i, k), ()):
                    if (px - x) ** 2 + (pz - z) ** 2 < gap * gap:
                        return True
        return False


def yaw_quat(yaw):
    return [0.0, math.sin(yaw / 2), 0.0, math.cos(yaw / 2)]


# ---------------------------------------------------------------- output


def f(v, digits=3):
    s = f"{v:.{digits}f}"
    return "0.0" if s.strip("-0.") == "" else s


def vec(v, digits=3):
    return "[" + ", ".join(f(x, digits) for x in v) + "]"


def toml_value(value):
    if isinstance(value, bool):
        return "true" if value else "false"
    if isinstance(value, (int, float)):
        return repr(float(value))
    if isinstance(value, str):
        return json.dumps(value)
    if isinstance(value, list):
        return "[" + ", ".join(toml_value(v) for v in value) + "]"
    if isinstance(value, dict):
        return "{ " + ", ".join(f"{k} = {toml_value(v)}" for k, v in value.items()) + " }"
    raise TypeError(value)


def import_mesh(engine, assets_dir, gltf, name):
    r = subprocess.run(
        [engine, "import", gltf, "--prefab", name, "--assets-dir", assets_dir, "--format", "json"],
        capture_output=True, text=True,
    )
    if r.returncode != 0:
        sys.exit(f"error: importing {gltf}: {r.stderr.strip()}")
    imported = json.loads(r.stdout)
    return tomllib.loads(imported["fragment"])["prefab"][name]["components"]


def main():
    p = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    p.add_argument("--engine", default="target/release/engine")
    p.add_argument("--assets-dir", default=os.path.join(GAME, "assets"))
    args = p.parse_args()

    hill = Hill()
    terrain = import_mesh(args.engine, args.assets_dir, terrain_mesh(hill), "terrain")
    tread = import_mesh(args.engine, args.assets_dir, tread_mesh(hill), "tread")
    boxes, worst = ground_boxes(hill)
    scatter = Scatter(SEED)

    def off_trail(gap):
        return lambda x, z: hill.distance_to_trail(x, z) > gap

    def slope(x, z):
        return math.degrees(math.acos(hill.normal(x, z)[1]))

    def fir_ok(x, z):
        d = hill.distance_to_trail(x, z)
        return d > 3.0 and (d < FIR_NEAR or scatter.r.random() < FIR_FAR_KEEP)

    firs = scatter.poisson(9000, FIR_SPACING, fir_ok)
    rocks = scatter.poisson(1200, 9.0, off_trail(2.2), [(firs, 2.0)])
    logs = scatter.poisson(400, 14.0, off_trail(3.5), [(firs, 3.0), (rocks, 4.0)])
    stumps = scatter.poisson(300, 14.0, off_trail(2.0), [(firs, 2.0), (rocks, 2.5), (logs, 3.0)])
    saplings = scatter.poisson(SAPLING_TRIES, 3.0, off_trail(1.6), [(firs, 1.6), (rocks, 2.0), (logs, 1.5), (stumps, 1.2)])
    # Ferns: in clumps around some centres, and thicker along the trail.
    centres = scatter.poisson(900, 10.0, off_trail(2.0))
    fern_points = []
    for (cx, cz) in centres.points:
        for _ in range(int(scatter.uniform(4, 14))):
            a, r = scatter.uniform(0, 2 * math.pi), 3.5 * math.sqrt(scatter.r.random())
            fern_points.append((cx + r * math.cos(a), cz + r * math.sin(a)))
    for i in range(0, len(hill.trail), 3):
        tx, tz = hill.trail[i]
        for _ in range(2):
            a, r = scatter.uniform(0, 2 * math.pi), scatter.uniform(1.4, 4.0)
            fern_points.append((tx + r * math.cos(a), tz + r * math.sin(a)))
    ferns = [
        (x, z) for (x, z) in fern_points
        if WX0 < x < WX1 and WZ0 < z < WZ1 and hill.distance_to_trail(x, z) > 1.2
        and not rocks.near(x, z, 1.8) and not firs.near(x, z, 0.5) and not logs.near(x, z, 1.0)
    ]

    L = [
        "# GENERATED by games/trail/assets-src/hillside.py from the constants at",
        "# its top; don't edit this file. Re-run it after changing them.",
        "#",
        "# The hillside as prefabs, each placed once by scenes/trail.toml: the",
        "# terrain and the trail's tread (meshes imported from the generated",
        "# glTFs in assets-src/.cache/hillside/), the ground's colliders, the",
        "# walls around the walkable area, and the woodland. Everything here is",
        "# in world coordinates (each instance's Transform is the origin).",
        "#",
        f"# Trail: {len(hill.trail)} m from ({f(hill.trail[0][0], 1)}, {f(hill.trail_y[0], 2)}, {f(hill.trail[0][1], 1)})"
        f" to ({f(hill.trail[-1][0], 1)}, {f(hill.trail_y[-1], 2)}, {f(hill.trail[-1][1], 1)}),"
        f" climbing {f(hill.trail_y[-1] - hill.trail_y[0], 1)} m.",
        f"# Ground: {len(boxes)} boxes ({sum(1 for b in boxes if b[3] == 4.0)} of 4 m,"
        f" {sum(1 for b in boxes if b[3] == 2.0)} of 2 m, {sum(1 for b in boxes if b[3] == 1.0)} of 1 m),"
        f" fitting the mesh to {f(worst * 100, 1)} cm.",
        f"# Woodland: {len(firs.points)} firs, {len(saplings.points)} saplings, {len(ferns)} ferns,"
        f" {len(rocks.points)} rocks, {len(logs.points)} fallen trunks, {len(stumps.points)} stumps.",
        "",
        'prefab_files = ["kit/firs.toml", "kit/saplings.toml", "kit/ferns.toml", "kit/rocks_01.toml",',
        '                "kit/rocks_02.toml", "kit/deadwood.toml", "kit/stump.toml"]',
        "",
        "# The terrain: a 1 m grid, 320 m by 400 m, one mesh, forest_leaves_04",
        "# repeating every 1.5 m. No collider: `ground` stands in for it.",
        "[prefab.terrain]",
    ]
    for c, fields in terrain.items():
        L.append(f"components.{c} = {toml_value(fields)}")
    L += [
        "",
        "# The tread: a ribbon 1.6 m wide along the trail, 3 cm over the cut",
        "# ground, forest_ground_04 repeating every 3.15 m. It ends at its edges, with no",
        "# blend into the forest floor (P3).",
        "[prefab.tread]",
    ]
    for c, fields in tread.items():
        if c == "MeshRef":
            fields = dict(fields, casts_shadow=False)
        L.append(f"components.{c} = {toml_value(fields)}")

    fixed = "components.RigidBody = { body_type = \"fixed\" }"
    L += [
        "",
        "# The ground's collision: there's no heightfield or mesh collider (P2),",
        "# so the ground is tilted boxes, each one's top the plane that best fits",
        "# the ground over its cell.",
        "[prefab.ground]",
        "part = [",
    ]
    for i, (centre, q, half, size, miss) in enumerate(boxes):
        L.append(
            f'  {{ name = "g{i:05d}", components.Transform = {{ position = {vec(centre)}, rotation = {vec(q, 5)} }}, '
            f"{fixed}, components.Collider = {{ shape = {{ kind = \"box\", half_extents = {vec(half)} }} }} }},"
        )
    L.append("]")

    mid_y = float(hill.h.mean())
    walls = [
        ("west", (WX0 - 0.5, mid_y, 0.0), (0.5, 120.0, (WZ1 - WZ0) / 2 + 1)),
        ("east", (WX1 + 0.5, mid_y, 0.0), (0.5, 120.0, (WZ1 - WZ0) / 2 + 1)),
        ("north", (0.0, mid_y, WZ0 - 0.5), ((WX1 - WX0) / 2 + 1, 120.0, 0.5)),
        ("south", (0.0, mid_y, WZ1 + 0.5), ((WX1 - WX0) / 2 + 1, 120.0, 0.5)),
    ]
    L += [
        "",
        "# Invisible walls around the walkable area, 10 m inside the terrain's",
        "# edges, so no one walks off the world.",
        "[prefab.bounds]",
        "part = [",
    ]
    for name, pos, half in walls:
        L.append(
            f'  {{ name = "{name}", components.Transform = {{ position = {vec(pos)} }}, {fixed}, '
            f"components.Collider = {{ shape = {{ kind = \"box\", half_extents = {vec(half)} }} }} }},"
        )
    L.append("]")

    def sink_for(x, z, base):
        """How far to sink a thing's origin on a slope so its downhill
        side doesn't float."""
        return base + math.tan(math.radians(min(slope(x, z), 40))) * 0.5

    L += [
        "",
        "# Firs: the three variants, turned and scaled 0.85-1.15, and a trunk",
        "# collider each (a cylinder 3 m tall; the crowns are out of reach).",
        "[prefab.firs]",
        "part = [",
    ]
    for i, (x, z) in enumerate(firs.points):
        variant = scatter.pick(FIRS)
        scale = scatter.uniform(0.85, 1.15)
        yaw = scatter.uniform(0, 2 * math.pi)
        y = float(hill.height(x, z)) - sink_for(x, z, 0.05)
        L.append(
            f'  {{ name = "fir{i:04d}", prefab = "{variant}", components.Transform = {{ position = {vec((x, y, z))}, '
            f"rotation = {vec(yaw_quat(yaw), 5)}, scale = {vec((scale, scale, scale))} }} }},"
        )
        L.append(
            f'  {{ name = "fir{i:04d}_trunk", components.Transform = {{ position = {vec((x, y + 1.5, z))} }}, {fixed}, '
            f"components.Collider = {{ shape = {{ kind = \"cylinder\", half_height = 1.5, radius = {f(TRUNK_RADIUS * scale)} }} }} }},"
        )
    L.append("]")

    L += [
        "",
        "# The understorey: fir saplings (0.7-2.5 m) and ferns, no colliders.",
        "[prefab.understorey]",
        "part = [",
    ]
    for i, (x, z) in enumerate(saplings.points):
        variant = scatter.pick(SAPLINGS)
        scale = scatter.uniform(1.0, 2.0)
        yaw = scatter.uniform(0, 2 * math.pi)
        y = float(hill.height(x, z)) - sink_for(x, z, 0.02) * 0.5
        L.append(
            f'  {{ name = "sapling{i:04d}", prefab = "{variant}", components.Transform = {{ position = {vec((x, y, z))}, '
            f"rotation = {vec(yaw_quat(yaw), 5)}, scale = {vec((scale, scale, scale))} }} }},"
        )
    for i, (x, z) in enumerate(ferns):
        variant = scatter.pick(FERNS)
        scale = scatter.uniform(1.6, 2.6)
        yaw = scatter.uniform(0, 2 * math.pi)
        y = float(hill.height(x, z)) - sink_for(x, z, 0.02) * 0.4
        L.append(
            f'  {{ name = "fern{i:04d}", prefab = "{variant}", components.Transform = {{ position = {vec((x, y, z))}, '
            f"rotation = {vec(yaw_quat(yaw), 5)}, scale = {vec((scale, scale, scale))} }} }},"
        )
    L.append("]")

    L += [
        "",
        "# Mossy rocks, scaled 0.5-1.1 and sunk a fifth of their height, each",
        "# with a box collider: its scaled bounds, trimmed 15% across for the",
        "# rounded sides (colliders don't scale, campsite P20).",
        "[prefab.rocks]",
        "part = [",
    ]
    for i, (x, z) in enumerate(rocks.points):
        name, lo, hi = scatter.pick(ROCKS)
        scale = scatter.uniform(0.5, 1.1)
        yaw = scatter.uniform(0, 2 * math.pi)
        height = (hi[1] - lo[1]) * scale
        y = float(hill.height(x, z)) - lo[1] * scale - 0.2 * height - sink_for(x, z, 0.0)
        q = yaw_quat(yaw)
        L.append(
            f'  {{ name = "rock{i:03d}", prefab = "{name}", components.Transform = {{ position = {vec((x, y, z))}, '
            f"rotation = {vec(q, 5)}, scale = {vec((scale, scale, scale))} }} }},"
        )
        half = ((hi[0] - lo[0]) / 2 * scale * 0.85, height / 2, (hi[2] - lo[2]) / 2 * scale * 0.85)
        offset = ((hi[0] + lo[0]) / 2 * scale, (hi[1] + lo[1]) / 2 * scale, (hi[2] + lo[2]) / 2 * scale)
        L.append(
            f'  {{ name = "rock{i:03d}_solid", components.Transform = {{ position = {vec((x, y, z))}, rotation = {vec(q, 5)} }}, '
            f"{fixed}, components.Collider = {{ shape = {{ kind = \"box\", half_extents = {vec(half)} }}, offset = {vec(offset)} }} }},"
        )
    L.append("]")

    L += [
        "",
        "# Deadwood: fallen trunks lying across the slope, scaled 1-1.6 (3-5 m",
        "# long), and stumps, each with a collider.",
        "[prefab.deadwood]",
        "part = [",
    ]
    for i, (x, z) in enumerate(logs.points):
        name, lo, hi = LOG
        scale = scatter.uniform(1.0, 1.6)
        # Along the contour: perpendicular to the slope's fall line, give
        # or take 30 degrees.
        n = hill.normal(x, z)
        yaw = math.atan2(n[0], n[2]) + math.pi / 2 + scatter.uniform(-0.5, 0.5)
        y = float(hill.height(x, z)) - sink_for(x, z, 0.05)
        q = yaw_quat(yaw)
        L.append(
            f'  {{ name = "log{i:02d}", prefab = "{name}", components.Transform = {{ position = {vec((x, y, z))}, '
            f"rotation = {vec(q, 5)}, scale = {vec((scale, scale, scale))} }} }},"
        )
        half = ((hi[0] - lo[0]) / 2 * scale * 0.95, (hi[1] - lo[1]) / 2 * scale, (hi[2] - lo[2]) / 2 * scale)
        offset = ((hi[0] + lo[0]) / 2 * scale, (hi[1] + lo[1]) / 2 * scale, (hi[2] + lo[2]) / 2 * scale)
        L.append(
            f'  {{ name = "log{i:02d}_solid", components.Transform = {{ position = {vec((x, y, z))}, rotation = {vec(q, 5)} }}, '
            f"{fixed}, components.Collider = {{ shape = {{ kind = \"box\", half_extents = {vec(half)} }}, offset = {vec(offset)} }} }},"
        )
    for i, (x, z) in enumerate(stumps.points):
        name, radius, height = STUMP
        scale = scatter.uniform(0.8, 1.3)
        yaw = scatter.uniform(0, 2 * math.pi)
        y = float(hill.height(x, z)) - sink_for(x, z, 0.05)
        L.append(
            f'  {{ name = "stump{i:02d}", prefab = "{name}", components.Transform = {{ position = {vec((x, y, z))}, '
            f"rotation = {vec(yaw_quat(yaw), 5)}, scale = {vec((scale, scale, scale))} }} }},"
        )
        L.append(
            f'  {{ name = "stump{i:02d}_solid", components.Transform = {{ position = {vec((x, y + height * scale / 2, z))} }}, '
            f"{fixed}, components.Collider = {{ shape = {{ kind = \"cylinder\", half_height = {f(height * scale / 2)}, radius = {f(radius * scale * 0.8)} }} }} }},"
        )
    L.append("]")

    with open(LIBRARY, "w") as out:
        out.write("\n".join(L) + "\n")

    path = [
        [round(float(x), 2), round(float(y), 2), round(float(z), 2)]
        for (x, z), y in zip(hill.trail[::5], hill.trail_y[::5])
    ]
    with open(PATH_JSON, "w") as out:
        json.dump({"spacing": 5.0, "length": len(hill.trail) - 1, "points": path}, out, indent=0)
        out.write("\n")

    grades = np.abs(np.diff(hill.trail_y)) * 100
    print(json.dumps({
        "trail_m": len(hill.trail) - 1,
        "climb_m": round(float(hill.trail_y[-1] - hill.trail_y[0]), 2),
        "max_grade_pct": round(float(grades.max()), 1),
        "boxes": len(boxes),
        "worst_fit_cm": round(worst * 100, 2),
        "firs": len(firs.points), "saplings": len(saplings.points), "ferns": len(ferns),
        "rocks": len(rocks.points), "logs": len(logs.points), "stumps": len(stumps.points),
        "start": [round(float(v), 3) for v in (hill.trail[2][0], hill.trail_y[2], hill.trail[2][1])],
        "start_toward": [round(float(v), 3) for v in hill.trail[8]],
    }))


if __name__ == "__main__":
    main()
