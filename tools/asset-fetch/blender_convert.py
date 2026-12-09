"""Converts a model Blender can open (.blend, .fbx, .obj, .glb/.gltf) to a
glTF the engine imports, in headless Blender. Dev-side tooling (ADR-0009,
ADR-0061), not engine code: Blender is a developer's tool, never a
dependency of the engine or a game.

    blender -b --factory-startup --python tools/asset-fetch/blender_convert.py -- \\
        <input> --out <file.gltf|file.glb> [--hook <script.py> [--hook-args <json>]]

Writes `<file.gltf>` with its `.bin` and textures beside it (glTF
separate), or one `<file.glb>` holding everything, +Y up, modifiers
applied, skins and every animation exported: each NLA track (or, with none, each action) becomes one glTF animation
named after it, which `engine import` stores as one clip each.

`--hook` is a Python file defining `apply(context)`, run on the opened
scene before export. It's where an asset's own fixes live: a rig rebuilt
from vertex groups, clips authored, a material simplified. With
`--hook-args`, a JSON object, it's called as `apply(context, args)`
instead (`direct.py` passes an entry's `[asset.convert.args]` this way,
with `dir`, the directory its files were fetched to). A hook may set
`context.scene["weft_export"]` to a dict of extra exporter options.

`tools/asset-fetch/polyhaven.py` runs this for a manifest entry with an
`[asset.convert]` table; it can also be run by hand.
"""

import argparse
import importlib.util
import json
import os
import sys

import bpy


def parse_args(argv):
    argv = argv[argv.index("--") + 1 :] if "--" in argv else []
    p = argparse.ArgumentParser(prog="blender_convert.py")
    p.add_argument("input")
    p.add_argument("--out", required=True, help="the .gltf (or .glb) to write")
    p.add_argument("--hook", help="a Python file defining apply(context)")
    p.add_argument("--hook-args", help="a JSON object: the hook is called as apply(context, args)")
    return p.parse_args(argv)


def open_input(path):
    ext = os.path.splitext(path)[1].lower()
    if ext == ".blend":
        bpy.ops.wm.open_mainfile(filepath=path)
        return
    bpy.ops.wm.read_factory_settings(use_empty=True)
    if ext == ".fbx":
        bpy.ops.import_scene.fbx(filepath=path)
    elif ext == ".obj":
        bpy.ops.wm.obj_import(filepath=path)
    elif ext in (".glb", ".gltf"):
        bpy.ops.import_scene.gltf(filepath=path)
    else:
        raise SystemExit(f"error: {path}: can't convert a '{ext}' file (.blend, .fbx, .obj, .glb, .gltf)")


def run_hook(path, args=None):
    spec = importlib.util.spec_from_file_location("weft_convert_hook", path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    if not hasattr(module, "apply"):
        raise SystemExit(f"error: {path}: a hook defines apply(context)")
    if args is None:
        module.apply(bpy.context)
    else:
        module.apply(bpy.context, json.loads(args))


def export(path):
    os.makedirs(os.path.dirname(os.path.abspath(path)), exist_ok=True)
    scene = bpy.context.scene
    has_nla = any(
        o.animation_data and o.animation_data.nla_tracks for o in scene.objects
    )
    options = dict(
        filepath=path,
        export_format="GLB" if path.lower().endswith(".glb") else "GLTF_SEPARATE",
        export_texture_dir="textures",
        export_yup=True,
        export_apply=True,
        export_skins=True,
        export_animations=True,
        export_animation_mode="NLA_TRACKS" if has_nla else "ACTIONS",
        export_force_sampling=True,
        export_optimize_animation_size=False,
        export_extras=False,
        export_cameras=False,
        export_lights=False,
    )
    options.update(dict(scene.get("weft_export", {})))
    bpy.ops.export_scene.gltf(**options)


def main():
    args = parse_args(sys.argv)
    open_input(os.path.abspath(args.input))
    if args.hook:
        run_hook(os.path.abspath(args.hook), args.hook_args)
    export(os.path.abspath(args.out))


if __name__ == "__main__":
    main()
