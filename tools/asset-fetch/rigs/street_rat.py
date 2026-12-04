"""`blender_convert.py` hook for Poly Haven's `street_rat` (CC0, Sean
Buckley): rebuilds the rig the published files lost and authors the rat's
clips (ADR-0061).

What Poly Haven ships: the glTF and the FBX have neither an armature nor
skin weights, and the .blend has no armature either, but its mesh still
carries the Rigify deform weights (186 `DEF-*` vertex groups) of the rig
it was skinned to. No clip exists in any format. So this hook:

- merges those groups into a 17-joint skeleton a rat at alley distance
  needs (pelvis, spine, chest, neck, head with the whole face, four tail
  joints, and per side a thigh, a hind paw, a shoulder and a fore paw), at
  most four influences a vertex, normalized;
- puts each joint where its group meets its parent's (the centroid of the
  vertices both weigh, by the smaller weight), so the joints land at the
  hips, shoulders, wrists and along the tail without a hand-placed rig;
- authors two looping clips, procedurally, in place (no root motion; the
  game moves the rat): `scurry`, a 0.3 s half-bound stride, and `sniff`, a
  2 s idle of head and whisker-height twitches and a slow tail sway;
- drops the fur particles and the subdivision (the base mesh is 14k
  triangles, plenty for a rat), and rebuilds the material as a plain
  Principled BSDF from the .blend's own diffuse, roughness and normal maps,
  so the glTF exporter writes it as metallic-roughness.

Blender coordinates: the rat faces -Y, +Z is up, +X is its left. The
exporter turns that into glTF's +Y up with the rat facing +Z.
"""

import math

import bpy
from mathutils import Matrix, Quaternion, Vector

FPS = 60
SCURRY_FRAMES = 18  # 0.3 s a stride
SNIFF_FRAMES = 120  # 2 s

FACE = ("lid", "ear", "temple", "forehead", "brow", "cheek", "nose", "lip", "chin", "tongue", "jaw")

# (joint, parent), parents first.
JOINTS = [
    ("pelvis", None),
    ("spine", "pelvis"),
    ("chest", "spine"),
    ("neck", "chest"),
    ("head", "neck"),
    ("tail_1", "pelvis"),
    ("tail_2", "tail_1"),
    ("tail_3", "tail_2"),
    ("tail_4", "tail_3"),
    ("thigh_L", "pelvis"),
    ("hind_paw_L", "thigh_L"),
    ("thigh_R", "pelvis"),
    ("hind_paw_R", "thigh_R"),
    ("shoulder_L", "chest"),
    ("fore_paw_L", "shoulder_L"),
    ("shoulder_R", "chest"),
    ("fore_paw_R", "shoulder_R"),
]


def joint_of(group):
    """The joint a Rigify `DEF-*` group merges into, or None for a group
    that isn't a deform group. An unknown deform group is an error, so a
    changed upstream rig fails loudly instead of leaving vertices unbound."""
    if not group.startswith("DEF-"):
        return None
    name = group[4:]
    base = name.split(".")[0]
    side = "L" if ".L" in name else "R" if ".R" in name else None
    if base == "spine":
        n = int(name.split(".")[1]) if "." in name else 0
        return ["pelvis", "spine", "chest", "chest", "neck", "head", "head"][n]
    if base in ("pelvis",):
        return "pelvis"
    if base == "belly":
        return "spine"
    if base == "Breast":
        return "chest"
    if base == "tail":
        return f"tail_{int(name.split('.')[1])}"
    if base in FACE:
        return "head"
    if side and base in ("thigh", "shin"):
        return f"thigh_{side}"
    if side and (base == "foot" or base.startswith("r_")):
        return f"hind_paw_{side}"
    if side and base in ("shoulder", "upper_arm", "forearm"):
        return f"shoulder_{side}"
    if side and (base == "hand" or base.startswith("f_")):
        return f"fore_paw_{side}"
    raise SystemExit(f"error: street_rat: no joint for vertex group '{group}'")


def merged_weights(mesh_obj):
    """Per vertex, its four heaviest joints' weights, normalized."""
    names = {g.index: g.name for g in mesh_obj.vertex_groups}
    out = []
    for v in mesh_obj.data.vertices:
        sums = {}
        for g in v.groups:
            joint = joint_of(names[g.group])
            if joint is not None and g.weight > 0:
                sums[joint] = sums.get(joint, 0.0) + g.weight
        if not sums:
            raise SystemExit(f"error: street_rat: vertex {v.index} has no deform weight")
        top = sorted(sums.items(), key=lambda kv: (-kv[1], kv[0]))[:4]
        total = sum(w for _, w in top)
        out.append({j: w / total for j, w in top})
    return out


def joint_heads(mesh_obj, weights):
    """Each joint's position: a root at its own centroid, any other where
    its vertices meet its parent's."""
    co = [v.co.copy() for v in mesh_obj.data.vertices]

    def centroid(weight_of):
        acc, total = Vector(), 0.0
        for i, w in enumerate(weights):
            x = weight_of(w)
            if x > 0:
                acc += co[i] * x
                total += x
        return acc / total if total > 1e-9 else None

    heads = {}
    for joint, parent in JOINTS:
        own = centroid(lambda w, j=joint: w.get(j, 0.0))
        if own is None:
            raise SystemExit(f"error: street_rat: joint '{joint}' weighs no vertex")
        meet = None
        if parent is not None:
            meet = centroid(lambda w, j=joint, p=parent: min(w.get(j, 0.0), w.get(p, 0.0)))
        heads[joint] = meet if meet is not None else own
    centroids = {j: centroid(lambda w, j=j: w.get(j, 0.0)) for j, _ in JOINTS}
    return heads, centroids


def build_armature(mesh_obj, weights):
    heads, centroids = joint_heads(mesh_obj, weights)
    children = {j: [c for c, p in JOINTS if p == j] for j, _ in JOINTS}

    data = bpy.data.armatures.new("rat")
    arm = bpy.data.objects.new("rat", data)
    bpy.context.scene.collection.objects.link(arm)
    bpy.context.view_layer.objects.active = arm
    bpy.ops.object.mode_set(mode="EDIT")
    for joint, parent in JOINTS:
        bone = data.edit_bones.new(joint)
        head = heads[joint]
        # A joint points at its first child (the pelvis at the spine, the
        # chest at the neck); a leaf past its own centroid.
        if children[joint]:
            tail = heads[children[joint][0]]
        else:
            tail = head + 2.0 * (centroids[joint] - head)
        if (tail - head).length < 1e-3:
            tail = head + Vector((0.0, 0.0, 0.004))
        bone.head, bone.tail, bone.roll = head, tail, 0.0
        bone.use_deform = True
        if parent is not None:
            bone.parent = data.edit_bones[parent]
    bpy.ops.object.mode_set(mode="OBJECT")
    for pb in arm.pose.bones:
        pb.rotation_mode = "QUATERNION"
    return arm


def bind(mesh_obj, arm, weights):
    for g in list(mesh_obj.vertex_groups):
        mesh_obj.vertex_groups.remove(g)
    groups = {j: mesh_obj.vertex_groups.new(name=j) for j, _ in JOINTS}
    for i, w in enumerate(weights):
        for joint, x in w.items():
            groups[joint].add([i], x, "REPLACE")
    mesh_obj.parent = arm
    mod = mesh_obj.modifiers.new("rig", "ARMATURE")
    mod.object = arm


def strip_extras(mesh_obj):
    for m in list(mesh_obj.modifiers):
        if m.type in ("PARTICLE_SYSTEM", "SUBSURF"):
            mesh_obj.modifiers.remove(m)
    used = {p.material_index for p in mesh_obj.data.polygons}
    for i in reversed(range(len(mesh_obj.data.materials))):
        if i not in used:
            mesh_obj.data.materials.pop(index=i)


def simplify_material(mesh_obj):
    """A plain Principled BSDF from the .blend's own maps: the diffuse
    (sRGB), the roughness and the OpenGL normal map. The exporter packs
    the roughness into a metallic-roughness texture."""
    mat = mesh_obj.data.materials[0]
    mat.use_backface_culling = True  # a closed mesh: one-sided
    images = {}
    for img in bpy.data.images:
        for key in ("diff", "rough", "nor_gl"):
            if f"_{key}_" in img.filepath:
                images[key] = img
    missing = {"diff", "rough", "nor_gl"} - set(images)
    if missing:
        raise SystemExit(f"error: street_rat: the .blend's textures are missing: {sorted(missing)}")
    nodes, links = mat.node_tree.nodes, mat.node_tree.links
    nodes.clear()
    out = nodes.new("ShaderNodeOutputMaterial")
    bsdf = nodes.new("ShaderNodeBsdfPrincipled")
    links.new(bsdf.outputs["BSDF"], out.inputs["Surface"])
    bsdf.inputs["Metallic"].default_value = 0.0

    def tex(key, colorspace):
        node = nodes.new("ShaderNodeTexImage")
        node.image = images[key]
        node.image.colorspace_settings.name = colorspace
        return node

    links.new(tex("diff", "sRGB").outputs["Color"], bsdf.inputs["Base Color"])
    links.new(tex("rough", "Non-Color").outputs["Color"], bsdf.inputs["Roughness"])
    normal = nodes.new("ShaderNodeNormalMap")
    links.new(tex("nor_gl", "Non-Color").outputs["Color"], normal.inputs["Color"])
    links.new(normal.outputs["Normal"], bsdf.inputs["Normal"])


# --- clips -------------------------------------------------------------

X, Y, Z = Vector((1, 0, 0)), Vector((0, 1, 0)), Vector((0, 0, 1))


def tau(x):
    return 2.0 * math.pi * x


def scurry(p):
    """The scurry's pose at phase `p` in [0, 1): a half-bound, the hind
    legs nearly together and the fore legs half a stride later, the back
    flexing with them, the head held steady against it and the tail
    swinging in a wave from its base. Angles are radians about armature
    axes (+X is the rat's left: a positive angle swings a leg back)."""
    s = lambda phase: math.sin(tau(p + phase))  # noqa: E731
    flex = 0.16 * s(0.1)
    pose = {
        "pelvis": [(X, 0.05 * s(0.35))],
        "spine": [(X, -flex)],
        "chest": [(X, -0.6 * flex)],
        "neck": [(X, 0.9 * flex)],
        "head": [(X, 0.5 * flex), (Z, 0.04 * s(0.0))],
        "thigh_L": [(X, 0.65 * s(0.0))],
        "thigh_R": [(X, 0.65 * s(0.07))],
        "hind_paw_L": [(X, -0.5 * s(0.15) - 0.25)],
        "hind_paw_R": [(X, -0.5 * s(0.22) - 0.25)],
        "shoulder_L": [(X, 0.45 * s(0.5))],
        "shoulder_R": [(X, 0.45 * s(0.58))],
        "fore_paw_L": [(X, -0.45 * s(0.65) - 0.15)],
        "fore_paw_R": [(X, -0.45 * s(0.73) - 0.15)],
    }
    for i in range(1, 5):
        pose[f"tail_{i}"] = [(Z, 0.12 * s(-0.15 * i)), (X, 0.06)]
    # The body rises twice a stride, as each pair of legs pushes off (m).
    bob = Vector((0.0, 0.0, 0.0012 * (1.0 + math.cos(tau(2 * p)))))
    return pose, {"pelvis": bob}


def sniff(t):
    """The idle at `t` seconds in [0, 2): the head turning and dipping to
    sniff, a fast nose twitch on top, the tail sweeping slowly. Every
    frequency is a whole number of cycles in 2 s, so the clip loops."""
    w = lambda cycles, phase=0.0: math.sin(tau(cycles * t / 2.0 + phase))  # noqa: E731
    pose = {
        "neck": [(Z, 0.25 * w(1)), (X, 0.10 * w(2, 0.25) + 0.05)],
        "head": [(Z, 0.10 * w(1, 0.1)), (X, 0.05 * w(14) + 0.08 * w(3))],
        "spine": [(X, 0.015 * w(4))],  # breathing
        "chest": [(X, 0.015 * w(4, 0.1))],
    }
    for i in range(1, 5):
        pose[f"tail_{i}"] = [(Z, 0.10 * w(1, -0.12 * i)), (X, 0.03)]
    return pose, {}


def key_clip(arm, name, frames, pose_at):
    action = bpy.data.actions.new(name)
    arm.animation_data_create()
    arm.animation_data.action = action
    rest = {b.name: b.matrix_local.to_quaternion() for b in arm.data.bones}
    for frame in range(frames + 1):
        # The last frame repeats the first exactly, so the loop is seamless.
        rotations, offsets = pose_at(frame % frames)
        for pb in arm.pose.bones:
            r = rest[pb.name]
            q = Quaternion()
            for axis, angle in rotations.get(pb.name, []):
                q = Quaternion(axis, angle) @ q
            pb.rotation_quaternion = r.inverted() @ q @ r
            pb.location = r.inverted() @ offsets.get(pb.name, Vector())
            pb.keyframe_insert("rotation_quaternion", frame=frame)
            pb.keyframe_insert("location", frame=frame)
    arm.animation_data.action = None
    track = arm.animation_data.nla_tracks.new()
    track.name = name
    track.strips.new(name, 0, action)
    for pb in arm.pose.bones:
        pb.rotation_quaternion = Quaternion()
        pb.location = Vector()


def apply(context):
    scene = context.scene
    scene.render.fps = FPS
    mesh_obj = bpy.data.objects["street_rat"]
    strip_extras(mesh_obj)
    simplify_material(mesh_obj)
    weights = merged_weights(mesh_obj)
    arm = build_armature(mesh_obj, weights)
    bind(mesh_obj, arm, weights)
    key_clip(arm, "scurry", SCURRY_FRAMES, lambda f: scurry(f / SCURRY_FRAMES))
    key_clip(arm, "sniff", SNIFF_FRAMES, lambda f: sniff(f / FPS))
    scene.frame_start, scene.frame_end = 0, SNIFF_FRAMES
