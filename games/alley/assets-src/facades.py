"""Assembles the alley's walls from Poly Haven's modular facade kits and
writes them to games/alley/scenes/facades.toml as prefabs. Dev-side
tooling (ADR-0009), run after the fetch:

    cargo build -p engine-cli --bin engine
    python3 tools/asset-fetch/polyhaven.py games/alley/assets-src/polyhaven.toml \
        --assets-dir games/alley/assets
    python3 games/alley/assets-src/facades.py

It reads the kits' `<kit>.alpha.gltf`, the copies the fetch writes with
their glass's alpha restored, so the glass imports as `alpha_mode =
"blend"`.

Why a generator (alley P2, P3): each kit's glTF is a catalogue of 3 m
modules (walls with window and door holes, the windows and doors that
fill them, trims), laid out side by side and stacked a metre apart for
display, and `engine import` bakes every node's placement into its mesh
and names the parts `imported_0`, `imported_1`, ... So this script:

1. imports the kit (deterministic and content-addressed, so it's a no-op
   for a store that already has it) to get each part's mesh and material;
2. walks the glTF's nodes in the importer's order to learn which node and
   material each `imported_<n>` part came from;
3. keeps one copy of each module (`wall_window_centered_small_01`, ...)
   and cancels its catalogue position with the part's Transform;
4. lays the modules out from the tables below, as one multi-part prefab
   per wall. The scene places each wall with a single Transform.

The scene format has no nested prefabs (a prefab can't be built from
other prefabs), so every part repeats its module's mesh and material
hashes: hence a generated file rather than a hand-written one.

Facade-local frame: a wall's front faces +Z, it runs along +X from x = 0
in 3 m columns, and its ground is y = 0. A kit module's origin is its
bottom-right corner seen from the front (it spans x in [-3, 0]), so a
module in column c sits at x = 3 (c + 1).
"""

import json
import os
import re
import subprocess
import sys
import tomllib

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
REPO = os.path.dirname(os.path.dirname(ROOT))
CACHE = os.path.join(ROOT, "assets-src", ".cache")
ASSETS = os.path.join(ROOT, "assets")
OUT = os.path.join(ROOT, "scenes", "facades.toml")
ENGINE = os.path.join(REPO, "target", "debug", "engine")

APARTMENTS = "modular_urban_apartments_facade"
FACTORY = "modular_factory_facade"

# How tall a storey is: the kits' wall modules are 3 m.
STOREY = 3.0

# Lit windows glow with this linear radiance (warm tungsten, ~2700 K),
# times the glass's alpha (~0.5-0.6, the blend stand-in scales emission
# too, ADR-0048): the glass's own texture isn't an emissive mask. Raised
# from [1.6, 1.0, 0.45] with the exposure's drop from +0.5 to -1.75 once
# light probes let the sky come back up (P1), so they glow as they did.
LIT = [7.6, 4.8, 2.1]

# ---------------------------------------------------------------------------
# Layouts. One string per storey, ground floor first; one token per 3 m
# column, left to right seen from the front. A token is a module kind:
#
#   .            a plain wall
#   ws wl wd wo  a window: centred small / centred large / centred double /
#                offset small (apartments); wm (centred medium) and
#                wt (tall large) are the factory's too
#   ds dl do     a door: centred small / centred large / offset small
#   dw           a door with a window over it (apartments)
#   G  g         the factory's 6 m garage door, written "G g" (two columns)
#
# The factory's ground floor has no large windows: theirs reach down to
# 0.48 m, into the 0.55 m dado band in front of them. Its plain first-floor
# columns 0 and 7 hold the scene's wall lamps, above the sill band and
# clear of the tall windows (alley P19).
#   S            a door opening with no door in it, for the roller shutter
#                the scene puts there (factory, centred small)
#
# A window token followed by * is lit (LIT, above).

WEST = {
    "kit": APARTMENTS,
    "storeys": [
        "ws  .  ds  wl  wl  .   dl  ws  .   wd  do  .   ws  .",
        "ws  wl ws  wl* wl  ws  wd  ws* .   wd  wo  ws  ws* wl",
        "ws* wl ws  wl  wl* ws  wd* ws  .   wd  wo* ws  ws  wl",
    ],
}

EAST = {
    "kit": FACTORY,
    "storeys": [
        ".  G  g  .  S  wm .  ds wm .  G  g  wm .",
        ".  wt wd wt wt wd wt .  wd wt wt wd wt wt",
        "wt wt wd wt wt* wd wt wt wd* wt wt wd wt wt",
        "wt wt wd wt wt wd wt wt wd wt wt* wd wt wt",
    ],
}

# Which kit modules make each token, by kit: the wall module, the piece
# that fills its hole (if any), and the ground-floor dado band under it.
MODULES = {
    APARTMENTS: {
        ".": ("wall_standard_standard", None, "dado_standard_standard"),
        # The apartments' windows have a panelled apron down to the storey's
        # floor, which on the ground floor stands in the dado band's place:
        # a plain dado behind it shows through its recessed panels and
        # z-fights (alley P19). The dado cut for the door of the same width
        # leaves a gap the apron fits.
        "ws": ("wall_window_centered_small", "window_centered_small", "dado_door_centered_small"),
        "wl": ("wall_window_centered_large", "window_centered_large", "dado_door_centered_large"),
        "wd": ("wall_window_centered_double", "window_centered_double", "dado_door_window_small"),
        "wo": ("wall_window_offset_small", "window_offset_small", "dado_door_offset_small"),
        "ds": ("wall_door_centered_small", "door_centered_small", "dado_door_centered_small"),
        "dl": ("wall_door_centered_large", "door_centered_large", "dado_door_centered_large"),
        "do": ("wall_door_offset_small", "door_offset_small", "dado_door_offset_small"),
        "dw": ("wall_door_window_small", "door_window_small", "dado_door_window_small"),
    },
    FACTORY: {
        ".": ("wall_standard_standard", None, "dado_standard_standard"),
        "ws": ("wall_window_centered_small", "window_centered_small", "dado_standard_standard"),
        "wl": ("wall_window_centered_large", "window_centered_large", "dado_standard_standard"),
        "wm": ("wall_window_centered_medium", "window_centered_medium", "dado_standard_standard"),
        "wd": ("wall_window_centered_double", "window_centered_double", "dado_standard_standard"),
        "wt": ("wall_window_tall_large", "window_tall_large", "dado_standard_standard"),
        "ds": ("wall_door_centered_small", "door_centered_small", "dado_door_centered_small"),
        "S": ("wall_door_centered_small", None, "dado_door_centered_small"),
        "G": ("wall_door_garage_door", "door_garage_door", "dado_garage_door"),
    },
}

# The trim along the top of each wall, from the roofline up.
TOP = {
    APARTMENTS: [("cornice_standard_standard", 0.0), ("crown_standard_standard", 0.2)],
    FACTORY: [("cornice01_standard_standard", 0.0), ("crown_standard_standard", 0.15)],
}

# A band between storeys (the factory's thin sill-course), or none.
BAND = {APARTMENTS: None, FACTORY: "cornice03_standard_standard"}

# Unlit windows' glass is darker than the scan's: its base color, a dusty
# grey film (albedo ~0.3), reads as a pale sheet even blended over a dark
# room. This factor darkens the film's diffuse only; the glass's
# reflections stay as they are. A look value, for the M1 play-test.
UNLIT_GLASS = [0.4, 0.4, 0.4]

# Glass materials (alpha_mode = "blend" from the import, drawn as the glass
# over a dark room, ADR-0048): lit windows glow, unlit ones are darkened.
GLASS = ("glass", "windows_glass")


# ---------------------------------------------------------------------------


def import_kit(kit):
    # The fetch's repaired copy, with the glass's alpha map merged back in
    # (tools/asset-fetch/polyhaven.py's restore_alpha, alley P5).
    path = os.path.join(CACHE, kit, "1k", f"{kit}.alpha.gltf")
    r = subprocess.run(
        [ENGINE, "import", path, "--assets-dir", ASSETS, "--format", "json"],
        capture_output=True,
        text=True,
    )
    if r.returncode != 0:
        sys.exit(f"error: importing {path}: {r.stderr.strip()}")
    entities = tomllib.loads(json.loads(r.stdout)["fragment"])["entity"]
    with open(path) as f:
        gltf = json.load(f)
    return gltf, entities


def mesh_primitives(gltf):
    """(node name, translation, material name) per primitive, in the order
    `engine import` emits them: the default scene's nodes depth-first, each
    node's primitives in order. The kits' nodes are flat and translated
    only, which this relies on (and checks)."""
    out = []

    def walk(index):
        node = gltf["nodes"][index]
        if "rotation" in node or "scale" in node or "matrix" in node:
            sys.exit(f"error: node {node.get('name')} isn't translation-only")
        if "mesh" in node:
            for prim in gltf["meshes"][node["mesh"]]["primitives"]:
                material = gltf["materials"][prim["material"]]["name"]
                out.append((node["name"], node.get("translation", [0, 0, 0]), material))
        for child in node.get("children", []):
            if node.get("translation"):
                sys.exit(f"error: node {node.get('name')} has translated children")
            walk(child)

    scene = gltf["scenes"][gltf.get("scene", 0)]
    for root in scene["nodes"]:
        walk(root)
    return out


def modules(kit):
    """Module name -> [(material suffix, translation, MeshRef, Material)],
    from the first copy of each module in the catalogue."""
    gltf, entities = import_kit(kit)
    prims = mesh_primitives(gltf)
    if len(prims) != len(entities):
        sys.exit(f"error: {kit}: {len(prims)} primitives but {len(entities)} imported parts")
    copies = {}
    for (node, translation, material), entity in zip(prims, entities):
        base = re.sub(r"_\d+$", "", node)
        copies.setdefault(base, {}).setdefault(node, []).append(
            (material[len(kit) + 1 :], translation, entity["components"])
        )
    return {base: nodes[min(nodes)] for base, nodes in copies.items()}


def fmt(value):
    if isinstance(value, bool):
        return "true" if value else "false"
    if isinstance(value, (int, float)):
        return f"{float(value):.6g}" if float(value) != int(value) else f"{float(value):.1f}"
    if isinstance(value, str):
        return f'"{value}"'
    if isinstance(value, list):
        return "[" + ", ".join(fmt(v) for v in value) + "]"
    if isinstance(value, dict):
        return "{ " + ", ".join(f"{k} = {fmt(v)}" for k, v in value.items()) + " }"
    raise TypeError(value)


class Prefab:
    def __init__(self, name, kit_modules):
        self.name = name
        self.kit = kit_modules
        self.lines = []
        self.count = 0

    def place(self, module, at, label, lit=False, scale=(1.0, 1.0, 1.0)):
        """Every part of `module`, its bottom-right corner at `at`."""
        for suffix, t, components in self.kit[module]:
            position = [at[i] - scale[i] * t[i] for i in range(3)]
            material = dict(components["Material"])
            # The kits' glTFs say doubleSided (Blender's default), which
            # import passes on (ADR-0049). The walls are only ever seen
            # from the alley, so they keep back-face culling.
            material.pop("double_sided", None)
            if "metallic_roughness_texture" in material:
                material["occlusion_texture"] = material["metallic_roughness_texture"]
            if suffix in GLASS:
                if lit:
                    material["emissive"] = LIT
                else:
                    material["color"] = UNLIT_GLASS
            # The walls are one-sided shells facing into the alley, with no
            # backs. The moon (from the south-west) sees the west wall's
            # back, so every piece casts from both sides (ADR-0053, alley
            # P31); seen and lit, it stays one-sided.
            mesh_ref = dict(components["MeshRef"])
            mesh_ref["two_sided_shadow"] = True
            transform = {"position": [round(p, 4) for p in position]}
            if scale != (1.0, 1.0, 1.0):
                transform["scale"] = list(scale)
            self.lines += [
                "",
                f"[[prefab.{self.name}.part]]",
                f'name = "{label}_{suffix}"',
                f"components.Transform = {fmt(transform)}",
                f"components.MeshRef = {fmt(mesh_ref)}",
                f"components.Material = {fmt(material)}",
            ]
            self.count += 1

    def collider(self, half_extents, offset):
        self.lines += [
            "",
            f"[[prefab.{self.name}.part]]",
            'name = "collider"',
            'components.RigidBody = { body_type = "fixed" }',
            "components.Collider = "
            + fmt({"shape": {"kind": "box", "half_extents": half_extents}, "offset": offset}),
        ]


def facade(name, layout, kits):
    kit = layout["kit"]
    prefab = Prefab(name, kits[kit])
    table = MODULES[kit]
    storeys = [row.split() for row in layout["storeys"]]
    columns = len(storeys[0])
    for floor, row in enumerate(storeys):
        if len(row) != columns:
            sys.exit(f"error: {name}: storey {floor} has {len(row)} columns, not {columns}")
        y = floor * STOREY
        for col, token in enumerate(row):
            lit = token.endswith("*")
            token = token.rstrip("*")
            if token == "g":
                continue  # the right half of a garage door
            wall, fill, dado = table[token]
            width = 6 if token == "G" else 3
            x = 3 * col + width
            label = f"f{floor}c{col:02}"
            prefab.place(wall, (x, y, 0), f"{label}_wall")
            if fill:
                prefab.place(fill, (x, y, 0), f"{label}_{token.lower()}", lit=lit)
            if floor == 0:
                prefab.place(dado, (x, y, 0), f"{label}_dado")
            elif BAND[kit]:
                prefab.place(BAND[kit], (x, y, 0), f"{label}_band")
    roof = len(storeys) * STOREY
    for col in range(columns):
        for module, dy in TOP[kit]:
            prefab.place(module, (3 * col + 3, roof + dy, 0), f"top_c{col:02}_{module.split('_')[0]}")
    length = 3 * columns
    # One box behind the whole front: the walls' faces are at z = 0, and
    # sills and doors stand a few cm proud of it.
    prefab.collider([length / 2, roof / 2, 0.25], [length / 2, roof / 2, -0.2])
    return prefab, length, roof


def end_wall(kits):
    """The alley's far end: a 3 m brick wall across its 6 m width with the
    iron gate's 2.95 m opening in the middle, so two 1.5 m pieces of the
    factory's plain wall (squeezed to half width) and its crown on top."""
    prefab = Prefab("end_wall", kits[FACTORY])
    half = 0.5
    for side, x in (("left", 1.5), ("right", 6.0)):
        prefab.place("wall_standard_standard", (x, 0, 0), f"{side}_wall", scale=(half, 1.0, 1.0))
        prefab.place("dado_standard_standard", (x, 0, 0), f"{side}_dado", scale=(half, 1.0, 1.0))
        prefab.place("crown_standard_standard", (x, 3.0, 0), f"{side}_crown", scale=(half, 1.0, 1.0))
    # The opening's lintel: the wall's crown carried across the gate.
    prefab.place("crown_standard_standard", (4.5, 3.0, 0), "lintel_crown")
    for side, x in (("left", 0.75), ("right", 5.25)):
        prefab.lines += [
            "",
            f"[[prefab.end_wall.part]]",
            f'name = "{side}_collider"',
            'components.RigidBody = { body_type = "fixed" }',
            "components.Collider = "
            + fmt({"shape": {"kind": "box", "half_extents": [0.75, 1.6, 0.25]}, "offset": [x, 1.6, -0.2]}),
        ]
    return prefab


def main():
    if not os.path.exists(ENGINE):
        sys.exit(f"error: {ENGINE} not found; cargo build -p engine-cli --bin engine")
    kits = {kit: modules(kit) for kit in (APARTMENTS, FACTORY)}
    west, west_len, west_h = facade("west_facade", WEST, kits)
    east, east_len, east_h = facade("east_facade", EAST, kits)
    end = end_wall(kits)
    header = f"""# GENERATED by games/alley/assets-src/facades.py from Poly Haven's
# modular facade kits; edit the layout tables there and re-run it, not
# this file.
#
# Three prefabs, each a whole wall built from kit modules (one part per
# module piece and material) plus a box collider part:
#
# - west_facade: {APARTMENTS}, {west_len} m long, {len(WEST['storeys'])} storeys ({west_h:g} m to the roofline), {west.count} parts.
# - east_facade: {FACTORY}, {east_len} m long, {len(EAST['storeys'])} storeys ({east_h:g} m to the roofline), {east.count} parts.
# - end_wall: a 6 m brick wall, 3 m tall, with a 3 m opening for the gate.
#
# Each wall's front faces +Z and runs along +X from x = 0, ground at
# y = 0; place it with one Transform. Lit windows' glass is emissive.
# Every material's ARM map is its occlusion map too (ADR-0043). The walls
# have no backs, so every piece casts shadows from both sides
# (`two_sided_shadow`, ADR-0053): the moon behind the west wall is blocked.
"""
    body = "\n".join(west.lines + east.lines + end.lines)
    with open(OUT, "w") as f:
        f.write(header + body + "\n")
    print(json.dumps({"out": OUT, "west_parts": west.count, "east_parts": east.count, "end_parts": end.count}))


if __name__ == "__main__":
    main()
