"""`[asset.patch]` hook for Poly Haven's `fir_tree_01` (CC0): gives fir c's
trunk back its UVs and its own bark (trail P12).

In the .blend each trunk's material mixes two shaders by a vertex color:
the trunk's own maps through its `UVMap`, and the shared branch bark
through object coordinates (a Mapping node scaled 1.4). Blender's glTF
exporter keeps one input of a Mix Shader, the one linked first. For
trunks a and b that's the trunk's maps; for trunk c, whose links were
made in the other order, it's the branch bark. So Poly Haven's glTF gives
trunk c the bark texture through a texture transform (scale 1.4, offset
-0.4) and, since nothing it exports reads the UV map, no TEXCOORD_0: every
vertex samples the texture at one point, and the trunk is flat dark grey.

This runs in Blender with the .blend open and the glTF given:

    blender -b --factory-startup fir_tree_01.blend --python-exit-code 1 \\
        --python fir_tree_01.py -- <in.gltf> --out <out.gltf>

It reads trunk c's UVs from the .blend's `fir_tree_01_c_LOD0` (the faces
with the `fir_tree_01_trunk_c` material), matches each of the glTF
primitive's triangles to the face it came from by the positions of its
corners, and writes them as the primitive's TEXCOORD_0 in a buffer of its
own. The material becomes trunk a's with trunk c's maps (Poly Haven's
`trunk_c_diff`, `_arm` and `_nor_gl` JPEGs, which polyhaven.py fetches
into textures/), as trunks a and b have. Nothing else in the file changes,
so every other mesh imports to the same hashes.
"""

import argparse
import json
import os
import sys

import bpy
import numpy as np

NODE = "fir_tree_01_c_LOD0"
TRUNK = "fir_tree_01_trunk_c"
LIKE = "fir_tree_01_trunk_a"
# Positions match to a tenth of a millimetre (the glTF's are the .blend's
# floats, axes swapped).
GRID = 1e-4


def parse_args():
    argv = sys.argv[sys.argv.index("--") + 1 :]
    p = argparse.ArgumentParser(prog="fir_tree_01.py")
    p.add_argument("gltf")
    p.add_argument("--out", required=True)
    return p.parse_args(argv)


def fail(message):
    raise SystemExit(f"error: fir_tree_01 hook: {message}")


COMPONENTS = {5121: np.uint8, 5123: np.uint16, 5125: np.uint32, 5126: np.float32}
WIDTH = {"SCALAR": 1, "VEC2": 2, "VEC3": 3}


def read_accessor(gltf, buffers, index):
    acc = gltf["accessors"][index]
    view = gltf["bufferViews"][acc["bufferView"]]
    if "byteStride" in view:
        fail(f"accessor {index} is interleaved")
    dtype = COMPONENTS[acc["componentType"]]
    width = WIDTH[acc["type"]]
    start = view.get("byteOffset", 0) + acc.get("byteOffset", 0)
    data = np.frombuffer(buffers[view["buffer"]], dtype=dtype, count=acc["count"] * width, offset=start)
    return data.reshape(acc["count"], width) if width > 1 else data


def blend_corners():
    """Trunk c's faces in the .blend: for each, its vertices' glTF-space
    positions (Blender's x, z, -y) keyed to the grid, with each corner's
    UV in glTF's convention (v flipped)."""
    obj = bpy.data.objects.get(NODE)
    if obj is None or obj.type != "MESH":
        fail(f"no mesh object {NODE} in the .blend")
    me = obj.data
    names = [m.name if m else None for m in me.materials]
    if TRUNK not in names:
        fail(f"{NODE} has no {TRUNK} material")
    slot = names.index(TRUNK)
    attr = me.attributes.get("UVMap")
    if attr is None or attr.domain != "CORNER":
        fail(f"{NODE} has no per-corner UVMap attribute")
    width = 3 if attr.data_type == "FLOAT_VECTOR" else 2
    uv = np.zeros(len(me.loops) * width, dtype=np.float32)
    attr.data.foreach_get("vector", uv)
    uv = uv.reshape(-1, width)[:, :2]
    co = np.zeros(len(me.vertices) * 3, dtype=np.float32)
    me.vertices.foreach_get("co", co)
    co = co.reshape(-1, 3)
    keys = [tuple(k) for k in np.round(np.stack([co[:, 0], co[:, 2], -co[:, 1]], 1) / GRID).astype(np.int64)]
    faces = []
    for poly in me.polygons:
        if poly.material_index != slot:
            continue
        corners = {}
        for li in poly.loop_indices:
            u, v = uv[li]
            corners[keys[me.loops[li].vertex_index]] = (float(u), 1.0 - float(v))
        faces.append(corners)
    return faces


def trunk_uvs(gltf, buffers, prim):
    """TEXCOORD_0 for the glTF's trunk primitive, from the .blend."""
    positions = read_accessor(gltf, buffers, prim["attributes"]["POSITION"])
    indices = read_accessor(gltf, buffers, prim["indices"]).reshape(-1, 3)
    vkeys = [tuple(k) for k in np.round(positions / GRID).astype(np.int64)]
    faces = blend_corners()
    by_key = {}
    for f, corners in enumerate(faces):
        for key in corners:
            by_key.setdefault(key, []).append(f)
    out = np.full((len(positions), 2), np.nan, dtype=np.float64)
    for tri in indices:
        tkeys = [vkeys[i] for i in tri]
        found = set(by_key.get(tkeys[0], []))
        for key in tkeys[1:]:
            found &= set(by_key.get(key, []))
        if not found:
            fail(f"a triangle of {TRUNK} matches no face in the .blend")
        uvs = [faces[f] for f in sorted(found)]
        # Faces sharing all three corners (never, on a trunk) must agree.
        for corners in uvs[1:]:
            if any(np.abs(np.subtract(corners[k], uvs[0][k])).max() > 1e-5 for k in tkeys):
                fail(f"a triangle of {TRUNK} matches faces with different UVs")
        for i, key in zip(tri, tkeys):
            uv = uvs[0][key]
            if not np.isnan(out[i, 0]) and np.abs(out[i] - uv).max() > 1e-5:
                fail(f"vertex {i} of {TRUNK} has two UVs (a seam the glTF didn't split)")
            out[i] = uv
    if np.isnan(out).any():
        fail(f"{int(np.isnan(out[:, 0]).sum())} vertices of {TRUNK} are in no triangle")
    return out.astype(np.float32)


def main():
    args = parse_args()
    with open(args.gltf) as f:
        gltf = json.load(f)
    base = os.path.dirname(os.path.abspath(args.gltf))
    buffers = []
    for b in gltf["buffers"]:
        with open(os.path.join(base, b["uri"]), "rb") as f:
            buffers.append(f.read())

    materials = {m["name"]: i for i, m in enumerate(gltf["materials"])}
    node = next((n for n in gltf["nodes"] if n.get("name") == NODE), None)
    if node is None or TRUNK not in materials or LIKE not in materials:
        fail(f"the glTF has no {NODE} node, or no {TRUNK} or {LIKE} material")
    prims = [p for p in gltf["meshes"][node["mesh"]]["primitives"] if p.get("material") == materials[TRUNK]]
    if len(prims) != 1:
        fail(f"{NODE} has {len(prims)} {TRUNK} primitives, not 1")
    prim = prims[0]
    if "TEXCOORD_0" in prim["attributes"]:
        fail(f"{TRUNK} already has TEXCOORD_0: Poly Haven's file changed, so check whether it still needs this")

    uvs = trunk_uvs(gltf, buffers, prim)
    out_dir = os.path.dirname(os.path.abspath(args.out))
    bin_name = os.path.splitext(os.path.basename(args.out))[0] + ".bin"
    with open(os.path.join(out_dir, bin_name), "wb") as f:
        f.write(uvs.tobytes())
    gltf["buffers"].append({"byteLength": uvs.nbytes, "uri": bin_name})
    gltf["bufferViews"].append({"buffer": len(gltf["buffers"]) - 1, "byteLength": uvs.nbytes, "byteOffset": 0, "target": 34962})
    gltf["accessors"].append({
        "bufferView": len(gltf["bufferViews"]) - 1,
        "componentType": 5126,
        "count": len(uvs),
        "type": "VEC2",
        "min": uvs.min(0).tolist(),
        "max": uvs.max(0).tolist(),
    })
    prim["attributes"]["TEXCOORD_0"] = len(gltf["accessors"]) - 1

    # Trunk a's material, with trunk c's maps: new images and textures
    # alongside trunk a's, which keeps its own.
    like = gltf["materials"][materials[LIKE]]
    material = json.loads(json.dumps(like))
    material["name"] = TRUNK
    for info in (material["normalTexture"], material["pbrMetallicRoughness"]["baseColorTexture"],
                 material["pbrMetallicRoughness"]["metallicRoughnessTexture"]):
        texture = gltf["textures"][info["index"]]
        image = gltf["images"][texture["source"]]
        uri = image["uri"].replace("trunk_a", "trunk_c")
        if uri == image["uri"] or not os.path.isfile(os.path.join(base, uri)):
            fail(f"no {uri} beside the glTF (polyhaven.py fetches [asset.patch] maps)")
        gltf["images"].append(dict(image, name=image["name"].replace("trunk_a", "trunk_c"), uri=uri))
        gltf["textures"].append(dict(texture, source=len(gltf["images"]) - 1))
        info["index"] = len(gltf["textures"]) - 1
    gltf["materials"][materials[TRUNK]] = material

    with open(args.out, "w") as f:
        json.dump(gltf, f, indent=2)
    print(f"{TRUNK}: {len(uvs)} UVs from the .blend, u {uvs[:, 0].min():.3f}..{uvs[:, 0].max():.3f}, v {uvs[:, 1].min():.3f}..{uvs[:, 1].max():.3f}")


main()
