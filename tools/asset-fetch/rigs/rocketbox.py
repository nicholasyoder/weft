"""`blender_convert.py` hook for a Microsoft Rocketbox avatar (MIT) and
clips on its rig: one skinned glTF with every clip as a named animation.

    [asset.convert.args]
    name = "hiker"                       # the mesh node, so the parts' names
    clips = [{ name = "idle", file = "clips/m_idle_neutral_01.max.fbx" }, ...]

`direct.py` passes the args (plus `dir`, where the files were fetched).
Blender opens the avatar's `Export/<name>.fbx` (its hipoly level, 3ds
Max Biped rig `Bip01`) before this runs, with its textures beside it.

What the FBXs are, and what this does about it:

- **Units and axes.** The rig is an armature object `Bip01` scaled 0.01
  (Max's centimetres) and turned -90 degrees about Z, with the mesh under
  it. Both transforms are applied, so the armature object is the identity,
  the joints are in metres and the glTF has no non-joint ancestors. The
  avatar stands with its feet at z = 0 and faces -Y in Blender, which the
  exporter writes as +Z (glTF +Y up): **the character faces +Z**.
- **Weights.** At most four influences a vertex, normalized.
- **Materials.** Max's color, normal (OpenGL convention, checked) and
  specular maps. A Principled BSDF is rebuilt per material with the
  color, the normal map and a roughness map made from the specular map
  (`roughness = ROUGH_MAX - ROUGH_SLOPE * specular`, clamped), no metal.
  The `*_opacity` material (hair, brows, lashes on cards) is a cutout
  (alpha rounded at 0.5: glTF `MASK`), double-sided.
- **Clips.** Rocketbox clips are their own FBXs on the same Biped rig
  (with extra joints the avatar lacks, ignored). Each is imported, and its
  pose is copied onto the avatar's joints frame by frame: every joint's
  rotation relative to its parent, and the pelvis's whole transform, so
  the avatar keeps its own bone lengths. Locomotion is root motion on the
  `Bip01` object, and Rocketbox's `MotionExtractionHelper` holds its
  ground-plane part (x, y and yaw). **The motion is kept on a joint of
  its own** (ADR-0088): a `root` bone is added at the origin under the
  feet as the pelvis's parent (no vertex weights), keyed with the
  helper's motion since the first frame, and the pelvis is keyed relative
  to it. `engine import` takes a clip's root motion from the skeleton's
  first root joint, so it reads exactly the helper's smooth ground track
  and turn, while the pelvis's bob, sway and hip turn stay in the pose.
  A static clip (no helper) leaves `root` at the origin. The hook prints
  each clip's root motion (metres forward and to the left, degrees turned
  left), which the import also reports.
- Each clip is keyed at 30 fps on every frame, linear, as one action on
  its own NLA track named after it, which the exporter writes as one glTF
  animation; `engine import` stores each as a clip, in the args' order
  (the first is the one the fragment's `Animator` plays).
"""

import json
import math
import os

import bpy
import numpy as np
from mathutils import Matrix

FPS = 30
ROUGH_MAX = 0.92
ROUGH_SLOPE = 1.1
ROUGH_MIN = 0.35
# The cards have no specular map, and lie on the scalp's painted hair: its
# roughness, or they shine as pale patches on it.
HAIR_ROUGHNESS = ROUGH_MAX
# The joint the clips' ground motion is keyed on (ADR-0088).
ROOT = "root"


def fail(msg):
    raise SystemExit(f"error: rocketbox: {msg}")


def find_rig():
    arms = [o for o in bpy.data.objects if o.type == "ARMATURE"]
    meshes = [o for o in bpy.data.objects if o.type == "MESH"]
    if len(arms) != 1 or len(meshes) != 1:
        fail(f"expected one armature and one mesh, found {[o.name for o in arms]} and {[o.name for o in meshes]}")
    return arms[0], meshes[0]


def normalize_transforms(arm, mesh):
    """Applies the armature's and the mesh's transforms, so the armature
    object is the identity and its joints are in metres."""
    for o in list(bpy.data.objects):
        if o.type == "EMPTY":  # Biped's `Bip01 Footsteps`
            bpy.data.objects.remove(o)
    if arm.animation_data:
        arm.animation_data_clear()
    world = mesh.matrix_world.copy()
    mesh.parent = None
    mesh.matrix_world = world
    bpy.ops.object.select_all(action="DESELECT")
    for o in (arm, mesh):
        o.select_set(True)
    bpy.context.view_layer.objects.active = arm
    bpy.ops.object.transform_apply(location=True, rotation=True, scale=True)
    mesh.parent = arm
    mesh.matrix_parent_inverse = Matrix()
    add_root(arm)
    for pb in arm.pose.bones:
        pb.rotation_mode = "QUATERNION"
        pb.matrix_basis = Matrix()


def add_root(arm):
    """A `root` bone at the origin, its rest the identity (along +Y, no
    roll), made the parent of the rig's one root (the pelvis): the joint
    the clips' ground motion is keyed on."""
    bpy.ops.object.select_all(action="DESELECT")
    arm.select_set(True)
    bpy.context.view_layer.objects.active = arm
    bpy.ops.object.mode_set(mode="EDIT")
    bones = arm.data.edit_bones
    roots = [b for b in bones if b.parent is None]
    if len(roots) != 1:
        fail(f"expected one root joint, found {[b.name for b in roots]}")
    if ROOT in bones:
        fail(f"the rig already has a bone named {ROOT}")
    root = bones.new(ROOT)
    root.head = (0.0, 0.0, 0.0)
    root.tail = (0.0, 0.1, 0.0)
    root.roll = 0.0
    roots[0].parent = root
    roots[0].use_connect = False
    bpy.ops.object.mode_set(mode="OBJECT")


def limit_weights(mesh):
    bpy.ops.object.select_all(action="DESELECT")
    mesh.select_set(True)
    bpy.context.view_layer.objects.active = mesh
    bpy.ops.object.vertex_group_limit_total(group_select_mode="ALL", limit=4)
    bpy.ops.object.vertex_group_normalize_all(group_select_mode="ALL", lock_active=False)
    for v in mesh.data.vertices:
        if not any(g.weight > 0 for g in v.groups):
            fail(f"vertex {v.index} has no weight")


# --- materials -----------------------------------------------------------


def image_of(mat, suffix):
    for node in mat.node_tree.nodes:
        if node.type == "TEX_IMAGE" and node.image:
            stem = os.path.splitext(os.path.basename(node.image.filepath))[0]
            if stem.endswith(suffix):
                return node.image
    return None


def relink(image, directory):
    """Points an image at the fetched file of the same name: Max wrote its
    own absolute paths into the FBX."""
    path = os.path.join(directory, os.path.basename(image.filepath.replace("\\", "/")))
    if not os.path.isfile(path):
        fail(f"texture {path} wasn't fetched")
    image.filepath = path
    image.reload()
    return image


def roughness_from_specular(spec, name):
    w, h = spec.size
    px = np.empty(w * h * 4, dtype=np.float32)
    spec.pixels.foreach_get(px)
    px = px.reshape(-1, 4)
    s = px[:, :3].mean(axis=1)
    r = np.clip(ROUGH_MAX - ROUGH_SLOPE * s, ROUGH_MIN, ROUGH_MAX)
    out = bpy.data.images.new(name, w, h, alpha=False)
    out.colorspace_settings.name = "Non-Color"
    rgba = np.stack([r, r, r, np.ones_like(r)], axis=1).astype(np.float32)
    out.pixels.foreach_set(rgba.ravel())
    out.pack()
    return out


def bleed_cutout(image, name):
    """The opacity map with every texel that isn't solid given the mean
    color of the solid ones: Max's map is black where it's clear, which
    filtering and mipmaps blend into the strands' edges as a dark fringe."""
    w, h = image.size
    px = np.empty(w * h * 4, dtype=np.float32)
    image.pixels.foreach_get(px)
    px = px.reshape(-1, 4)
    solid = px[:, 3] >= 0.99
    if not solid.any():
        fail(f"{image.name} has no opaque texel")
    mean = px[solid, :3].mean(axis=0)
    px[~solid, :3] = mean
    out = bpy.data.images.new(name, w, h, alpha=True)
    out.colorspace_settings.name = "sRGB"
    out.alpha_mode = "STRAIGHT"
    out.pixels.foreach_set(px.ravel())
    out.pack()
    return out


def rebuild_material(mat, directory):
    """A plain metal-less Principled BSDF the glTF exporter writes as
    metallic-roughness: color (sRGB), an OpenGL normal map, and roughness
    from the specular map or, for the opacity cards, a constant."""
    stem = mat.name
    color = image_of(mat, "_color")
    if color is None:
        fail(f"material {stem} has no color map")
    relink(color, directory)
    color.colorspace_settings.name = "sRGB"
    cutout = stem.endswith("_opacity")
    normal = None if cutout else image_of(mat, "_normal")
    spec = None if cutout else image_of(mat, "_specular")
    if not cutout and (normal is None or spec is None):
        fail(f"material {stem} lacks a normal or specular map")

    nodes, links = mat.node_tree.nodes, mat.node_tree.links
    nodes.clear()
    out = nodes.new("ShaderNodeOutputMaterial")
    bsdf = nodes.new("ShaderNodeBsdfPrincipled")
    links.new(bsdf.outputs["BSDF"], out.inputs["Surface"])
    bsdf.inputs["Metallic"].default_value = 0.0

    def tex(image):
        node = nodes.new("ShaderNodeTexImage")
        node.image = image
        return node

    c = tex(bleed_cutout(color, f"{stem}_color") if cutout else color)
    links.new(c.outputs["Color"], bsdf.inputs["Base Color"])
    if cutout:
        # Alpha rounded is the exporter's sign for alphaMode MASK at 0.5.
        rnd = nodes.new("ShaderNodeMath")
        rnd.operation = "ROUND"
        links.new(c.outputs["Alpha"], rnd.inputs[0])
        links.new(rnd.outputs["Value"], bsdf.inputs["Alpha"])
        bsdf.inputs["Roughness"].default_value = HAIR_ROUGHNESS
        mat.use_backface_culling = False
    else:
        relink(normal, directory).colorspace_settings.name = "Non-Color"
        relink(spec, directory).colorspace_settings.name = "Non-Color"
        nm = nodes.new("ShaderNodeNormalMap")
        links.new(tex(normal).outputs["Color"], nm.inputs["Color"])
        links.new(nm.outputs["Normal"], bsdf.inputs["Normal"])
        rough = tex(roughness_from_specular(spec, f"{stem}_roughness"))
        sep = nodes.new("ShaderNodeSeparateColor")
        links.new(rough.outputs["Color"], sep.inputs["Color"])
        links.new(sep.outputs["Green"], bsdf.inputs["Roughness"])
        mat.use_backface_culling = True


# --- clips ---------------------------------------------------------------


def import_clip(path):
    before = set(bpy.data.objects)
    actions_before = set(bpy.data.actions)
    bpy.ops.import_scene.fbx(filepath=path)
    new = [o for o in bpy.data.objects if o not in before]
    arms = [o for o in new if o.type == "ARMATURE"]
    if len(arms) != 1:
        fail(f"{path}: expected one armature, found {[o.name for o in arms]}")
    helpers = [o for o in new if o.name.startswith("MotionExtractionHelper")]
    meshes = [o for o in new if o.type == "MESH"]
    if meshes:
        fail(f"{path}: a clip file with meshes {[o.name for o in meshes]}")
    return arms[0], (helpers[0] if helpers else None), new, [a for a in bpy.data.actions if a not in actions_before]


def flat(m):
    """A world matrix without its scale (the helper's and rig's 0.01)."""
    loc, rot, _ = m.decompose()
    return Matrix.Translation(loc) @ rot.to_matrix().to_4x4()


def bake_clip(arm, name, path):
    scene = bpy.context.scene
    src, helper, objects, actions = import_clip(path)
    act = src.animation_data.action if src.animation_data else None
    if act is None:
        fail(f"{path}: no animation on its rig")
    start, end = (int(round(x)) for x in act.frame_range)
    missing = [b.name for b in arm.data.bones if b.name != ROOT and b.name not in src.pose.bones]
    if missing:
        fail(f"{path}: the clip's rig lacks joints {missing}")

    bones = list(arm.data.bones)
    rest_local = {}
    for b in bones:
        rest_local[b.name] = (b.parent.matrix_local.inverted() @ b.matrix_local) if b.parent else b.matrix_local.copy()

    scene.frame_set(start)
    h0 = flat(helper.matrix_world) if helper else Matrix()
    frames = list(range(start, end + 1))
    rot = {b.name: [] for b in bones}
    loc = {b.name: [] for b in bones}
    root_motion = []
    for f in frames:
        scene.frame_set(f)
        hf = flat(helper.matrix_world) if helper else Matrix()
        # The helper's motion since the first frame, which `root` carries.
        moved = hf @ h0.inverted()
        strip = moved.inverted()
        root_motion.append((hf.translation - h0.translation, h0.to_quaternion().rotation_difference(hf.to_quaternion())))
        posed = {pb.name: pb.matrix for pb in src.pose.bones}
        for b in bones:
            if b.name == ROOT:
                # Its rest is the identity, so its basis is the motion.
                t, q, _ = moved.decompose()
            elif b.parent is None or b.parent.name == ROOT:
                # The pelvis, into the avatar's armature space (the
                # identity object), relative to `root`: the clip's pose
                # with the helper's ground motion since the first frame
                # taken off, which `root` puts back.
                # The source is in centimetres under a 0.01 object scale,
                # so `world` is in metres; its scale is dropped.
                world = strip @ src.matrix_world @ posed[b.name]
                t, q, _ = (b.matrix_local.inverted() @ world).decompose()
            else:
                local = posed[b.parent.name].inverted() @ posed[b.name]
                q_local = local.to_quaternion()
                rl = rest_local[b.name]
                # Keep the avatar's own bone length: its rest offset, the
                # clip's rotation.
                lnew = Matrix.Translation(rl.translation) @ q_local.to_matrix().to_4x4()
                basis = rl.inverted() @ lnew
                t, q, _ = basis.decompose()
            prev = rot[b.name][-1] if rot[b.name] else None
            if prev is not None and prev.dot(q) < 0:
                q = -q
            rot[b.name].append(q)
            loc[b.name].append(t)

    action = bpy.data.actions.new(name)
    arm.animation_data_create()
    arm.animation_data.action = action
    xs = np.array([f - start for f in frames], dtype=np.float32)
    for b in bones:
        path_rot = f'pose.bones["{b.name}"].rotation_quaternion'
        path_loc = f'pose.bones["{b.name}"].location'
        for i in range(4):
            key(action, arm, path_rot, i, xs, [q[i] for q in rot[b.name]], b.name)
        if b.parent is None or b.parent.name == ROOT:
            for i in range(3):
                key(action, arm, path_loc, i, xs, [t[i] for t in loc[b.name]], b.name)
    arm.animation_data.action = None
    track = arm.animation_data.nla_tracks.new()
    track.name = name
    strip_ = track.strips.new(name, 0, action)
    strip_.extrapolation = "NOTHING"

    for o in objects:
        bpy.data.objects.remove(o)
    for a in actions:
        bpy.data.actions.remove(a)

    # The root motion `root` carries, in the character's terms (it faces -Y in
    # Blender, +X is its left; a left turn is counterclockwise from above,
    # +Y in the engine): metres forward and left, degrees turned left.
    moved, turned = root_motion[-1]
    seconds = (end - start) / FPS
    report = {
        "clip": name,
        "frames": end - start + 1,
        "seconds": round(seconds, 4),
        "forward_m": round(-moved.y, 3) + 0.0,
        "left_m": round(moved.x, 3) + 0.0,
        "turn_left_deg": round(math.degrees(turned.to_euler().z), 1) + 0.0,
    }
    print("rocketbox:", json.dumps(report))
    return end - start


def key(action, arm, data_path, index, xs, ys, group):
    fc = action.fcurve_ensure_for_datablock(arm, data_path, index=index, group_name=group)
    fc.keyframe_points.add(len(xs))
    co = np.empty(2 * len(xs), dtype=np.float32)
    co[0::2] = xs
    co[1::2] = np.asarray(ys, dtype=np.float32)
    fc.keyframe_points.foreach_set("co", co)
    for kp in fc.keyframe_points:
        kp.interpolation = "LINEAR"
    fc.update()


def apply(context, args):
    directory = args["dir"]
    clips = args.get("clips", [])
    if not clips:
        fail("no clips in [asset.convert.args]")
    names = [c["name"] for c in clips]
    if len(set(names)) != len(names):
        fail(f"clip names repeat: {names}")
    scene = context.scene
    scene.render.fps, scene.render.fps_base = FPS, 1.0

    arm, mesh = find_rig()
    normalize_transforms(arm, mesh)
    limit_weights(mesh)
    for mat in mesh.data.materials:
        rebuild_material(mat, directory)
    # Parts are named `<node>_<material>` (ADR-0057): `hiker_body`,
    # `hiker_head`, `hiker_hair`.
    name = args.get("name", "avatar")
    mesh.name = mesh.data.name = name
    for mat in mesh.data.materials:
        part = mat.name.rsplit("_", 1)[-1]
        mat.name = f"{name}_{'hair' if part == 'opacity' else part}"

    longest = 0
    for clip in clips:
        path = os.path.join(directory, clip["file"])
        if not os.path.isfile(path):
            fail(f"clip file {path} wasn't fetched")
        longest = max(longest, bake_clip(arm, clip["name"], path))
    bpy.context.view_layer.objects.active = arm
    for pb in arm.pose.bones:
        pb.matrix_basis = Matrix()
    scene.frame_start, scene.frame_end = 0, longest
