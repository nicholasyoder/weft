"""Writes a small skinned figure as a GLB: a body, a head and hair cards,
three meshes on one three-joint skeleton, with one clip that bends it.

Used by the skinned level-of-detail tests (ADR-0102) and the texture size
tests (ADR-0103). Pure Python (json + struct + zlib only) and
deterministic, so the fixture can be regenerated:

    python3 tools/asset-gen/generate_figure.py \
        crates/engine-assets/tests/fixtures/figure.glb

- `body`: a tube 1.5 m tall, bulging in the middle, open at the neck.
  Its weights pass smoothly from the root to the chest over half its
  height, so a bend is a curve every level has to follow.
- `head`: a closed dome whose lowest ring is the body's highest, vertex
  for vertex: a seam each part's levels must keep, or the neck opens.
- `hair`: separate two-triangle cards on the head, alpha-tested and
  double-sided.
- The `bend` clip turns the chest 80 degrees about Z over a second.
- The body has a 64 x 32 base color texture; the head and the hair share
  another, 32 x 32, with alpha.
"""

import json
import math
import struct
import sys
import zlib

SEGMENTS = 24
BODY_RINGS = 32
HEAD_RINGS = 16
HAIR_CARDS = 48
HEIGHT = 1.5
NECK = 0.12
BEND_AT = 0.75


def png(width, height, pixel):
    rows = b"".join(
        b"\0" + b"".join(bytes(pixel(x, y)) for x in range(width)) for y in range(height)
    )

    def chunk(kind, data):
        body = kind + data
        return struct.pack(">I", len(data)) + body + struct.pack(">I", zlib.crc32(body))

    header = struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0)
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", header)
        + chunk(b"IDAT", zlib.compress(rows, 9))
        + chunk(b"IEND", b"")
    )


def normalized(v):
    length = math.sqrt(sum(c * c for c in v))
    return tuple(c / length for c in v)


def lathe(rings, joints_at):
    """A surface of revolution about Y from `rings`, each `(y, radius)`,
    bottom up, with outward normals, and `joints_at(y)` its joints and
    weights."""
    mesh = {"p": [], "n": [], "t": [], "j": [], "w": [], "i": []}
    for r, (y, radius) in enumerate(rings):
        below, above = rings[max(r - 1, 0)], rings[min(r + 1, len(rings) - 1)]
        dy, dr = above[0] - below[0], above[1] - below[1]
        for s in range(SEGMENTS + 1):
            # The last column repeats the first exactly: a UV seam.
            a = 2 * math.pi * (s % SEGMENTS) / SEGMENTS
            x, z = math.sin(a), math.cos(a)
            mesh["p"].append((radius * x, y, radius * z))
            mesh["n"].append(normalized((dy * x, -dr, dy * z)))
            mesh["t"].append((s / SEGMENTS, 1 - r / (len(rings) - 1)))
            joints, weights = joints_at(y)
            mesh["j"].append(joints)
            mesh["w"].append(weights)
    row = SEGMENTS + 1
    for r in range(len(rings) - 1):
        for s in range(SEGMENTS):
            a = r * row + s
            mesh["i"] += [a, a + 1, a + row, a + 1, a + row + 1, a + row]
    return mesh


def body_joints(y):
    """Root below, chest above, over 0.4-1.1 m, smoothly."""
    t = min(max((y - 0.4) / 0.7, 0.0), 1.0)
    t = t * t * (3 - 2 * t)
    # Halves of the chest's share, so the four influences aren't trivial.
    return (0, 1, 2, 0), (1 - t, 0.75 * t, 0.25 * t, 0.0)


def body():
    rings = []
    for r in range(BODY_RINGS + 1):
        t = r / BODY_RINGS
        rings.append((HEIGHT * t, NECK + 0.14 * math.sin(math.pi * t) ** 0.8 if 0 < r < BODY_RINGS else NECK))
    return lathe(rings, body_joints)


def head():
    # An ellipsoid's upper part, from the neck's ring to its top.
    start = math.asin(NECK / 0.16)
    rings = []
    for r in range(HEAD_RINGS + 1):
        a = start + (math.pi - start) * r / HEAD_RINGS
        y = HEIGHT + 0.18 * (math.cos(start) - math.cos(a))
        rings.append((y, 0.16 * math.sin(a) if r < HEAD_RINGS else 0.0005))
    rings[0] = (HEIGHT, NECK)
    neck = body_joints(HEIGHT)

    def joints_at(y):
        return neck if y == HEIGHT else ((2, 0, 0, 0), (1.0, 0.0, 0.0, 0.0))

    return lathe(rings, joints_at)


def hair():
    mesh = {"p": [], "n": [], "t": [], "j": [], "w": [], "i": []}
    centre_y = HEIGHT + 0.12
    for card in range(HAIR_CARDS):
        # Spread over the crown by the golden angle.
        a = card * 2.399963
        lift = 0.15 + 0.8 * (card + 0.5) / HAIR_CARDS
        out = (math.sin(a) * math.cos(lift * 1.5), math.sin(lift * 1.5), math.cos(a) * math.cos(lift * 1.5))
        side = (math.cos(a), 0.0, -math.sin(a))
        down = (out[1] * side[2] - out[2] * side[1], out[2] * side[0] - out[0] * side[2], out[0] * side[1] - out[1] * side[0])
        base = len(mesh["p"])
        for u, v in ((0, 0), (1, 0), (1, 1), (0, 1)):
            mesh["p"].append(
                tuple(
                    0.19 * out[k] + (u - 0.5) * 0.06 * side[k] + (v - 0.5) * 0.08 * down[k]
                    + (centre_y if k == 1 else 0.0)
                    for k in range(3)
                )
            )
            mesh["n"].append(normalized(out))
            mesh["t"].append((u, v))
            mesh["j"].append((2, 0, 0, 0))
            mesh["w"].append((1.0, 0.0, 0.0, 0.0))
        mesh["i"] += [base, base + 1, base + 2, base, base + 2, base + 3]
    return mesh


def figure():
    """The GLB's bytes."""
    blob = bytearray()
    views, accessors = [], []

    def view(data, target=None):
        while len(blob) % 4:
            blob.append(0)
        entry = {"buffer": 0, "byteOffset": len(blob), "byteLength": len(data)}
        if target:
            entry["target"] = target
        blob.extend(data)
        views.append(entry)
        return len(views) - 1

    def accessor(rows, kind, component, code, target=None, bounds=False):
        flat = [c for row in rows for c in (row if isinstance(row, tuple) else (row,))]
        data = struct.pack(f"<{len(flat)}{code}", *flat)
        entry = {
            "bufferView": view(data, target),
            "componentType": component,
            "count": len(rows),
            "type": kind,
        }
        if bounds:
            width = len(flat) // len(rows)
            stored = struct.unpack(f"<{len(flat)}{code}", data)
            entry["min"] = [min(stored[k::width]) for k in range(width)]
            entry["max"] = [max(stored[k::width]) for k in range(width)]
        accessors.append(entry)
        return len(accessors) - 1

    def primitive(mesh, material):
        return {
            "attributes": {
                "POSITION": accessor(mesh["p"], "VEC3", 5126, "f", 34962, True),
                "NORMAL": accessor(mesh["n"], "VEC3", 5126, "f", 34962),
                "TEXCOORD_0": accessor(mesh["t"], "VEC2", 5126, "f", 34962),
                "JOINTS_0": accessor(mesh["j"], "VEC4", 5121, "B", 34962),
                "WEIGHTS_0": accessor(mesh["w"], "VEC4", 5126, "f", 34962),
            },
            "indices": accessor(mesh["i"], "SCALAR", 5123, "H", 34963),
            "material": material,
        }

    parts = [("body", body(), 0), ("head", head(), 1), ("hair", hair(), 2)]
    meshes = [{"name": name, "primitives": [primitive(mesh, m)]} for name, mesh, m in parts]

    # Joints: the root at the ground, the chest at the bend, the head.
    heights = [0.0, BEND_AT, HEIGHT]
    binds = [
        (1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, -h, 0.0, 1.0)
        for h in heights
    ]
    inverse_binds = accessor(binds, "MAT4", 5126, "f")
    half = math.radians(80) / 2
    times = accessor([0.0, 1.0], "SCALAR", 5126, "f", bounds=True)
    turns = accessor([(0.0, 0.0, 0.0, 1.0), (0.0, 0.0, math.sin(half), math.cos(half))], "VEC4", 5126, "f")

    def cloth(x, y):
        stripe = 40 * ((x // 4 + y // 4) % 2)
        return (150 + stripe, 90 + 2 * y, 60 + x, 255)

    def card(x, y):
        return (90 + 2 * x, 60 + y, 40, 255 if 4 <= x < 28 else 0)

    images = [png(64, 32, cloth), png(32, 32, card)]
    document = {
        "asset": {"version": "2.0", "generator": "weft generate_figure.py"},
        "scene": 0,
        "scenes": [{"nodes": [0, 3, 4, 5]}],
        "nodes": [
            {"name": "root", "children": [1]},
            {"name": "chest", "translation": [0.0, BEND_AT, 0.0], "children": [2]},
            {"name": "skull", "translation": [0.0, HEIGHT - BEND_AT, 0.0]},
        ]
        + [{"name": name, "mesh": m, "skin": 0} for m, (name, _, _) in enumerate(parts)],
        "meshes": meshes,
        "skins": [{"joints": [0, 1, 2], "inverseBindMatrices": inverse_binds}],
        "animations": [
            {
                "name": "bend",
                "samplers": [{"input": times, "output": turns, "interpolation": "LINEAR"}],
                "channels": [{"sampler": 0, "target": {"node": 1, "path": "rotation"}}],
            }
        ],
        "materials": [
            {"name": "cloth", "pbrMetallicRoughness": {"baseColorTexture": {"index": 0}, "metallicFactor": 0.0}},
            {"name": "skin", "pbrMetallicRoughness": {"baseColorTexture": {"index": 1}, "metallicFactor": 0.0}},
            {
                "name": "hair",
                "alphaMode": "MASK",
                "doubleSided": True,
                "pbrMetallicRoughness": {"baseColorTexture": {"index": 1}, "metallicFactor": 0.0},
            },
        ],
        "textures": [{"source": 0}, {"source": 1}],
        "images": [{"bufferView": view(data), "mimeType": "image/png"} for data in images],
        "bufferViews": views,
        "accessors": accessors,
    }
    while len(blob) % 4:
        blob.append(0)
    document["buffers"] = [{"byteLength": len(blob)}]
    text = json.dumps(document, separators=(",", ":")).encode()
    text += b" " * (-len(text) % 4)
    total = 12 + 8 + len(text) + 8 + len(blob)
    return (
        struct.pack("<III", 0x46546C67, 2, total)
        + struct.pack("<II", len(text), 0x4E4F534A)
        + text
        + struct.pack("<II", len(blob), 0x004E4942)
        + bytes(blob)
    )


def main():
    if len(sys.argv) != 2:
        sys.exit("usage: generate_figure.py <file.glb>")
    with open(sys.argv[1], "wb") as f:
        f.write(figure())


if __name__ == "__main__":
    main()
