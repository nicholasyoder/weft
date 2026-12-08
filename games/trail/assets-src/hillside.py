"""Generates the trail's hillside: the ground as a heightmap and the
masks that paint it, and the woodland scattered over it. Dev-side
tooling, like the alley's generators.

    python3 games/trail/assets-src/hillside.py [--engine target/release/engine]

Run it after the Poly Haven fetch (assets-src/polyhaven.toml): the
terrain's layers are the fetched ground textures. It writes

- `hillside-height.png`, the ground's heights, a 16-bit grayscale PNG
  every 0.5 m, imported with `engine import --heightmap` (ADR-0070). It's
  committed, so the tests can collide with the ground without the store;
- `.cache/hillside/{needles,rocky,path}.png`, the masks that lay the
  terrain's layers over the forest floor, every 0.25 m, imported as
  textures;
- `scenes/hillside.toml`, a generated prefab library: `terrain` (drawn
  and solid), `bounds`, `firs`, `understorey`, `ferns`, `rocks` and
  `deadwood`,
  which `scenes/trail.toml` places, each once;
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
The ground along the trail is cut flat across its width (a bench), the
tread worn a few centimetres into it, and the path layer laid over it.

Nothing is placed at a height: every tree, rock, log and plant is
`Grounded` (ADR-0074), and the engine settles it on the terrain when the
scene loads. Its feet are the underside of its mesh, read here from the
fetched glTFs: the firs stand on scanned root plates ~15 degrees off
level, so placing them by their origins left a side floating (P8).
"""

import argparse
import glob
import json
import math
import os
import random
import struct
import subprocess
import sys
import tomllib
import zlib

import numpy as np

HERE = os.path.dirname(os.path.abspath(__file__))
GAME = os.path.dirname(HERE)
CACHE = os.path.join(HERE, ".cache")
OUT_DIR = os.path.join(CACHE, "hillside")
LIBRARY = os.path.join(GAME, "scenes", "hillside.toml")
PATH_JSON = os.path.join(HERE, "trail.json")
HEIGHTMAP = os.path.join(HERE, "hillside-height.png")

SEED = 72

# The heightmap: a sample every STEP m over x in [X0, X1], z in [Z0, Z1],
# the terrain centred on the origin. The masks: a pixel every MASK_STEP m.
X0, X1, Z0, Z1 = -160, 160, -200, 200
STEP = 0.5
MASK_STEP = 0.25
COLUMNS = int((X1 - X0) / STEP) + 1
ROWS = int((Z1 - Z0) / STEP) + 1
# The walkable area, inside the walls (`bounds`).
WX0, WX1, WZ0, WZ1 = -150, 150, -190, 190

# The trail's centre line, bottom to top, as control points of a
# Catmull-Rom spline (x, z). The hairpins are where the hill is steep.
TRAIL = [
    (0, 187), (0, 180), (-8, 160), (2, 135), (16, 112), (14, 88),
    (-20, 66), (-38, 56), (-34, 44), (20, 28), (34, 18), (30, 6),
    (-24, -10), (-36, -20), (-30, -32), (8, -48), (12, -66),
    (-4, -92), (2, -122), (16, -150), (8, -176), (6, -186),
]
TREAD_HALF = 0.8     # the worn tread's half width (m)
TREAD_DEPTH = 0.04   # how far it's worn into the bench at its centre
BENCH_HALF = 1.4     # the ground is flat across the trail out to here
BENCH_BLEND = 5.0    # and back to the natural slope by here

# Firs: at most one per FIR_SPACING, all of them within FIR_NEAR of the
# trail and FIR_FAR_KEEP of them further out. With levels of detail and
# impostors (ADR-0068, ADR-0069) the whole hill is at the full density
# (1,399 firs, ~20 ms a frame); without them it was thinned to a tenth
# beyond FIR_NEAR (732 firs, 353 ms; P5, P6).
FIR_SPACING = 6.5
FIR_NEAR = 20.0
FIR_FAR_KEEP = 1.0
SAPLING_TRIES = 1500
# Fir trunks, measured from the glTF: ~0.13 m radius at chest height.
FIRS = ["fir_tree_01_a_LOD0", "fir_tree_01_b_LOD0", "fir_tree_01_c_LOD0"]
TRUNK_RADIUS = 0.16
SAPLINGS = ["fir_sapling_a", "fir_sapling_b", "fir_sapling_c"]
FERNS = ["fern_02_a", "fern_02_b", "fern_02_c", "fern_02_d"]
# Fir saplings and ferns stand on a ring of feet this far out (before
# their scale), so a slope's downhill side doesn't float.
SAPLING_FOOT = 0.1
FERN_FOOT = 0.15
# The kits whose meshes' undersides are the feet of what's placed from
# them (ADR-0074): Poly Haven ids, fetched to .cache/<id>/1k/<id>.gltf.
FEET_FROM = ["fir_tree_01", "tree_stump_01", "dead_tree_trunk", "rock_moss_set_01", "rock_moss_set_02"]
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

# The terrain's layers, bottom first (ADR-0070): (texture set, the size
# of its scan in metres, its mask, height_blend, tint). The forest floor
# covers everything; needle litter lies under and around the firs and in
# drifts, darker than its scan, which is far paler than the leaves;
# stony ground breaks through where the slope is steepest and beside the
# boulders; the trail is worn to packed earth and small stones down its
# middle.
LAYERS = [
    ("forest_leaves_04", 1.5, None, 0.5, None),
    ("forrest_ground_03", 2.0, "needles", 0.3, [0.72, 0.64, 0.56]),
    ("rocky_trail", 2.0, "rocky", 0.7, [0.85, 0.82, 0.78]),
    ("forest_ground_04", 3.15, "path", 0.5, None),
]
# How much the terrain's slow brightness and warmth drift breaks up the
# layers' tiling (Terrain.macro_variation).
MACRO_VARIATION = 0.35


# ---------------------------------------------------------------- terrain


def hash01(ix, iz, octave):
    """A fixed integer hash of lattice points (int64 arrays) to [0, 1):
    exact integer arithmetic, two's complement as Python's own ints."""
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
    c00, c10 = hash01(ix, iz, octave), hash01(ix + 1, iz, octave)
    c01, c11 = hash01(ix, iz + 1, octave), hash01(ix + 1, iz + 1, octave)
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


def near_points(x0, z0, step, shape, points, reach):
    """Over a grid of `shape` (rows along z, columns along x) whose first
    point is (x0, z0), `step` apart: the distance from each grid point to
    the nearest of `points` within `reach` (inf beyond), and its index."""
    rows, cols = shape
    best = np.full(shape, np.inf)
    index = np.zeros(shape, np.int64)
    for k, (px, pz) in enumerate(points):
        c0 = max(0, int(math.floor((px - reach - x0) / step)))
        c1 = min(cols, int(math.ceil((px + reach - x0) / step)) + 1)
        r0 = max(0, int(math.floor((pz - reach - z0) / step)))
        r1 = min(rows, int(math.ceil((pz + reach - z0) / step)) + 1)
        if c0 >= c1 or r0 >= r1:
            continue
        xs = x0 + step * np.arange(c0, c1)
        zs = z0 + step * np.arange(r0, r1)
        d2 = (xs[None, :] - px) ** 2 + (zs[:, None] - pz) ** 2
        sub, sub_i = best[r0:r1, c0:c1], index[r0:r1, c0:c1]
        closer = d2 < sub
        sub[closer] = d2[closer]
        sub_i[closer] = k
    return np.sqrt(best), index


def smoothstep(e0, e1, x):
    t = np.clip((x - e0) / (e1 - e0), 0, 1)
    return t * t * (3 - 2 * t)


class Hill:
    """The ground on the heightmap's grid, quantized to its 16 bits, and
    lookups of it on the same two triangles a cell the engine draws and
    collides with (`TerrainGrid`: split from the cell's (x0, z1) corner to
    its (x1, z0) corner), so a height here is the ground's, exactly."""

    def __init__(self):
        self.xs = X0 + STEP * np.arange(COLUMNS)
        self.zs = Z0 + STEP * np.arange(ROWS)
        gx, gz = np.meshgrid(self.xs, self.zs)
        natural = natural_height(gx, gz)
        self.trail = resample(catmull_rom(TRAIL), 1.0)
        tx, tz = self.trail[:, 0], self.trail[:, 1]
        raw = natural_height(tx, tz)
        self.trail_y = smooth(raw, 6.0)
        d, i = near_points(X0, Z0, STEP, gx.shape, self.trail, BENCH_BLEND + 1.0)
        bench = 1 - smoothstep(BENCH_HALF, BENCH_BLEND, d)
        worn = TREAD_DEPTH * (1 - smoothstep(0.0, TREAD_HALF, d))
        h = natural * (1 - bench) + self.trail_y[i] * bench - worn
        self.lo = math.floor(h.min()) - 1.0
        self.hi = math.ceil(h.max()) + 1.0
        self.samples = np.round((h - self.lo) / (self.hi - self.lo) * 65535).astype(np.uint16)
        self.h = self.lo + (self.hi - self.lo) * (self.samples / 65535.0)

    def height(self, x, z):
        gx = np.clip((np.asarray(x, float) - X0) / STEP, 0, COLUMNS - 1)
        gz = np.clip((np.asarray(z, float) - Z0) / STEP, 0, ROWS - 1)
        c = np.minimum(np.floor(gx).astype(int), COLUMNS - 2)
        r = np.minimum(np.floor(gz).astype(int), ROWS - 2)
        fx, fz = gx - c, gz - r
        h = self.h
        h00, h01 = h[r, c], h[r, c + 1]
        h10, h11 = h[r + 1, c], h[r + 1, c + 1]
        return np.where(
            fx + fz <= 1,
            h00 + fx * (h01 - h00) + fz * (h10 - h00),
            h11 + (1 - fx) * (h10 - h11) + (1 - fz) * (h01 - h11),
        )

    def normal(self, x, z):
        e = 0.5
        dx = (self.height(x + e, z) - self.height(x - e, z)) / (2 * e)
        dz = (self.height(x, z + e) - self.height(x, z - e)) / (2 * e)
        n = np.array([-dx, np.ones_like(dx), -dz])
        return n / np.linalg.norm(n, axis=0)

    def slope_degrees(self, x, z):
        return np.degrees(np.arccos(np.clip(self.normal(x, z)[1], -1, 1)))

    def distance_to_trail(self, x, z):
        return float(np.sqrt(((self.trail - (x, z)) ** 2).sum(axis=1).min()))


# ---------------------------------------------------------------- images


def write_png(path, pixels, bits):
    """A grayscale PNG of a 2D uint array (8 or 16 bits), first row first:
    no timestamps or other chunks, compressed at a fixed level, so the
    same pixels give the same bytes."""
    rows, cols = pixels.shape
    dtype = ">u2" if bits == 16 else "u1"
    raw = b"".join(b"\0" + pixels[r].astype(dtype).tobytes() for r in range(rows))

    def chunk(kind, data):
        body = kind + data
        return struct.pack(">I", len(data)) + body + struct.pack(">I", zlib.crc32(body) & 0xFFFFFFFF)

    header = struct.pack(">IIBBBBB", cols, rows, bits, 0, 0, 0, 0)
    with open(path, "wb") as out:
        out.write(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header)
                  + chunk(b"IDAT", zlib.compress(raw, 9)) + chunk(b"IEND", b""))


def masks(hill, firs, rocks):
    """The masks that lay the terrain's layers on (0 to 1, a pixel every
    MASK_STEP m, each covering its square): needle litter around the firs
    and in drifts, stony ground on steep slopes and around the boulders,
    and the worn path down the trail's middle, each edge broken up by
    noise."""
    cols, rows = int((X1 - X0) / MASK_STEP), int((Z1 - Z0) / MASK_STEP)
    x0, z0 = X0 + MASK_STEP / 2, Z0 + MASK_STEP / 2
    gx, gz = np.meshgrid(x0 + MASK_STEP * np.arange(cols), z0 + MASK_STEP * np.arange(rows))
    shape = gx.shape

    def noise(wavelength, octave):
        return value_noise(gx, gz, wavelength, octave)

    d_fir, _ = near_points(x0, z0, MASK_STEP, shape, firs.points, 6.0)
    needles = np.maximum(
        1 - smoothstep(0.8, 3.2, d_fir + 0.9 * noise(2.5, 11)),
        smoothstep(0.68, 0.9, noise(28.0, 12) * 0.5 + 0.5 + 0.12 * noise(5.0, 13)),
    )
    slope = hill.slope_degrees(gx, gz)
    d_rock, _ = near_points(x0, z0, MASK_STEP, shape, rocks.points, 4.0)
    rocky = np.maximum(
        smoothstep(18.0, 25.0, slope + 5.0 * noise(4.0, 14) + 3.0 * noise(1.0, 18)),
        0.6 * (1 - smoothstep(0.9, 2.2, d_rock + 0.7 * noise(1.5, 15))),
    )
    fine_trail = resample(catmull_rom(TRAIL), 0.25)
    d_trail, _ = near_points(x0, z0, MASK_STEP, shape, fine_trail, 3.0)
    path = 1 - smoothstep(0.35, 1.05, d_trail + 0.18 * noise(1.2, 16) + 0.15 * noise(6.0, 17))
    out = {}
    for name, m in (("needles", needles), ("rocky", rocky), ("path", path)):
        out[name] = np.round(np.clip(m, 0, 1) * 255).astype(np.uint8)
    return out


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


def kit_meshes(ids):
    """Every mesh node's positions in its kit prefab's space (the node's
    own: `engine import --kit` doesn't apply its placement in the file),
    by node name, from the fetched glTFs."""
    meshes = {}
    for asset in ids:
        path = os.path.join(CACHE, asset, "1k", f"{asset}.gltf")
        if not os.path.exists(path):
            sys.exit(f"error: {path} is missing; run the Poly Haven fetch first")
        g = json.load(open(path))
        buf = open(os.path.join(os.path.dirname(path), g["buffers"][0]["uri"]), "rb").read()
        for node in g["nodes"]:
            if "mesh" not in node:
                continue
            parts = []
            for prim in g["meshes"][node["mesh"]]["primitives"]:
                a = g["accessors"][prim["attributes"]["POSITION"]]
                view = g["bufferViews"][a["bufferView"]]
                offset = view.get("byteOffset", 0) + a.get("byteOffset", 0)
                parts.append(np.frombuffer(buf, np.float32, a["count"] * 3, offset).reshape(-1, 3))
            meshes[node["name"]] = np.concatenate(parts)
    return meshes


def underside(points, cell, reach, depth):
    """A thing's feet for `Grounded` (ADR-0074): the lowest point in each
    `cell` m square of its footprint within `reach` m of its origin, among
    the points within `depth` m of its bottom. That's the underside that
    has to reach the ground: a fir's root plate, a stump's rim, the length
    of a log, a boulder's base."""
    p = points[points[:, 1] < points[:, 1].min() + depth]
    p = p[np.hypot(p[:, 0], p[:, 2]) <= reach]
    keys = np.floor(p[:, [0, 2]] / cell).astype(np.int64)
    lowest = {}
    for key, point in zip(map(tuple, keys), p):
        if key not in lowest or point[1] < lowest[key][1]:
            lowest[key] = point
    feet = [[round(float(v), 3) for v in lowest[k]] for k in sorted(lowest)]
    assert 0 < len(feet) <= 64, len(feet)
    return feet


def ring(radius):
    """Four feet `radius` out from the origin, for a plant's base."""
    return [[radius, 0.0, 0.0], [-radius, 0.0, 0.0], [0.0, 0.0, radius], [0.0, 0.0, -radius]]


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


def engine_import(engine, assets_dir, path, *flags):
    r = subprocess.run(
        [engine, "import", path, *flags, "--assets-dir", assets_dir, "--format", "json"],
        capture_output=True, text=True,
    )
    if r.returncode != 0:
        sys.exit(f"error: importing {path}: {r.stderr.strip()}")
    return json.loads(r.stdout)


def main():
    p = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    p.add_argument("--engine", default="target/release/engine")
    p.add_argument("--assets-dir", default=os.path.join(GAME, "assets"))
    args = p.parse_args()

    hill = Hill()
    write_png(HEIGHTMAP, hill.samples, 16)
    heightmap = engine_import(args.engine, args.assets_dir, HEIGHTMAP, "--heightmap")
    scatter = Scatter(SEED)

    def off_trail(gap):
        return lambda x, z: hill.distance_to_trail(x, z) > gap

    def slope(x, z):
        return float(hill.slope_degrees(x, z))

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

    # The ground's height along the trail, its tread's centre.
    ground = hill.height(hill.trail[:, 0], hill.trail[:, 1])

    # The terrain's masks, then its layers' textures and masks as hashes.
    os.makedirs(OUT_DIR, exist_ok=True)
    mask_hashes = {}
    for name, pixels in masks(hill, firs, rocks).items():
        path = os.path.join(OUT_DIR, f"{name}.png")
        write_png(path, pixels, 8)
        mask_hashes[name] = engine_import(args.engine, args.assets_dir, path)["texture_hash"]
    layers = []
    for texture_set, tile, mask, height_blend, tint in LAYERS:
        folder = os.path.join(CACHE, texture_set, "1k")
        maps = {
            key: engine_import(args.engine, args.assets_dir,
                               os.path.join(folder, f"{texture_set}_{suffix}_1k.jpg"))["texture_hash"]
            for key, suffix in (("texture", "Diffuse"), ("normal_texture", "nor_gl"), ("arm_texture", "arm"))
        }
        layer = dict(maps, tile=tile)
        if tint:
            layer.update(color=tint)
        if mask:
            layer.update(mask=mask_hashes[mask], height_blend=height_blend)
        layers.append((texture_set, layer))

    L = [
        "# GENERATED by games/trail/assets-src/hillside.py from the constants at",
        "# its top; don't edit this file. Re-run it after changing them.",
        "#",
        "# The hillside as prefabs, each placed once by scenes/trail.toml: the",
        "# terrain (assets-src/hillside-height.png and the masks in",
        "# assets-src/.cache/hillside/), the walls around the walkable area,",
        "# and the woodland. Everything here is in world coordinates (each",
        "# instance's Transform is the origin). The woodland is placed at a",
        "# height of 0 and Grounded: the engine settles each thing on the",
        "# terrain when the scene loads (ADR-0074).",
        "#",
        f"# Trail: {len(hill.trail)} m from ({f(hill.trail[0][0], 1)}, {f(ground[0], 2)}, {f(hill.trail[0][1], 1)})"
        f" to ({f(hill.trail[-1][0], 1)}, {f(ground[-1], 2)}, {f(hill.trail[-1][1], 1)}),"
        f" climbing {f(ground[-1] - ground[0], 1)} m.",
        f"# Ground: {COLUMNS} x {ROWS} samples, {f(STEP, 2)} m apart, from {f(hill.lo, 1)} to {f(hill.hi, 1)} m.",
        f"# Woodland: {len(firs.points)} firs, {len(saplings.points)} saplings, {len(ferns)} ferns,"
        f" {len(rocks.points)} rocks, {len(logs.points)} fallen trunks, {len(stumps.points)} stumps.",
        "",
        'prefab_files = ["kit/firs.toml", "kit/saplings.toml", "kit/ferns.toml", "kit/rocks_01.toml",',
        '                "kit/rocks_02.toml", "kit/deadwood.toml", "kit/stump.toml"]',
        "",
        "# The terrain (ADR-0070): the heightmap drawn and collided with, painted",
        "# with the forest floor, then needle litter, stony ground and the worn",
        "# path laid over it by their masks.",
        "[prefab.terrain.components.Terrain]",
        f'heightmap = "{heightmap["heightmap_hash"]}"',
        f"size = {vec((X1 - X0, Z1 - Z0), 1)}",
        f"height_range = {vec((hill.lo, hill.hi), 1)}",
        f"macro_variation = {f(MACRO_VARIATION, 2)}",
        "layers = [",
    ]
    for texture_set, layer in layers:
        L.append(f"  # {texture_set}")
        L.append(f"  {toml_value(layer)},")
    L += [
        "]",
        "[prefab.terrain.components.RigidBody]",
        'body_type = "fixed"',
        "[prefab.terrain.components.Collider]",
        'shape = { kind = "terrain" }',
    ]

    fixed = "components.RigidBody = { body_type = \"fixed\" }"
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

    # Each thing is Grounded (ADR-0074): written at a height of 0, and
    # settled on the terrain when the scene loads, so that the underside
    # of its mesh (its feet, read from the glTF) reaches the ground on its
    # downhill side and sinks a little.
    kit = kit_meshes(FEET_FROM)
    downhill_tilt = 6.0

    def fall_line_yaw(x, z):
        """The yaw that turns a model's +Z down the slope."""
        n = hill.normal(x, z)
        return math.atan2(float(n[0]), float(n[2]))

    L += [
        "",
        "# Firs: the three variants, each with a trunk collider (a cylinder 3 m",
        "# tall, the crowns out of reach) and Grounded by the underside of its",
        "# scanned root plate, which rises ~15 degrees toward the model's -Z.",
    ]
    fir_prefab = {}
    for name in FIRS:
        short = "fir_" + name.split("_")[3]
        fir_prefab[name] = short
        feet = underside(kit[name], cell=0.25, reach=0.75, depth=0.4)
        L += [
            f"[prefab.{short}]",
            f"components.Grounded = {{ feet = {toml_value(feet)}, sink = 0.03 }}",
            f"[[prefab.{short}.part]]",
            'name = "tree"',
            f'prefab = "{name}"',
            f"[[prefab.{short}.part]]",
            'name = "trunk"',
            "components.Transform = { position = [0.0, 1.5, 0.0] }",
            fixed,
            f'components.Collider = {{ shape = {{ kind = "cylinder", half_height = 1.5, radius = {f(TRUNK_RADIUS)} }} }}',
        ]
    L += [
        "",
        "# The wood: firs turned and scaled 0.85-1.15. On a slope a fir's root",
        "# plate faces downhill, give or take 40 degrees, so it fits the ground;",
        "# on the level, any way. Colliders don't scale (campsite P20), so each",
        "# trunk's radius is set per fir.",
        "[prefab.firs]",
        "part = [",
    ]
    for i, (x, z) in enumerate(firs.points):
        variant = scatter.pick(FIRS)
        scale = scatter.uniform(0.85, 1.15)
        yaw = scatter.uniform(0, 2 * math.pi)
        if slope(x, z) >= downhill_tilt:
            yaw = fall_line_yaw(x, z) + (yaw / math.pi - 1.0) * 0.7
        L.append(
            f'  {{ name = "fir{i:04d}", prefab = "{fir_prefab[variant]}", components.Transform = {{ position = {vec((x, 0.0, z))}, '
            f"rotation = {vec(yaw_quat(yaw), 5)}, scale = {vec((scale, scale, scale))} }}, "
            f"parts.trunk.components.Collider = {{ shape = {{ kind = \"cylinder\", half_height = 1.5, radius = {f(TRUNK_RADIUS * scale)} }} }} }},"
        )
    L.append("]")

    L += [
        "",
        "# The understorey: fir saplings (0.7-2.5 m), no colliders,",
        "# Grounded on a ring of feet a little way out from the stem.",
        "[prefab.understorey]",
        "part = [",
    ]
    for i, (x, z) in enumerate(saplings.points):
        variant = scatter.pick(SAPLINGS)
        scale = scatter.uniform(1.0, 2.0)
        yaw = scatter.uniform(0, 2 * math.pi)
        L.append(
            f'  {{ name = "sapling{i:04d}", prefab = "{variant}", components.Transform = {{ position = {vec((x, 0.0, z))}, '
            f"rotation = {vec(yaw_quat(yaw), 5)}, scale = {vec((scale, scale, scale))} }}, "
            f"components.Grounded = {{ feet = {toml_value(ring(SAPLING_FOOT))}, sink = 0.02 }} }},"
        )
    L.append("]")
    # The ferns, one instanced scatter per variant (ADR-0078): thousands
    # of placements cost the renderer per cell, not per fern.
    fern_rows = {variant: [] for variant in FERNS}
    for (x, z) in ferns:
        variant = scatter.pick(FERNS)
        scale = scatter.uniform(1.6, 2.6)
        yaw = scatter.uniform(0, 2 * math.pi)
        fern_rows[variant].append(f"  [{f(x)}, 0.0, {f(z)}, {f(yaw, 5)}, {f(scale)}],")
    L += [
        "",
        "# The ferns, an instanced scatter per variant (ADR-0078), each",
        "# placement [x, y, z, yaw, scale] Grounded on the same ring of feet.",
        "[prefab.ferns]",
        f"components.Grounded = {{ feet = {toml_value(ring(FERN_FOOT))}, sink = 0.02 }}",
    ]
    for variant in FERNS:
        L += [
            "[[prefab.ferns.part]]",
            f'name = "{variant}"',
            f'prefab = "{variant}"',
            "components.Scatter = { placements = [",
            *fern_rows[variant],
            "] }",
        ]

    L += [
        "",
        "# Mossy rocks, each with a box collider (its scaled bounds, trimmed 15%",
        "# across for the rounded sides; set per rock, since colliders don't",
        "# scale), Grounded by its base, tilted halfway to the slope and sunk",
        "# a fifth of its height.",
    ]
    rock_prefab = {}
    for name, lo, hi in ROCKS:
        short = "rock" + name.split("_rock")[1]
        rock_prefab[name] = short
        half = min(hi[0] - lo[0], hi[2] - lo[2]) / 2
        feet = underside(kit[name], cell=half * 0.45, reach=half * 0.7, depth=0.3 * (hi[1] - lo[1]))
        L += [
            f"[prefab.{short}]",
            f"components.Grounded = {{ feet = {toml_value(feet)}, align = 0.5 }}",
            f"[[prefab.{short}.part]]",
            'name = "rock"',
            f'prefab = "{name}"',
            f"[[prefab.{short}.part]]",
            'name = "solid"',
            "components.Transform = {}",
            fixed,
            'components.Collider = { shape = { kind = "box", half_extents = [0.5, 0.5, 0.5] } }',
        ]
    L += [
        "",
        "# Placed scaled 0.5-1.1.",
        "[prefab.rocks]",
        "part = [",
    ]
    for i, (x, z) in enumerate(rocks.points):
        name, lo, hi = scatter.pick(ROCKS)
        scale = scatter.uniform(0.5, 1.1)
        yaw = scatter.uniform(0, 2 * math.pi)
        height = (hi[1] - lo[1]) * scale
        half = ((hi[0] - lo[0]) / 2 * scale * 0.85, height / 2, (hi[2] - lo[2]) / 2 * scale * 0.85)
        offset = ((hi[0] + lo[0]) / 2 * scale, (hi[1] + lo[1]) / 2 * scale, (hi[2] + lo[2]) / 2 * scale)
        L.append(
            f'  {{ name = "rock{i:03d}", prefab = "{rock_prefab[name]}", components.Transform = {{ position = {vec((x, 0.0, z))}, '
            f"rotation = {vec(yaw_quat(yaw), 5)}, scale = {vec((scale, scale, scale))} }}, components.Grounded = {{ sink = {f(0.2 * height)} }}, "
            f"parts.solid.components.Collider = {{ shape = {{ kind = \"box\", half_extents = {vec(half)} }}, offset = {vec(offset)} }} }},"
        )
    L.append("]")

    name, lo, hi = LOG
    log_feet = underside(kit[name], cell=0.5, reach=1.6, depth=0.1)
    stump_name, radius, height = STUMP
    stump_feet = underside(kit[stump_name], cell=0.3, reach=0.9, depth=0.25)
    L += [
        "",
        "# Deadwood: fallen trunks lying across the slope and stumps, each with",
        "# a collider (set per placement, colliders don't scale), Grounded:",
        "# a trunk along its length and laid on the slope, a stump by its rim",
        "# and tilted halfway to the slope.",
        "[prefab.log]",
        f"components.Grounded = {{ feet = {toml_value(log_feet)}, sink = 0.05, align = 1.0 }}",
        "[[prefab.log.part]]",
        'name = "trunk"',
        f'prefab = "{name}"',
        "[[prefab.log.part]]",
        'name = "solid"',
        "components.Transform = {}",
        fixed,
        'components.Collider = { shape = { kind = "box", half_extents = [0.5, 0.5, 0.5] } }',
        "[prefab.stump]",
        f"components.Grounded = {{ feet = {toml_value(stump_feet)}, sink = 0.03, align = 0.5 }}",
        "[[prefab.stump.part]]",
        'name = "stump"',
        f'prefab = "{stump_name}"',
        "[[prefab.stump.part]]",
        'name = "solid"',
        f"components.Transform = {{ position = [0.0, {f(height / 2)}, 0.0] }}",
        fixed,
        'components.Collider = { shape = { kind = "cylinder", half_height = 0.5, radius = 0.5 } }',
        "",
        "# Trunks scaled 1-1.6 (3-5 m long) along the contour, give or take 30",
        "# degrees; stumps scaled 0.8-1.3.",
        "[prefab.deadwood]",
        "part = [",
    ]
    for i, (x, z) in enumerate(logs.points):
        scale = scatter.uniform(1.0, 1.6)
        # Along the contour: perpendicular to the slope's fall line, give
        # or take 30 degrees.
        n = hill.normal(x, z)
        yaw = math.atan2(n[0], n[2]) + math.pi / 2 + scatter.uniform(-0.5, 0.5)
        half = ((hi[0] - lo[0]) / 2 * scale * 0.95, (hi[1] - lo[1]) / 2 * scale, (hi[2] - lo[2]) / 2 * scale)
        offset = ((hi[0] + lo[0]) / 2 * scale, (hi[1] + lo[1]) / 2 * scale, (hi[2] + lo[2]) / 2 * scale)
        L.append(
            f'  {{ name = "log{i:02d}", prefab = "log", components.Transform = {{ position = {vec((x, 0.0, z))}, '
            f"rotation = {vec(yaw_quat(yaw), 5)}, scale = {vec((scale, scale, scale))} }}, "
            f"parts.solid.components.Collider = {{ shape = {{ kind = \"box\", half_extents = {vec(half)} }}, offset = {vec(offset)} }} }},"
        )
    for i, (x, z) in enumerate(stumps.points):
        scale = scatter.uniform(0.8, 1.3)
        yaw = scatter.uniform(0, 2 * math.pi)
        L.append(
            f'  {{ name = "stump{i:02d}", prefab = "stump", components.Transform = {{ position = {vec((x, 0.0, z))}, '
            f"rotation = {vec(yaw_quat(yaw), 5)}, scale = {vec((scale, scale, scale))} }}, "
            f"parts.solid.components.Collider = {{ shape = {{ kind = \"cylinder\", half_height = {f(height * scale / 2)}, radius = {f(radius * scale * 0.8)} }} }} }},"
        )
    L.append("]")

    with open(LIBRARY, "w") as out:
        out.write("\n".join(L) + "\n")

    path = [
        [round(float(x), 2), round(float(hill.height(x, z)), 2), round(float(z), 2)]
        for (x, z) in hill.trail[::5]
    ]
    with open(PATH_JSON, "w") as out:
        json.dump({"spacing": 5.0, "length": len(hill.trail) - 1, "points": path}, out, indent=0)
        out.write("\n")

    grades = np.abs(np.diff(ground)) * 100
    print(json.dumps({
        "trail_m": len(hill.trail) - 1,
        "climb_m": round(float(ground[-1] - ground[0]), 2),
        "max_grade_pct": round(float(grades.max()), 1),
        "heightmap": heightmap["heightmap_hash"],
        "height_range": [hill.lo, hill.hi],
        "firs": len(firs.points), "saplings": len(saplings.points), "ferns": len(ferns),
        "rocks": len(rocks.points), "logs": len(logs.points), "stumps": len(stumps.points),
        "start": [round(float(v), 3) for v in (hill.trail[2][0], hill.height(*hill.trail[2]), hill.trail[2][1])],
        "start_toward": [round(float(v), 3) for v in hill.trail[8]],
    }))


if __name__ == "__main__":
    main()
