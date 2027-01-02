use std::collections::{HashMap, HashSet};
use std::path::Path;

use glam::{Mat3, Mat4, Quat, Vec3};

use crate::animation::{AnimationClip, GroundMotion, JointTrack, Keyframes, RootMotion};
use crate::error::AssetError;
use crate::kept::KeptPoses;
use crate::mesh::{self, MeshData};
use crate::skeleton::{Joint, Skeleton, Trs};
use crate::skin::{self, SkinData};
use crate::store::{self, AssetStore};
use crate::tangent::{self, TangentData};
use crate::texture_filter::TextureKind;
use crate::texture_import::{store_texture_bytes, StoredTexture, TextureStoring};

/// One imported mesh+material pair, ready to emit as its own scene-text-
/// file entity. A glTF file with several mesh nodes and/or several
/// primitives per mesh imports as several `ImportedPart`s (see ADR-0020) —
/// there is no parent/child transform component in this engine yet, so
/// each part's transform is the *whole file's* mesh-local-to-model-root
/// transform baked into its vertex data (same baking ADR-0005 already does
/// for the single-mesh case), and a scene author places the group by
/// giving every part's entity the same `Transform`.
#[derive(Debug)]
pub struct ImportedPart {
    /// The part's name, unique within the file (ADR-0057): its node's
    /// `node` label, plus `_<primitive>` when the node's mesh has more
    /// than one primitive. What `engine import` names the part's entity.
    pub name: String,
    /// The part's node's label, unique among the file's mesh nodes: the
    /// node's name, else its mesh's, else `node_<index>`, sanitized to
    /// `[A-Za-z0-9_-]` (ADR-0057). Every primitive of one node shares it.
    pub node: String,
    /// The primitive's label within its node, only when the node's mesh
    /// has more than one primitive: its material's name (less the prefix
    /// every material name in the file shares), else `primitive_<i>`,
    /// sanitized and unique within the node (ADR-0057).
    pub primitive: Option<String>,
    /// The glTF node's index, and its name, its mesh's and its material's,
    /// as the file spells them.
    pub node_index: usize,
    pub node_name: Option<String>,
    pub mesh_name: Option<String>,
    pub material_name: Option<String>,
    /// The node's accumulated world transform in the file. Baked into the
    /// mesh in [`MeshSpace::Model`] (an unskinned mesh), not in
    /// [`MeshSpace::Node`].
    pub node_transform: NodeTransform,
    /// The stored mesh's axis-aligned bounds, in the space its vertices
    /// were stored in.
    pub bounds: Bounds,
    pub mesh_hash: String,
    pub base_color: [f32; 3],
    pub texture_hash: Option<String>,
    pub metallic_factor: f32,
    pub roughness_factor: f32,
    pub metallic_roughness_texture_hash: Option<String>,
    pub normal_texture_hash: Option<String>,
    pub normal_scale: f32,
    /// Linear emissive radiance (ADR-0037): glTF's `emissiveFactor` times
    /// `KHR_materials_emissive_strength`'s `emissiveStrength` (1 when the
    /// extension is absent), so it may exceed 1. `[0, 0, 0]` when the
    /// material doesn't emit.
    pub emissive: [f32; 3],
    /// Content hash of glTF's `emissiveTexture` (sRGB), which multiplies
    /// `emissive` per-pixel.
    pub emissive_texture_hash: Option<String>,
    /// Content hash of glTF's `occlusionTexture` (ADR-0043), whose R
    /// channel darkens indirect light. Often the same image as the
    /// metallic-roughness texture (an ORM map), which stores to the same
    /// hash.
    pub occlusion_texture_hash: Option<String>,
    /// glTF's `occlusionTexture.strength` (1 when there's no texture).
    pub occlusion_strength: f32,
    /// glTF's `alphaMode` (ADR-0048).
    pub alpha_mode: AlphaMode,
    /// `baseColorFactor`'s alpha, which multiplies the base color
    /// texture's own alpha (stored with it, RGBA).
    pub alpha: f32,
    /// glTF's `alphaCutoff`: 0.5 unless the file says otherwise. glTF only
    /// defines it for `MASK`.
    pub alpha_cutoff: f32,
    /// The material's one UV transform (ADR-0049), from
    /// `KHR_texture_transform`: every texture it uses carries the same
    /// one, or none. The identity without the extension.
    pub uv_transform: UvTransform,
    /// glTF's `doubleSided` (ADR-0049): no back-face culling, and back
    /// faces lit with their normal reversed.
    pub double_sided: bool,
    pub tangent_hash: Option<String>,
    /// Content hash of this part's own `engine_assets::skin::SkinData` —
    /// `Some` only for a primitive under a mesh node on the file's one skin
    /// (see ADR-0015/ADR-0020). Skin data is per-primitive (JOINTS_0/
    /// WEIGHTS_0 are vertex attributes), unlike `skeleton_hash`/`clip_hash`
    /// on `ImportedAsset`, which are shared by every skinned part.
    pub skin_hash: Option<String>,
    /// The stored mesh's triangle count.
    pub triangles: usize,
    /// How many of the file's triangles the import left out: each the
    /// other side of a card modelled twice over, in a double-sided
    /// material (ADR-0104).
    pub dropped_twins: usize,
    /// Its levels of detail (ADR-0068), finest first, when the import
    /// asked for them ([`GltfImportOptions::lod`]) and the mesh is big
    /// enough to have any.
    pub lods: Vec<ImportedLod>,
    /// The sphere the renderer measures the part's screen size by, in the
    /// stored mesh's space: its group's (the whole file's, or in a kit its
    /// node's; for a skinned part, every skinned part's, ADR-0102), so
    /// every part of the group switches levels together.
    /// `Some` exactly when `lods` isn't empty.
    pub lod_sphere: Option<LodSphere>,
    /// The impostor that stands in for the part's whole group below a
    /// screen size (ADR-0069): the last level of every part in a group
    /// big enough to bake one. The group's first part draws the baked
    /// atlases; the others draw nothing there.
    pub impostor: Option<PartImpostor>,
}

/// A part's last level of detail when its group has an impostor
/// (ADR-0069).
#[derive(Debug, Clone)]
pub struct PartImpostor {
    /// The screen size below which the impostor stands in.
    pub below: f32,
    /// The baked atlases, on the group's first part; `None` on the rest.
    pub atlas: Option<ImpostorAtlas>,
}

/// An impostor's two atlases in the store (`engine_assets::impostor`).
#[derive(Debug, Clone, PartialEq)]
pub struct ImpostorAtlas {
    /// sRGB base color, alpha the coverage.
    pub color_hash: String,
    /// The mesh-space normal, alpha the depth.
    pub normal_hash: String,
    /// Views along each side of the hemi-octahedral grid.
    pub views: u32,
}

/// One generated level of detail of an imported part (ADR-0068).
#[derive(Debug, Clone)]
pub struct ImportedLod {
    pub mesh_hash: String,
    pub tangent_hash: Option<String>,
    /// The level's own joints and weights (ADR-0102), exactly for a
    /// skinned part's.
    pub skin_hash: Option<String>,
    pub triangles: usize,
    pub method: crate::lod::LodMethod,
    /// A simplified level's error in the mesh's units; 0 when pruned.
    pub error: f32,
    /// The screen size (the share of the view's height the part's
    /// `lod_sphere` covers) below which this level is drawn.
    pub below: f32,
}

/// A sphere in a stored mesh's space: the centre and the half diagonal of
/// a box, as the renderer bounds meshes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LodSphere {
    pub center: [f32; 3],
    pub radius: f32,
}

impl LodSphere {
    /// The sphere around a box.
    fn around(b: Bounds) -> Self {
        let (min, max) = (Vec3::from(b.min), Vec3::from(b.max));
        Self {
            center: ((min + max) * 0.5).to_array(),
            radius: (max - min).length() * 0.5,
        }
    }
}

/// glTF's `alphaMode` (ADR-0048), as `engine import` passes it on to a
/// `Material`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlphaMode {
    Opaque,
    Mask,
    Blend,
}

impl AlphaMode {
    /// The scene format's spelling: `Material.alpha_mode`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Opaque => "opaque",
            Self::Mask => "mask",
            Self::Blend => "blend",
        }
    }
}

/// glTF's `KHR_texture_transform` (ADR-0049), as `engine import` passes
/// it on to `Material.uv_scale`/`uv_rotation`/`uv_offset`: a texture is
/// sampled at `rotate(uv * scale, rotation) + offset`, the rotation
/// counter-clockwise in UV space, in radians.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct UvTransform {
    pub scale: [f32; 2],
    pub rotation: f32,
    pub offset: [f32; 2],
}

impl UvTransform {
    /// No transform: what a texture without the extension gets.
    pub const IDENTITY: Self = Self {
        scale: [1.0, 1.0],
        rotation: 0.0,
        offset: [0.0, 0.0],
    };

    fn to_json(self) -> serde_json::Value {
        serde_json::json!({
            "scale": self.scale,
            "rotation": self.rotation,
            "offset": self.offset,
        })
    }
}

impl Default for UvTransform {
    fn default() -> Self {
        Self::IDENTITY
    }
}

/// Which space an imported mesh's vertices are stored in (ADR-0057).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum MeshSpace {
    /// The file's model space: each node's accumulated transform is
    /// baked into its mesh (ADR-0005, ADR-0020), so every part sits where
    /// the file placed it with an identity `Transform`. The default.
    #[default]
    Model,
    /// The node's own space: the mesh as authored, without its node's
    /// transform. A kit's module then sits at its own origin, wherever the
    /// file's catalogue put it, and identical copies store once.
    Node,
}

/// Options for [`import_gltf_with`].
#[derive(Debug, Clone, Copy, Default)]
pub struct GltfImportOptions<'a> {
    pub space: MeshSpace,
    /// Generate levels of detail for every part (ADR-0068, ADR-0102).
    pub lod: bool,
    /// A store of an earlier import's skeleton and clips: each of this
    /// one's within a grid step of one of them everywhere is stored as
    /// that one, hash and all (ADR-0097).
    pub like: Option<&'a Path>,
    /// Cap every texture's longest side at this many texels (ADR-0103):
    /// one over it is averaged down, as what its material uses it as.
    pub max_texture_size: Option<u32>,
    /// Store every texture BC7-compressed with its mips (ADR-0106), as
    /// what its material uses it as. Not an impostor's atlases.
    pub compress_textures: bool,
}

/// An axis-aligned box: the min and max corners.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bounds {
    pub min: [f32; 3],
    pub max: [f32; 3],
}

impl Bounds {
    fn of(positions: &[[f32; 3]]) -> Self {
        let Some(first) = positions.first() else {
            return Self {
                min: [0.0; 3],
                max: [0.0; 3],
            };
        };
        let (mut min, mut max) = (*first, *first);
        for p in positions {
            for i in 0..3 {
                min[i] = min[i].min(p[i]);
                max[i] = max[i].max(p[i]);
            }
        }
        Self { min, max }
    }

    /// The smallest box holding both.
    pub fn union(self, other: Self) -> Self {
        Self {
            min: std::array::from_fn(|i| self.min[i].min(other.min[i])),
            max: std::array::from_fn(|i| self.max[i].max(other.max[i])),
        }
    }
}

/// A node's world transform as translation, rotation (a quaternion,
/// `[x, y, z, w]`, as `Transform` spells it) and scale. A sheared
/// transform is decomposed approximately.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NodeTransform {
    pub translation: [f32; 3],
    pub rotation: [f32; 4],
    pub scale: [f32; 3],
}

impl NodeTransform {
    fn of(m: Mat4) -> Self {
        let (scale, rotation, translation) = m.to_scale_rotation_translation();
        Self {
            translation: translation.to_array(),
            rotation: rotation.to_array(),
            scale: scale.to_array(),
        }
    }
}

/// A named empty leaf node (e.g. a Blender Empty placed as an attachment
/// socket) extracted from a glTF scene, with its accumulated model-space
/// transform.
#[derive(Debug, Clone, PartialEq)]
pub struct ImportedSocket {
    /// Sanitized, unique socket name (`[A-Za-z0-9_-]`).
    pub name: String,
    pub node_index: usize,
    pub node_name: String,
    pub transform: NodeTransform,
}

/// The result of importing a glTF file: one `ImportedPart` per mesh
/// primitive reachable from the default scene, plus the skeleton/clip
/// shared by whichever part(s) are skinned (`skin_hash` lives on the part
/// itself — see `ImportedPart`). `skeleton_hash`/`clip_hash` are `Some`
/// only when a mesh node carries the file's one glTF skin
/// (see ADR-0015/ADR-0020).
#[derive(Debug)]
pub struct ImportedAsset {
    pub parts: Vec<ImportedPart>,
    /// Named empty leaf nodes (attachment sockets), in scene walk order.
    pub sockets: Vec<ImportedSocket>,
    pub skeleton_hash: Option<String>,
    /// The skeleton's joints' names (ADR-0098), in its order: a joint's
    /// index is its place here. Empty without a skin.
    pub joints: Vec<Option<String>>,
    /// The first of `clips`, the one `engine import`'s fragment plays.
    pub clip_hash: Option<String>,
    /// Every glTF animation, one clip each, in the file's order
    /// (ADR-0061). Empty without a skin.
    pub clips: Vec<ImportedClip>,
    /// Every texture stored, in the order materials first use them, one
    /// for each use that stores another blob.
    pub textures: Vec<StoredTexture>,
}

/// One glTF animation, imported as one `AnimationClip` (ADR-0061).
#[derive(Debug, Clone, PartialEq)]
pub struct ImportedClip {
    /// The animation's name, sanitized to `[A-Za-z0-9_-]` and made unique
    /// like a part's (ADR-0057); `clip_<index>` when it has none.
    pub name: String,
    pub hash: String,
    /// Seconds: its last keyframe's time.
    pub duration: f32,
    /// The ground motion it carries from start to end (ADR-0088), in the
    /// skeleton's space: `None` without a joint to take it from.
    pub root_motion: Option<GroundMotion>,
}

/// Imports every mesh primitive reachable from a glTF file's default scene
/// (see ADR-0020 — multi-mesh/multi-primitive import; previously limited to
/// one mesh/one primitive per ADR-0005). Each primitive becomes its own
/// `ImportedPart` (mesh + metallic-roughness PBR material, ready to paste
/// into a scene file). A file may have at most one glTF skin, which any
/// number of mesh nodes may carry (a body and its clothes, ADR-0087);
/// every primitive under them gets skinning data, and the skin's skeleton
/// and the file's clips are imported once and shared by them — see
/// ADR-0015. A mesh referenced by more than one node (instancing), or a
/// second skin, is a structured `ASSET_GLTF_UNSUPPORTED` error rather than
/// silently picking one — the same scope-limiting pattern the
/// per-primitive checks below already use.
pub fn import_gltf(path: &Path, store: &AssetStore) -> Result<ImportedAsset, AssetError> {
    import_gltf_with(path, store, GltfImportOptions::default())
}

/// [`import_gltf`] with options: which space the meshes are stored in
/// (ADR-0057). Every part is named after its glTF node either way.
pub fn import_gltf_with(
    path: &Path,
    store: &AssetStore,
    options: GltfImportOptions<'_>,
) -> Result<ImportedAsset, AssetError> {
    let label = path.display().to_string();
    let kept = options.like.map(KeptPoses::load).transpose()?;
    let kept = kept.unwrap_or_default();
    // Buffers only: each texture's image is read from its encoded bytes
    // when a material uses it (`TextureImages`), so a JPEG can be stored
    // as itself (ADR-0066).
    let parse_error = |source| AssetError::GltfParseFailed {
        path: label.clone(),
        source,
    };
    let base = path.parent().unwrap_or_else(|| Path::new("./"));
    let gltf::Gltf { document, blob } = gltf::Gltf::open(path).map_err(parse_error)?;
    let buffers = gltf::import_buffers(&document, Some(base), blob).map_err(parse_error)?;
    let mut images = TextureImages::new(base, &buffers, &label, store, &options);

    if document.skins().count() > 1 {
        return Err(unsupported(
            &label,
            "glTF file contains more than one skin — only a single skin is supported",
        ));
    }

    let mesh_nodes = collect_mesh_nodes(&document, &label)?;
    if mesh_nodes.is_empty() {
        return Err(unsupported(&label, "glTF file contains no meshes"));
    }
    let sockets = collect_sockets(&document);

    let mut parts = Vec::new();
    // How many primitives each part's mesh has, by part, for naming.
    let mut primitive_counts = Vec::new();
    let mut skeleton_hash = None;
    let mut joints = Vec::new();
    let mut clips = Vec::new();
    // The file's one skin's joint order, built (with its skeleton and
    // clips) at the first node that uses it and shared by every other: a
    // character's clothes are skinned nodes on the body's skin (ADR-0087).
    let mut skin_ordering: Option<JointOrdering> = None;
    // Each joint's place at rest, and the skinned parts waiting for their
    // levels, which need every one of them (ADR-0102).
    let mut joint_rests: Vec<[f32; 3]> = Vec::new();
    let mut skinned: Vec<SkinnedPart> = Vec::new();

    for mesh_node in &mesh_nodes {
        let mesh = document
            .meshes()
            .nth(mesh_node.mesh_index)
            .expect("mesh_index came from document.meshes()");

        // Per the glTF spec, a skinned mesh's own node transform is ignored
        // for skinning purposes — only joint transforms matter, so the
        // stored vertex data must stay exactly as authored (in bind
        // space), not have the node transform baked in (see ADR-0005
        // decision 4 and ADR-0015). Bake the node's accumulated world
        // transform into the mesh data for an *unskinned* mesh so it
        // already sits in the engine's coordinate space regardless of the
        // source file's own node hierarchy.
        let transform = if mesh_node.skin.is_some() || options.space == MeshSpace::Node {
            Mat4::IDENTITY
        } else {
            mesh_node.transform
        };
        let normal_matrix = Mat3::from_mat4(transform).inverse().transpose();
        // A mirroring transform turns every triangle inside out: its
        // winding is swapped back below, and a file tangent's handedness
        // flipped with it.
        let mirrored = Mat3::from_mat4(transform).determinant() < 0.0;

        // Joint ordering/skeleton/clip depend only on the skin, not on any
        // one primitive or node, so compute them once and share them
        // across every primitive of every node skinned on it.
        if let (Some(skin), None) = (&mesh_node.skin, &skin_ordering) {
            let ordering = JointOrdering::build(&document, skin);
            let skeleton = ordering.build_skeleton(skin, &buffers, &label)?;
            skeleton_hash = Some(store.put(&kept.skeleton(&skeleton)?)?);
            joints = skeleton.joints.iter().map(|j| j.name.clone()).collect();
            joint_rests = skeleton.joints.iter().map(rest_position).collect();

            let names = crate::naming::clip_names(&document);
            for (animation, name) in document.animations().zip(names) {
                let mut clip = build_animation_clip(&animation, &buffers, &ordering, &label)?;
                // The clip's ground motion (ADR-0088), from its root joint.
                clip.root_motion = RootMotion::extract(&clip, &skeleton);
                clips.push(ImportedClip {
                    name,
                    hash: store.put(&kept.clip(&clip)?)?,
                    duration: clip.duration,
                    root_motion: clip.root_motion.as_ref().map(RootMotion::cycle),
                });
            }
            skin_ordering = Some(ordering);
        }
        let ordering = mesh_node.skin.as_ref().and(skin_ordering.as_ref());

        let primitive_count = mesh.primitives().len();
        for (prim_idx, primitive) in mesh.primitives().enumerate() {
            let where_ = format!("mesh {}, primitive {prim_idx}", mesh_node.mesh_index);
            let reader = primitive.reader(|buffer| Some(&buffers[buffer.index()]));

            let positions: Vec<[f32; 3]> = reader
                .read_positions()
                .ok_or_else(|| {
                    unsupported(
                        &label,
                        &format!("primitive has no POSITION attribute ({where_})"),
                    )
                })?
                .collect();
            let vertex_count = positions.len();
            let normals: Vec<[f32; 3]> = reader
                .read_normals()
                .ok_or_else(|| {
                    unsupported(
                        &label,
                        &format!("primitive has no NORMAL attribute ({where_})"),
                    )
                })?
                .collect();
            let uvs: Vec<[f32; 2]> = match reader.read_tex_coords(0) {
                Some(tex_coords) => tex_coords.into_f32().collect(),
                None => {
                    // Without UVs every vertex would sample one texel of
                    // each texture: fine with none, an error with any.
                    let material = primitive.material();
                    let textures: Vec<String> = texture_slots(&material, &label)?
                        .iter()
                        .map(|(slot, _, _)| slot.to_string())
                        .collect();
                    if !textures.is_empty() {
                        return Err(AssetError::GltfMissingUvs(Box::new(
                            crate::error::MissingUvs {
                                path: label.clone(),
                                node: mesh_node.node_name.clone(),
                                node_index: mesh_node.node_index,
                                mesh: mesh.name().map(str::to_string),
                                mesh_index: mesh_node.mesh_index,
                                primitive: prim_idx,
                                material: material_label(&material),
                                textures,
                            },
                        )));
                    }
                    vec![[0.0, 0.0]; positions.len()]
                }
            };
            // An unindexed primitive draws its vertices in order.
            let mut indices: Vec<u32> = match reader.read_indices() {
                Some(indices) => indices.into_u32().collect(),
                None => (0..vertex_count as u32).collect(),
            };
            validate_primitive(&primitive, &positions, &normals, &uvs, &indices)
                .map_err(|reason| unsupported(&label, &format!("{reason} ({where_})")))?;
            if mirrored {
                for triangle in indices.as_chunks_mut::<3>().0 {
                    triangle.swap(1, 2);
                }
            }

            let positions: Vec<[f32; 3]> = positions
                .iter()
                .map(|p| transform.transform_point3(Vec3::from(*p)).to_array())
                .collect();
            let normals: Vec<[f32; 3]> = normals
                .iter()
                .map(|n| {
                    // A zero normal (or one a degenerate transform
                    // squashed) points up rather than becoming NaN.
                    normal_matrix
                        .mul_vec3(Vec3::from(*n))
                        .normalize_or(Vec3::Y)
                        .to_array()
                })
                .collect();

            let material = primitive.material();
            let pbr = material.pbr_metallic_roughness();
            // Of a card modelled on both sides, one is enough when the
            // material lights both (ADR-0104).
            let double_sided = material.double_sided();
            let untwinned = match double_sided {
                true => crate::twins::drop_twins(&positions, &normals, &uvs, &indices),
                false => None,
            };
            let (positions, normals, uvs, indices) = match &untwinned {
                Some(u) => (
                    u.keep(&positions),
                    u.keep(&normals),
                    u.keep(&uvs),
                    u.indices.clone(),
                ),
                None => (positions, normals, uvs, indices),
            };
            let base_color_factor = pbr.base_color_factor();
            let base_color = [
                base_color_factor[0],
                base_color_factor[1],
                base_color_factor[2],
            ];

            // Alpha (ADR-0048): the mode, the factor's alpha, and the
            // cutoff. The texture's alpha travels in its RGBA image.
            let alpha_mode = match material.alpha_mode() {
                gltf::material::AlphaMode::Opaque => AlphaMode::Opaque,
                gltf::material::AlphaMode::Mask => AlphaMode::Mask,
                gltf::material::AlphaMode::Blend => AlphaMode::Blend,
            };
            let alpha = base_color_factor[3];
            let alpha_cutoff = material.alpha_cutoff().unwrap_or(0.5);

            // One UV transform for the whole material (ADR-0049), or a
            // structured error naming the textures that disagree.
            let uv_transform = material_uv_transform(&material, &label)?;

            // A cutout's coverage survives a texture cap (ADR-0103).
            let cutoff = (alpha_mode == AlphaMode::Mask).then_some(alpha_cutoff);
            let texture_hash = match pbr.base_color_texture() {
                Some(info) => {
                    Some(images.store(info.texture().source(), TextureKind::SrgbColor, cutoff)?)
                }
                None => None,
            };

            let metallic_factor = pbr.metallic_factor();
            let roughness_factor = pbr.roughness_factor();
            let metallic_roughness_texture_hash = match pbr.metallic_roughness_texture() {
                Some(info) => {
                    Some(images.store(info.texture().source(), TextureKind::Linear, None)?)
                }
                None => None,
            };

            let normal_texture_hash = match material.normal_texture() {
                Some(info) => {
                    Some(images.store(info.texture().source(), TextureKind::Normal, None)?)
                }
                None => None,
            };
            let normal_scale = material
                .normal_texture()
                .map(|nt| nt.scale())
                .unwrap_or(1.0);

            // Emissive (ADR-0037): the engine has one HDR factor, so the
            // strength extension folds into it here rather than becoming a
            // second `Material` field.
            let strength = material.emissive_strength().unwrap_or(1.0);
            let emissive = material.emissive_factor().map(|c| c * strength);
            let emissive_texture_hash = match material.emissive_texture() {
                Some(info) => {
                    Some(images.store(info.texture().source(), TextureKind::SrgbColor, None)?)
                }
                None => None,
            };

            // Occlusion (ADR-0043). Only an explicit `occlusionTexture`: an
            // ORM texture's R channel is AO by convention, but glTF says a
            // `metallicRoughnessTexture`'s R is unused, so a file that
            // doesn't reference it as occlusion gets none.
            let (occlusion_texture_hash, occlusion_strength) = match material.occlusion_texture() {
                Some(info) => (
                    Some(images.store(info.texture().source(), TextureKind::Linear, None)?),
                    info.strength(),
                ),
                None => (None, 1.0),
            };

            // Tangents are only generated/stored when a normal map is
            // actually assigned — no point paying for unused data. Read the
            // glTF file's own TANGENT accessor first (already includes a
            // handedness `w`); when absent, generate from the mesh's own
            // (already-transformed, for the unskinned case) positions/
            // normals/UVs. A file-provided tangent's `xyz` is still in the
            // file's original space, so — for an unskinned mesh — it needs
            // the same rotation `positions`/`normals` above were just baked
            // with; a tangent is an ordinary embedded direction, not a
            // normal, so it uses the plain 3x3 (`transform`'s linear part),
            // not `normal_matrix`'s inverse-transpose.
            let tangents: Option<Vec<[f32; 4]>> = if normal_texture_hash.is_some() {
                Some(match reader.read_tangents() {
                    Some(iter) => {
                        let rotation = Mat3::from_mat4(transform);
                        let tangents = iter
                            .map(|t| {
                                let rotated = rotation
                                    .mul_vec3(Vec3::new(t[0], t[1], t[2]))
                                    .normalize_or(Vec3::X);
                                let w = if mirrored { -t[3] } else { t[3] };
                                [rotated.x, rotated.y, rotated.z, w]
                            })
                            .collect();
                        kept_of(&untwinned, tangents)
                    }
                    None => tangent::generate(&positions, &normals, &uvs, &indices),
                })
            } else {
                None
            };
            let tangent_hash = match &tangents {
                Some(tangents) => Some(store.put(&tangent::encode(&TangentData {
                    tangents: tangents.clone(),
                })?)?),
                None => None,
            };

            // Tangents, bounds and levels come from the file's own
            // precision, and each is quantized only as it's stored
            // (ADR-0084): within that error of what's drawn, and levels
            // that don't change with the stored form.
            let bounds = Bounds::of(&positions);
            let mesh_data = MeshData {
                positions,
                normals,
                uvs,
                indices,
            };
            let triangles = mesh_data.indices.len() / 3;
            // Levels of detail (ADR-0068); a skinned part's come after the
            // loop, once every other one is known (ADR-0102).
            let lods = match options.lod && mesh_node.skin.is_none() {
                true => store_lods(&mesh_data, tangents.as_deref(), store)?,
                false => Vec::new(),
            };
            let mesh_hash = store.put(&mesh::encode(&mesh_data)?)?;

            let skin_hash = match (&mesh_node.skin, &ordering) {
                (Some(_), Some(ordering)) => {
                    let joints: Vec<[u16; 4]> = reader
                        .read_joints(0)
                        .ok_or_else(|| {
                            unsupported(
                                &label,
                                &format!(
                                    "skinned mesh primitive has no JOINTS_0 attribute ({where_})"
                                ),
                            )
                        })?
                        .into_u16()
                        .collect();
                    let weights: Vec<[f32; 4]> = reader
                        .read_weights(0)
                        .ok_or_else(|| {
                            unsupported(
                                &label,
                                &format!(
                                    "skinned mesh primitive has no WEIGHTS_0 attribute ({where_})"
                                ),
                            )
                        })?
                        .into_f32()
                        .collect();
                    if joints.len() != vertex_count || weights.len() != vertex_count {
                        return Err(unsupported(
                            &label,
                            &format!("JOINTS_0/WEIGHTS_0 attribute count does not match vertex count ({where_})"),
                        ));
                    }

                    let remapped_joints = joints
                        .into_iter()
                        .map(|j| {
                            let mut out = [0u16; 4];
                            for (slot, x) in out.iter_mut().zip(j) {
                                *slot = *ordering.orig_to_new.get(x as usize).ok_or_else(|| {
                                    unsupported(
                                        &label,
                                        &format!(
                                            "JOINTS_0 names joint {x}, but the skin has {} ({where_})",
                                            ordering.orig_to_new.len()
                                        ),
                                    )
                                })?;
                            }
                            Ok(out)
                        })
                        .collect::<Result<_, AssetError>>()?;
                    let skin_data = SkinData {
                        joints: kept_of(&untwinned, remapped_joints),
                        weights: kept_of(&untwinned, weights),
                    };
                    let hash = store.put(&skin::encode(&skin_data)?)?;
                    if options.lod {
                        skinned.push(SkinnedPart {
                            part: parts.len(),
                            mesh: mesh_data,
                            tangents,
                            skin: skin_data,
                        });
                    }
                    Some(hash)
                }
                _ => None,
            };

            parts.push(ImportedPart {
                // Filled in by `name_parts` once every part is known.
                name: String::new(),
                node: String::new(),
                primitive: None,
                node_index: mesh_node.node_index,
                node_name: mesh_node.node_name.clone(),
                mesh_name: mesh.name().map(str::to_string),
                material_name: material.name().map(str::to_string),
                node_transform: NodeTransform::of(mesh_node.transform),
                bounds,
                mesh_hash,
                base_color,
                texture_hash,
                metallic_factor,
                roughness_factor,
                metallic_roughness_texture_hash,
                normal_texture_hash,
                normal_scale,
                emissive,
                emissive_texture_hash,
                occlusion_texture_hash,
                occlusion_strength,
                alpha_mode,
                alpha,
                alpha_cutoff,
                uv_transform,
                double_sided,
                tangent_hash,
                skin_hash,
                triangles,
                dropped_twins: untwinned.as_ref().map_or(0, |u| u.dropped),
                lods,
                lod_sphere: None,
                impostor: None,
            });
            primitive_counts.push(primitive_count);
        }
    }
    crate::naming::name_parts(&mut parts, &primitive_counts);
    if options.lod {
        store_skinned_lods(&mut parts, &skinned, &joint_rests, store)?;
        settle_lods(&mut parts, options.space);
        bake_impostors(&mut parts, options.space, store, &label)?;
    }

    Ok(ImportedAsset {
        parts,
        sockets,
        skeleton_hash,
        joints,
        clip_hash: clips.first().map(|c| c.hash.clone()),
        clips,
        textures: images.textures,
    })
}

/// A part's levels of detail (ADR-0068), each level's mesh and tangents
/// stored; `below` is filled in by `settle_lods` once the part's group is
/// known.
fn store_lods(
    mesh: &MeshData,
    tangents: Option<&[[f32; 4]]>,
    store: &AssetStore,
) -> Result<Vec<ImportedLod>, AssetError> {
    store_levels(crate::lod::generate(mesh, tangents), store)
}

/// Where a joint is in the bind pose; the origin for a matrix that says
/// nowhere.
fn rest_position(joint: &Joint) -> [f32; 3] {
    let bind = Mat4::from_cols_array_2d(&joint.inverse_bind_matrix).inverse();
    let rest = bind.w_axis.truncate();
    match rest.is_finite() {
        true => rest.to_array(),
        false => [0.0; 3],
    }
}

/// A skinned part of the file, kept until its levels are made.
struct SkinnedPart {
    /// Its index in the import's parts.
    part: usize,
    mesh: MeshData,
    tangents: Option<Vec<[f32; 4]>>,
    skin: SkinData,
}

/// Every skinned part's levels (ADR-0102), which keep the vertices two
/// parts share: a body and its head meet at a neck that stays closed.
fn store_skinned_lods(
    parts: &mut [ImportedPart],
    skinned: &[SkinnedPart],
    joints: &[[f32; 3]],
    store: &AssetStore,
) -> Result<(), AssetError> {
    // Which part has a vertex at each position; `None` once two do.
    let mut owners: HashMap<[u32; 3], Option<usize>> = HashMap::new();
    let key = |p: &[f32; 3]| p.map(|c| (c + 0.0).to_bits());
    for (k, s) in skinned.iter().enumerate() {
        for p in &s.mesh.positions {
            owners
                .entry(key(p))
                .and_modify(|owner| *owner = owner.filter(|&o| o == k))
                .or_insert(Some(k));
        }
    }
    for s in skinned {
        let locked: Vec<bool> = s
            .mesh
            .positions
            .iter()
            .map(|p| owners[&key(p)].is_none())
            .collect();
        let levels = crate::lod::generate_skinned(
            &s.mesh,
            s.tangents.as_deref(),
            crate::lod::Skinning {
                skin: &s.skin,
                joints,
                locked: &locked,
            },
        );
        parts[s.part].lods = store_levels(levels, store)?;
    }
    Ok(())
}

fn store_levels(
    levels: Vec<crate::lod::LodLevel>,
    store: &AssetStore,
) -> Result<Vec<ImportedLod>, AssetError> {
    levels
        .into_iter()
        .map(|level| {
            let tangent_hash = match level.tangents {
                Some(tangents) => Some(store.put(&tangent::encode(&TangentData { tangents })?)?),
                None => None,
            };
            let skin_hash = match &level.skin {
                Some(skin) => Some(store.put(&skin::encode(skin)?)?),
                None => None,
            };
            Ok(ImportedLod {
                skin_hash,
                triangles: level.mesh.indices.len() / 3,
                mesh_hash: store.put(&mesh::encode(&level.mesh)?)?,
                tangent_hash,
                method: level.method,
                error: level.error,
                below: 0.0,
            })
        })
        .collect()
}

/// Gives every part with levels its group's sphere and each level its
/// switch size (ADR-0068). A group is the whole file, or in a kit
/// (`MeshSpace::Node`) a node: its parts share the sphere, the box around
/// all of them, so they switch levels together.
fn settle_lods(parts: &mut [ImportedPart], space: MeshSpace) {
    let group = |p: &ImportedPart| match space {
        MeshSpace::Node => Some(p.node_index),
        MeshSpace::Model => None,
    };
    let mut spheres: HashMap<Option<usize>, Bounds> = HashMap::new();
    for part in parts.iter() {
        spheres
            .entry(group(part))
            .and_modify(|b| *b = b.union(part.bounds))
            .or_insert(part.bounds);
    }
    settle_skinned_lods(parts);
    for part in parts
        .iter_mut()
        .filter(|p| !p.lods.is_empty() && p.skin_hash.is_none())
    {
        let sphere = LodSphere::around(spheres[&group(part)]);
        let levels: Vec<(usize, f32)> = part.lods.iter().map(|l| (l.triangles, l.error)).collect();
        let sizes = crate::lod::switch_sizes(part.triangles, &levels, sphere.radius);
        for (lod, below) in part.lods.iter_mut().zip(sizes) {
            lod.below = below;
        }
        part.lod_sphere = Some(sphere);
    }
}

/// The same for a file's skinned parts, one character whatever nodes
/// they're on (ADR-0102): one sphere, around them all in the bind pose,
/// and one set of switch sizes, so its body, head and hair change level at
/// the same distance and never mix. Level `k` takes over where every
/// part's does: at the triangles they have between them, once the largest
/// error among them is small enough. A part with fewer levels stays at its
/// last.
fn settle_skinned_lods(parts: &mut [ImportedPart]) {
    let skinned = || parts.iter().filter(|p| p.skin_hash.is_some());
    let Some(bounds) = skinned().map(|p| p.bounds).reduce(Bounds::union) else {
        return;
    };
    let sphere = LodSphere::around(bounds);
    let count = skinned().map(|p| p.lods.len()).max().unwrap_or(0);
    let levels: Vec<(usize, f32)> = (0..count)
        .map(|k| {
            let triangles = skinned()
                .map(|p| match p.lods.get(k).or(p.lods.last()) {
                    Some(level) => level.triangles,
                    None => p.triangles,
                })
                .sum();
            let error = skinned()
                .filter_map(|p| p.lods.get(k))
                .map(|l| l.error)
                .fold(0.0, f32::max);
            (triangles, error)
        })
        .collect();
    let triangles = skinned().map(|p| p.triangles).sum();
    let sizes = crate::lod::switch_sizes(triangles, &levels, sphere.radius);
    for part in parts.iter_mut().filter(|p| p.skin_hash.is_some()) {
        for (lod, &below) in part.lods.iter_mut().zip(&sizes) {
            lod.below = below;
        }
        part.lod_sphere = (!part.lods.is_empty()).then_some(sphere);
    }
}

/// Bakes an impostor (ADR-0069) for every group (the whole file, or in a
/// kit a node) of at least `IMPOSTOR_MIN_TRIANGLES` unskinned triangles,
/// from each part's finest level of at most `IMPOSTOR_BAKE_TRIANGLES`, and
/// makes it every part's last level: the first part's draws the atlases,
/// the others' nothing. Levels that would switch in within the
/// impostor's crossfade are dropped.
fn bake_impostors(
    parts: &mut [ImportedPart],
    space: MeshSpace,
    store: &AssetStore,
    label: &str,
) -> Result<(), AssetError> {
    let group = |p: &ImportedPart| match space {
        MeshSpace::Node => Some(p.node_index),
        MeshSpace::Model => None,
    };
    let mut groups: Vec<Option<usize>> = Vec::new();
    for part in parts.iter() {
        if !groups.contains(&group(part)) {
            groups.push(group(part));
        }
    }
    for g in groups {
        let members: Vec<usize> = (0..parts.len())
            .filter(|&i| group(&parts[i]) == g)
            .collect();
        let triangles: usize = members.iter().map(|&i| parts[i].triangles).sum();
        if triangles < crate::lod::IMPOSTOR_MIN_TRIANGLES
            || members.iter().any(|&i| parts[i].skin_hash.is_some())
        {
            continue;
        }
        let Some(sphere) = members.iter().find_map(|&i| parts[i].lod_sphere) else {
            continue;
        };
        // The finest level of each part within the bake's budget.
        let mut meshes = Vec::new();
        let mut textures = Vec::new();
        for &i in &members {
            let part = &parts[i];
            let levels: Vec<(&String, usize)> = std::iter::once((&part.mesh_hash, part.triangles))
                .chain(part.lods.iter().map(|l| (&l.mesh_hash, l.triangles)))
                .collect();
            let (hash, _) = levels
                .iter()
                .find(|(_, t)| *t <= crate::lod::IMPOSTOR_BAKE_TRIANGLES)
                .unwrap_or(levels.last().expect("the mesh itself"));
            meshes.push(mesh::decode(&store.get(hash)?)?);
            textures.push(match &part.texture_hash {
                Some(hash) => Some(crate::decode_texture(&store.get(hash)?, hash)?),
                None => None,
            });
        }
        let bake_parts: Vec<crate::impostor::BakePart> = members
            .iter()
            .zip(meshes.iter().zip(&textures))
            .map(|(&i, (mesh, texture))| {
                let part = &parts[i];
                let [r, g, b] = part.base_color;
                crate::impostor::BakePart {
                    mesh,
                    color: [r, g, b, part.alpha],
                    texture: texture.as_ref(),
                    uv_transform: (
                        part.uv_transform.scale,
                        part.uv_transform.rotation,
                        part.uv_transform.offset,
                    ),
                    // A blended material (foliage cards, in practice) is
                    // baked as a cutout at glTF's default cutoff.
                    cutoff: match part.alpha_mode {
                        AlphaMode::Opaque => None,
                        AlphaMode::Mask => Some(part.alpha_cutoff),
                        AlphaMode::Blend => Some(0.5),
                    },
                }
            })
            .collect();
        let atlas = crate::impostor::bake(&bake_parts, Vec3::from(sphere.center), sphere.radius);
        let put_png = |image: &image::RgbaImage| -> Result<String, AssetError> {
            let mut bytes = Vec::new();
            image
                .write_to(
                    &mut std::io::Cursor::new(&mut bytes),
                    image::ImageFormat::Png,
                )
                .map_err(|source| AssetError::ImageDecodeFailed {
                    path: format!("{label} (impostor)"),
                    source,
                })?;
            store.put(&bytes)
        };
        let atlas = ImpostorAtlas {
            color_hash: put_png(&atlas.color)?,
            normal_hash: put_png(&atlas.normal)?,
            views: crate::impostor::VIEWS,
        };
        let below = crate::lod::IMPOSTOR_SIZE;
        for (k, &i) in members.iter().enumerate() {
            let part = &mut parts[i];
            part.lod_sphere = Some(sphere);
            // A level switching in within the impostor's reach is dropped:
            // the level before stays until the impostor takes over.
            part.lods
                .retain(|l| l.below * crate::lod::MIN_SWITCH_RATIO >= below);
            part.impostor = Some(PartImpostor {
                below,
                atlas: (k == 0).then(|| atlas.clone()),
            });
        }
    }
    Ok(())
}

/// A node reachable from the default scene that references a mesh: which
/// mesh, the node's accumulated world transform, and its glTF skin (if
/// any). Built once per file by `collect_mesh_nodes` and shared by every
/// primitive under that mesh, replacing what used to be a set of
/// single-target tree walks (one per mesh) from the single-mesh era.
struct MeshNode<'a> {
    mesh_index: usize,
    node_index: usize,
    node_name: Option<String>,
    transform: Mat4,
    skin: Option<gltf::Skin<'a>>,
}

/// Walks the default scene once, collecting every node that references a
/// mesh. Rejects (structured `ASSET_GLTF_UNSUPPORTED`) a mesh reachable
/// from more than one node — instancing is not a supported way to reuse a
/// mesh in this engine yet (see ADR-0020's "revisit when").
fn collect_mesh_nodes<'a>(
    document: &'a gltf::Document,
    label: &str,
) -> Result<Vec<MeshNode<'a>>, AssetError> {
    let mut found = Vec::new();
    let mut seen = HashSet::new();
    if let Some(scene) = document
        .default_scene()
        .or_else(|| document.scenes().next())
    {
        for root in scene.nodes() {
            walk_mesh_nodes(&root, Mat4::IDENTITY, &mut found, &mut seen, label)?;
        }
    }
    Ok(found)
}

fn walk_mesh_nodes<'a>(
    node: &gltf::Node<'a>,
    parent: Mat4,
    found: &mut Vec<MeshNode<'a>>,
    seen: &mut HashSet<usize>,
    label: &str,
) -> Result<(), AssetError> {
    let world = parent * Mat4::from_cols_array_2d(&node.transform().matrix());
    if let Some(mesh) = node.mesh() {
        if !seen.insert(mesh.index()) {
            return Err(unsupported(
                label,
                "mesh referenced by more than one node — instancing is not supported",
            ));
        }
        found.push(MeshNode {
            mesh_index: mesh.index(),
            node_index: node.index(),
            node_name: node.name().map(str::to_string),
            transform: world,
            skin: node.skin(),
        });
    }
    for child in node.children() {
        walk_mesh_nodes(&child, world, found, seen, label)?;
    }
    Ok(())
}

/// Walks the default scene once, collecting every named empty leaf node
/// (no mesh, no camera, no children, not a skin joint) as an attachment
/// socket with its accumulated model-space transform.
fn collect_sockets(document: &gltf::Document) -> Vec<ImportedSocket> {
    let joint_indices: HashSet<usize> = document
        .skins()
        .flat_map(|s| s.joints().map(|j| j.index()))
        .collect();
    let mut raw = Vec::new();
    if let Some(scene) = document
        .default_scene()
        .or_else(|| document.scenes().next())
    {
        for root in scene.nodes() {
            walk_sockets(&root, Mat4::IDENTITY, &joint_indices, &mut raw);
        }
    }
    if raw.is_empty() {
        return Vec::new();
    }
    let raw_names: Vec<String> = raw.iter().map(|(_, n, _)| n.clone()).collect();
    let names = crate::naming::socket_names(&raw_names);
    raw.into_iter()
        .zip(names)
        .map(
            |((node_index, node_name, transform), name)| ImportedSocket {
                name,
                node_index,
                node_name,
                transform,
            },
        )
        .collect()
}

fn walk_sockets(
    node: &gltf::Node<'_>,
    parent: Mat4,
    joint_indices: &HashSet<usize>,
    found: &mut Vec<(usize, String, NodeTransform)>,
) {
    let world = parent * Mat4::from_cols_array_2d(&node.transform().matrix());
    let has_children = node.children().next().is_some();
    if node.mesh().is_none()
        && node.camera().is_none()
        && !has_children
        && !joint_indices.contains(&node.index())
    {
        if let Some(name) = node.name().filter(|n| !n.is_empty()) {
            found.push((node.index(), name.to_string(), NodeTransform::of(world)));
        }
    }
    for child in node.children() {
        walk_sockets(&child, world, joint_indices, found);
    }
}

/// Maps a glTF skin's joint nodes into `Skeleton`'s required root-first
/// order (`joints[i].parent < i` always) — `skin.joints()` itself carries
/// no such ordering guarantee.
struct JointOrdering {
    /// `orig_to_new[original skin.joints() index] = root-first index`. Used
    /// to remap the raw `JOINTS_0` vertex attribute (which indexes into
    /// `skin.joints()` in its original order) into `Skeleton`'s order.
    orig_to_new: Vec<u16>,
    /// The original `skin.joints()` index at each root-first position.
    new_to_orig: Vec<usize>,
    /// Each root-first joint's parent, already in root-first indices —
    /// `Joint.parent` is read straight off this.
    parent_new: Vec<Option<u16>>,
    /// glTF node index -> root-first joint index, for mapping an animation
    /// channel's target node to a joint.
    node_to_new: HashMap<usize, u16>,
    /// Per root-first joint: for a root whose ancestors (nodes that aren't
    /// joints, such as Blender's armature object) aren't all the identity,
    /// their accumulated transform, folded into the root's rest pose and
    /// its animation (ADR-0061), since `Skeleton` has no place for it.
    root_offsets: Vec<Option<Mat4>>,
}

/// A similarity transform (translation, rotation, uniform scale) folded
/// into a root joint: `offset * TRS(t, r, s)` is `TRS(t', r', s')` again.
struct RootOffset {
    translation: Vec3,
    rotation: Quat,
    scale: f32,
}

impl RootOffset {
    fn of(m: Mat4, label: &str) -> Result<Self, AssetError> {
        // A mirror comes back as a negative x scale; a shear as a matrix
        // the decomposition doesn't rebuild.
        let (scale, rotation, translation) = m.to_scale_rotation_translation();
        let close = |a: f32, b: f32| (a - b).abs() <= 1e-5 * a.abs().max(b.abs());
        let largest = m.abs().to_cols_array().into_iter().fold(1.0f32, f32::max);
        let rebuilt = Mat4::from_scale_rotation_translation(scale, rotation, translation);
        if scale.x <= 0.0
            || !close(scale.x, scale.y)
            || !close(scale.x, scale.z)
            || !rebuilt.abs_diff_eq(m, 1e-4 * largest)
        {
            return Err(unsupported(
                label,
                "a skeleton's root joint sits under a node with a non-uniform scale, shear or mirror, which can't be folded into the joint",
            ));
        }
        Ok(Self {
            translation,
            rotation,
            scale: scale.x,
        })
    }

    fn translation(&self, t: [f32; 3]) -> [f32; 3] {
        (self.translation + self.rotation * (Vec3::from(t) * self.scale)).to_array()
    }

    fn rotation(&self, r: [f32; 4]) -> [f32; 4] {
        (self.rotation * Quat::from_array(r)).to_array()
    }

    fn scale(&self, s: [f32; 3]) -> [f32; 3] {
        (Vec3::from(s) * self.scale).to_array()
    }
}

impl JointOrdering {
    fn build(document: &gltf::Document, skin: &gltf::Skin) -> Self {
        let joint_nodes: Vec<gltf::Node> = skin.joints().collect();
        let node_to_orig: HashMap<usize, usize> = joint_nodes
            .iter()
            .enumerate()
            .map(|(orig, n)| (n.index(), orig))
            .collect();
        let parents = build_node_parent_map(document);

        // The nearest ancestor of `orig`'s node that is itself a joint in
        // this skin, expressed as an original `skin.joints()` index.
        let joint_parent_orig = |orig: usize| -> Option<usize> {
            let mut current = joint_nodes[orig].index();
            while let Some(&p) = parents.get(&current) {
                if let Some(&parent_orig) = node_to_orig.get(&p) {
                    return Some(parent_orig);
                }
                current = p;
            }
            None
        };

        let mut children: Vec<Vec<usize>> = vec![Vec::new(); joint_nodes.len()];
        let mut roots = Vec::new();
        for orig in 0..joint_nodes.len() {
            match joint_parent_orig(orig) {
                Some(parent_orig) => children[parent_orig].push(orig),
                None => roots.push(orig),
            }
        }

        // Stable BFS from roots (in original list order), so a parent
        // always lands at an earlier root-first position than its children.
        let mut new_to_orig = Vec::with_capacity(joint_nodes.len());
        let mut parent_new = Vec::with_capacity(joint_nodes.len());
        let mut queue: std::collections::VecDeque<(usize, Option<u16>)> =
            roots.into_iter().map(|orig| (orig, None)).collect();
        while let Some((orig, parent)) = queue.pop_front() {
            let new_idx = new_to_orig.len() as u16;
            new_to_orig.push(orig);
            parent_new.push(parent);
            for &child_orig in &children[orig] {
                queue.push_back((child_orig, Some(new_idx)));
            }
        }

        let mut orig_to_new = vec![0u16; joint_nodes.len()];
        for (new, &orig) in new_to_orig.iter().enumerate() {
            orig_to_new[orig] = new as u16;
        }
        let node_to_new = joint_nodes
            .iter()
            .enumerate()
            .map(|(orig, n)| (n.index(), orig_to_new[orig]))
            .collect();

        // A root's non-joint ancestors, accumulated root-down; `None` when
        // they're all exactly the identity, which leaves the root's bits
        // (and every existing skeleton's hash) as they were.
        let local = |index: usize| {
            let node = document
                .nodes()
                .nth(index)
                .expect("index came from the document");
            Mat4::from_cols_array_2d(&node.transform().matrix())
        };
        let root_offsets = new_to_orig
            .iter()
            .zip(&parent_new)
            .map(|(&orig, parent)| {
                if parent.is_some() {
                    return None;
                }
                let mut offset = Mat4::IDENTITY;
                let mut current = joint_nodes[orig].index();
                while let Some(&p) = parents.get(&current) {
                    offset = local(p) * offset;
                    current = p;
                }
                (offset != Mat4::IDENTITY).then_some(offset)
            })
            .collect();

        Self {
            orig_to_new,
            new_to_orig,
            parent_new,
            node_to_new,
            root_offsets,
        }
    }

    fn root_offset(&self, joint: u16, label: &str) -> Result<Option<RootOffset>, AssetError> {
        self.root_offsets[joint as usize]
            .map(|m| RootOffset::of(m, label))
            .transpose()
    }

    fn build_skeleton(
        &self,
        skin: &gltf::Skin,
        buffers: &[gltf::buffer::Data],
        label: &str,
    ) -> Result<Skeleton, AssetError> {
        let joint_nodes: Vec<gltf::Node> = skin.joints().collect();
        let reader = skin.reader(|b| Some(&buffers[b.index()]));
        let identity = [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ];
        let inverse_bind_matrices: Vec<[[f32; 4]; 4]> = match reader.read_inverse_bind_matrices() {
            Some(iter) => iter.collect(),
            None => vec![identity; joint_nodes.len()],
        };
        if inverse_bind_matrices.len() != joint_nodes.len() {
            return Err(unsupported(
                label,
                "skin's inverseBindMatrices count does not match its joint count",
            ));
        }

        let mut joints = Vec::with_capacity(joint_nodes.len());
        for (new_idx, &orig) in self.new_to_orig.iter().enumerate() {
            let node = &joint_nodes[orig];
            let (mut translation, mut rotation, mut scale) = node.transform().decomposed();
            if let Some(offset) = self.root_offset(new_idx as u16, label)? {
                translation = offset.translation(translation);
                rotation = offset.rotation(rotation);
                scale = offset.scale(scale);
            }
            joints.push(Joint {
                name: node.name().filter(|n| !n.is_empty()).map(str::to_string),
                parent: self.parent_new[new_idx],
                inverse_bind_matrix: inverse_bind_matrices[orig],
                local_rest_transform: Trs {
                    translation,
                    rotation,
                    scale,
                },
            });
        }
        Ok(Skeleton { joints })
    }
}

fn build_animation_clip(
    animation: &gltf::Animation,
    buffers: &[gltf::buffer::Data],
    joints: &JointOrdering,
    label: &str,
) -> Result<AnimationClip, AssetError> {
    use gltf::animation::util::ReadOutputs;

    let mut tracks: HashMap<u16, JointTrack> = HashMap::new();
    let mut duration = 0.0f32;

    for channel in animation.channels() {
        let target_node_index = channel.target().node().index();
        let joint = *joints.node_to_new.get(&target_node_index).ok_or_else(|| {
            unsupported(
                label,
                "animation channel targets a node that is not a skeleton joint",
            )
        })?;

        match channel.sampler().interpolation() {
            gltf::animation::Interpolation::Linear => {}
            other => {
                return Err(unsupported(
                    label,
                    &format!(
                        "animation '{}' has a {other:?} channel; only LINEAR is supported (re-export it sampled, linear)",
                        animation.name().unwrap_or("")
                    ),
                ))
            }
        }
        let offset = joints.root_offset(joint, label)?;
        let reader = channel.reader(|b| Some(&buffers[b.index()]));
        let times: Vec<f32> = reader
            .read_inputs()
            .ok_or_else(|| unsupported(label, "animation channel has no input accessor"))?
            .collect();
        if let Some(&last) = times.last() {
            duration = duration.max(last);
        }
        let outputs = reader
            .read_outputs()
            .ok_or_else(|| unsupported(label, "animation channel has no output accessor"))?;

        let track = tracks.entry(joint).or_insert_with(|| JointTrack {
            joint,
            translation: None,
            rotation: None,
            scale: None,
        });
        fn keys<T>(
            values: Vec<T>,
            times: Vec<f32>,
            label: &str,
        ) -> Result<Keyframes<T>, AssetError> {
            if values.len() != times.len() || times.is_empty() {
                return Err(unsupported(
                    label,
                    "animation channel's input and output accessors differ in length",
                ));
            }
            Ok(Keyframes { times, values })
        }
        match outputs {
            ReadOutputs::Translations(iter) => {
                let values = iter
                    .map(|t| offset.as_ref().map_or(t, |o| o.translation(t)))
                    .collect();
                track.translation = Some(keys(values, times, label)?);
            }
            ReadOutputs::Rotations(rotations) => {
                let values = rotations
                    .into_f32()
                    .map(|r| offset.as_ref().map_or(r, |o| o.rotation(r)))
                    .collect();
                track.rotation = Some(keys(values, times, label)?);
            }
            ReadOutputs::Scales(iter) => {
                let values = iter
                    .map(|s| offset.as_ref().map_or(s, |o| o.scale(s)))
                    .collect();
                track.scale = Some(keys(values, times, label)?);
            }
            ReadOutputs::MorphTargetWeights(_) => {
                return Err(unsupported(
                    label,
                    "morph target weight animation is not supported",
                ))
            }
        }
    }

    Ok(AnimationClip {
        duration,
        tracks: tracks_sorted_by_joint(tracks),
        root_motion: None,
    })
}

/// Sorted by joint index: `tracks` is a `HashMap`, whose iteration order is
/// randomized per-process, so an unsorted `.collect()` here made
/// re-importing the identical file produce a different `AnimationClip` byte
/// encoding (and thus a different content hash) on different runs — see
/// docs/roadmap/known-issues.md. `sampling::sample` looks tracks up by
/// `joint` field regardless of `Vec` order, so this sort changes nothing
/// about playback, only makes the encoding stable.
fn tracks_sorted_by_joint(tracks: HashMap<u16, JointTrack>) -> Vec<JointTrack> {
    let mut tracks: Vec<JointTrack> = tracks.into_values().collect();
    tracks.sort_by_key(|t| t.joint);
    tracks
}

fn build_node_parent_map(document: &gltf::Document) -> HashMap<usize, usize> {
    let mut parents = HashMap::new();
    if let Some(scene) = document
        .default_scene()
        .or_else(|| document.scenes().next())
    {
        for root in scene.nodes() {
            walk_node_parents(&root, &mut parents);
        }
    }
    parents
}

fn walk_node_parents(node: &gltf::Node, parents: &mut HashMap<usize, usize>) {
    for child in node.children() {
        parents.insert(child.index(), node.index());
        walk_node_parents(&child, parents);
    }
}

/// A file's images, each read and stored the first time a material uses
/// it (ADR-0066): its encoded bytes, from a buffer view, a `data:` URI or
/// a file beside the glTF, go through [`store_texture_bytes`] like a
/// standalone image's, so a JPEG is stored as itself.
struct TextureImages<'a> {
    base: &'a Path,
    buffers: &'a [gltf::buffer::Data],
    label: &'a str,
    store: &'a AssetStore,
    /// The most texels a side may have (ADR-0103).
    max_side: Option<u32>,
    /// Whether they're stored as BC7 (ADR-0106).
    compress: bool,
    /// Hash by image index, so an image several materials share is read
    /// once; under a cap or compressed by its use too, which decides how
    /// it's averaged.
    stored: HashMap<(usize, Option<TextureUse>), String>,
    /// What was stored, in the order it was met.
    textures: Vec<StoredTexture>,
}

/// What a texture is averaged down as, and a cutout's cutoff's bits.
type TextureUse = (TextureKind, Option<u32>);

impl<'a> TextureImages<'a> {
    fn new(
        base: &'a Path,
        buffers: &'a [gltf::buffer::Data],
        label: &'a str,
        store: &'a AssetStore,
        options: &GltfImportOptions<'_>,
    ) -> Self {
        Self {
            base,
            buffers,
            label,
            store,
            max_side: options.max_texture_size,
            compress: options.compress_textures,
            stored: HashMap::new(),
            textures: Vec::new(),
        }
    }

    fn store(
        &mut self,
        image: gltf::Image,
        kind: TextureKind,
        cutoff: Option<f32>,
    ) -> Result<String, AssetError> {
        let storing = TextureStoring {
            kind,
            cutoff,
            max_side: self.max_side,
            compress: self.compress,
        };
        let key = (
            image.index(),
            storing
                .depends_on_use()
                .then(|| (kind, cutoff.map(f32::to_bits))),
        );
        if let Some(hash) = self.stored.get(&key) {
            return Ok(hash.clone());
        }
        let bytes = self.encoded(&image)?;
        let label = format!("{} (image {})", self.label, image.index());
        let texture = store_texture_bytes(&bytes, &label, self.store, storing)?;
        let hash = texture.hash.clone();
        if !self.textures.contains(&texture) {
            self.textures.push(texture);
        }
        self.stored.insert(key, hash.clone());
        Ok(hash)
    }

    /// The image's encoded bytes, resolved as the gltf crate resolves a
    /// buffer's URI.
    fn encoded(&self, image: &gltf::Image) -> Result<Vec<u8>, AssetError> {
        let unsupported = |reason: String| AssetError::GltfUnsupported {
            path: self.label.to_string(),
            reason: format!("image {}: {reason}", image.index()),
        };
        match image.source() {
            gltf::image::Source::View { view, .. } => {
                let buffer = &self.buffers[view.buffer().index()].0;
                buffer
                    .get(view.offset()..view.offset() + view.length())
                    .map(<[u8]>::to_vec)
                    .ok_or_else(|| unsupported("its buffer view is out of range".to_string()))
            }
            gltf::image::Source::Uri { uri, .. } => {
                if let Some(rest) = uri.strip_prefix("data:") {
                    use base64::Engine as _;
                    let data = rest.split_once(";base64,").map_or(rest, |(_, data)| data);
                    return base64::engine::general_purpose::STANDARD
                        .decode(data)
                        .map_err(|e| unsupported(format!("its data URI isn't base64: {e}")));
                }
                let file = if let Some(rest) = uri
                    .strip_prefix("file://")
                    .or_else(|| uri.strip_prefix("file:"))
                {
                    std::path::PathBuf::from(rest)
                } else if uri.contains(':') {
                    return Err(unsupported(format!("unsupported URI scheme in '{uri}'")));
                } else {
                    let decoded = urlencoding::decode(uri).map_err(|_| {
                        unsupported(format!("'{uri}' isn't a valid percent-encoded path"))
                    })?;
                    self.base.join(&*decoded)
                };
                store::read_file(&file)
            }
        }
    }
}

/// One texture slot's UV set and `KHR_texture_transform`, as read from
/// the file: `(slot, texCoord, transform)`.
type SlotTransform = (&'static str, u32, UvTransform);

/// The textures `material` uses, each with the UV set it reads (the
/// extension's `texCoord` override, else the texture info's own) and its
/// transform (the identity without the extension).
fn texture_slots(material: &gltf::Material, label: &str) -> Result<Vec<SlotTransform>, AssetError> {
    // The typed accessor covers `textureInfo`s; normal and occlusion
    // textures have their own info types, whose extensions the gltf crate
    // leaves as raw JSON.
    fn typed(slot: &'static str, info: gltf::texture::Info) -> SlotTransform {
        match info.texture_transform() {
            Some(t) => (
                slot,
                t.tex_coord().unwrap_or(info.tex_coord()),
                UvTransform {
                    scale: t.scale(),
                    rotation: t.rotation(),
                    offset: t.offset(),
                },
            ),
            None => (slot, info.tex_coord(), UvTransform::IDENTITY),
        }
    }
    let raw = |slot: &'static str,
               tex_coord: u32,
               value: Option<&serde_json::Value>|
     -> Result<SlotTransform, AssetError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Raw {
            #[serde(default)]
            offset: [f32; 2],
            #[serde(default)]
            rotation: f32,
            #[serde(default = "unit_scale")]
            scale: [f32; 2],
            tex_coord: Option<u32>,
        }
        fn unit_scale() -> [f32; 2] {
            [1.0, 1.0]
        }
        let Some(value) = value else {
            return Ok((slot, tex_coord, UvTransform::IDENTITY));
        };
        let t: Raw = serde_json::from_value(value.clone()).map_err(|e| {
            texture_transform_error(
                label,
                material,
                format!("{slot} texture's KHR_texture_transform is malformed: {e}"),
                &[],
            )
        })?;
        Ok((
            slot,
            t.tex_coord.unwrap_or(tex_coord),
            UvTransform {
                scale: t.scale,
                rotation: t.rotation,
                offset: t.offset,
            },
        ))
    };
    const EXT: &str = "KHR_texture_transform";

    let pbr = material.pbr_metallic_roughness();
    let mut slots = Vec::new();
    if let Some(info) = pbr.base_color_texture() {
        slots.push(typed("base_color", info));
    }
    if let Some(info) = pbr.metallic_roughness_texture() {
        slots.push(typed("metallic_roughness", info));
    }
    if let Some(info) = material.normal_texture() {
        slots.push(raw("normal", info.tex_coord(), info.extension_value(EXT))?);
    }
    if let Some(info) = material.occlusion_texture() {
        slots.push(raw(
            "occlusion",
            info.tex_coord(),
            info.extension_value(EXT),
        )?);
    }
    if let Some(info) = material.emissive_texture() {
        slots.push(typed("emissive", info));
    }
    Ok(slots)
}

/// The one UV transform `material`'s textures share (ADR-0049). The
/// engine has one transform per material (ADR-0028), so textures with
/// different transforms are a structured `ASSET_GLTF_TEXTURE_TRANSFORM`
/// error, as is a transform `Material` can't hold (a scale that isn't
/// positive, which mirrors or collapses the texture, or a value that isn't
/// finite). A texture reading a UV set other than `TEXCOORD_0` is
/// `ASSET_GLTF_UNSUPPORTED`: import keeps only the first set.
fn material_uv_transform(
    material: &gltf::Material,
    label: &str,
) -> Result<UvTransform, AssetError> {
    let slots = texture_slots(material, label)?;
    if let Some((slot, set, _)) = slots.iter().find(|(_, set, _)| *set != 0) {
        return Err(unsupported(
            label,
            &format!(
                "{} {slot} texture reads TEXCOORD_{set} — only TEXCOORD_0 is imported",
                material_label(material)
            ),
        ));
    }
    let Some(&(_, _, shared)) = slots.first() else {
        return Ok(UvTransform::IDENTITY);
    };
    if slots.iter().any(|(_, _, t)| *t != shared) {
        return Err(texture_transform_error(
            label,
            material,
            "textures have different KHR_texture_transforms — a material has one UV transform"
                .to_string(),
            &slots,
        ));
    }
    let UvTransform {
        scale: [su, sv],
        rotation,
        offset: [ou, ov],
    } = shared;
    if !(su.is_finite() && sv.is_finite() && su > 0.0 && sv > 0.0) {
        return Err(texture_transform_error(
            label,
            material,
            format!(
                "KHR_texture_transform scale must be two finite, positive numbers (got {:?})",
                shared.scale
            ),
            &slots,
        ));
    }
    if !(rotation.is_finite() && ou.is_finite() && ov.is_finite()) {
        return Err(texture_transform_error(
            label,
            material,
            "KHR_texture_transform rotation and offset must be finite".to_string(),
            &slots,
        ));
    }
    Ok(shared)
}

/// `material 'name' (index i)`, for messages.
fn material_label(material: &gltf::Material) -> String {
    match (material.name(), material.index()) {
        (Some(name), Some(i)) => format!("material '{name}' (index {i})"),
        (None, Some(i)) => format!("material {i}"),
        (_, None) => "the default material".to_string(),
    }
}

fn texture_transform_error(
    path: &str,
    material: &gltf::Material,
    reason: String,
    slots: &[SlotTransform],
) -> AssetError {
    AssetError::GltfTextureTransform {
        path: path.to_string(),
        material: material_label(material),
        reason,
        textures: slots
            .iter()
            .map(|(slot, _, t)| (slot.to_string(), t.to_json()))
            .collect(),
    }
}

/// What the rest of the import (and the renderer) assumes of a primitive:
/// triangles, whole ones, every index naming a vertex, and one normal and
/// one UV per position. The error is the reason, without the file.
fn validate_primitive(
    primitive: &gltf::Primitive,
    positions: &[[f32; 3]],
    normals: &[[f32; 3]],
    uvs: &[[f32; 2]],
    indices: &[u32],
) -> Result<(), String> {
    let mode = primitive.mode();
    if mode != gltf::mesh::Mode::Triangles {
        return Err(format!(
            "primitive mode is {mode:?}; only triangle lists are supported"
        ));
    }
    if !indices.len().is_multiple_of(3) {
        return Err(format!(
            "primitive has {} indices, not a whole number of triangles",
            indices.len()
        ));
    }
    let vertices = positions.len();
    if let Some(&bad) = indices.iter().find(|&&i| i as usize >= vertices) {
        return Err(format!(
            "primitive index {bad} is past its {vertices} vertices"
        ));
    }
    for (name, count) in [("NORMAL", normals.len()), ("TEXCOORD_0", uvs.len())] {
        if count != vertices {
            return Err(format!(
                "primitive has {count} {name} values for {vertices} positions"
            ));
        }
    }
    Ok(())
}

/// A vertex attribute without the vertices only dropped twins used.
fn kept_of<T: Copy>(untwinned: &Option<crate::twins::Untwinned>, attribute: Vec<T>) -> Vec<T> {
    match untwinned {
        Some(u) => u.keep(&attribute),
        None => attribute,
    }
}

fn unsupported(path: &str, reason: &str) -> AssetError {
    AssetError::GltfUnsupported {
        path: path.to_string(),
        reason: reason.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty_track(joint: u16) -> JointTrack {
        JointTrack {
            joint,
            translation: None,
            rotation: None,
            scale: None,
        }
    }

    #[test]
    fn tracks_sorted_by_joint_is_deterministic_regardless_of_hashmap_order() {
        let mut tracks = HashMap::new();
        // Insertion order intentionally not joint-ascending; a `HashMap`'s
        // own iteration order is randomized per-process regardless, so this
        // test asserts the *output* invariant directly rather than trying
        // to force a particular (unpredictable) input iteration order.
        for joint in [4u16, 0, 3, 1, 2] {
            tracks.insert(joint, empty_track(joint));
        }
        let sorted = tracks_sorted_by_joint(tracks);
        let joints: Vec<u16> = sorted.iter().map(|t| t.joint).collect();
        assert_eq!(joints, vec![0, 1, 2, 3, 4]);
    }
}
