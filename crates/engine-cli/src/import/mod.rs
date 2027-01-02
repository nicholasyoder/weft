//! `import`: a file into the content-addressed store, plus a pasteable
//! scene fragment for it (ADR-0007, ADR-0057).

pub mod fragment;

use std::path::{Path, PathBuf};

use crate::diagnostics::CliError;
use fragment::Layout;

/// The result of importing one file into the content-addressed asset
/// store: a pasteable scene-text-file fragment plus the content hash(es) it
/// references, for a caller (an MCP tool, say) that wants the hashes
/// directly rather than re-parsing them back out of `fragment`. A glTF
/// import can produce several mesh/skin parts (see ADR-0020) — `mesh_hash`/
/// `skin_hash` from the single-mesh era became `mesh_hashes`/`skin_hashes`
/// accordingly; `texture_hash` stays singular, taken from the first part
/// that has a base-color texture. `parts` describes each glTF part by name
/// (ADR-0057), with its mesh's bounds.
#[derive(Debug, Default)]
pub struct ImportResult {
    pub fragment: String,
    pub mesh_hashes: Vec<String>,
    pub texture_hash: Option<String>,
    pub font_hash: Option<String>,
    pub skin_hashes: Vec<String>,
    pub skeleton_hash: Option<String>,
    /// The skeleton's joints' names (ADR-0098), in its order (`null` for
    /// one the file doesn't name): what `AttachedTo` names a joint by, and
    /// a joint's index in `FootIk`.
    pub joints: Vec<Option<String>>,
    pub clip_hash: Option<String>,
    /// Every clip a glTF's animations became, `clip_hash` first
    /// (ADR-0061): `{name, hash, duration, root_motion}`.
    pub clips: Vec<ImportedClipSummary>,
    pub audio_hash: Option<String>,
    /// Set when importing an `.hdr`/`.exr` environment map (ADR-0025).
    pub environment_map_hash: Option<String>,
    /// Set when importing with `heightmap` (ADR-0070), with its samples
    /// along x and z.
    pub heightmap_hash: Option<String>,
    pub heightmap_samples: Option<[u32; 2]>,
    /// The textures made smaller, by `max_texture_size` (ADR-0103) or to
    /// be whole blocks for `compress_textures` (ADR-0106).
    pub resized_textures: Vec<ResizedTextureSummary>,
    /// The textures `compress_textures` stored as BC7 (ADR-0106).
    pub compressed_textures: Vec<CompressedTextureSummary>,
    /// One entry per glTF part, in the fragment's order. Empty for every
    /// other kind of file.
    pub parts: Vec<ImportedPartSummary>,
    /// Named empty leaf nodes (attachment sockets) in the glTF, in walk
    /// order. Empty when the file has none or is not a glTF.
    pub sockets: Vec<ImportedSocketSummary>,
}

/// One named empty socket node extracted from a glTF file.
#[derive(Debug, Clone, serde::Serialize)]
pub struct ImportedSocketSummary {
    pub name: String,
    pub node_index: usize,
    pub node_name: String,
    pub transform: NodeTransformSummary,
}

impl ImportResult {
    /// The JSON both `engine import --format json` and `weft_import`
    /// return (ADR-0007, ADR-0057); the CLI adds its `out`.
    pub fn to_json(&self, input: &Path, assets_dir: &Path) -> serde_json::Value {
        serde_json::json!({
            "status": "ok",
            "input": input.display().to_string(),
            "assets_dir": assets_dir.display().to_string(),
            "fragment": self.fragment,
            "mesh_hashes": self.mesh_hashes,
            "texture_hash": self.texture_hash,
            "font_hash": self.font_hash,
            "skin_hashes": self.skin_hashes,
            "skeleton_hash": self.skeleton_hash,
            "joints": self.joints,
            "clip_hash": self.clip_hash,
            "clips": self.clips,
            "audio_hash": self.audio_hash,
            "environment_map_hash": self.environment_map_hash,
            "heightmap_hash": self.heightmap_hash,
            "heightmap_samples": self.heightmap_samples,
            "resized_textures": self.resized_textures,
            "compressed_textures": self.compressed_textures,
            "parts": self.parts,
            "sockets": self.sockets,
        })
    }
}

/// One texture an import stored BC7-compressed (ADR-0106): its hash, its
/// width and height, and what it was compressed as.
#[derive(Debug, Clone, serde::Serialize)]
pub struct CompressedTextureSummary {
    pub hash: String,
    pub size: [u32; 2],
    #[serde(rename = "use")]
    pub used_as: &'static str,
}

/// What `textures` were made into: the smaller ones, then the compressed.
fn texture_summaries(
    textures: &[engine_assets::StoredTexture],
) -> (Vec<ResizedTextureSummary>, Vec<CompressedTextureSummary>) {
    let resized = textures.iter().filter_map(|t| t.resized.clone());
    let compressed = textures.iter().filter_map(|t| {
        t.compressed.map(|(size, kind)| CompressedTextureSummary {
            hash: t.hash.clone(),
            size,
            used_as: kind.as_str(),
        })
    });
    (resized.map(Into::into).collect(), compressed.collect())
}

/// What a loose image holds (ADR-0106): how its texels are averaged and,
/// compressed, which slots it can fill.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum, serde::Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "lowercase")]
pub enum TextureUse {
    /// sRGB color: a base color or an emissive map.
    Color,
    /// Linear values: roughness, metalness, occlusion, a mask, a height.
    Data,
    /// A tangent-space normal map.
    Normal,
}

impl From<TextureUse> for engine_assets::texture_filter::TextureKind {
    fn from(used_as: TextureUse) -> Self {
        match used_as {
            TextureUse::Color => Self::SrgbColor,
            TextureUse::Data => Self::Linear,
            TextureUse::Normal => Self::Normal,
        }
    }
}

/// One texture an import made smaller (ADR-0103): its stored hash, and
/// its width and height before and after.
#[derive(Debug, Clone, serde::Serialize)]
pub struct ResizedTextureSummary {
    pub hash: String,
    pub from: [u32; 2],
    pub to: [u32; 2],
}

impl From<engine_assets::ResizedTexture> for ResizedTextureSummary {
    fn from(t: engine_assets::ResizedTexture) -> Self {
        Self {
            hash: t.hash,
            from: t.from,
            to: t.to,
        }
    }
}

/// One imported animation clip, as `ImportResult::clips` reports it
/// (ADR-0061).
#[derive(Debug, Clone, serde::Serialize)]
pub struct ImportedClipSummary {
    pub name: String,
    pub hash: String,
    /// Seconds.
    pub duration: f32,
    /// The ground motion it carries start to end (ADR-0088), or `null`
    /// for a skeleton with no joint to take it from.
    pub root_motion: Option<ClipRootMotion>,
}

/// A clip's ground motion, start to end, in the skeleton's space
/// (ADR-0088): `x` and `z` metres, `turn` radians about +Y (positive turns
/// +Z toward +X), with `distance` (metres over the ground) and `speed`
/// (that over the clip's length) for reading.
#[derive(Debug, Clone, Copy, serde::Serialize)]
pub struct ClipRootMotion {
    pub x: f32,
    pub z: f32,
    pub turn: f32,
    pub distance: f32,
    pub speed: f32,
}

impl ClipRootMotion {
    pub fn of(motion: engine_assets::animation::GroundMotion, duration: f32) -> Self {
        let distance = motion.x.hypot(motion.z);
        Self {
            x: motion.x,
            z: motion.z,
            turn: motion.yaw,
            distance,
            speed: if duration > 0.0 {
                distance / duration
            } else {
                0.0
            },
        }
    }
}

/// One imported glTF part, as `ImportResult::parts` reports it (ADR-0057).
#[derive(Debug, Clone, serde::Serialize)]
pub struct ImportedPartSummary {
    /// The part's name in the fragment: an entity's or prefab part's
    /// `name` (in a kit, `primitive` is the part's name, or the prefab has
    /// no parts).
    pub name: String,
    /// Its node's label: in a kit import, the prefab's name.
    pub node: String,
    /// Its label within its node, when the node's mesh has several
    /// primitives.
    pub primitive: Option<String>,
    /// The prefab the part is in: `--prefab`'s name, the node in a kit,
    /// `null` for plain entities.
    pub prefab: Option<String>,
    pub node_index: usize,
    pub node_name: Option<String>,
    pub mesh_name: Option<String>,
    pub material_name: Option<String>,
    pub mesh_hash: String,
    /// The stored mesh's triangle count.
    pub triangles: usize,
    /// How many of the file's triangles were left out, each the other
    /// side of a card modelled twice over in a double-sided material
    /// (ADR-0104).
    pub dropped_twins: usize,
    /// Its levels of detail (ADR-0068), with `--lod` and when the mesh is
    /// big enough for any; `null` otherwise. What the fragment's
    /// `MeshRef.lod` holds, plus each level's size and method.
    pub lod: Option<LodSummary>,
    /// The stored mesh's axis-aligned bounds, in the space it was stored
    /// in: the file's model space, or the node's own in a kit.
    pub bounds: BoundsSummary,
    /// The node's world transform in the file (baked into the mesh unless
    /// it's a kit, or the mesh is skinned).
    pub node_transform: NodeTransformSummary,
}

/// A part's levels of detail (ADR-0068), as `ImportedPartSummary::lod`
/// reports them.
#[derive(Debug, Clone, serde::Serialize)]
pub struct LodSummary {
    /// The sphere its screen size is measured by, in the stored mesh's
    /// space: its group's (the file, or a kit's node), shared by the
    /// group's parts so they switch together.
    pub center: [f32; 3],
    pub radius: f32,
    /// Finest first.
    pub levels: Vec<LodLevelSummary>,
    /// The impostor standing in for the part's group below `below`
    /// (ADR-0069), after the levels: its atlases on the group's first
    /// part, nothing (the hashes `null`) on the others.
    pub impostor: Option<ImpostorSummary>,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct ImpostorSummary {
    pub below: f32,
    pub color_hash: Option<String>,
    pub normal_hash: Option<String>,
    pub views: Option<u32>,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct LodLevelSummary {
    pub mesh_hash: String,
    pub tangent_hash: Option<String>,
    /// A skinned part's level's own joints and weights (ADR-0102); left
    /// out for any other's.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skin_hash: Option<String>,
    pub triangles: usize,
    /// `"prune"` (a subset of its small pieces, each scaled up) or
    /// `"simplify"` (edge collapse).
    pub method: &'static str,
    /// A simplified level's geometric error, in the mesh's units; 0 when
    /// pruned.
    pub error: f32,
    /// The screen size below which it's drawn.
    pub below: f32,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct BoundsSummary {
    pub min: [f32; 3],
    pub max: [f32; 3],
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct NodeTransformSummary {
    pub translation: [f32; 3],
    pub rotation: [f32; 4],
    pub scale: [f32; 3],
}

/// How a glTF import is laid out (ADR-0057). The default is one
/// `[[entity]]` per part, each named after its node, with the file's
/// placement baked into the meshes, as before.
#[derive(Debug, Clone, Default)]
pub struct ImportOptions {
    /// Emit one `[prefab.<name>]` with a part per glTF part (or the
    /// components directly, for a one-part file). Meshes are baked as by
    /// default, so the hashes are the default import's.
    pub prefab: Option<String>,
    /// Emit one `[prefab.<node>]` per glTF mesh node, its mesh in the
    /// node's own space (a kit's module at its own origin), its primitives
    /// as parts named after their materials.
    pub kit: bool,
    /// Generate levels of detail for every part (ADR-0068, ADR-0102): each
    /// part's `MeshRef.lod` in the fragment, and `lod` in its summary.
    pub lod: bool,
    /// Import an image as a terrain's heightmap (ADR-0070) rather than a
    /// texture: 16 bits of gray, and a `Terrain` entity as the fragment.
    pub heightmap: bool,
    /// An earlier import's store, whose skeleton and clips are kept where
    /// this import's are the same within a grid step (ADR-0097).
    pub like: Option<PathBuf>,
    /// The most texels a stored texture may have on its longest side
    /// (ADR-0103); for a glTF's textures or a loose image.
    pub max_texture_size: Option<u32>,
    /// Store a glTF's textures or a loose image BC7-compressed, mips and
    /// all (ADR-0106).
    pub compress_textures: bool,
    /// What a loose image holds, for its cap and its compression; color
    /// when not given. A glTF's materials say it of its own.
    pub texture_use: Option<TextureUse>,
}

impl ImportOptions {
    /// The options given that only a glTF takes.
    fn gltf_only(&self) -> Vec<&'static str> {
        [
            self.prefab.as_ref().map(|_| "prefab"),
            self.kit.then_some("kit"),
            self.lod.then_some("lod"),
            self.like.as_ref().map(|_| "like"),
        ]
        .into_iter()
        .flatten()
        .collect()
    }

    /// The options given that say how a texture is stored.
    fn of_textures(&self) -> Vec<&'static str> {
        [
            self.max_texture_size.map(|_| "max_texture_size"),
            self.compress_textures.then_some("compress_textures"),
            self.texture_use.map(|_| "texture_use"),
        ]
        .into_iter()
        .flatten()
        .collect()
    }

    fn validate(&self) -> Result<(), CliError> {
        if self.prefab.is_some() && self.kit {
            return Err(CliError::invalid_import_options(
                "'prefab' and 'kit' can't be combined: a kit is already one prefab per node",
                serde_json::json!({ "options": ["prefab", "kit"] }),
            ));
        }
        if let Some(name) = &self.prefab {
            let valid = !name.is_empty()
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
            if !valid {
                return Err(CliError::invalid_import_options(
                    format!("prefab name '{name}' must be non-empty and use only A-Z, a-z, 0-9, '_' and '-'"),
                    serde_json::json!({ "options": ["prefab"], "prefab": name }),
                ));
            }
        }
        if self.max_texture_size == Some(0) {
            return Err(CliError::invalid_import_options(
                "'max_texture_size' must be at least 1 texel",
                serde_json::json!({ "options": ["max_texture_size"], "max_texture_size": 0 }),
            ));
        }
        Ok(())
    }
}

/// Converts `input` (a glTF file, a loose image file, an HDR environment
/// map, a font file, or an audio file) into
/// `assets_dir`'s content-addressed store and builds a pasteable
/// scene-text-file fragment for it. The one place import + fragment-
/// formatting are joined, so both the `engine import` CLI command and
/// `engine-mcp`'s `import` tool share this path (see ADR-0007). `options`
/// apply to a glTF file (`heightmap` and `texture_use` to an image,
/// `max_texture_size` and `compress_textures` to either); given for anything else, they're an
/// `IMPORT_INVALID_OPTIONS` error rather than ignored.
pub fn import_asset_with(
    input: &Path,
    assets_dir: &Path,
    options: &ImportOptions,
) -> Result<ImportResult, CliError> {
    options.validate()?;
    let store = engine_assets::AssetStore::new(assets_dir);
    let extension = input
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();

    // A heightmap (ADR-0070) is an image read as heights, never a glTF's
    // option.
    if options.heightmap {
        let image = matches!(
            extension.as_str(),
            "png" | "tif" | "tiff" | "bmp" | "tga" | "webp" | "gif" | "pgm" | "pnm"
        );
        let mut others = options.gltf_only();
        others.extend(options.of_textures());
        if !image || !others.is_empty() {
            let mut given = vec!["heightmap"];
            given.extend(others);
            return Err(CliError::invalid_import_options(
                format!(
                    "'heightmap' reads a grayscale image (a 16-bit PNG, say) as a terrain's heights, alone; '{}' {}",
                    input.display(),
                    if image { "was given other options too" } else { "isn't such an image" }
                ),
                serde_json::json!({
                    "options": given,
                    "path": input.display().to_string(),
                }),
            ));
        }
        let imported = engine_assets::import_heightmap(input, &store)
            .map_err(|e| CliError::from_asset_error(&e))?;
        return Ok(ImportResult {
            fragment: fragment::heightmap_fragment(&imported),
            heightmap_hash: Some(imported.hash),
            heightmap_samples: Some([imported.width, imported.depth]),
            ..Default::default()
        });
    }

    let gltf = matches!(extension.as_str(), "gltf" | "glb");
    let image = matches!(
        extension.as_str(),
        "png" | "jpg" | "jpeg" | "bmp" | "gif" | "tga" | "webp"
    );
    let given = options.gltf_only();
    if !gltf && !given.is_empty() {
        return Err(CliError::invalid_import_options(
            format!(
                "'prefab', 'kit', 'lod' and 'like' only apply to a glTF file, not '{}'",
                input.display()
            ),
            serde_json::json!({
                "options": given,
                "path": input.display().to_string(),
            }),
        ));
    }

    let of_textures = options.of_textures();
    if !of_textures.is_empty() && !gltf && !image {
        return Err(CliError::invalid_import_options(
            format!(
                "'{}' only applies to a glTF file's textures or an image, not '{}'",
                of_textures.join("' and '"),
                input.display()
            ),
            serde_json::json!({
                "options": of_textures,
                "path": input.display().to_string(),
            }),
        ));
    }
    if options.texture_use.is_some() && (gltf || of_textures == ["texture_use"]) {
        return Err(CliError::invalid_import_options(
            if gltf {
                format!(
                    "'texture_use' only applies to a loose image: the materials of '{}' say what its textures hold",
                    input.display()
                )
            } else {
                "'texture_use' says how a texture is averaged down and compressed, so it needs 'max_texture_size' or 'compress_textures'".to_string()
            },
            serde_json::json!({
                "options": ["texture_use"],
                "path": input.display().to_string(),
            }),
        ));
    }

    match extension.as_str() {
        "gltf" | "glb" => {
            let space = if options.kit {
                engine_assets::MeshSpace::Node
            } else {
                engine_assets::MeshSpace::Model
            };
            let imported = engine_assets::import_gltf_with(
                input,
                &store,
                engine_assets::GltfImportOptions {
                    space,
                    lod: options.lod,
                    like: options.like.as_deref(),
                    max_texture_size: options.max_texture_size,
                    compress_textures: options.compress_textures,
                },
            )
            .map_err(|e| CliError::from_asset_error(&e))?;
            let layout = match (&options.prefab, options.kit) {
                (Some(name), _) => Layout::Prefab(name),
                (None, true) => Layout::Kit,
                (None, false) => Layout::Entities,
            };
            let parts = imported
                .parts
                .iter()
                .map(|p| ImportedPartSummary {
                    name: p.name.clone(),
                    node: p.node.clone(),
                    primitive: p.primitive.clone(),
                    prefab: match layout {
                        Layout::Prefab(name) => Some(name.to_string()),
                        Layout::Kit => Some(p.node.clone()),
                        Layout::Entities => None,
                    },
                    node_index: p.node_index,
                    node_name: p.node_name.clone(),
                    mesh_name: p.mesh_name.clone(),
                    material_name: p.material_name.clone(),
                    mesh_hash: p.mesh_hash.clone(),
                    triangles: p.triangles,
                    dropped_twins: p.dropped_twins,
                    lod: p.lod_sphere.map(|sphere| LodSummary {
                        center: sphere.center,
                        radius: sphere.radius,
                        levels: p
                            .lods
                            .iter()
                            .map(|l| LodLevelSummary {
                                mesh_hash: l.mesh_hash.clone(),
                                tangent_hash: l.tangent_hash.clone(),
                                skin_hash: l.skin_hash.clone(),
                                triangles: l.triangles,
                                method: l.method.as_str(),
                                error: l.error,
                                below: l.below,
                            })
                            .collect(),
                        impostor: p.impostor.as_ref().map(|i| ImpostorSummary {
                            below: i.below,
                            color_hash: i.atlas.as_ref().map(|a| a.color_hash.clone()),
                            normal_hash: i.atlas.as_ref().map(|a| a.normal_hash.clone()),
                            views: i.atlas.as_ref().map(|a| a.views),
                        }),
                    }),
                    bounds: BoundsSummary {
                        min: p.bounds.min,
                        max: p.bounds.max,
                    },
                    node_transform: NodeTransformSummary {
                        translation: p.node_transform.translation,
                        rotation: p.node_transform.rotation,
                        scale: p.node_transform.scale,
                    },
                })
                .collect();
            let (resized_textures, compressed_textures) = texture_summaries(&imported.textures);
            Ok(ImportResult {
                fragment: fragment::gltf_fragment(&imported, layout),
                mesh_hashes: imported.parts.iter().map(|p| p.mesh_hash.clone()).collect(),
                texture_hash: imported.parts.iter().find_map(|p| p.texture_hash.clone()),
                font_hash: None,
                skin_hashes: imported
                    .parts
                    .iter()
                    .filter_map(|p| p.skin_hash.clone())
                    .collect(),
                skeleton_hash: imported.skeleton_hash.clone(),
                joints: imported.joints.clone(),
                clip_hash: imported.clip_hash.clone(),
                clips: imported
                    .clips
                    .iter()
                    .map(|c| ImportedClipSummary {
                        name: c.name.clone(),
                        hash: c.hash.clone(),
                        duration: c.duration,
                        root_motion: c.root_motion.map(|m| ClipRootMotion::of(m, c.duration)),
                    })
                    .collect(),
                resized_textures,
                compressed_textures,
                parts,
                sockets: imported
                    .sockets
                    .iter()
                    .map(|s| ImportedSocketSummary {
                        name: s.name.clone(),
                        node_index: s.node_index,
                        node_name: s.node_name.clone(),
                        transform: NodeTransformSummary {
                            translation: s.transform.translation,
                            rotation: s.transform.rotation,
                            scale: s.transform.scale,
                        },
                    })
                    .collect(),
                ..Default::default()
            })
        }
        _ if image => {
            let texture = engine_assets::import_texture_with(
                input,
                &store,
                engine_assets::TextureImportOptions {
                    max_size: options.max_texture_size,
                    compress: options.compress_textures,
                    kind: options.texture_use.map(Into::into),
                },
            )
            .map_err(|e| CliError::from_asset_error(&e))?;
            let (resized_textures, compressed_textures) =
                texture_summaries(std::slice::from_ref(&texture));
            Ok(ImportResult {
                fragment: fragment::texture_fragment(&texture.hash),
                texture_hash: Some(texture.hash),
                resized_textures,
                compressed_textures,
                ..Default::default()
            })
        }
        "hdr" | "exr" => {
            let hash = engine_assets::import_environment_map(input, &store)
                .map_err(|e| CliError::from_asset_error(&e))?;
            Ok(ImportResult {
                fragment: fragment::environment_map_fragment(&hash),
                environment_map_hash: Some(hash),
                ..Default::default()
            })
        }
        "ttf" | "otf" => {
            let hash = engine_assets::import_font(input, &store)
                .map_err(|e| CliError::from_asset_error(&e))?;
            Ok(ImportResult {
                fragment: fragment::font_fragment(&hash),
                font_hash: Some(hash),
                ..Default::default()
            })
        }
        "wav" | "ogg" => {
            let hash = engine_assets::import_audio(input, &store)
                .map_err(|e| CliError::from_asset_error(&e))?;
            Ok(ImportResult {
                fragment: fragment::audio_fragment(&hash),
                audio_hash: Some(hash),
                ..Default::default()
            })
        }
        other => Err(CliError::unsupported_import_extension(input, other)),
    }
}
