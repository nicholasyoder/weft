"""Makes everything the lake is built from: its ground, textures, trees,
rocks, crates, pier and sky, all from noise and arithmetic with a fixed
seed. No downloads, no Blender; numpy and Pillow only.

    cargo build --release -p engine-cli --bin engine
    python3 games/lake/assets-src/lake.py

It imports what it makes into `assets/`, which is committed (the lake plays
from a fresh clone), and writes `scenes/kit.toml`: a prefab for each thing,
with its hashes, and the scattered trees, grass and reeds. The scene that
places them, `scenes/lake.toml`, is written by hand.
"""

import io
import json
import math
import shutil
import struct
import subprocess
import tempfile
import wave
from pathlib import Path

import numpy as np
from PIL import Image, ImageDraw, ImageFilter

GAME = Path(__file__).resolve().parent.parent
ENGINE = GAME.parent.parent / "target/release/engine"

# ---------------------------------------------------------------- noise


def rng(seed):
    return np.random.Generator(np.random.PCG64(seed))


def tile_noise(n, seed, slope, low=1.0, high=None, squash=(1.0, 1.0)):
    """Noise that repeats every `n` texels, its power falling as frequency
    to the `slope`, between `low` and `high` cycles a tile; mean 0, standard
    deviation 1."""
    spectrum = np.fft.fft2(rng(seed).standard_normal((n, n)))
    fy = np.fft.fftfreq(n)[:, None] * n * squash[0]
    fx = np.fft.fftfreq(n)[None, :] * n * squash[1]
    f = np.sqrt(fx * fx + fy * fy)
    gain = np.where(f >= low, np.maximum(f, 1e-6) ** -slope, 0.0)
    if high:
        gain *= np.exp(-((f / high) ** 2))
    out = np.real(np.fft.ifft2(spectrum * gain))
    return (out - out.mean()) / out.std()


def smoothstep(a, b, x):
    t = np.clip((x - a) / (b - a), 0.0, 1.0)
    return t * t * (3 - 2 * t)


def sample(noise, x, y, size):
    """`noise`, one tile `size` metres across, at world points."""
    n = noise.shape[0]
    u, v = (x / size * n) % n, (y / size * n) % n
    i, j = np.floor(u).astype(int), np.floor(v).astype(int)
    fu, fv = u - i, v - j
    at = lambda a, b: noise[(j + b) % n, (i + a) % n]  # noqa: E731
    top = at(0, 0) * (1 - fu) + at(1, 0) * fu
    bottom = at(0, 1) * (1 - fu) + at(1, 1) * fu
    return top * (1 - fv) + bottom * fv


# ---------------------------------------------------------------- ground

SIZE = 190.0
SAMPLES = 609
LOW, HIGH = -8.0, 40.0
DEEPEST = 5.5
# Where the stream comes down the hill, and the ledge it falls over into the
# lake.
SPRING_Z, LEDGE_Z = -76.0, -34.0
# The height of its water at places along it, from the spring to the ledge:
# pools, and rapids between them.
REACHES = np.array([
    (-76.0, 14.6), (-66.0, 14.2), (-63.8, 12.8), (-55.5, 12.4), (-53.0, 10.7),
    (-45.0, 10.3), (-43.0, 9.1), (-36.0, 8.75), (-34.0, 8.55),
])

BROAD = tile_noise(256, 1, 1.9, high=20)
FINE = tile_noise(256, 2, 1.3, low=4, high=60)


def stream_x(z):
    return 9.0 + 6.0 * np.sin(z * 0.075) + 2.0 * np.sin(z * 0.19 + 1.0)


def clear_banks(mask):
    """A rock mask (an image of the whole ground) without the specks along the
    stream, under a metre across: beside white water they look like foam."""
    opened = mask.filter(ImageFilter.MinFilter(3)).filter(ImageFilter.MaxFilter(3))
    axis = ((np.arange(mask.width) + 0.5) / mask.width - 0.5) * SIZE
    x, z = np.meshgrid(axis, axis)
    bank = (np.abs(x - stream_x(z)) < 7.0) & (z < -26.0) & (z > -80.0)
    return Image.composite(opened, mask, Image.fromarray((bank * 255).astype(np.uint8)))


def shore_distance(x, z):
    """Metres to the water's edge, more or less; negative in the lake."""
    angle = np.arctan2(z, x)
    radius = 1.0 / np.sqrt((np.cos(angle) / 38.0) ** 2 + (np.sin(angle) / 29.0) ** 2)
    radius = radius * (
        1 + 0.10 * np.cos(3 * angle + 0.6) + 0.06 * np.cos(5 * angle + 2.0)
        + 0.03 * np.cos(9 * angle)
    )
    return np.hypot(x, z) - radius


def stream_y(z):
    """The height of the stream's water."""
    return np.interp(z, REACHES[:, 0], REACHES[:, 1])


def stream_width(z):
    """Metres across it: narrower down its rapids."""
    fall = np.abs(stream_y(z + 0.6) - stream_y(z - 0.6)) / 1.2
    return 4.0 - 1.1 * smoothstep(0.1, 0.5, fall) + 0.5 * np.sin(z * 0.4)


def cliff_z(x, z):
    """The line of the cliff the stream falls off: a horseshoe."""
    off = np.minimum(np.abs(x - stream_x(LEDGE_Z)), 13.0)
    return LEDGE_Z + 0.022 * off**2 + 0.5 * sample(FINE, x + 9, x * 0 + 3.0, 40.0) * smoothstep(1.0, 4.0, off)


def height(x, z):
    d = shore_distance(x, z) + 0.9 * sample(BROAD, x, z, 60.0)
    south = smoothstep(0.1, 0.9, z / np.maximum(np.hypot(x, z), 1e-3))
    slope = 0.26 - 0.13 * south
    # Gentle to wade into, and steeper from where it's waist deep.
    out = np.maximum(-d, 0) * slope + 0.3 * np.maximum(-d - 5.5, 0) * south
    under = -DEEPEST * (1 - np.exp(-out / DEEPEST))
    bank = 1.5 * (1 - np.exp(-np.maximum(d, 0) * slope / 1.5))
    far = np.maximum(d - 3.0, 0.0)
    # The hill over the north shore, lower ones round the rest.
    north = smoothstep(0.1, 0.75, -z / np.maximum(np.hypot(x, z), 1e-3))
    rise = 30.0 * smoothstep(0, 75, far) * north + (1 - north) * 11.0 * smoothstep(4, 70, far)
    rough = sample(BROAD, x + 31, z + 7, 110.0) * 2.2 * smoothstep(3, 40, far)
    rough = rough + sample(FINE, x, z, 40.0) * (0.05 + 0.3 * smoothstep(4, 40, far))
    h = np.where(d < 0, under + 0.05 * sample(FINE, x, z, 40.0), bank + rise + rough)

    # The stream's bed and its banks, cut into the hill where that's higher
    # and built up over the lake where it isn't, out to the cliff.
    off = np.abs(x - stream_x(z))
    half = stream_width(z) * 0.5
    past = np.maximum(off - half, 0.0)
    banks = np.where(
        off < half, -0.62 * (1 - np.minimum(off / half, 1.0) ** 2) ** 0.7,
        0.5 * smoothstep(0, 1.3, past) + 0.30 * np.maximum(past - 1.3, 0.0),
    )
    stones = 0.10 * sample(FINE, x * 3, z * 3, 40.0)
    valley = stream_y(z) + banks + stones
    built = np.exp(-((np.maximum(off - 8.0, 0.0) / 6.0) ** 2))
    hill = np.where(h > valley, valley + np.maximum(h - valley, 0) * smoothstep(half + 1.0, half + 14.0, off),
                    h + (valley - h) * built)
    line = cliff_z(x, z)
    on_hill = smoothstep(line + 0.45, line - 0.35, z) * smoothstep(SPRING_Z - 5.0, SPRING_Z + 1.0, z)
    # The pool under the fall, and the way out of it to the lake.
    px = stream_x(LEDGE_Z)
    reach = np.hypot((x - px) / 1.3, z + 30.5)
    bowl = -2.5 + 0.11 * reach**2
    out_of_it = -1.5 + 0.05 * (x - px) ** 2 + 4.0 * smoothstep(-16.0, -12.0, z)
    near = smoothstep(-44.0, -36.0, z) * smoothstep(-10.0, -14.0, z)
    shore = np.where(near > 0, np.minimum(h, np.minimum(bowl, out_of_it) + 9.0 * (1 - near)), h)
    h = shore + (hill - shore) * on_hill
    off, along = path_at(x, z)
    return h + (along - h) * smoothstep(5.5, 1.0, off)


# The footpath from the east shore up to the stream: (x, z, height).
PATH = np.array([
    (35.0, -20.0, 1.3), (33.5, -27.0, 2.1), (30.0, -35.0, 4.3), (25.5, -42.0, 6.9),
    (19.5, -46.5, 9.4), (13.0, -46.0, 10.7),
])


def path_at(x, z):
    """How far the path is, and how high it is there."""
    near, high = np.full(np.shape(x), 1e3), np.zeros(np.shape(x))
    for (x0, z0, y0), (x1, z1, y1) in zip(PATH, PATH[1:]):
        dx, dz = x1 - x0, z1 - z0
        t = np.clip(((x - x0) * dx + (z - z0) * dz) / (dx * dx + dz * dz), 0, 1)
        d = np.hypot(x - x0 - t * dx, z - z0 - t * dz)
        high = np.where(d < near, y0 + t * (y1 - y0), high)
        near = np.minimum(near, d)
    return near, high


def stream_path():
    """`[x, y, z, width]` down the stream and off the ledge."""
    z = np.concatenate([np.arange(SPRING_Z + 0.6, LEDGE_Z - 0.4, 1.1), [LEDGE_Z - 0.25]])
    points = [(float(stream_x(a)), float(stream_y(a)), float(a), float(stream_width(a)) + 0.5) for a in z]
    (x0, y0, z0, w0), (x1, y1, z1, _) = points[-1], points[-2]
    way = np.array([x0 - x1, z0 - z1])
    way /= np.hypot(*way)
    # As anything thrown off it at two metres a second falls.
    t = 0.14
    while (y := y0 - 0.25 * t - 4.905 * t * t) > -0.5:
        points.append((x0 + way[0] * 2.1 * t, y, z0 + way[1] * 2.1 * t, w0 - 0.2 * min(t, 0.5)))
        t += 0.14
    x, _, z, w = points[-1]
    points.append((x + way[0] * 0.25, -0.6, z + way[1] * 0.25, w))
    return points


def slope_at(x, z, e=0.5):
    dx = (height(x + e, z) - height(x - e, z)) / (2 * e)
    dz = (height(x, z + e) - height(x, z - e)) / (2 * e)
    return np.hypot(dx, dz)


def save_png16(path, values):
    Image.fromarray(values.astype(np.uint16)).save(path)


# ---------------------------------------------------------------- textures

T = 512


def normal_map(h, strength):
    dx = (np.roll(h, -1, 1) - np.roll(h, 1, 1)) * strength
    dy = (np.roll(h, -1, 0) - np.roll(h, 1, 0)) * strength
    n = np.stack([-dx, dy, np.ones_like(h)], -1)
    n /= np.linalg.norm(n, axis=-1, keepdims=True)
    return n * 0.5 + 0.5


def mix(a, b, t):
    return np.asarray(a) * (1 - t[..., None]) + np.asarray(b) * t[..., None]


def image(a):
    return Image.fromarray((np.clip(a, 0, 1) * 255 + 0.5).astype(np.uint8))


def arm(h, rough, depth=0.5):
    """Occlusion from the height, a roughness, no metal."""
    wide = h - np.real(np.fft.ifft2(np.fft.fft2(h) * gauss(h.shape[0], 10)))
    ao = np.clip(1.0 + depth * np.minimum(wide, 0.0), 0.25, 1)
    return np.stack([ao, np.broadcast_to(rough, h.shape), np.zeros_like(h)], -1)


def gauss(n, cycles):
    f = np.fft.fftfreq(n) * n
    return np.exp(-(f[:, None] ** 2 + f[None, :] ** 2) / (2 * cycles**2))


def pebbles(n, seed, count, small, large):
    """Round stones over each other on a tile: height, and each one's own
    number."""
    r = rng(seed)
    h = np.zeros((n, n))
    tint = np.zeros((n, n))
    sizes = np.sort(small + (large - small) * r.random(count) ** 3)[::-1]
    for s in sizes:
        cx, cy, a = r.random() * n, r.random() * n, r.random() * math.pi
        flat, own = 0.6 + 0.4 * r.random(), r.random()
        reach = int(s) + 2
        xs, ys = np.arange(-reach, reach + 1), np.arange(-reach, reach + 1)
        gx, gy = np.meshgrid(xs, ys)
        u = (gx * math.cos(a) + gy * math.sin(a)) / s
        v = (gy * math.cos(a) - gx * math.sin(a)) / (s * flat)
        d = 1 - (np.abs(u) ** 2.4 + np.abs(v) ** 2.4)
        top = np.sqrt(np.maximum(d, 0)) * s * 0.5
        iy, ix = (int(cy) + gy) % n, (int(cx) + gx) % n
        over = (d > 0) & (top > h[iy, ix] * 0.55)
        h[iy[over], ix[over]] = top[over]
        tint[iy[over], ix[over]] = own
    return h, tint


def texture_shore():
    """Sand with pebbles in it."""
    grain = tile_noise(T, 10, 0.3, low=20)
    lumps = tile_noise(T, 11, 1.4, low=2, high=40)
    stones, tint = pebbles(T, 12, 900, 2.0, 13.0)
    is_stone = smoothstep(0.1, 0.8, stones)
    sand = mix([0.50, 0.42, 0.31], [0.38, 0.31, 0.23], np.clip(0.5 + 0.25 * lumps, 0, 1))
    sand = sand * (1 + 0.07 * grain)[..., None]
    stone = mix([0.30, 0.29, 0.28], [0.56, 0.52, 0.47], tint) * (1 + 0.06 * grain)[..., None]
    h = lumps * 0.8 + grain * 0.35 + stones
    return mix(sand, stone, is_stone), normal_map(h, 0.45), arm(h * 0.4, 0.92 - 0.25 * is_stone)


def texture_turf():
    """Short grass and moss with litter in it."""
    lumps = tile_noise(T, 20, 1.3, low=2, high=60)
    blades = tile_noise(T, 21, 0.35, low=30, squash=(0.35, 1.0))
    cross = tile_noise(T, 22, 0.35, low=30, squash=(1.0, 0.35))
    h = np.maximum(blades, cross)
    color = mix([0.10, 0.125, 0.045], [0.23, 0.25, 0.09], np.clip(0.3 + 0.25 * h, 0, 1))
    dry = smoothstep(0.5, 1.6, lumps + 0.3 * cross)
    color = mix(color, np.broadcast_to([0.27, 0.21, 0.12], color.shape), dry * 0.65)
    h = h * 0.9 + lumps * 1.2
    return color, normal_map(h, 0.4), arm(h * 0.5, 0.95)


def texture_rock(seed=30):
    """Weathered stone: cracks and grain."""
    big = tile_noise(T, seed, 1.7, low=1, high=50)
    crack = 1 - np.abs(tile_noise(T, seed + 1, 1.5, low=2, high=40, squash=(1.6, 1.0)))
    grain = tile_noise(T, seed + 2, 0.5, low=16)
    h = big * 2.2 + np.minimum(crack, 0.85) * -2.0 + grain * 0.35
    color = mix([0.24, 0.235, 0.225], [0.44, 0.42, 0.385], np.clip(0.5 + 0.25 * big + 0.1 * grain, 0, 1))
    lichen = smoothstep(0.9, 1.7, tile_noise(T, seed + 3, 1.1, low=3, high=70))
    color = mix(color, np.broadcast_to([0.36, 0.37, 0.24], color.shape), lichen * 0.5)
    color = color * (1 - 0.45 * smoothstep(0.8, 1.0, crack))[..., None]
    return color, normal_map(h, 0.5), arm(h * 0.35, 0.86)


def texture_bark():
    ridges = tile_noise(T, 40, 1.0, low=5, high=90, squash=(0.22, 1.0))
    grain = tile_noise(T, 41, 0.5, low=20)
    h = -np.abs(ridges) * 2.2 + grain * 0.3
    color = mix([0.10, 0.07, 0.05], [0.33, 0.25, 0.18], np.clip(1.0 + 0.4 * h, 0, 1))
    return color, normal_map(h, 0.9), arm(h * 0.5, 0.95)


def texture_planks(boards=4, seed=50, pale=(0.46, 0.34, 0.22)):
    """Boards across v, their grain along u."""
    r = rng(seed)
    grain = tile_noise(T, seed, 0.9, low=6, squash=(1.0, 0.06))
    fine = tile_noise(T, seed + 1, 0.3, low=40, squash=(1.0, 0.1))
    v = np.arange(T) / T * boards
    gap = np.minimum(v % 1, 1 - v % 1)[:, None]
    tone = (0.8 + 0.35 * r.random(boards))[np.floor(v).astype(int)][:, None]
    color = np.asarray(pale) * (tone * (1 + 0.16 * grain + 0.07 * fine))[..., None]
    edge = smoothstep(0.0, 0.03, gap) * np.ones((1, T))
    color = color * (0.25 + 0.75 * edge)[..., None]
    h = edge * 5.0 + grain * 0.5 + fine * 0.25
    return color, normal_map(h, 0.35), arm(h * 0.3, 0.8)


def texture_branch():
    """A spruce branch seen from over it, on nothing: color and alpha. Its
    stem runs along u from the trunk."""
    s = 3
    w, h = 512 * s, 256 * s
    im = Image.new("RGBA", (w, h), (38, 52, 24, 0))
    d = ImageDraw.Draw(im)
    r = rng(60)

    def twig(x, y, angle, length, needles, size):
        n = int(length / (2.2 * s))
        for i in range(n):
            t = i / n
            px, py = x + math.cos(angle) * length * t, y + math.sin(angle) * length * t
            for side in (-1, 1):
                a = angle + side * (0.75 + 0.35 * r.random())
                long = needles * (1 - 0.45 * t) * (0.7 + 0.5 * r.random())
                g = 0.7 + 0.6 * r.random()
                fill = (int(40 * g), int(62 * g + 10 * t), int(26 * g), 255)
                d.line([(px, py), (px + math.cos(a) * long, py + math.sin(a) * long)], fill=fill, width=size)
        d.line(
            [(x, y), (x + math.cos(angle) * length * 0.95, y + math.sin(angle) * length * 0.95)],
            fill=(66, 48, 30, 255), width=size + s,
        )

    mid = h / 2
    for i in range(15):
        t = (i + 0.5) / 15
        for side in (-1, 1):
            long = (h * 0.50) * (1 - t) ** 0.75 * (0.8 + 0.3 * r.random()) + 8 * s
            twig(w * (0.03 + 0.86 * t), mid, side * (0.95 - 0.25 * t), long, 17 * s, 2 * s - 2)
    twig(4, mid, 0.0, w * 0.97, 19 * s, 2 * s)
    im = im.resize((512, 256), Image.LANCZOS)
    a = np.asarray(im).astype(float) / 255
    # The same green under what's cut away, so its edges don't go dark.
    a[..., :3] = np.where(a[..., 3:] > 0.05, a[..., :3], np.array([0.15, 0.21, 0.095]))
    return a


# ---------------------------------------------------------------- meshes


class Mesh:
    """Triangles with normals and UVs, by material."""

    def __init__(self):
        self.parts = {}

    def add(self, material, positions, normals, uvs, indices):
        p = self.parts.setdefault(material, [[], [], [], [], 0])
        positions = np.asarray(positions, float).reshape(-1, 3)
        p[0].append(positions)
        p[1].append(np.asarray(normals, float).reshape(-1, 3))
        p[2].append(np.asarray(uvs, float).reshape(-1, 2))
        p[3].append(np.asarray(indices, int).reshape(-1) + p[4])
        p[4] += len(positions)

    def grid(self, material, points, uvs, normals=None, closed=False):
        """A sheet of rows of points, `closed` round each row."""
        rows, cols = points.shape[:2]
        if normals is None:
            du = np.gradient(points, axis=1)
            dv = np.gradient(points, axis=0)
            if closed:
                wrap = points[:, 1] - points[:, -2]
                du[:, 0] = du[:, -1] = wrap
            normals = np.cross(dv, du)
            normals /= np.maximum(np.linalg.norm(normals, axis=-1, keepdims=True), 1e-9)
        i = np.arange(rows - 1)[:, None] * cols + np.arange(cols - 1)[None, :]
        quads = np.stack([i, i + cols, i + 1, i + 1, i + cols, i + cols + 1], -1)
        self.add(material, points, normals, uvs, quads)

    def box(self, material, center, half, turn=np.eye(3), tile=1.0, along=0):
        """A box, its texture `tile` metres across and its grain along axis
        `along`."""
        center, half = np.asarray(center, float), np.asarray(half, float)
        for axis in range(3):
            for side in (-1, 1):
                a, b = [k for k in range(3) if k != axis]
                if b == along:
                    a, b = b, a
                u, v = np.eye(3)[a], np.eye(3)[b]
                n = np.eye(3)[axis] * side
                if np.dot(np.cross(u, v), n) < 0:
                    order = [0, 2, 1, 1, 2, 3]
                else:
                    order = [0, 1, 2, 2, 1, 3]
                corners, uvs = [], []
                for sv in (-1, 1):
                    for su in (-1, 1):
                        p = n * half + u * su * half + v * sv * half
                        corners.append(turn @ p + center)
                        uvs.append((su * half[a] / tile + center[a] * 0.37, sv * half[b] / tile + center.sum() * 0.61))
                self.add(material, corners, [turn @ n] * 4, uvs, order)


def turned(axis, angle):
    c, s = math.cos(angle), math.sin(angle)
    return {
        "x": np.array([[1, 0, 0], [0, c, -s], [0, s, c]]),
        "y": np.array([[c, 0, s], [0, 1, 0], [-s, 0, c]]),
        "z": np.array([[c, -s, 0], [s, c, 0], [0, 0, 1]]),
    }[axis]


def rock_mesh(seed, squash):
    """A boulder about a metre across: a sphere pushed in and out, and its
    texture laid on from whichever side it faces."""
    n = 17
    r = rng(seed)
    dirs = r.standard_normal((9, 3))
    dirs /= np.linalg.norm(dirs, axis=1, keepdims=True)
    cut = 0.72 + 0.2 * r.random(9)
    waves = r.standard_normal((24, 3)) * np.linspace(1.5, 7, 24)[:, None]
    phase = r.random(24) * 6.28

    def surface(p):
        p = p / np.linalg.norm(p, axis=-1, keepdims=True)
        out = np.ones(p.shape[:-1])
        # Broken faces, and the weather's roundings between.
        for d, c in zip(dirs, cut):
            along = p @ d
            out = np.minimum(out, np.where(along > 0.05, c / np.maximum(along, 0.05), 9))
        bumps = sum(np.sin(p @ w + f) / (1 + np.linalg.norm(w)) for w, f in zip(waves, phase))
        return p * (out + 0.05 * bumps)[..., None] * 0.5 * np.asarray(squash)

    mesh = Mesh()
    t = np.linspace(-1, 1, n + 1)
    v, u = np.meshgrid(t, t, indexing="ij")
    for axis in range(3):
        for side in (-1, 1):
            p = np.zeros((n + 1, n + 1, 3))
            a, b = (axis + 1) % 3, (axis + 2) % 3
            p[..., axis] = side
            p[..., a] = np.tan(u * math.pi / 4) * -side
            p[..., b] = np.tan(v * math.pi / 4)
            e = 1e-3
            q = surface(p)
            pu, pv = p.copy(), p.copy()
            pu[..., a] += e * -side
            pv[..., b] += e
            normal = np.cross(surface(pv) - q, surface(pu) - q)
            normal /= np.linalg.norm(normal, axis=-1, keepdims=True)
            uv = np.stack([q[..., a] * -side, q[..., b]], -1) * 0.9 + axis * 0.31
            mesh.grid("rock", q, uv, normal)
    return mesh


CLIFF_REACH = 15.0


def broken(u, v, seed, wide, tall):
    """Rock broken into blocks about `wide` by `tall`: how far each point of
    its face stands out, -1 to 1, and how near it is to a crack, 0 to 1."""
    shape = u.shape
    # Every other course of them set along by half, and none of it straight.
    bend = sample(BROAD, u * 4 + seed, v * 4, 60.0), sample(BROAD, v * 4, u * 4 + seed, 60.0)
    u, v = u + 0.55 * wide * bend[0], v + 0.55 * tall * bend[1]
    u, v = (u / wide).ravel(), (v / tall).ravel()
    r = rng(seed)
    offs = r.random((64, 64, 5))
    i, j = np.floor(u).astype(int), np.floor(v).astype(int)
    near = np.full(len(u), 9.0)
    second = near.copy()
    out = np.zeros(len(u))
    for a in range(-1, 2):
        for b in range(-1, 2):
            o = offs[(j + b) % 64, (i + a) % 64]
            du, dv = u - (i + a + 1.1 * o[:, 0]), v - (j + b + 1.1 * o[:, 1])
            d = np.hypot(du, dv)
            stands = o[:, 2] * 2 - 1 + du * (o[:, 3] - 0.5) * 1.3 + dv * (o[:, 4] - 0.5) * 1.3
            second = np.where(d < near, near, np.minimum(second, d))
            out = np.where(d < near, stands, out)
            near = np.minimum(d, near)
    return out.reshape(shape), np.exp(-(second - near) / 0.07).reshape(shape)


def cliff_mesh():
    """The cliff's face, standing just out from the ground's own, in the
    world's space: from over its edge down into the lake."""
    middle = float(stream_x(LEDGE_Z))
    x = middle + np.linspace(-CLIFF_REACH, CLIFF_REACH, 169)
    edge = cliff_z(x, x)
    along = np.concatenate([[0], np.cumsum(np.hypot(np.diff(x), np.diff(edge)))])
    top = height(x, edge - 1.1)
    down = np.linspace(0, 1, 58)[:, None]
    low = -3.0
    y = top + (low - top) * down
    u = np.broadcast_to(along, y.shape)
    big, crack = broken(u + 0.25 * y, y, 320, 2.3, 1.5)
    small, chip = broken(u - 0.2 * y, y + 0.15 * u, 321, 0.85, 0.6)
    ends = smoothstep(CLIFF_REACH, CLIFF_REACH - 4.0, np.abs(x - middle))
    # Cleared for the water to fall past, and stepped out toward its foot.
    fall = np.exp(-(((x - middle) / 2.6) ** 4))
    out = 0.42 + 0.30 * big + 0.10 * small - 0.20 * crack - 0.06 * chip
    out = out + (top - y) * 0.13 * (1 - 0.5 * fall) - 0.25 * fall * (1 - down)
    z = edge + 0.35 + out * (0.35 + 0.65 * ends)
    p = np.stack([np.broadcast_to(x, y.shape), y + 0.10 * big * (1 - down), z], -1)
    # Over the edge and back into the ground.
    back = []
    for far, sink in ((1.7, -0.5), (1.0, 0.0), (0.3, 0.06)):
        back.append(np.stack([x, height(x, edge - far) * 0 + top + sink + 0.05 * big[0], edge - far + 0.35], -1))
    p = np.concatenate([np.stack(back), p])
    dv, du = np.gradient(p, axis=0), np.gradient(p, axis=1)
    normal = np.cross(dv, du)
    normal /= np.linalg.norm(normal, axis=-1, keepdims=True)
    run = np.concatenate([np.zeros((1, p.shape[1])), np.cumsum(np.linalg.norm(np.diff(p, axis=0), axis=-1), axis=0)])
    mesh = Mesh()
    mesh.grid("rock", p, np.stack([np.broadcast_to(along, run.shape), run], -1) * 0.42, normal)
    return mesh


def round_mesh(mesh, material, profile, sides, uv_scale, caps=None):
    """A lathe round y through `profile`, rows of (radius, y)."""
    profile = np.asarray(profile, float)
    a = np.linspace(0, 2 * math.pi, sides + 1)
    points = np.stack(
        [
            profile[:, :1] * np.cos(a)[None, :],
            np.broadcast_to(profile[:, 1:2], (len(profile), sides + 1)),
            profile[:, :1] * np.sin(a)[None, :],
        ],
        -1,
    )
    run = np.concatenate([[0], np.cumsum(np.hypot(*np.diff(profile, axis=0).T))])
    u = np.broadcast_to(a / (2 * math.pi) * uv_scale[0], points.shape[:2])
    v = np.broadcast_to((run * uv_scale[1])[:, None], points.shape[:2])
    mesh.grid(material, points, np.stack([u, v], -1), closed=True)
    for end, up in ((0, -1), (-1, 1)) if caps else ():
        radius, y = profile[end]
        ring = np.stack([radius * np.cos(a[:-1]), np.full(sides, y), radius * np.sin(a[:-1])], -1)
        uv = ring[:, [0, 2]] * 1.4 + 0.5
        fan = [(0, i, i + 1) if up < 0 else (0, i + 1, i) for i in range(1, sides - 1)]
        mesh.add(caps, ring, [[0, up, 0]] * sides, uv, fan)


def atlas(main, other):
    """Two sets of maps on one sheet: `main` from v 0 to 3/4, `other` past
    it, so a thing of two materials is one mesh, as a body has to be."""
    both = []
    for a, b in zip(main, other):
        rows = [np.asarray(im.resize((T, n), Image.LANCZOS), float) / 255 for im, n in ((image(a), 384), (image(b), 128))]
        both.append(np.concatenate(rows))
    return both


def texture_rings():
    """A sawn end, across the whole sheet."""
    y, x = np.meshgrid(np.linspace(-1, 1, T), np.linspace(-1, 1, T), indexing="ij")
    wander = tile_noise(T, 80, 1.6, low=2, high=30)
    d = np.hypot(x, y) * (1 + 0.02 * wander)
    ring = 0.5 + 0.5 * np.sin(d * 75 + wander * 0.6)
    color = mix([0.56, 0.42, 0.27], [0.40, 0.28, 0.17], ring * 0.7)
    color = mix(color, np.broadcast_to([0.16, 0.11, 0.08], color.shape), smoothstep(0.9, 0.97, d))
    return color, normal_map(ring, 0.3), arm(ring * 0.1, 0.9)


def texture_iron():
    rust = tile_noise(T, 81, 1.1, low=3, high=80)
    color = mix([0.15, 0.14, 0.13], [0.26, 0.15, 0.09], smoothstep(0.2, 1.4, rust))
    rough = arm(rust * 0.2, 0.55 + 0.3 * smoothstep(0.2, 1.4, rust))
    rough[..., 2] = 0.8 * (1 - smoothstep(0.2, 1.4, rust))
    return color, normal_map(rust, 0.3), rough


def log_mesh(length=2.6, radius=0.17, seed=5):
    mesh = Mesh()
    r = rng(seed)
    ys = np.linspace(-length / 2, length / 2, 9)
    profile = [(radius * (1 + 0.06 * r.standard_normal()), y) for y in ys]
    round_mesh(mesh, "wood", profile, 14, (1, 0.72 / length))
    for end, up in ((0, -1), (-1, 1)):
        across, y = profile[end]
        a = np.linspace(0, 2 * math.pi, 15)[:-1]
        ring = np.stack([across * np.cos(a), np.full(14, y), across * np.sin(a)], -1)
        uv = np.stack([0.5 + 0.49 * np.cos(a), 0.875 + 0.12 * np.sin(a)], -1)
        fan = [(0, i, i + 1) if up < 0 else (0, i + 1, i) for i in range(1, 13)]
        mesh.add("wood", ring, [[0, up, 0]] * 14, uv, fan)
    return mesh


def crate_mesh(half=0.4):
    mesh = Mesh()
    mesh.box("planks", [0, 0, 0], [half - 0.03] * 3, tile=0.8)
    edge = 0.045
    for axis in range(3):
        for a in (-1, 1):
            for b in (-1, 1):
                center = np.array([a, b, 0.0]) * (half - edge)
                center = np.roll(center, axis + 1)
                size = np.full(3, edge)
                size[axis] = half if axis == 1 else half - 2 * edge
                mesh.box("planks", center, size, tile=0.7, along=axis)
    for side in (-1, 1):
        for turn, normal in ((np.eye(3), 2), (turned("y", math.pi / 2), 0)):
            center = np.zeros(3)
            center[normal] = side * (half - 0.018)
            brace = turn @ turned("z", math.pi / 4 * side)
            mesh.box("planks", center, [half * 1.18, 0.04, 0.012], brace, tile=0.7)
    return mesh


def barrel_mesh(radius=0.3, tall=0.88):
    mesh = Mesh()
    t = np.linspace(-1, 1, 15)
    r = radius * (0.84 + 0.16 * (1 - t**2))
    round_mesh(mesh, "wood", np.stack([r, t * tall / 2], -1), 24, (1, 0.72 / (tall * 1.02)))
    a = np.linspace(0, 2 * math.pi, 25)[:-1]
    for up in (-1, 1):
        lid = 0.84 * radius
        ring = np.stack([lid * np.cos(a), np.full(24, up * (tall / 2 - 0.03)), lid * np.sin(a)], -1)
        uv = np.stack([0.5 + 0.3 * np.cos(a), 0.36 + 0.3 * np.sin(a)], -1)
        fan = [(0, i, i + 1) if up < 0 else (0, i + 1, i) for i in range(1, 23)]
        mesh.add("wood", ring, [[0, up, 0]] * 24, uv, fan)
        for at in (0.8, 0.34):
            c = up * at
            rr = radius * (0.84 + 0.16 * (1 - c * c)) + 0.007
            y = c * tall / 2
            band = Mesh()
            round_mesh(band, "wood", [(rr - 0.012, y - 0.026), (rr, y - 0.024), (rr, y + 0.024), (rr - 0.012, y + 0.026)], 24, (3, 1.0))
            (p, n, uv, i, _) = band.parts["wood"]
            mesh.add("wood", p[0], n[0], uv[0] * [1, 1.5] + [0, 0.8], i[0])
    return mesh


PIER = {"length": 13.0, "width": 2.0, "deck": 0.55}


def pier_mesh():
    """From the origin out along -z, its deck's top at y = 0."""
    mesh = Mesh()
    r = rng(8)
    length, width = PIER["length"], PIER["width"]
    z = 0.0
    while z > -length:
        wide = 0.17 + 0.03 * r.random()
        turn = turned("y", 0.012 * r.standard_normal())
        mesh.box("boards", [0.015 * r.standard_normal(), -0.03 + 0.004 * r.standard_normal(), z - wide / 2],
                 [width / 2, 0.022, wide / 2 - 0.008], turn, tile=0.9)
        z -= wide
    for x in (-0.72, 0.72):
        mesh.box("beams", [x, -0.13, -length / 2], [0.06, 0.08, length / 2 - 0.05], tile=0.8, along=2)
    for at in np.arange(1.2, length, 2.9):
        for x in (-0.95, 0.95):
            over = 0.55 if x < 0 or at > length - 2.0 else 0.0
            shaft = [(0.085, -4.4), (0.08, over)]
            part = Mesh()
            round_mesh(part, "bark", shaft, 12, (1, 1.0), caps="cut")
            for material, (p, n, uv, i, _) in part.parts.items():
                mesh.add(material, p[0] + np.array([x, 0, -at]), n[0], uv[0], i[0])
                for k in range(1, len(p)):
                    mesh.add(material, p[k] + np.array([x, 0, -at]), n[k], uv[k], i[k] - sum(len(q) for q in p[:k]))
        mesh.box("beams", [0, -0.24, -at], [1.0, 0.05, 0.05], tile=0.8)
    # A hoist at its end, out over the water.
    mesh.box("beams", [0.95, 1.3, -length + 0.4], [0.08, 1.45, 0.08], tile=0.8, along=1)
    mesh.box("beams", [1.75, 2.68, -length + 0.4], [1.15, 0.07, 0.07], tile=0.8)
    mesh.box("beams", [1.42, 2.2, -length + 0.4], [0.62, 0.05, 0.05], turned("z", math.pi / 4), tile=0.8)
    return mesh


def pine_mesh(seed, tall=11.0):
    """A spruce: a trunk, and whorls of branch cards."""
    mesh = Mesh()
    r = rng(seed)
    ys = np.linspace(-0.25, tall * 0.97, 9)
    profile = [(0.17 * (1 - y / tall) ** 0.9 + 0.012 + (0.05 if y < 0 else 0), y) for y in ys]
    round_mesh(mesh, "bark", profile, 9, (2, 0.5))
    y = 1.0 + 0.4 * r.random()
    spin = 0.0
    while y < tall * 0.985:
        t = y / tall
        reach = (0.22 + 2.15 * (1 - t) ** 0.8) * (0.88 + 0.24 * r.random())
        if y < 2.2:
            reach *= 0.55 + 0.3 * y / 2.2
        count = 5 if t > 0.75 else 7
        for k in range(count):
            a = spin + 2 * math.pi * (k + 0.35 * r.standard_normal() * 0.5) / count
            long = reach * (0.8 + 0.35 * r.random())
            wide = long * 0.36 + 0.10
            # Up a little at the trunk, then down and up again at the tip.
            lift = 0.95 * (t - 0.42) + 0.12 * r.standard_normal()
            out = np.array([math.cos(a), 0, math.sin(a)])
            across = np.array([-math.sin(a), 0, math.cos(a)])
            roll = 0.25 * r.standard_normal()
            rows, uvs, normals = [], [], []
            for along in (0.0, 0.5, 1.0):
                drop = lift * along * long * 0.55 - 0.16 * long * along * along + 0.05 * along**3 * long
                mid = out * (0.05 + long * along) + np.array([0, y + drop, 0])
                row = []
                for side in (-1, 0, 1):
                    fold = -0.16 * abs(side) * wide
                    p = mid + across * side * wide * math.cos(roll) + np.array([0, fold + side * wide * math.sin(roll), 0])
                    row.append(p)
                    n = out * (0.35 + 0.5 * along) + np.array([0, 0.85, 0]) + across * side * 0.35
                    normals.append(n / np.linalg.norm(n))
                    uvs.append((along, 0.5 + side * 0.5))
                rows.append(row)
            mesh.grid("needles", np.array(rows), np.array(uvs), np.array(normals))
        spin += 1.1 + 0.5 * r.random()
        y += (0.20 + 0.34 * (1 - t)) * (0.85 + 0.3 * r.random())
    return mesh


def blades_mesh(seed, count, tall, spread, width, lean, seeds=False):
    """A patch of blades, each bent its own way, lit as the ground is."""
    mesh = Mesh()
    r = rng(seed)
    for _ in range(count):
        a, d = r.random() * 2 * math.pi, spread * math.sqrt(r.random())
        foot = np.array([math.cos(a) * d, -0.03, math.sin(a) * d])
        b = r.random() * 2 * math.pi
        out, across = np.array([math.cos(b), 0, math.sin(b)]), np.array([-math.sin(b), 0, math.cos(b)])
        long = tall * (0.55 + 0.6 * r.random())
        bend = lean * (0.3 + r.random()) * long
        shade = 0.15 + 0.7 * r.random()
        rows, uvs, normals = [], [], []
        for t, w in ((0, 0.8), (0.45, 1.0), (0.8, 0.6), (1.0, 0.04)):
            mid = foot + np.array([0, long * t * (1 - 0.15 * lean * t), 0]) + out * bend * t * t
            for side in (-1, 1):
                rows.append(mid + across * side * width * w * 0.5)
                uvs.append((shade, 1 - t))
                n = np.array([0, 1.0, 0]) - out * 0.35 + across * side * 0.25
                normals.append(n / np.linalg.norm(n))
        mesh.grid("blades", np.array(rows).reshape(4, 2, 3), np.array(uvs), np.array(normals))
        if seeds and r.random() < 0.4:
            top = foot + np.array([0, long * (1 - 0.15 * lean), 0]) + out * bend
            mesh.box("heads", top + np.array([0, 0.02, 0]), [0.014, 0.085, 0.014], tile=1.0)
    return mesh


# ---------------------------------------------------------------- glTF


def encode(a, jpeg=True):
    out = io.BytesIO()
    im = a if isinstance(a, Image.Image) else image(a)
    im.save(out, "JPEG", quality=90, subsampling=0) if jpeg else im.save(out, "PNG", optimize=True)
    return out.getvalue(), "image/jpeg" if jpeg else "image/png"


def write_glb(path, name, mesh, materials):
    """One node, a primitive a material. `materials`: name to glTF fields,
    with arrays or encoded images for textures."""
    blob = bytearray()
    views, accessors, images, textures, out = [], [], [], [], []

    def view(data, target=None):
        while len(blob) % 4:
            blob.append(0)
        v = {"buffer": 0, "byteOffset": len(blob), "byteLength": len(data)}
        if target:
            v["target"] = target
        blob.extend(data)
        views.append(v)
        return len(views) - 1

    def accessor(a, kind, ctype, target, bounds=False):
        acc = {"bufferView": view(a.tobytes(), target), "componentType": ctype, "count": len(a), "type": kind}
        if bounds:
            acc |= {"min": a.min(0).tolist(), "max": a.max(0).tolist()}
        accessors.append(acc)
        return len(accessors) - 1

    known = {}

    def texture(t):
        if id(t) not in known:
            data, mime = t
            images.append({"bufferView": view(data), "mimeType": mime})
            textures.append({"source": len(images) - 1, "sampler": 0})
            known[id(t)] = len(textures) - 1
        return {"index": known[id(t)]}

    primitives = []
    for material, (p, n, uv, i, _) in mesh.parts.items():
        m = materials[material]
        pbr = {
            "baseColorFactor": [*m.get("color", (1, 1, 1)), 1],
            "metallicFactor": m.get("metallic", 0.0),
            "roughnessFactor": m.get("roughness", 1.0),
        }
        entry = {"name": material, "pbrMetallicRoughness": pbr, "doubleSided": m.get("double", False)}
        if "map" in m:
            pbr["baseColorTexture"] = texture(m["map"])
        if "normal" in m:
            entry["normalTexture"] = texture(m["normal"])
        if "arm" in m:
            pbr["metallicRoughnessTexture"] = texture(m["arm"])
            entry["occlusionTexture"] = texture(m["arm"])
        if m.get("cutout"):
            entry |= {"alphaMode": "MASK", "alphaCutoff": 0.4}
        out.append(entry)
        primitives.append(
            {
                "attributes": {
                    "POSITION": accessor(np.concatenate(p).astype("<f4"), "VEC3", 5126, 34962, True),
                    "NORMAL": accessor(np.concatenate(n).astype("<f4"), "VEC3", 5126, 34962),
                    "TEXCOORD_0": accessor(np.concatenate(uv).astype("<f4"), "VEC2", 5126, 34962),
                },
                "indices": accessor(np.concatenate(i).astype("<u4"), "SCALAR", 5125, 34963),
                "material": len(out) - 1,
            }
        )
    doc = {
        "asset": {"version": "2.0", "generator": "games/lake/assets-src/lake.py"},
        "scene": 0,
        "scenes": [{"nodes": [0]}],
        "nodes": [{"name": name, "mesh": 0}],
        "meshes": [{"name": name, "primitives": primitives}],
        "materials": out,
        "accessors": accessors,
        "bufferViews": views,
        "samplers": [{"wrapS": 10497, "wrapT": 10497}],
        "buffers": [{"byteLength": len(blob)}],
    }
    if images:
        doc |= {"images": images, "textures": textures}
    text = json.dumps(doc).encode()
    text += b" " * (-len(text) % 4)
    blob += b"\0" * (-len(blob) % 4)
    total = 12 + 8 + len(text) + 8 + len(blob)
    path.write_bytes(
        struct.pack("<III", 0x46546C67, 2, total)
        + struct.pack("<II", len(text), 0x4E4F534A) + text
        + struct.pack("<II", len(blob), 0x004E4942) + bytes(blob)
    )


# ---------------------------------------------------------------- sky

# Toward the sun; the scene's light comes from there.
SUN = np.array([-0.70, 0.50, 0.40])


def write_sky(path, w=1024, h=512):
    """An afternoon with fair-weather cloud, as a Radiance .hdr. The sun
    itself is the scene's, drawn as a disc."""
    v, u = np.meshgrid((np.arange(h) + 0.5) / h, (np.arange(w) + 0.5) / w, indexing="ij")
    up = np.cos(v * math.pi)
    flat = np.sin(v * math.pi)
    angle = (u - 0.5) * 2 * math.pi
    d = np.stack([flat * np.cos(angle), up, flat * np.sin(angle)], -1)
    sun = SUN / np.linalg.norm(SUN)
    toward = np.clip(d @ sun, -1, 1)
    y = np.maximum(up, 0.0)
    sky = mix([0.62, 0.74, 0.90], [0.10, 0.23, 0.58], y**0.42)
    sky = sky + np.array([1.0, 0.82, 0.55]) * (0.30 * np.exp((toward - 1) * 14) + 0.9 * np.exp((toward - 1) * 160))[..., None]
    sky = sky * (1 + 0.35 * np.exp(-y * 9))[..., None]
    # Clouds on a sheet overhead, seen in perspective.
    reach = 1.0 / (y + 0.11)
    cx, cz = d[..., 0] * reach, d[..., 2] * reach
    big = tile_noise(512, 70, 1.55, low=2, high=150)
    warp = tile_noise(256, 71, 1.8, low=2, high=20)
    px = cx + 0.25 * sample(warp, cx, cz, 8.0)
    pz = cz + 0.25 * sample(warp, cz + 3, cx, 8.0)
    thick = smoothstep(0.35, 1.9, sample(big, px, pz, 14.0))
    lit = sample(big, px + sun[0] * 0.25, pz + sun[2] * 0.25, 14.0)
    shade = smoothstep(2.4, 0.2, lit)
    cloud = mix([0.55, 0.60, 0.68], [1.55, 1.48, 1.38], shade)
    cloud = cloud * (1 + 0.8 * np.exp((toward - 1) * 10))[..., None]
    cover = thick * smoothstep(0.015, 0.16, up) * 0.9
    sky = mix(sky, cloud, cover)
    ground = np.array([0.16, 0.17, 0.13])
    sky = np.where((up < 0)[..., None], mix(sky, np.broadcast_to(ground, sky.shape), smoothstep(0, -0.12, up)), sky)

    peak = np.maximum(sky.max(-1), 1e-9)
    mantissa, exponent = np.frexp(peak)
    rgbe = np.empty((h, w, 4), np.uint8)
    rgbe[..., :3] = np.clip(sky * (mantissa * 256 / peak)[..., None], 0, 255)
    rgbe[..., 3] = exponent + 128
    # Two bits of a mantissa no one sees, for a file half the size.
    rgbe[..., :3] = (rgbe[..., :3] & 0xFE) | 1
    out = bytearray(b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y %d +X %d\n" % (h, w))
    for row in rgbe:
        out += bytes((2, 2, w >> 8, w & 255))
        for channel in row.T:
            i = 0
            while i < w:
                run = 1
                while i + run < w and run < 127 and channel[i + run] == channel[i]:
                    run += 1
                if run >= 4:
                    out += bytes((128 + run, int(channel[i])))
                    i += run
                    continue
                start = i
                while i < w and i - start < 128 and not (
                    i + 3 < w and channel[i] == channel[i + 1] == channel[i + 2] == channel[i + 3]
                ):
                    i += 1
                out += bytes((i - start,)) + channel[start:i].tobytes()
    path.write_bytes(bytes(out))


# ---------------------------------------------------------------- sound

RATE = 24000


def hiss(seconds, seed, shape):
    """Noise that loops without a seam, its spectrum `shape(hertz)`."""
    n = int(seconds * RATE)
    spectrum = np.fft.rfft(rng(seed).standard_normal(n))
    out = np.fft.irfft(spectrum * shape(np.fft.rfftfreq(n, 1 / RATE)), n)
    return out / out.std()


def band(low, high, slope=0.5):
    """Falling by `slope` in frequency between `low` and `high`."""
    return lambda f: np.maximum(f, 1.0) ** -slope * smoothstep(low * 0.5, low, f) * smoothstep(high * 1.8, high, f)


def bubbles(out, seed, count, pitch, loud, length=0.05, until=None):
    """Adds drops' rings: each a tone that rises as its bubble closes."""
    r, n = rng(seed), len(out)
    for _ in range(count):
        at = int(r.random() ** (1.0 if until is None else 1.7) * (until or n / RATE) * RATE)
        f = pitch[0] * (pitch[1] / pitch[0]) ** r.random()
        long = length * (600 / f) ** 0.5 * (0.6 + r.random())
        t = np.arange(int(long * 6 * RATE)) / RATE
        ring = np.sin(2 * math.pi * f * (t + 0.35 * t * t / long)) * np.exp(-t / long)
        ring *= np.minimum(t / 0.002, 1.0) * loud * (0.3 + 0.7 * r.random())
        where = (at + np.arange(len(t)))
        if until is None:
            np.add.at(out, where % n, ring)
        else:
            keep = where < n
            out[where[keep]] += ring[keep]
    return out


def slow(seconds, seed, cycles):
    """A slow swell that loops, about 1."""
    n = int(seconds * RATE)
    t = np.arange(n) / n * 2 * math.pi
    r = rng(seed)
    return 1 + sum(np.sin(t * c + r.random() * 6.28) for c in cycles) / len(cycles) * 0.5


def sound_roar():
    low = hiss(8, 400, band(45, 420, 0.9)) * slow(8, 401, (2, 5, 7))
    mid = hiss(8, 402, band(300, 2600, 0.7)) * slow(8, 403, (3, 8, 13))
    high = hiss(8, 404, band(2200, 9000, 0.4)) * slow(8, 405, (4, 11, 17))
    return low * 0.55 + mid * 0.5 + high * 0.16


def sound_babble():
    out = hiss(9, 410, band(350, 3200, 0.9)) * slow(9, 411, (3, 7, 10)) * 0.30
    bubbles(out, 412, 420, (330, 1500), 0.55)
    return bubbles(out, 413, 300, (900, 3200), 0.25, 0.03)


def sound_shore():
    """A breeze over the lake, and it lapping at the stones."""
    out = hiss(16, 420, band(120, 900, 1.2)) * slow(16, 421, (1, 2, 3)) * 0.35
    t = np.arange(len(out)) / RATE
    for k, at in enumerate((0.8, 3.1, 5.0, 7.6, 9.9, 12.4, 14.3)):
        lap = np.exp(-(((t - at + 8) % 16 - 8) / (0.35 + 0.05 * k)) ** 2)
        out += hiss(16, 430 + k, band(400, 2600, 0.8)) * lap * 0.45
    return bubbles(out, 440, 60, (500, 1700), 0.25)


def sound_deep():
    """What's heard with one's head under: a dull hum and passing air."""
    out = hiss(10, 450, band(30, 190, 1.0)) * slow(10, 451, (1, 3, 4)) * 0.8
    return bubbles(out, 452, 70, (160, 620), 0.5, 0.09)


def tail(seconds, decay, attack=0.004):
    t = np.arange(int(seconds * RATE)) / RATE
    return np.minimum(t / attack, 1.0) * np.exp(-t / decay) * smoothstep(seconds, seconds * 0.8, t)


def sound_splash(k):
    """Something heavy: a slap, the hollow closing, and the drops after."""
    out = hiss(1.6, 460 + k, band(90, 700, 0.9)) * tail(1.6, 0.16) * 0.9
    out += hiss(1.6, 465 + k, band(600, 7000, 0.45)) * tail(1.6, 0.30, 0.02) * 0.7
    bubbles(out, 470 + k, 26, (140, 420), 1.1, 0.07, until=0.5)
    return bubbles(out, 475 + k, 90, (700, 3000), 0.35, 0.03, until=1.3)


def sound_plop(k):
    """A stone: a tick, and the one big bubble it shuts behind it."""
    t = np.arange(int(0.7 * RATE)) / RATE
    f = (230, 275, 205)[k]
    after = np.maximum(t - 0.045, 0)
    ring = np.sin(2 * math.pi * f * (after + 2.6 * after**2)) * np.exp(-after / 0.075) * (t > 0.045)
    out = ring * 1.8 + hiss(0.7, 480 + k, band(500, 6000, 0.5)) * tail(0.7, 0.05) * 0.7
    return bubbles(out, 485 + k, 16, (700, 2400), 0.4, 0.03, until=0.45)


def sound_wade(k):
    """A leg pushed through it."""
    t = np.arange(int(0.75 * RATE)) / RATE
    push = np.exp(-(((t - 0.20) / 0.13) ** 2))
    out = hiss(0.75, 490 + k, band(260, 3000, 0.8)) * push * 0.9
    out += hiss(0.75, 495 + k, band(1500, 7000, 0.4)) * np.exp(-(((t - 0.27) / 0.16) ** 2)) * 0.25
    return bubbles(out, 500 + k, 26, (350, 1700), 0.5, 0.035, until=0.6) * smoothstep(0.75, 0.6, t)


def write_wav(path, samples, peak):
    samples = samples / np.abs(samples).max() * peak
    with wave.open(str(path), "wb") as f:
        f.setnchannels(1)
        f.setsampwidth(2)
        f.setframerate(RATE)
        f.writeframes(np.round(samples * 32767).astype("<i2").tobytes())


# ---------------------------------------------------------------- placing


def scattered(seed, count, radius, accept):
    """Points no nearer each other than `radius`, tried `count` times."""
    r = rng(seed)
    cells, kept = {}, []
    tries = (r.random((count, 2)) - 0.5) * (SIZE - 6)
    chance = r.random(count)
    take = chance < accept(tries[:, 0], tries[:, 1])
    for x, z in tries[take]:
        key = (int(x // radius), int(z // radius))
        close = (
            p for a in (-1, 0, 1) for b in (-1, 0, 1) for p in cells.get((key[0] + a, key[1] + b), ())
        )
        if all((p[0] - x) ** 2 + (p[1] - z) ** 2 >= radius**2 for p in close):
            cells.setdefault(key, []).append((x, z))
            kept.append((x, z))
    return np.array(kept), r


PIER_X = 7.0


def pier_start():
    """Where the shore is as high as the deck, along the pier's line."""
    z = np.arange(20.0, 60.0, 0.05)
    land = height(np.full_like(z, PIER_X), z)
    return float(z[np.argmax(land > PIER["deck"] - 0.05)]) + 0.4


def gully_rocks():
    """The `gully` prefab: boulders on the stream's banks and round the
    pool under its fall, each a fixed body, and the cliff's colliders."""
    r = rng(310)
    placed = []

    def put(kind, x, y, z, size, tilt):
        turn = r.random() * math.pi
        a, b = math.cos(turn / 2), math.sin(turn / 2)
        c, s = math.cos(tilt / 2), math.sin(tilt / 2)
        box = (0.38, 0.32, 0.34) if kind == "boulder" else (0.46, 0.19, 0.36)
        half = ", ".join(f"{v * size:.3f}" for v in box)
        placed.append(
            f'[[prefab.gully.part]]\nname = "rock_{len(placed)}"\nprefab = "{kind}"\n'
            f"components.Transform = {{ position = [{x:.2f}, {y:.2f}, {z:.2f}], "
            f"rotation = [{s * a:.4f}, {c * b:.4f}, {-s * b:.4f}, {c * a:.4f}], scale = [{size:.2f}, {size:.2f}, {size:.2f}] }}\n"
            f'components.RigidBody = {{ body_type = "fixed" }}\n'
            f'components.Collider = {{ shape = {{ kind = "box", half_extents = [{half}] }} }}\n'
        )

    ground = lambda x, z: float(height(np.array(x), np.array(z)))  # noqa: E731
    # Along the banks: more by the rapids.
    z = SPRING_Z - 1.0
    while z < LEDGE_Z - 1.5:
        rapids = float(smoothstep(0.1, 0.5, abs(stream_y(z + 1) - stream_y(z - 1)) / 2))
        for side in (-1, 1):
            if r.random() < 0.45 + 0.5 * rapids:
                size = 0.6 + 1.5 * r.random() ** 2
                x = float(stream_x(z)) + side * (float(stream_width(z)) / 2 + 0.25 * size + 0.9 * r.random())
                put("slab" if r.random() < 0.4 else "boulder", x, ground(x, z) + 0.05 * size, z, size, 0.3 * r.random())
        z += 0.9 + 0.9 * r.random()
    # Where it comes out of the hill.
    for k in range(7):
        a = k / 6 * 2 - 1
        x = float(stream_x(SPRING_Z)) + a * 3.2
        z = SPRING_Z - 0.6 + 1.5 * a * a
        put("boulder", x, float(stream_y(SPRING_Z)) + 0.5 * (1 - a * a), z, 1.8 + 0.9 * r.random(), 0.4 * r.random())
    # What stands in the way of walking into the cliff's face, which stands
    # out from the ground's.
    middle = float(stream_x(LEDGE_Z))
    for k in range(10):
        x0, x1 = (middle - CLIFF_REACH + 3.0 * (k + a) for a in (0, 1))
        z0, z1 = (float(cliff_z(np.array(x), np.array(0.0))) for x in (x0, x1))
        turn = math.atan2(-(z1 - z0), x1 - x0)
        lip = float(stream_y(LEDGE_Z)) - 1.0
        placed.append(
            f'[[prefab.gully.part]]\nname = "cliff_{k}"\n'
            f"components.Transform = {{ position = [{(x0 + x1) / 2:.2f}, {lip / 2 - 1.5:.2f}, {(z0 + z1) / 2 + 0.2:.2f}], "
            f"rotation = [0.0, {math.sin(turn / 2):.4f}, 0.0, {math.cos(turn / 2):.4f}] }}\n"
            f'components.RigidBody = {{ body_type = "fixed" }}\n'
            f'components.Collider = {{ shape = {{ kind = "box", half_extents = [1.6, {lip / 2 + 1.5:.2f}, 0.6] }} }}\n'
        )
    # Stones round the pool, for the spray to wet.
    for x, z, size in ((-5.2, -29.6, 2.0), (-3.9, -27.0, 1.5), (4.9, -29.2, 2.3), (4.4, -26.2, 1.3),
                       (-2.4, -32.2, 1.2), (2.6, -31.9, 1.0), (-6.4, -25.6, 1.7), (6.3, -26.6, 1.6)):
        x += middle
        put("boulder", x, max(ground(x, z), -0.6) + 0.12 * size, z, size, 0.3 * r.random())
    return "\n".join(placed)


def rows(points, r, sizes):
    lines = []
    for x, z in points:
        scale = sizes[0] + (sizes[1] - sizes[0]) * r.random()
        lines.append(f"  [{x:.2f}, 0.0, {z:.2f}, {r.random() * 6.283:.2f}, {scale:.2f}],")
    return "\n".join(lines)


def main():
    assets = GAME / "assets"
    if assets.exists():
        shutil.rmtree(assets)
    kit = [
        "# Written by assets-src/lake.py: don't edit it here.\n"
        "# What the lake is made of, and where its trees, grass and reeds are.\n"
    ]
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)

        def run(path, *options):
            command = [ENGINE, "import", path, "--assets-dir", assets, "--format", "json", *options]
            done = subprocess.run(command, capture_output=True, text=True)
            if done.returncode:
                raise SystemExit(done.stderr)
            return json.loads(done.stdout)

        def prefab(name, mesh, materials, *options):
            path = tmp / f"{name}.glb"
            write_glb(path, name, mesh, materials)
            answer = run(path, "--prefab", name, *options)
            triangles = sum(p["triangles"] for p in answer["parts"])
            print(f"{name}: {triangles} triangles")
            kit.append(answer["fragment"].strip() + "\n")

        # Ground.
        axis = np.linspace(-SIZE / 2, SIZE / 2, SAMPLES)
        x, z = np.meshgrid(axis, axis)
        h = height(x, z)
        assert LOW < h.min() and h.max() < HIGH, (h.min(), h.max())
        save_png16(tmp / "height.png", np.round((h - LOW) / (HIGH - LOW) * 65535))
        ground = run(tmp / "height.png", "--heightmap")["heightmap_hash"]
        wobble = 0.35 * sample(FINE, x, z, 25.0) + 0.3 * sample(BROAD, x, z, 40.0)
        trodden = smoothstep(1.5, 0.7, path_at(x, z)[0] + wobble * 0.8)
        shore = np.maximum(smoothstep(1.15, 0.55, h + wobble * 0.5), trodden)
        stone = smoothstep(0.62, 0.95, np.hypot(*np.gradient(h, axis, axis)) + 0.12 * wobble)
        bed = np.exp(-(((x - stream_x(z)) / 2.6) ** 2)) * smoothstep(-20.0, -26.0, z) * smoothstep(-80.0, -76.0, z)
        stone = np.maximum(stone, smoothstep(0.35, 0.7, bed + 0.15 * wobble)) * (1 - trodden)

        def loose(name, a, use=None, jpeg=True):
            data, _ = encode(a, jpeg)
            path = tmp / f"{name}.{'jpg' if jpeg else 'png'}"
            path.write_bytes(data)
            options = ["--texture-use", use, "--compress-textures"] if use else []
            return run(path, *options)["texture_hash"]

        masks = {}
        for name, mask in (("shore", shore), ("stone", stone)):
            im = image(mask).resize((512, 512), Image.LANCZOS)
            if name == "stone":
                im = clear_banks(im)
            masks[name] = loose(f"mask-{name}", im, None, False)
        sets = {"shore": texture_shore(), "turf": texture_turf(), "rock": texture_rock()}
        layers = []
        for name, tile, extra in (
            ("turf", 2.2, ""),
            ("shore", 1.8, f', mask = "{masks["shore"]}", height_blend = 0.6'),
            ("rock", 4.0, f', mask = "{masks["stone"]}", height_blend = 0.5'),
        ):
            color, normal, rough = sets[name]
            layers.append(
                f'  {{ texture = "{loose(name, color)}", normal_texture = "{loose(name + "-n", normal, "normal")}", '
                f'arm_texture = "{loose(name + "-arm", rough)}", tile = {tile}, surface = "{name}"{extra} }},'
            )
        kit.append(
            f'[prefab.ground.components]\nTransform = {{}}\nRigidBody = {{ body_type = "fixed" }}\n'
            f'Collider = {{ shape = {{ kind = "terrain" }}, friction = 0.8 }}\n'
            f'[prefab.ground.components.Terrain]\nheightmap = "{ground}"\nsize = [{SIZE}, {SIZE}]\n'
            f"height_range = [{LOW}, {HIGH}]\nmacro_variation = 0.35\nlayers = [\n" + "\n".join(layers) + "\n]\n"
        )

        # Things.
        def maps(textures):
            color, normal, rough = textures
            return {"map": encode(color), "normal": encode(normal), "arm": encode(rough)}

        rock = maps(sets["rock"])
        bark = maps(texture_bark())
        planks = maps(texture_planks())
        worn = maps(texture_planks(1, 54, (0.40, 0.35, 0.29)))
        staves = texture_planks(9, 57, (0.38, 0.25, 0.15))
        staves = [np.rot90(staves[0]), normal_map(np.rot90(staves[0].mean(-1)) * 9, 0.35), np.rot90(staves[2])]
        cut = {"color": (0.52, 0.38, 0.23), "roughness": 0.85}
        prefab("cliff", cliff_mesh(), {"rock": rock})
        prefab("boulder", rock_mesh(1, (1.0, 0.8, 0.9)), {"rock": rock})
        prefab("slab", rock_mesh(4, (1.25, 0.5, 0.95)), {"rock": rock})
        prefab("log", log_mesh(), {"wood": maps(atlas(texture_bark(), texture_rings()))})
        prefab("crate", crate_mesh(), {"planks": planks})
        prefab("barrel", barrel_mesh(), {"wood": maps(atlas(staves, texture_iron())) | {"metallic": 1.0}})
        prefab("pier", pier_mesh(), {"boards": worn, "beams": worn, "bark": bark, "cut": cut})
        needles = {"map": encode(texture_branch(), False), "cutout": True, "double": True, "roughness": 0.85}
        for k in (0, 1):
            prefab(f"pine_{k}", pine_mesh(100 + k, 11.0 - 1.5 * k), {"bark": bark, "needles": needles}, "--lod")
        # A strip of greens: u is a blade's own shade, v its foot to its tip.
        v, u = np.meshgrid(np.linspace(1, 0, 64), np.linspace(0, 1, 64), indexing="ij")
        strip = mix([0.13, 0.17, 0.05], [0.36, 0.38, 0.14], np.clip(u * 0.6 + v * 0.45, 0, 1))
        reed = mix([0.17, 0.19, 0.06], [0.44, 0.42, 0.20], np.clip(u * 0.6 + v * 0.45, 0, 1))
        for name, mesh, tint in (
            ("grass", blades_mesh(200, 60, 0.34, 0.42, 0.014, 0.6), strip),
            ("reeds", blades_mesh(201, 34, 1.45, 0.34, 0.020, 0.22, True), reed),
        ):
            prefab(name, mesh, {
                "blades": {"map": encode(tint), "double": True, "roughness": 0.8},
                "heads": {"color": (0.16, 0.09, 0.045), "roughness": 0.95},
            })

        # The stream, and the rocks along it and round its fall.
        points = ",\n".join("  [%.3f, %.3f, %.3f, %.2f]" % p for p in stream_path())
        kit.append(f"[prefab.stream.components.Stream]\nfluid = \"lake\"\npath = [\n{points},\n]\n")
        kit.append(gully_rocks())

        # Sounds.
        clips = {}
        for name, samples, peak in (
            ("roar", sound_roar(), 0.8), ("babble", sound_babble(), 0.7),
            ("shore", sound_shore(), 0.6), ("deep", sound_deep(), 0.7),
            *((f"splash_{k}", sound_splash(k), 0.9) for k in range(3)),
            *((f"plop_{k}", sound_plop(k), 0.8) for k in range(3)),
            *((f"wade_{k}", sound_wade(k), 0.7) for k in range(4)),
        ):
            write_wav(tmp / f"{name}.wav", samples, peak)
            clips[name] = run(tmp / f"{name}.wav")["audio_hash"]
        for name in ("roar", "babble", "shore", "deep"):
            kit.append(f'[prefab.sound_{name}.components]\nAudioSource = {{ clip = "{clips[name]}" }}\n')
        kinds = "\n".join(
            f"{kind} = {json.dumps([clips[c] for c in clips if c.startswith(kind)])}"
            for kind in ("splash", "plop", "wade")
        )
        for water in ("water_sounds", "stream"):
            kit.append(f"[prefab.{water}.components.WaterSounds]\n{kinds}\n")

        write_sky(tmp / "sky.hdr")
        sky = run(tmp / "sky.hdr")["environment_map_hash"]

    # Where they grow.
    start = pier_start()
    open_ground = lambda x, z: np.hypot(x - 0.0, (z - 38.0) * 0.8) > 15.0  # noqa: E731

    def pines(x, z):
        h = height(x, z)
        d = shore_distance(x, z)
        thick = 0.5 + 0.35 * sample(BROAD, x + 50, z, 70.0)
        by_fall = (np.abs(x - stream_x(LEDGE_Z)) < 17.0) & (z > -37.0) & (z < -20.0)
        clear = (np.abs(x - stream_x(z)) > np.where(z < -20, 4.6, 0.0)) & ~by_fall & (path_at(x, z)[0] > 2.8)
        return thick * (h > 1.6) * (d > 6) * (slope_at(x, z) < 0.8) * open_ground(x, z) * clear

    def grass(x, z):
        h = height(x, z)
        near = np.hypot(x, z - 30.0) < 42.0
        thick = 0.45 + 0.4 * sample(FINE, x, z, 30.0)
        on_pier = (np.abs(x - PIER_X) < 1.3) & (z < start + 1.0)
        off = np.abs(x - stream_x(z)) - stream_width(z) / 2
        # And up the stream's banks.
        banks = (off > 0.5) & (off < 7.0) & (z > SPRING_Z - 3) & (z < LEDGE_Z - 1.0)
        return thick * (h > 1.0) * (near | banks) * (slope_at(x, z) < 0.7) * ~on_pier * (path_at(x, z)[0] > 1.3)

    def reeds(x, z):
        h = height(x, z)
        thick = smoothstep(0.1, 1.0, sample(BROAD, x + 11, z + 90, 45.0))
        bathing = (np.abs(x + 1.0) < 9.0) & (z > 10)
        on_pier = np.abs(x - PIER_X) < 3.0
        return thick * (h > -0.55) * (h < 0.06) * ~(bathing | (on_pier & (z > 0)))

    for name, seed, count, apart, accept, sizes, sway in (
        ("pine_0", 300, 2600, 3.1, pines, (0.7, 1.35), None),
        ("pine_1", 301, 2200, 3.3, pines, (0.6, 1.2), None),
        ("grass", 302, 60000, 0.42, grass, (0.7, 1.35), None),
        ("reeds", 303, 90000, 0.34, reeds, (0.7, 1.2), None),
    ):
        points, r = scattered(seed, count, apart, accept)
        print(f"{name}: {len(points)} placed")
        sways = {
            "pine_0": "{ base = 0.5, height = 11.0, bend = 0.5, frequency = 0.25, detail = 0.14, detail_reach = 2.2, detail_frequency = 0.7 }",
            "pine_1": "{ base = 0.5, height = 9.5, bend = 0.45, frequency = 0.28, detail = 0.14, detail_reach = 2.0, detail_frequency = 0.7 }",
            "grass": '{ base = 0.0, height = 0.4, bend = 0.05, frequency = 0.9, detail = 0.1, detail_frequency = 1.3, pivot = "base" }',
            "reeds": '{ base = 0.0, height = 1.6, bend = 0.25, frequency = 0.5, detail = 0.2, detail_frequency = 0.9, pivot = "base" }',
        }
        kit.append(
            f"[[prefab.{name}_all.part]]\nname = \"{name}\"\nprefab = \"{name}\"\n"
            f"components.Transform = {{}}\ncomponents.Sway = {sways[name]}\n"
            f"components.Grounded = {{ sink = 0.03 }}\n"
            f"components.Scatter = {{ cell = {32.0 if 'pine' in name else 12.0}, placements = [\n"
            + rows(points, r, sizes) + "\n] }\n"
        )
    (GAME / "scenes/kit.toml").write_text("\n".join(kit))
    size = sum(f.stat().st_size for f in assets.rglob("*") if f.is_file())
    sun = -SUN / np.linalg.norm(SUN)
    print(f"store: {size / 1e6:.1f} MB")
    print(f'sky: map = "{sky}"; sunlight direction {np.round(sun, 3).tolist()}')
    print(f"pier: x {PIER_X}, z {start:.2f}, deck {PIER['deck']}")
    for z in (26.0, 28.0, 30.0, 32.0, 34.0, 36.0):
        print(f"ground at x -3, z {z}: {float(height(np.array(-3.0), np.array(z))):.2f}")


if __name__ == "__main__":
    main()
