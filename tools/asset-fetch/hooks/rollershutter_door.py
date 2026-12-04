"""`blender_convert.py` hook for Poly Haven's `rollershutter_door` (CC0,
MP): splits each shutter's curtain from its frame, so a game can roll the
curtain up into the roller box while the box and the guide rails stay put
(alley M3's errand, ADR-0059).

Each variant is one mesh: the curtain (a 1.0 x 2.1 m plane with its two
pull handles at the bottom), the guide rails either side, the roller box
over them, and the screws holding them. The curtain's loose parts are the
ones that lie wholly within |x| <= 0.5 m of the shutter's middle; the
rails, the box and their screws all reach past that. The hook separates
those parts into an object named `<variant>_curtain`, which `engine
import` makes a part of that name, and leaves the rest as `<variant>`.
"""

import bmesh
import bpy

# The curtain's half-width (0.5 m) plus a margin under a millimetre: the
# rails start at 0.49 but reach out to 0.54.
HALF_WIDTH = 0.5005


def loose_parts(bm):
    """The mesh's faces grouped into connected parts."""
    seen, parts = set(), []
    for face in bm.faces:
        if face.index in seen:
            continue
        part, stack = [], [face]
        seen.add(face.index)
        while stack:
            f = stack.pop()
            part.append(f)
            for edge in f.edges:
                for other in edge.link_faces:
                    if other.index not in seen:
                        seen.add(other.index)
                        stack.append(other)
        parts.append(part)
    return parts


def split_curtain(obj):
    bpy.ops.object.mode_set(mode="OBJECT")
    bpy.ops.object.select_all(action="DESELECT")
    obj.select_set(True)
    bpy.context.view_layer.objects.active = obj
    bpy.ops.object.mode_set(mode="EDIT")
    bm = bmesh.from_edit_mesh(obj.data)
    bm.faces.ensure_lookup_table()
    for f in bm.faces:
        f.select_set(False)
    curtain = 0
    for part in loose_parts(bm):
        if all(abs(v.co.x) <= HALF_WIDTH for f in part for v in f.verts):
            for f in part:
                f.select_set(True)
            curtain += len(part)
    if curtain == 0 or curtain == len(bm.faces):
        raise SystemExit(f"error: {obj.name}: found {curtain} of {len(bm.faces)} faces in the curtain")
    bmesh.update_edit_mesh(obj.data)
    bpy.ops.mesh.separate(type="SELECTED")
    bpy.ops.object.mode_set(mode="OBJECT")
    new = [o for o in bpy.context.selected_objects if o is not obj]
    if len(new) != 1:
        raise SystemExit(f"error: {obj.name}: separating the curtain made {len(new)} objects")
    new[0].name = f"{obj.name}_curtain"
    new[0].data.name = f"{obj.data.name}_curtain"


def apply(context):
    shutters = sorted(o.name for o in context.scene.objects if o.type == "MESH")
    if shutters != ["rollershutter_door", "rollershutter_door_graffiti"]:
        raise SystemExit(f"error: expected the two shutter variants, found {shutters}")
    for name in shutters:
        split_curtain(context.scene.objects[name])
