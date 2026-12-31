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
    /// One entry per glTF part, in the fragment's order. Empty for every
    /// other kind of file.
    pub parts: Vec<ImportedPartSummary>,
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
            "parts": self.parts,
        })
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
    /// Generate levels of detail for every unskinned part (ADR-0068): each
    /// part's `MeshRef.lod` in the fragment, and `lod` in its summary.
    pub lod: bool,
    /// Import an image as a terrain's heightmap (ADR-0070) rather than a
    /// texture: 16 bits of gray, and a `Terrain` entity as the fragment.
    pub heightmap: bool,
    /// An earlier import's store, whose skeleton and clips are kept where
    /// this import's are the same within a grid step (ADR-0097).
    pub like: Option<PathBuf>,
}

impl ImportOptions {
    fn is_default(&self) -> bool {
        self.prefab.is_none() && !self.kit && !self.lod && !self.heightmap && self.like.is_none()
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
        Ok(())
    }
}

/// Converts `input` (a glTF file, a loose image file, an HDR environment
/// map, a font file, or an audio file) into
/// `assets_dir`'s content-addressed store and builds a pasteable
/// scene-text-file fragment for it. The one place import + fragment-
/// formatting are joined, so both the `engine import` CLI command and
/// `engine-mcp`'s `import` tool share this path (see ADR-0007). `options`
/// only apply to a glTF file; given for anything else, they're an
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
        let gltf_options: Vec<&str> = [
            options.prefab.as_ref().map(|_| "prefab"),
            options.kit.then_some("kit"),
            options.lod.then_some("lod"),
            options.like.as_ref().map(|_| "like"),
        ]
        .into_iter()
        .flatten()
        .collect();
        if !image || !gltf_options.is_empty() {
            let mut given = vec!["heightmap"];
            given.extend(gltf_options);
            return Err(CliError::invalid_import_options(
                format!(
                    "'heightmap' reads a grayscale image (a 16-bit PNG, say) as a terrain's heights, alone; '{}' {}",
                    input.display(),
                    if image { "was given glTF options too" } else { "isn't such an image" }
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

    if !options.is_default() && !matches!(extension.as_str(), "gltf" | "glb") {
        let given: Vec<&str> = [
            options.prefab.as_ref().map(|_| "prefab"),
            options.kit.then_some("kit"),
            options.lod.then_some("lod"),
            options.like.as_ref().map(|_| "like"),
        ]
        .into_iter()
        .flatten()
        .collect();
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
                    lod: p.lod_sphere.map(|sphere| LodSummary {
                        center: sphere.center,
                        radius: sphere.radius,
                        levels: p
                            .lods
                            .iter()
                            .map(|l| LodLevelSummary {
                                mesh_hash: l.mesh_hash.clone(),
                                tangent_hash: l.tangent_hash.clone(),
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
                parts,
                ..Default::default()
            })
        }
        "png" | "jpg" | "jpeg" | "bmp" | "gif" | "tga" | "webp" => {
            let hash = engine_assets::import_texture(input, &store)
                .map_err(|e| CliError::from_asset_error(&e))?;
            Ok(ImportResult {
                fragment: fragment::texture_fragment(&hash),
                texture_hash: Some(hash),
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
