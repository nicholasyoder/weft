use std::path::Path;

use glam::{Mat4, Vec3};

use super::ambient_occlusion::OcclusionSettings;
use super::clusters::ClusterView;
use super::core::validate_msaa;
use super::lighting::{
    environment_lighting, ground_direct_irradiance, haze_uniforms, light_direction, spot_cone,
    sun_disc, validate_light, GroundLighting, IblSource, Lights, LIGHT_DIR, MAX_LIGHTS,
};
use super::optics::{ExtractedOptic, ExtractedOpticPip};
use super::post::TonemapSettings;
use super::probes::{ProbeVolume, MAX_LIGHT_PROBES};
use super::shadows::{
    cascades_for, local_shadow, CascadeCamera, LocalShadow, MAX_LOCAL_SHADOW_VIEWS, SHADOW_CASCADES,
};
use super::sky::SkySettings;
use super::ui::TextDrawable;
use super::uniforms::{
    GpuDecal, GpuLight, GpuShadowView, LightingUniforms, ParticleInstance, SkyParams,
    GROUND_LOBE_VEC4S, HAZE_SKY_VEC4S, LIGHT_DIRECTIONAL, LIGHT_POINT, LIGHT_SPOT,
};
use crate::camera::{RenderCamera, CAMERA_OVERRIDE_LABEL};
use crate::components::{
    AlphaMode, Camera, Light, LightKind, LightProbe, Material, MeshRef, Text, ViewModel,
};
use crate::drawables::{
    expand_levels, scatter_drawables, Drawable, DrawableCache, Item, SwayParams, INDEX_MASK,
};
use crate::error::RenderError;
use crate::particles::{
    EmitterTrack, ParticleBlend, ParticleEmitter, SimulationSpace, MAX_PARTICLES,
};
use crate::terrain::{terrain_drawables, validate_terrain, TerrainGeometries};
use engine_core::{EnvironmentSettings, HudQuad, Optic, Transform, Wind};

/// Every live particle in the scene this frame (ADR-0039), evaluated on
/// the CPU by `extract_scene`: one instance array, split into one batch per
/// emitter (entity order) so each draw binds that emitter's sprite.
#[derive(Debug, Default)]
pub(super) struct ExtractedParticles {
    pub(super) instances: Vec<ParticleInstance>,
    /// Each instance's opacity (ADR-0108); 1 for one that adds light,
    /// whose color has it already.
    pub(super) opacities: Vec<f32>,
    /// Each instance's streak in the world (ADR-0110), xyz in metres; w is
    /// 1 for a drop, which has an edge, and 0 for a puff.
    pub(super) streaks: Vec<[f32; 4]>,
    /// One per emitter with live particles.
    pub(super) batches: Vec<ParticleBatch>,
    /// The camera's world-space right and up vectors (`w` unused): the
    /// view matrix's first two rows, so each quad lies in the view plane.
    pub(super) right: [f32; 4],
    pub(super) up: [f32; 4],
}

/// One emitter's live particles.
#[derive(Debug, Clone)]
pub(super) struct ParticleBatch {
    /// Its sprite's hash.
    pub(super) texture: Option<String>,
    pub(super) range: std::ops::Range<u32>,
    pub(super) mode: ParticleMode,
}

/// How an emitter's particles are drawn (ADR-0108).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct ParticleMode {
    /// Blended over what's behind rather than added to it.
    pub(super) alpha: bool,
    pub(super) lit: bool,
    pub(super) soft_distance: f32,
}

impl ParticleMode {
    /// Whether only the see-through pass can draw it (ADR-0107); plain
    /// additive ones need nothing but the main pass.
    pub(super) fn needs_see_through(&self) -> bool {
        self.alpha || self.lit || self.soft_distance > 0.0
    }
}

/// Everything `draw()` needs from the ECS world for one frame, but the
/// drawables, which `extract_scene` syncs into the context's
/// `DrawableCache` (ADR-0058).
pub(super) struct ExtractedScene {
    pub(super) view_proj: Mat4,
    pub(super) camera_pos: Vec3,
    /// The projection's vertical scale, `1 / tan(fov_y / 2)`: how levels
    /// of detail measure screen size (ADR-0068).
    pub(super) lod_scale: f32,
    pub(super) texts: Vec<TextDrawable>,
    /// The HUD's flat quads (ADR-0123), validated, in drawing order.
    pub(super) quads: Vec<HudQuad>,
    pub(super) lights: Lights,
    pub(super) ibl_source: IblSource,
    /// The crossfade's second environment (ADR-0040), when `map_b` is set.
    pub(super) ibl_source_b: Option<IblSource>,
    pub(super) sky: Option<SkySettings>,
    pub(super) particles: ExtractedParticles,
    pub(super) tonemap: TonemapSettings,
    pub(super) msaa: u32,
    /// The scene's light probes (ADR-0054), validated, in entity order.
    pub(super) probes: Vec<ProbeVolume>,
    /// The wind (ADR-0082), validated, when it blows (`strength > 0`).
    pub(super) wind: Option<Wind>,
    /// Ambient occlusion (ADR-0105), validated, when it's on
    /// (`strength > 0`).
    pub(super) ambient_occlusion: Option<OcclusionSettings>,
    /// What the fluids wet (ADR-0109), set by `fluids::extract`.
    pub(super) decals: Vec<GpuDecal>,
    /// Bodies of water (ADR-0111), set by `fluids::extract` too.
    pub(super) waters: Vec<super::water::ExtractedWater>,
    /// What makes one of them live (ADR-0116).
    pub(super) live: Option<super::rivers::ExtractedLive>,
    /// The scene's `LiquidBox`es (ADR-0117).
    pub(super) boxes: Vec<super::liquid::ExtractedBox>,
    /// What burns (ADR-0130).
    pub(super) fires: Vec<super::combustion::ExtractedFire>,
    /// What those asleep will need when they wake.
    pub(super) asleep_fires: Vec<super::combustion::Shape>,
    /// Running water (ADR-0113), and strips (ADR-0114): from there too,
    /// after the beams (ADR-0127).
    pub(super) streams: Vec<super::streams::ExtractedStream>,
    pub(super) ribbons: Vec<super::ribbons::ExtractedRibbon>,
    /// The camera its clusters are cut from.
    pub(super) cluster_view: ClusterView,
    /// The camera's near and far planes, metres.
    pub(super) near_far: [f32; 2],
    /// How view models are seen (ADR-0122); `None` from a viewpoint that
    /// isn't a camera of the scene, whose they aren't.
    pub(super) view_models: Option<ViewModelView>,
    /// Visible validated `Optic` lenses on view models.
    pub(super) optics: Vec<ExtractedOptic>,
    /// Active Picture-in-Picture magnified scope camera, when one exists.
    pub(super) optic_pip: Option<ExtractedOpticPip>,
}

/// The view view models are drawn in (ADR-0122).
#[derive(Debug, Clone, Copy)]
pub(super) struct ViewModelView {
    /// The camera's space, which they're placed in, to the world.
    pub(super) to_world: Mat4,
    /// Camera space to clip space with the view-model field of view and near plane.
    pub(super) proj: Mat4,
    /// The world to clip space, with their field of view and near plane.
    pub(super) view_proj: Mat4,
    /// Its planes, metres.
    pub(super) near_far: [f32; 2],
    /// Ratio `tan(fov_main / 2) / tan(fov_vm / 2)` for true angular optics.
    pub(super) k_fov: f32,
}

/// Saved primary-camera fields while temporarily preparing secondary (PiP)
/// passes against `ExtractedScene`.
pub(super) struct SavedSceneCamera {
    view_proj: Mat4,
    camera_pos: Vec3,
    lod_scale: f32,
    cluster_view: ClusterView,
    msaa: u32,
    view_models: Option<ViewModelView>,
    particle_right: [f32; 4],
    particle_up: [f32; 4],
    shadow_forward: [f32; 4],
}

impl ExtractedScene {
    /// Temporarily points `self` at `pip`'s camera so shared see-through,
    /// particle, ribbon, and combustion helpers prepare from the PiP view.
    pub(super) fn swap_optic_camera(&mut self, pip: &ExtractedOpticPip) -> SavedSceneCamera {
        let saved = SavedSceneCamera {
            view_proj: self.view_proj,
            camera_pos: self.camera_pos,
            lod_scale: self.lod_scale,
            cluster_view: self.cluster_view,
            msaa: self.msaa,
            view_models: self.view_models,
            particle_right: self.particles.right,
            particle_up: self.particles.up,
            shadow_forward: self.lights.uniforms.shadow_forward,
        };
        self.view_proj = pip.view_proj;
        self.camera_pos = pip.camera_pos;
        self.lod_scale = pip.lod_scale;
        self.cluster_view = pip.cluster_view;
        self.msaa = pip.msaa;
        self.view_models = None;
        self.particles.right = pip.right.extend(0.0).to_array();
        self.particles.up = pip.up.extend(0.0).to_array();
        self.lights.uniforms.shadow_forward = pip.forward.extend(0.0).to_array();
        saved
    }

    /// Restores the primary camera saved by [`Self::swap_optic_camera`].
    pub(super) fn restore_optic_camera(&mut self, saved: SavedSceneCamera) {
        self.view_proj = saved.view_proj;
        self.camera_pos = saved.camera_pos;
        self.lod_scale = saved.lod_scale;
        self.cluster_view = saved.cluster_view;
        self.msaa = saved.msaa;
        self.view_models = saved.view_models;
        self.particles.right = saved.particle_right;
        self.particles.up = saved.particle_up;
        self.lights.uniforms.shadow_forward = saved.shadow_forward;
    }
}

/// View models' near plane, metres, when the camera's isn't nearer: a
/// stock against the cheek isn't cut. Their depth is their own, so it costs
/// the world's no precision.
const VIEW_MODEL_NEAR: f32 = 0.01;

/// Packs a `Material`'s UV transform for the shader, rejecting values that
/// can't tile sensibly (ADR-0028). A scene file can't spell NaN or infinity
/// in a way that survives loading (TOML `nan` reaches serde as JSON null, a
/// `SCENE_COMPONENT_ERROR`), so the finiteness checks guard programmatically
/// built worlds and script writes; the positivity check is the one a scene
/// author hits. Zero would collapse the texture to one texel, and negative
/// (mirrored) tiling would need the tangent frame flipped to keep normal
/// maps correct, which nothing needs yet.
fn validate_uv_transform(
    entity: hecs::Entity,
    material: &Material,
) -> Result<[f32; 4], RenderError> {
    let invalid = |reason: String| RenderError::InvalidMaterial {
        entity: format!("{entity:?}"),
        reason,
    };
    let [su, sv] = material.uv_scale;
    if !(su.is_finite() && sv.is_finite() && su > 0.0 && sv > 0.0) {
        return Err(invalid(format!(
            "uv_scale must be two finite, positive numbers (got {:?})",
            material.uv_scale
        )));
    }
    let [ou, ov] = material.uv_offset;
    if !(ou.is_finite() && ov.is_finite()) {
        return Err(invalid(format!(
            "uv_offset must be two finite numbers (got {:?})",
            material.uv_offset
        )));
    }
    Ok([su, sv, ou, ov])
}

/// The cosine and sine of a `Material`'s `uv_rotation` (ADR-0049), which
/// must be finite. No rotation is exactly `[1, 0]`, which the shaders read
/// as "unrotated" and skip, so unrotated materials draw as they did before
/// the field existed. Computed in `f64` and rounded once, so the pair is
/// the same on every platform's libm to within that rounding.
fn validate_uv_rotation(
    entity: hecs::Entity,
    material: &Material,
) -> Result<[f32; 2], RenderError> {
    let rotation = material.uv_rotation;
    if !rotation.is_finite() {
        return Err(RenderError::InvalidMaterial {
            entity: format!("{entity:?}"),
            reason: format!("uv_rotation must be a finite number of radians (got {rotation:?})"),
        });
    }
    if rotation == 0.0 {
        return Ok([1.0, 0.0]);
    }
    let (sin, cos) = f64::from(rotation).sin_cos();
    Ok([cos as f32, sin as f32])
}

/// Checks a `Material`'s `color`, `roughness`, `metallic` and
/// `normal_scale` are finite: NaN or infinity would poison shading and tone
/// mapping. No range is imposed beyond that.
fn validate_material_factors(entity: hecs::Entity, material: &Material) -> Result<(), RenderError> {
    let reason = if !material.color.iter().all(|c| c.is_finite()) {
        format!(
            "color must be three finite numbers (got {:?})",
            material.color
        )
    } else if !material.roughness.is_finite() {
        format!("roughness must be finite (got {:?})", material.roughness)
    } else if !material.metallic.is_finite() {
        format!("metallic must be finite (got {:?})", material.metallic)
    } else if !material.normal_scale.is_finite() {
        format!(
            "normal_scale must be finite (got {:?})",
            material.normal_scale
        )
    } else {
        return Ok(());
    };
    Err(RenderError::InvalidMaterial {
        entity: format!("{entity:?}"),
        reason,
    })
}

/// `RENDER_INVALID_TRANSFORM` for a drawn mesh whose `Transform` isn't
/// finite: its bounds would be NaN, and it would be culled from every view
/// without a word.
fn validate_drawable_transform(entity: hecs::Entity, t: &Transform) -> Result<(), RenderError> {
    if t.position.is_finite() && t.rotation.is_finite() && t.scale.is_finite() {
        return Ok(());
    }
    Err(RenderError::InvalidTransform {
        entity: format!("{entity:?}"),
        reason: format!(
            "position {:?}, rotation {:?} and scale {:?} must all be finite",
            t.position.to_array(),
            t.rotation.to_array(),
            t.scale.to_array()
        ),
    })
}

/// Checks a `Material`'s emissive radiance (ADR-0037): each component
/// finite and non-negative. Above 1 is fine — emissive is HDR radiance,
/// not a reflectance — but negative light would subtract from the lit
/// result, and NaN or infinity would poison tone mapping (and bloom).
fn validate_emissive(entity: hecs::Entity, material: &Material) -> Result<[f32; 3], RenderError> {
    let emissive = material.emissive;
    if !emissive.iter().all(|c| c.is_finite() && *c >= 0.0) {
        return Err(RenderError::InvalidMaterial {
            entity: format!("{entity:?}"),
            reason: format!(
                "emissive must be three finite, non-negative numbers (got {emissive:?})"
            ),
        });
    }
    Ok(emissive)
}

/// Checks a `Material`'s `alpha` or `alpha_cutoff` (ADR-0048), named by
/// `field`: finite and in `[0, 1]`, glTF's range. Checked in every alpha
/// mode, so a typo fails before the mode that reads it is set.
fn validate_alpha(entity: hecs::Entity, field: &str, value: f32) -> Result<f32, RenderError> {
    if !(value.is_finite() && (0.0..=1.0).contains(&value)) {
        return Err(RenderError::InvalidMaterial {
            entity: format!("{entity:?}"),
            reason: format!("{field} must be a finite number from 0 to 1 (got {value:?})"),
        });
    }
    Ok(value)
}

/// Checks what a `Material` lets through (ADR-0107) and packs it for the
/// shaders: `MaterialUniform`'s `see_through` and `absorption`. Set on a
/// material that isn't `"blend"` it would do nothing, so it's refused.
fn see_through_words(
    entity: hecs::Entity,
    material: &Material,
) -> Result<[[f32; 4]; 2], RenderError> {
    let invalid = |reason: String| {
        Err(RenderError::InvalidMaterial {
            entity: format!("{entity:?}"),
            reason,
        })
    };
    if material.alpha_mode != AlphaMode::Blend {
        let default = Material::default();
        let set = [
            ("transmission", material.transmission != 0.0),
            ("ior", material.ior != default.ior),
            ("refraction", material.refraction != default.refraction),
            ("thickness", material.thickness != 0.0),
            (
                "absorption_color",
                material.absorption_color != default.absorption_color,
            ),
            (
                "absorption_distance",
                material.absorption_distance != default.absorption_distance,
            ),
        ];
        return match set.iter().find(|(_, set)| *set) {
            Some((field, _)) => invalid(format!(
                "{field} applies only with alpha_mode = \"blend\", which is see-through"
            )),
            None => Ok([[0.0; 4]; 2]),
        };
    }
    for (field, value) in [
        ("transmission", material.transmission),
        ("refraction", material.refraction),
    ] {
        validate_alpha(entity, field, value)?;
    }
    let (ior, thickness) = (material.ior, material.thickness);
    if !(ior.is_finite() && (1.0..=3.0).contains(&ior)) {
        return invalid(format!(
            "ior must be a finite number from 1 to 3 (got {ior:?})"
        ));
    }
    if !(thickness.is_finite() && thickness >= 0.0) {
        return invalid(format!(
            "thickness must be a finite, non-negative number of metres (got {thickness:?})"
        ));
    }
    let (color, distance) = (material.absorption_color, material.absorption_distance);
    if !color
        .iter()
        .all(|c| c.is_finite() && (0.0..=1.0).contains(c))
    {
        return invalid(format!(
            "absorption_color must be three finite numbers from 0 to 1, what's left of white \
             light (got {color:?})"
        ));
    }
    if !(distance.is_finite() && distance > 0.0) {
        return invalid(format!(
            "absorption_distance must be a finite, positive number of metres (got {distance:?})"
        ));
    }
    // Black would absorb infinitely much; a millionth looks the same.
    let [r, g, b] = color.map(|c| -c.max(1e-6).ln() / distance);
    Ok([
        [
            material.transmission,
            material.ior,
            material.refraction,
            material.thickness,
        ],
        // `-ln(1)` is -0.
        [r.max(0.0), g.max(0.0), b.max(0.0), 0.0],
    ])
}

/// Checks a `Material`'s `occlusion_strength` (ADR-0043) and returns the
/// strength the shader sees. glTF's range: finite, in `[0, 1]` (0 ignores
/// the map, 1 applies it fully); above 1 would push occlusion past black,
/// and below 0 would brighten the very cavities it's meant to darken.
/// Without an `occlusion_texture` the result is 0 whatever the field says,
/// which the shader reads as "no occlusion" and skips.
fn occlusion_strength_for(entity: hecs::Entity, material: &Material) -> Result<f32, RenderError> {
    let strength = material.occlusion_strength;
    if !(strength.is_finite() && (0.0..=1.0).contains(&strength)) {
        return Err(RenderError::InvalidMaterial {
            entity: format!("{entity:?}"),
            reason: format!(
                "occlusion_strength must be a finite number from 0 to 1 (got {strength:?})"
            ),
        });
    }
    Ok(match material.occlusion_texture {
        Some(_) => strength,
        None => 0.0,
    })
}

/// `RENDER_INVALID_CAMERA` for a camera that can't make a view: a
/// non-finite position or target, a target at its position, a `near` that
/// isn't positive, a `far` not beyond it, or a `fov_y_degrees` outside
/// (0, 180).
fn validate_camera(
    entity: Option<hecs::Entity>,
    t: &Transform,
    camera: &Camera,
) -> Result<(), RenderError> {
    let reason = if !(t.position.is_finite() && camera.target.is_finite()) {
        "its Transform.position and target must be finite".to_string()
    } else if camera.target == t.position {
        format!(
            "its target {} is its position: it must look somewhere",
            camera.target
        )
    } else if !(camera.near.is_finite() && camera.near > 0.0) {
        format!(
            "near = {} — it must be a finite distance above 0",
            camera.near
        )
    } else if !(camera.far.is_finite() && camera.far > camera.near) {
        format!(
            "far = {} — it must be finite and beyond near ({})",
            camera.far, camera.near
        )
    } else if !(camera.fov_y_degrees > 0.0 && camera.fov_y_degrees < 180.0) {
        format!(
            "fov_y_degrees = {} — it must be above 0 and below 180",
            camera.fov_y_degrees
        )
    } else if let Some(fov) = camera
        .view_model_fov_y_degrees
        .filter(|fov| !(*fov > 0.0 && *fov < 180.0))
    {
        format!("view_model_fov_y_degrees = {fov} — it must be above 0 and below 180")
    } else {
        return Ok(());
    };
    let entity = entity
        .map(|e| format!("{e:?}"))
        .unwrap_or_else(|| CAMERA_OVERRIDE_LABEL.to_string());
    Err(RenderError::InvalidCamera { entity, reason })
}

/// `terrains` and `assets_dir` are where a `Terrain`'s heights are loaded
/// from (ADR-0070); without an assets dir a terrain fails to draw.
/// `camera_override`, when set, selects a named `Camera` entity or replaces
/// the viewpoint (ADR-0093) without mutating `world`.
#[allow(clippy::too_many_arguments)]
pub(super) fn extract_scene(
    world: &hecs::World,
    width: u32,
    height: u32,
    environment: EnvironmentSettings,
    cache: &mut DrawableCache,
    terrains: &mut TerrainGeometries,
    assets_dir: Option<&Path>,
    camera_override: Option<&RenderCamera>,
) -> Result<ExtractedScene, RenderError> {
    extract_by_id(
        world,
        width,
        height,
        environment,
        cache,
        terrains,
        assets_dir,
        camera_override,
    )
    .map_err(|e| e.naming_entities(world))
}

/// Resolves the active camera from `world` and an optional [`RenderCamera`]
/// override (ADR-0093).
fn resolve_camera(
    world: &hecs::World,
    cameras: &[(hecs::Entity, Transform, Camera)],
    camera_override: Option<&RenderCamera>,
) -> Result<(Option<hecs::Entity>, Transform, Camera), RenderError> {
    match camera_override {
        None => match cameras.len() {
            0 => Err(RenderError::NoCamera),
            1 => Ok((Some(cameras[0].0), cameras[0].1, cameras[0].2)),
            n => Err(RenderError::MultipleCameras(n)),
        },
        Some(RenderCamera::Named(name)) => {
            let mut available: Vec<String> = cameras
                .iter()
                .filter_map(|(e, _, _)| {
                    world
                        .get::<&engine_core::SceneName>(*e)
                        .ok()
                        .map(|n| n.0.clone())
                })
                .collect();
            available.sort();
            available.dedup();
            let matches: Vec<_> = cameras
                .iter()
                .filter(|(e, _, _)| {
                    world
                        .get::<&engine_core::SceneName>(*e)
                        .ok()
                        .is_some_and(|n| n.0 == *name)
                })
                .copied()
                .collect();
            match matches.len() {
                1 => Ok((Some(matches[0].0), matches[0].1, matches[0].2)),
                0 => {
                    let available_msg = if available.is_empty() {
                        "scene has no named Camera entities".to_string()
                    } else {
                        format!("available: {}", available.join(", "))
                    };
                    Err(RenderError::UnknownCamera {
                        camera: name.clone(),
                        available,
                        relative_to: false,
                        reason: format!("no Camera entity named '{name}' ({available_msg})"),
                    })
                }
                n => Err(RenderError::UnknownCamera {
                    camera: name.clone(),
                    available,
                    relative_to: false,
                    reason: format!(
                        "camera '{name}' is ambiguous: {n} Camera entities share that name"
                    ),
                }),
            }
        }
        Some(RenderCamera::View {
            position,
            target,
            relative_to,
            fov_y_degrees,
        }) => {
            let origin = match relative_to {
                None => Vec3::ZERO,
                Some(anchor) => {
                    let mut matches: Vec<_> = world
                        .query::<(&engine_core::SceneName, &Transform)>()
                        .iter()
                        .filter(|(_, (n, _))| n.0 == *anchor)
                        .map(|(e, (_, t))| (e, *t))
                        .collect();
                    matches.sort_by_key(|(e, _)| e.to_bits());
                    match matches.len() {
                        1 => matches[0].1.position,
                        0 => {
                            return Err(RenderError::UnknownCamera {
                                camera: anchor.clone(),
                                available: Vec::new(),
                                relative_to: true,
                                reason: format!(
                                    "camera relative_to '{anchor}' matched no entity with a Transform"
                                ),
                            });
                        }
                        n => {
                            return Err(RenderError::UnknownCamera {
                                camera: anchor.clone(),
                                available: Vec::new(),
                                relative_to: true,
                                reason: format!(
                                    "camera relative_to '{anchor}' is ambiguous: {n} entities share that name"
                                ),
                            });
                        }
                    }
                }
            };
            let mut camera = cameras.first().map(|(_, _, c)| *c).unwrap_or(Camera {
                target: Vec3::ZERO,
                fov_y_degrees: 45.0,
                near: 0.1,
                far: 100.0,
                exposure: 0.0,
                tonemap: crate::components::Tonemap::default(),
                msaa: crate::components::DEFAULT_MSAA,
                bloom: 0.0,
                shadow_distance: crate::components::DEFAULT_SHADOW_DISTANCE,
                view_model_fov_y_degrees: None,
            });
            camera.target = origin + *target;
            if let Some(fov) = fov_y_degrees {
                camera.fov_y_degrees = *fov;
            }
            let transform = Transform::from_position(origin + *position);
            Ok((None, transform, camera))
        }
    }
}

/// [`extract_scene`], its errors naming entities by raw id.
#[allow(clippy::too_many_arguments)]
fn extract_by_id(
    world: &hecs::World,
    width: u32,
    height: u32,
    environment: EnvironmentSettings,
    cache: &mut DrawableCache,
    terrains: &mut TerrainGeometries,
    assets_dir: Option<&Path>,
    camera_override: Option<&RenderCamera>,
) -> Result<ExtractedScene, RenderError> {
    let mut cameras: Vec<_> = world
        .query::<(&Transform, &Camera)>()
        .iter()
        .map(|(e, (t, c))| (e, *t, *c))
        .collect();
    cameras.sort_by_key(|(e, _, _)| e.to_bits());
    let (camera_entity, camera_transform, camera) =
        resolve_camera(world, &cameras, camera_override)?;
    validate_camera(camera_entity, &camera_transform, &camera)?;
    if !camera.exposure.is_finite() {
        return Err(RenderError::InvalidExposure(camera.exposure));
    }
    let msaa = validate_msaa(camera.msaa)?;
    if !(camera.bloom.is_finite() && (0.0..=1.0).contains(&camera.bloom)) {
        return Err(RenderError::InvalidBloom(camera.bloom));
    }
    if !(camera.shadow_distance.is_finite() && camera.shadow_distance > camera.near) {
        return Err(RenderError::InvalidShadowDistance {
            shadow_distance: camera.shadow_distance,
            near: camera.near,
        });
    }
    let aspect = width as f32 / height as f32;
    let cascade_camera = CascadeCamera {
        position: camera_transform.position,
        forward: (camera.target - camera_transform.position).normalize_or_zero(),
        tan_half_fov_y: (camera.fov_y_degrees.to_radians() * 0.5).tan(),
        aspect,
        near: camera.near,
        distance: camera.shadow_distance.min(camera.far),
    };

    // The drawables, into the context's cache (ADR-0058): only new or
    // changed ones are built and validated, in entity order.
    let store = assets_dir.map(engine_assets::AssetStore::new);
    cache.sync(world, &mut |e, t, item| {
        let (m, mat, palette, scatter, sway, view_model, optic) = match item {
            Item::Mesh(m, mat, palette, scatter, sway, view_model, optic) => {
                (m, mat, palette, scatter, sway, view_model, optic)
            }
            Item::Terrain(terrain) => {
                // A terrain (ADR-0070): a drawable per chunk and level.
                validate_terrain(e, t, terrain)?;
                let store = store.as_ref().ok_or_else(|| RenderError::InvalidTerrain {
                    entity: format!("{e:?}"),
                    reason: "there's no asset store to load its heightmap from".to_string(),
                })?;
                let geometry = terrains.get(terrain, store)?;
                return Ok(terrain_drawables(e, t, terrain, geometry));
            }
        };
        validate_drawable_transform(e, t)?;
        validate_material_factors(e, mat)?;
        // Wind sway (ADR-0082): not on a skinned mesh, whose joints pose
        // it.
        if let Some(sway) = sway {
            let invalid = |reason: String| RenderError::InvalidSway {
                entity: format!("{e:?}"),
                reason,
            };
            sway.validate().map_err(invalid)?;
            if m.skin.is_some() {
                return Err(invalid("a skinned mesh can't sway".to_string()));
            }
        }
        // A view model (ADR-0122): what it can't be drawn as in its pass.
        if view_model {
            let reason = if scatter.is_some() {
                "a view model can't be scattered"
            } else if sway.is_some() {
                "a view model can't sway in the wind"
            } else {
                ""
            };
            if !reason.is_empty() {
                return Err(RenderError::InvalidViewModel {
                    entity: format!("{e:?}"),
                    reason: reason.to_string(),
                });
            }
        }
        let base = Drawable {
            entity: e,
            transform: *t,
            mesh: m.mesh.clone(),
            color: mat.color,
            roughness: mat.roughness,
            metallic: mat.metallic,
            texture: mat.texture.clone(),
            metallic_roughness_texture: mat.metallic_roughness_texture.clone(),
            normal_texture: mat.normal_texture.clone(),
            normal_scale: mat.normal_scale,
            emissive_texture: mat.emissive_texture.clone(),
            emissive: validate_emissive(e, mat)?,
            occlusion_texture: mat.occlusion_texture.clone(),
            occlusion_strength: occlusion_strength_for(e, mat)?,
            uv_transform: validate_uv_transform(e, mat)?,
            uv_rotation: validate_uv_rotation(e, mat)?,
            receives_decals: m.receives_decals,
            double_sided: mat.double_sided,
            // A hidden mesh (ADR-0060) is drawn by no pass.
            visible: m.visible,
            casts_shadow: m.visible && m.casts_shadow && !view_model,
            two_sided_shadow: m.two_sided_shadow,
            // What lets the scene through isn't captured (ADR-0107): over
            // black, as a capture draws it, it would hide what's behind.
            in_light_probes: m.visible
                && m.in_light_probes
                && !view_model
                && !(mat.alpha_mode == AlphaMode::Blend && mat.transmission > 0.0),
            alpha_mode: mat.alpha_mode,
            alpha: validate_alpha(e, "alpha", mat.alpha)?,
            alpha_cutoff: validate_alpha(e, "alpha_cutoff", mat.alpha_cutoff)?,
            see_through: see_through_words(e, mat)?,
            skin: m.skin.clone(),
            joint_matrices: palette.map(|p| p.matrices.clone()),
            tangent: m.tangent.clone(),
            level: 0,
            lod: None,
            impostor: None,
            terrain: None,
            cluster: None,
            sway: sway.map(SwayParams::of),
            view_model,
            optic,
        };
        // Levels of detail (ADR-0068): a drawable per level with a mesh.
        m.validate_lod()
            .map_err(|reason| RenderError::InvalidMeshLod {
                entity: format!("{e:?}"),
                reason,
            })?;
        // A view model is always near: its own mesh is the one drawn.
        let levels = expand_levels(base, m.lod.as_ref().filter(|_| !view_model));
        let Some(scatter) = scatter else {
            return Ok(levels);
        };
        // A scatter (ADR-0078): every level at every placement, cell by
        // cell.
        let invalid = |reason: String| RenderError::InvalidScatter {
            entity: format!("{e:?}"),
            reason,
        };
        scatter.validate().map_err(invalid)?;
        if m.skin.is_some() {
            return Err(invalid("a skinned mesh can't be scattered".to_string()));
        }
        Ok(scatter_drawables(&levels, scatter))
    })?;
    // Every instance must fit a visible-list entry's index (ADR-0078),
    // looked at again only when something changed (ADR-0077).
    if cache.changed.rebuilt.as_ref().is_none_or(|r| !r.is_empty()) {
        let instances = cache.drawables.len()
            + cache
                .drawables
                .iter()
                .filter_map(|d| d.cluster.as_ref())
                .map(|c| c.data.models.len())
                .sum::<usize>();
        if instances > INDEX_MASK as usize + 1 {
            *cache = DrawableCache::default();
            return Err(RenderError::TooManyInstances {
                instances,
                max: INDEX_MASK as usize + 1,
            });
        }
    }

    let mut texts: Vec<_> = world
        .query::<&Text>()
        .iter()
        .map(|(e, t)| {
            (
                e,
                TextDrawable {
                    content: t.content.clone(),
                    x: t.x,
                    y: t.y,
                    size: t.size,
                    color: [t.color[0], t.color[1], t.color[2], 1.0],
                    font: t.font.clone(),
                    anchor: t.anchor,
                },
            )
        })
        .collect();
    texts.sort_by_key(|(e, _)| e.to_bits());

    // Flat quads (ADR-0123), in the order they're drawn in.
    let mut quads: Vec<_> = world
        .query::<&HudQuad>()
        .iter()
        .map(|(e, quad)| (e, *quad))
        .collect();
    quads.sort_by_key(|(e, quad)| (quad.layer, e.to_bits()));
    for (e, quad) in &quads {
        quad.validate()
            .map_err(|reason| RenderError::InvalidHudQuad {
                entity: format!("{e:?}"),
                reason,
            })?;
    }

    let mut scene_lights: Vec<_> = world
        .query::<(&Transform, &Light)>()
        .iter()
        .map(|(e, (t, l))| (e, *t, *l))
        .collect();
    scene_lights.sort_by_key(|(e, _, _)| e.to_bits());
    // A fire's own light (ADR-0130), dark until the GPU has found how
    // bright it is.
    let super::combustion::Extracted {
        awake: mut fires,
        asleep: asleep_fires,
        unlit,
    } = super::combustion::extract(world)?;
    for fire in &mut fires {
        if let Some((at, light)) = fire.light_at() {
            fire.light = Some(scene_lights.len());
            scene_lights.push((
                fire.entity,
                Transform::from_position(at),
                Light {
                    kind: LightKind::Point { range: light.range },
                    color: [1.0; 3],
                    intensity: 0.0,
                    casts_shadow: light.shadows,
                },
            ));
        }
    }
    // One that's asleep keeps its place among them, reaching nothing, so
    // that waking it doesn't change what the scene is drawn with.
    scene_lights.extend(unlit.into_iter().map(|(entity, at)| {
        let light = Light {
            kind: LightKind::Point { range: 1e-3 },
            color: [1.0; 3],
            intensity: 0.0,
            casts_shadow: false,
        };
        (entity, Transform::from_position(at), light)
    }));
    if scene_lights.len() > MAX_LIGHTS {
        return Err(RenderError::TooManyLights(scene_lights.len()));
    }

    for (entity, _, light) in &scene_lights {
        validate_light(*entity, light)?;
    }

    // Shadow caster validation (Phase 5, ADR-0051): at most one
    // directional light may set `casts_shadow`, and the spot and point
    // lights that do must fit the local shadow views' budget.
    let directional_casters = scene_lights
        .iter()
        .filter(|(_, _, l)| l.casts_shadow && matches!(l.kind, LightKind::Directional { .. }))
        .count();
    if directional_casters > 1 {
        return Err(RenderError::MultipleShadowCasters(directional_casters));
    }
    let local_shadows: Vec<Option<LocalShadow>> = scene_lights
        .iter()
        .map(|(_, transform, light)| local_shadow(transform, light))
        .collect();
    let local_views: usize = local_shadows.iter().flatten().map(|s| s.views.len()).sum();
    if local_views > MAX_LOCAL_SHADOW_VIEWS {
        return Err(RenderError::ShadowBudgetExceeded {
            views: local_views,
            casters: scene_lights
                .iter()
                .zip(&local_shadows)
                .filter_map(|((entity, _, light), shadow)| {
                    let kind = match light.kind {
                        LightKind::Spot { .. } => "spot",
                        _ => "point",
                    };
                    shadow
                        .as_ref()
                        .map(|s| (format!("{entity:?}"), kind, s.views.len()))
                })
                .collect(),
        });
    }
    let mut shadow_views = Vec::with_capacity(local_views);
    let mut shadow_cones = Vec::with_capacity(local_views);

    let environment_lighting = environment_lighting(&environment)?;

    let mut gpu_lights = Vec::with_capacity(scene_lights.len().max(1));
    // Index into `gpu_lights` of the shadow caster, or `-1` if none — the
    // synthesized zero-light fallback below never casts a shadow.
    let mut shadow_caster_index: i32 = -1;
    let mut cascades = [GpuShadowView {
        view_proj: Mat4::IDENTITY.to_cols_array_2d(),
        params: [0.0; 4],
    }; SHADOW_CASCADES];
    let mut cascade_blend = [0.0; 4];
    // The shadow caster's direction (the way its light travels) and
    // `color × intensity`, which the sky's sun disc is drawn from.
    let mut sun_light: Option<(Vec3, [f32; 3])> = None;
    let light_count = if scene_lights.is_empty() {
        // No `Light` entity anywhere in the scene — synthesize one fallback
        // directional light matching the pre-Phase-4 hardcoded look exactly,
        // so no existing scene file needs a `Light` added to keep rendering.
        gpu_lights.push(GpuLight {
            pos_or_dir: [LIGHT_DIR.x, LIGHT_DIR.y, LIGHT_DIR.z, LIGHT_DIRECTIONAL],
            color_intensity: [1.0, 1.0, 1.0, 0.85],
            range: [0.0; 4],
            spot_dir: [0.0; 4],
        });
        1
    } else {
        let count = scene_lights.len();
        for (i, ((_, transform, light), shadow)) in
            scene_lights.into_iter().zip(local_shadows).enumerate()
        {
            // A local caster's slot (ADR-0051): its first view plus 1, and
            // its cube-face mask; zero for every other light.
            let (slot, mask) = match shadow {
                Some(shadow) => {
                    let slot = shadow_views.len() as f32 + 1.0;
                    shadow_cones.extend(std::iter::repeat_n(shadow.cone, shadow.views.len()));
                    shadow_views.extend(shadow.views);
                    (slot, f32::from(shadow.mask))
                }
                None => (0.0, 0.0),
            };
            let color_intensity = [
                light.color[0],
                light.color[1],
                light.color[2],
                light.intensity,
            ];
            let position = transform.position;
            gpu_lights.push(match light.kind {
                LightKind::Directional { direction } => {
                    let direction = light_direction(&transform, direction);
                    GpuLight {
                        pos_or_dir: [direction.x, direction.y, direction.z, LIGHT_DIRECTIONAL],
                        color_intensity,
                        range: [0.0; 4],
                        spot_dir: [0.0; 4],
                    }
                }
                LightKind::Point { range } => GpuLight {
                    pos_or_dir: [position.x, position.y, position.z, LIGHT_POINT],
                    color_intensity,
                    range: [range, 0.0, 0.0, slot],
                    spot_dir: [0.0, 0.0, 0.0, mask],
                },
                LightKind::Spot {
                    direction,
                    range,
                    inner_cone_degrees,
                    outer_cone_degrees,
                } => {
                    let direction = light_direction(&transform, direction).normalize();
                    let [scale, offset] = spot_cone(inner_cone_degrees, outer_cone_degrees);
                    GpuLight {
                        pos_or_dir: [position.x, position.y, position.z, LIGHT_SPOT],
                        color_intensity,
                        range: [range, scale, offset, slot],
                        spot_dir: [direction.x, direction.y, direction.z, mask],
                    }
                }
            });
            // The sun's map is the directional caster's alone; a local
            // caster's shadow is its slot above (ADR-0051).
            if light.casts_shadow {
                if let LightKind::Directional { direction } = light.kind {
                    shadow_caster_index = i as i32;
                    let direction = light_direction(&transform, direction);
                    (cascades, cascade_blend) = cascades_for(direction, &cascade_camera);
                    sun_light = Some((direction, light.color.map(|c| c * light.intensity)));
                }
            }
        }
        count
    };
    let uniforms = LightingUniforms {
        cascades,
        cascade_blend,
        shadow_camera: cascade_camera.position.extend(0.0).to_array(),
        shadow_forward: cascade_camera.forward.extend(0.0).to_array(),
        count: light_count as u32,
        shadow_caster_index,
        _pad: [0; 2],
        ibl: environment_lighting.params,
        irradiance_sh: [[0.0; 4]; 9],
        ibl_b: environment_lighting.params_b,
        irradiance_sh_b: [[0.0; 4]; 9],
        ground: [0.0; 4],
        ground_lobe: [[0.0; 4]; GROUND_LOBE_VEC4S],
        probe_count: [0.0; 4],
        probe_bounce: [0.0; 4],
        haze: [0.0; 4],
        haze_origin: [0.0; 4],
        haze_sun: [0.0; 4],
        haze_sun_dir: [0.0; 4],
        haze_sky: [[0.0; 4]; HAZE_SKY_VEC4S],
        cluster_grid: [0; 4],
        cluster_scale: [0.0; 4],
        decal_count: [0; 4],
    };
    let mut uniforms = uniforms;
    if let Some(haze) = &environment_lighting.haze {
        (
            uniforms.haze,
            uniforms.haze_origin,
            uniforms.haze_sun,
            uniforms.haze_sun_dir,
        ) = haze_uniforms(haze, camera_transform.position, sun_light);
    }
    let ground = environment_lighting
        .ground_albedo
        .map(|albedo| GroundLighting {
            albedo,
            direct: ground_direct_irradiance(&gpu_lights[..light_count]),
        });
    let lights = Lights {
        uniforms,
        list: gpu_lights,
        shadow_views,
        shadow_cones,
        ground,
        haze: environment_lighting.haze.as_ref().map(|h| h.color),
    };

    let projection = glam::camera::rh::proj::directx::perspective(
        camera.fov_y_degrees.to_radians(),
        aspect,
        camera.near,
        camera.far,
    );
    let view = camera.view_matrix(camera_transform.position);
    let view_proj = projection * view;

    let sky = match &environment.map {
        None => None,
        Some(map) => {
            // Rotation only: the sky is infinitely far away, so the
            // camera's position must not move it.
            let mut view_rotation = view;
            view_rotation.w_axis = glam::Vec4::W;
            let [intensity, cos, sin, _] = environment_lighting.params;
            let (sun, sun_radiance) = sun_disc(&environment, sun_light);
            Some(SkySettings {
                map: (map.clone(), environment.map_lighting_clamp),
                map_b: environment
                    .map_b
                    .clone()
                    .map(|hash| (hash, environment.map_b_lighting_clamp)),
                params: SkyParams {
                    inv_view_proj: (projection * view_rotation).inverse().to_cols_array_2d(),
                    params: [intensity, cos, sin, 0.0],
                    params_b: environment_lighting.params_b,
                    sun,
                    sun_radiance,
                },
            })
        }
    };

    let particles = extract_particles(world, view)?;
    let pixel = 2.0 * cascade_camera.tan_half_fov_y / height as f32;
    let beams = super::ribbons::beams(world, camera_transform.position, pixel)?;
    let probes = extract_probes(world)?;
    // Checked every frame, like the rest of the environment, since a
    // system can write it (ADR-0082).
    environment
        .wind
        .validate()
        .map_err(RenderError::InvalidEnvironment)?;
    let wind = (environment.wind.strength > 0.0).then(|| environment.wind.clone());
    environment
        .ambient_occlusion
        .validate()
        .map_err(RenderError::InvalidEnvironment)?;
    let ambient_occlusion =
        (environment.ambient_occlusion.strength > 0.0).then(|| OcclusionSettings {
            settings: environment.ambient_occlusion.clone(),
            near: camera.near,
            far: camera.far,
            tan_half_fov_y: cascade_camera.tan_half_fov_y,
        });

    let optics = extract_optics(world)?;
    let view_models = camera_entity.map(|_| {
        let vm_fov = camera.view_model_fov().to_radians();
        let vm_near = camera.near.min(VIEW_MODEL_NEAR);
        let proj =
            glam::camera::rh::proj::directx::perspective(vm_fov, aspect, vm_near, camera.far);
        let k_fov = cascade_camera.tan_half_fov_y / (vm_fov * 0.5).tan();
        ViewModelView {
            to_world: view.inverse(),
            proj,
            view_proj: proj * view,
            near_far: [vm_near, camera.far],
            k_fov,
        }
    });
    let optic_pip = view_models.as_ref().and_then(|vm| {
        optics.iter().find_map(|entry| {
            ExtractedOpticPip::from_optic(
                entry,
                camera_transform.position,
                vm,
                vm.k_fov,
                [camera.near, camera.far],
                msaa,
                sky.as_ref(),
            )
        })
    });

    Ok(ExtractedScene {
        view_proj,
        camera_pos: camera_transform.position,
        lod_scale: 1.0 / cascade_camera.tan_half_fov_y,
        texts: texts.into_iter().map(|(_, t)| t).collect(),
        quads: quads.into_iter().map(|(_, quad)| quad).collect(),
        lights,
        ibl_source: environment_lighting.source,
        ibl_source_b: environment_lighting.source_b,
        sky,
        particles,
        tonemap: TonemapSettings {
            exposure: camera.exposure,
            operator: camera.tonemap,
            bloom: camera.bloom,
        },
        msaa,
        probes,
        wind,
        ambient_occlusion,
        decals: Vec::new(),
        waters: Vec::new(),
        live: None,
        boxes: Vec::new(),
        fires,
        asleep_fires,
        streams: Vec::new(),
        ribbons: beams,
        cluster_view: ClusterView {
            view,
            eye: camera_transform.position,
            near: camera.near,
            tan_half: [
                cascade_camera.tan_half_fov_y * aspect,
                cascade_camera.tan_half_fov_y,
            ],
        },
        near_far: [camera.near, camera.far],
        view_models,
        optics,
        optic_pip,
    })
}

/// Validates and extracts every `Optic` component in entity order.
fn extract_optics(world: &hecs::World) -> Result<Vec<ExtractedOptic>, RenderError> {
    let mut found: Vec<(hecs::Entity, Transform, bool, bool, bool, Optic)> = world
        .query::<(
            &Transform,
            Option<&MeshRef>,
            Option<&Material>,
            Option<&ViewModel>,
            &Optic,
        )>()
        .iter()
        .map(|(e, (t, mesh, mat, vm, optic))| {
            (
                e,
                *t,
                mesh.is_some_and(|m| m.visible),
                mat.is_some_and(|m| m.double_sided),
                vm.is_some(),
                optic.clone(),
            )
        })
        .collect();
    found.sort_by_key(|(e, ..)| e.to_bits());
    let mut optics = Vec::new();
    for (entity, transform, visible, double_sided, has_vm, optic) in found {
        optic
            .validate()
            .map_err(|reason| RenderError::InvalidOptic {
                entity: format!("{entity:?}"),
                reason,
            })?;
        if !has_vm {
            return Err(RenderError::InvalidOptic {
                entity: format!("{entity:?}"),
                reason: "Optic requires a ViewModel component on the same entity".to_string(),
            });
        }
        if visible {
            optics.push(ExtractedOptic {
                entity,
                transform,
                double_sided,
                optic,
            });
        }
    }
    Ok(optics)
}

/// Every `LightProbe` on an entity with a `Transform` (ADR-0054), in entity
/// order, validated: at most `MAX_LIGHT_PROBES`, each with an axis-aligned,
/// unscaled box of finite, positive size, and a blend distance that fits it.
pub(super) fn extract_probes(world: &hecs::World) -> Result<Vec<ProbeVolume>, RenderError> {
    let mut probes: Vec<_> = world
        .query::<(&Transform, &LightProbe)>()
        .iter()
        .map(|(e, (t, p))| (e, *t, *p))
        .collect();
    probes.sort_by_key(|(e, _, _)| e.to_bits());
    if probes.len() > MAX_LIGHT_PROBES {
        return Err(RenderError::TooManyLightProbes(probes.len()));
    }
    probes
        .iter()
        .map(|(entity, transform, probe)| validate_probe(*entity, transform, probe))
        .collect()
}

fn validate_probe(
    entity: hecs::Entity,
    transform: &Transform,
    probe: &LightProbe,
) -> Result<ProbeVolume, RenderError> {
    let invalid = |reason: String| {
        Err(RenderError::InvalidLightProbe {
            entity: format!("{entity:?}"),
            reason,
        })
    };
    if !transform.position.is_finite() {
        return invalid(format!(
            "its Transform's position must be finite (got {})",
            transform.position
        ));
    }
    if transform.rotation != glam::Quat::IDENTITY {
        return invalid(format!(
            "a probe's box is axis-aligned, so its Transform's rotation must be the identity \
             [0, 0, 0, 1] (got {:?})",
            transform.rotation.to_array()
        ));
    }
    if transform.scale != Vec3::ONE {
        return invalid(format!(
            "`size` sets a probe's box, so its Transform's scale must be [1, 1, 1] (got {:?})",
            transform.scale.to_array()
        ));
    }
    let size = probe.size;
    if !(size.is_finite() && size.min_element() > 0.0) {
        return invalid(format!(
            "size must be three finite, positive extents in meters (got {:?})",
            size.to_array()
        ));
    }
    let blend = probe.blend_distance;
    let most = 0.5 * size;
    if !(blend.is_finite() && blend.cmpge(Vec3::ZERO).all() && blend.cmple(most).all()) {
        return invalid(format!(
            "blend_distance must be three finite distances, each from 0 to half the box's side \
             along its axis ({:?}) (got {:?})",
            most.to_array(),
            blend.to_array()
        ));
    }
    Ok(ProbeVolume {
        center: transform.position,
        half: size * 0.5,
        blend_distance: blend,
        box_projection: probe.box_projection,
    })
}

/// Evaluates every `ParticleEmitter` on an entity with a `Transform`
/// (ADR-0039), in entity order: validates each, checks the scene's summed
/// capacity against `MAX_PARTICLES` (so going over fails on the first
/// frame, whatever the emitters' ages), and lays the live particles out as
/// instances. `view` supplies the billboards' facing.
fn extract_particles(world: &hecs::World, view: Mat4) -> Result<ExtractedParticles, RenderError> {
    let mut emitters: Vec<_> = world
        .query::<(&Transform, &ParticleEmitter, Option<&EmitterTrack>)>()
        .iter()
        .map(|(e, (t, p, track))| {
            let track = track.filter(|_| p.space == SimulationSpace::World);
            (e, t.position, p.clone(), track.cloned())
        })
        .collect();
    emitters.sort_by_key(|(e, ..)| e.to_bits());
    let mut capacity = 0usize;
    for (entity, _, emitter, _) in &emitters {
        emitter
            .validate()
            .map_err(|reason| RenderError::InvalidParticleEmitter {
                entity: format!("{entity:?}"),
                reason,
            })?;
        capacity = capacity.saturating_add(emitter.capacity());
    }
    if capacity > MAX_PARTICLES {
        return Err(RenderError::TooManyParticles(capacity));
    }
    let mut extracted = ExtractedParticles {
        right: view.row(0).truncate().extend(0.0).to_array(),
        up: view.row(1).truncate().extend(0.0).to_array(),
        ..ExtractedParticles::default()
    };
    for (_, origin, emitter, track) in &emitters {
        let start = extracted.instances.len() as u32;
        let textured = if emitter.texture.is_some() { 1.0 } else { 0.0 };
        let mode = ParticleMode {
            alpha: emitter.blend == ParticleBlend::Alpha,
            lit: emitter.lit,
            soft_distance: emitter.soft_distance,
        };
        let particles = match track {
            Some(track) => emitter.particles_from(|age| track.at(age).unwrap_or(*origin)),
            None => emitter.particles(*origin),
        };
        for p in particles {
            // Added light is dimmed by its opacity; what covers keeps it
            // apart, to cover by.
            let (color, opacity) = match mode.alpha {
                true => (p.color, p.opacity),
                false => (p.color.map(|c| c * p.opacity), 1.0),
            };
            extracted.instances.push(ParticleInstance {
                center_size: [p.position.x, p.position.y, p.position.z, p.size],
                color_textured: [color[0], color[1], color[2], textured],
            });
            extracted.opacities.push(opacity);
            extracted.streaks.push([0.0; 4]);
        }
        let end = extracted.instances.len() as u32;
        if end > start {
            extracted.batches.push(ParticleBatch {
                texture: emitter.texture.clone(),
                range: start..end,
                mode,
            });
        }
    }
    Ok(extracted)
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Vec3;

    use crate::components::{Light, LightKind};
    use crate::error::RenderError;
    use crate::gpu::lighting::{ground_direct_irradiance, spot_cone, LIGHT_DIR, MAX_LIGHTS};
    use crate::gpu::probes::MAX_LIGHT_PROBES;
    use crate::gpu::shadows::MAX_LOCAL_SHADOW_VIEWS;
    use crate::gpu::test_support::{camera_at, extract_scene, point_light, probe, spot};
    use crate::gpu::uniforms::LIGHT_SPOT;
    use engine_core::{EnvironmentSettings, Transform};

    #[test]
    fn an_invalid_camera_msaa_fails_extraction() {
        let mut world = hecs::World::new();
        let (transform, mut camera) = camera_at(Vec3::new(0.0, 0.0, 5.0));
        camera.msaa = 3;
        world.spawn((transform, camera));
        let err = extract_scene(&world, 8, 8, EnvironmentSettings::default())
            .err()
            .unwrap();
        assert_eq!(err.code(), "RENDER_INVALID_MSAA");
    }

    #[test]
    fn zero_light_scene_falls_back_to_the_pre_phase_4_hardcoded_light() {
        let mut world = hecs::World::new();
        world.spawn(camera_at(Vec3::new(0.0, 0.0, 5.0)));

        let lights = extract_scene(&world, 16, 16, EnvironmentSettings::default())
            .unwrap()
            .lights;
        assert_eq!(lights.uniforms.count, 1);
        assert_eq!(lights.list.len(), 1);
        let light = lights.list[0];
        assert_eq!(
            light.pos_or_dir,
            [LIGHT_DIR.x, LIGHT_DIR.y, LIGHT_DIR.z, 0.0]
        );
        assert_eq!(light.color_intensity, [1.0, 1.0, 1.0, 0.85]);
    }

    /// More than `MAX_LIGHTS` `Light` entities in one scene is a structured
    /// error, not silent truncation or a panic.
    #[test]
    fn more_than_max_lights_is_a_structured_error() {
        let mut world = hecs::World::new();
        world.spawn(camera_at(Vec3::new(0.0, 0.0, 5.0)));
        for _ in 0..(MAX_LIGHTS + 1) {
            world.spawn((
                Transform::default(),
                Light {
                    kind: LightKind::Point { range: 5.0 },
                    color: [1.0, 1.0, 1.0],
                    intensity: 1.0,
                    casts_shadow: false,
                },
            ));
        }

        let err = match extract_scene(&world, 16, 16, EnvironmentSettings::default()) {
            Err(e) => e,
            Ok(_) => panic!("expected RenderError::TooManyLights"),
        };
        assert_eq!(err.code(), "RENDER_TOO_MANY_LIGHTS");
    }

    /// Exactly `MAX_LIGHTS` lights is allowed — the cap is the last valid
    /// count, not one past it — and every one reaches the GPU list.
    #[test]
    fn exactly_max_lights_is_accepted() {
        let mut world = hecs::World::new();
        world.spawn(camera_at(Vec3::new(0.0, 0.0, 5.0)));
        for i in 0..MAX_LIGHTS {
            world.spawn((Transform::default(), point_light(i as f32, false)));
        }

        let lights = extract_scene(&world, 16, 16, EnvironmentSettings::default())
            .unwrap()
            .lights;
        assert_eq!(lights.uniforms.count as usize, MAX_LIGHTS);
        assert_eq!(lights.list.len(), MAX_LIGHTS);
        assert_eq!(
            lights.list[MAX_LIGHTS - 1].color_intensity[3],
            (MAX_LIGHTS - 1) as f32
        );
    }

    /// A spot light (ADR-0050) reaches the GPU list tagged 2, at its
    /// position, with its unit direction and glTF's precomputed cone.
    #[test]
    fn a_spot_light_is_packed_with_its_position_direction_and_cone() {
        let mut world = hecs::World::new();
        world.spawn(camera_at(Vec3::new(0.0, 0.0, 5.0)));
        world.spawn((
            Transform::from_position(Vec3::new(1.0, 3.0, -2.0)),
            spot(Vec3::new(0.0, -2.0, 0.0), 20.0, 30.0),
        ));
        let lights = extract_scene(&world, 16, 16, EnvironmentSettings::default())
            .unwrap()
            .lights;
        let light = lights.list[0];
        assert_eq!(light.pos_or_dir, [1.0, 3.0, -2.0, LIGHT_SPOT]);
        assert_eq!(light.color_intensity, [1.0, 0.5, 0.25, 7.0]);
        assert_eq!(light.spot_dir, [0.0, -1.0, 0.0, 0.0]);
        let [scale, offset] = spot_cone(20.0, 30.0);
        assert_eq!(light.range, [10.0, scale, offset, 0.0]);
        // Spots are local, like points: no share of the ground's light.
        assert_eq!(ground_direct_irradiance(&lights.list), [0.0; 3]);
    }

    /// The shadow caster is still found by its position in the list when
    /// it sits past the old 4-light cap.
    #[test]
    fn a_shadow_caster_past_the_old_four_light_cap_keeps_its_index() {
        let mut world = hecs::World::new();
        world.spawn(camera_at(Vec3::new(0.0, 0.0, 5.0)));
        for _ in 0..6 {
            world.spawn((Transform::default(), point_light(1.0, false)));
        }
        world.spawn((Transform::default(), directional_light(true)));

        let lights = extract_scene(&world, 16, 16, EnvironmentSettings::default())
            .unwrap()
            .lights;
        assert_eq!(lights.list.len(), 7);
        assert_eq!(lights.uniforms.shadow_caster_index, 6);
        assert_eq!(lights.list[6].pos_or_dir[3], 0.0);
    }

    /// Lights must be collected in deterministic entity-id order (per
    /// ADR-0002), matching cameras/drawables/texts' existing convention —
    /// not hecs' unspecified query iteration order.
    #[test]
    fn lights_are_collected_in_deterministic_entity_order() {
        let mut world = hecs::World::new();
        world.spawn(camera_at(Vec3::new(0.0, 0.0, 5.0)));
        world.spawn((
            Transform::default(),
            Light {
                kind: LightKind::Point { range: 1.0 },
                color: [1.0, 0.0, 0.0],
                intensity: 1.0,
                casts_shadow: false,
            },
        ));
        world.spawn((
            Transform::default(),
            Light {
                kind: LightKind::Point { range: 2.0 },
                color: [0.0, 1.0, 0.0],
                intensity: 2.0,
                casts_shadow: false,
            },
        ));

        let lights = extract_scene(&world, 16, 16, EnvironmentSettings::default())
            .unwrap()
            .lights;
        assert_eq!(lights.uniforms.count, 2);
        assert_eq!(lights.list[0].color_intensity, [1.0, 0.0, 0.0, 1.0]);
        assert_eq!(lights.list[1].color_intensity, [0.0, 1.0, 0.0, 2.0]);
    }

    fn directional_light(casts_shadow: bool) -> Light {
        Light {
            kind: LightKind::Directional {
                direction: Vec3::new(-0.2, -1.0, -0.1),
            },
            color: [1.0, 1.0, 1.0],
            intensity: 1.0,
            casts_shadow,
        }
    }

    /// More than one directional `casts_shadow: true` `Light` in one scene
    /// is a structured error, not "last one wins" or a silent pick.
    #[test]
    fn more_than_one_shadow_caster_is_a_structured_error() {
        let mut world = hecs::World::new();
        world.spawn(camera_at(Vec3::new(0.0, 0.0, 5.0)));
        world.spawn((Transform::default(), directional_light(true)));
        world.spawn((Transform::default(), directional_light(true)));

        let err = match extract_scene(&world, 16, 16, EnvironmentSettings::default()) {
            Err(e) => e,
            Ok(_) => panic!("expected RenderError::MultipleShadowCasters"),
        };
        assert_eq!(err.code(), "RENDER_MULTIPLE_SHADOW_CASTERS");
    }

    /// Local shadow casters (ADR-0051): a spot no wider than
    /// `MAX_SINGLE_VIEW_CONE_DEGREES` takes one view (mask 0), a wider one
    /// the cube faces its cone reaches, a point light all six. Each light's
    /// slot is its first view plus 1, in light order, and none of them is
    /// the sun's shadow caster.
    #[test]
    fn local_casters_get_their_views_and_slots_in_light_order() {
        let mut world = hecs::World::new();
        world.spawn(camera_at(Vec3::new(0.0, 0.0, 5.0)));
        let caster = |light: Light| Light {
            casts_shadow: true,
            ..light
        };
        world.spawn((Transform::default(), caster(spot(Vec3::NEG_Y, 0.0, 60.0))));
        world.spawn((Transform::default(), caster(spot(Vec3::NEG_Y, 50.0, 80.0))));
        world.spawn((Transform::default(), point_light(1.0, false)));
        world.spawn((Transform::default(), caster(point_light(1.0, false))));
        let lights = extract_scene(&world, 16, 16, EnvironmentSettings::default())
            .unwrap()
            .lights;
        assert_eq!(lights.uniforms.shadow_caster_index, -1);
        let slots: Vec<[f32; 2]> = lights
            .list
            .iter()
            .map(|l| [l.range[3], l.spot_dir[3]])
            .collect();
        // +X, -X, -Y, +Z, -Z: everything but +Y, which an 80-degree cone
        // straight down never reaches.
        let down_wide = 0b11_1011;
        assert_eq!(
            slots,
            [[1.0, 0.0], [2.0, down_wide as f32], [0.0, 0.0], [7.0, 63.0]]
        );
        assert_eq!(lights.shadow_views.len(), 1 + 5 + 6);
    }

    /// The scene's local casters may take `MAX_LOCAL_SHADOW_VIEWS` views
    /// and no more (ADR-0051): over it is a structured error listing every
    /// local caster and its views, never a dropped shadow.
    #[test]
    fn the_local_shadow_budget_is_a_structured_error() {
        let scene = |points: usize, spots: usize| {
            let mut world = hecs::World::new();
            world.spawn(camera_at(Vec3::new(0.0, 0.0, 5.0)));
            world.spawn((Transform::default(), directional_light(true)));
            for _ in 0..points {
                world.spawn((Transform::default(), point_light(1.0, true)));
            }
            for _ in 0..spots {
                world.spawn((
                    Transform::default(),
                    Light {
                        casts_shadow: true,
                        ..spot(Vec3::NEG_Y, 0.0, 30.0)
                    },
                ));
            }
            extract_scene(&world, 16, 16, EnvironmentSettings::default())
        };
        let lights = scene(5, 2).unwrap().lights;
        assert_eq!(lights.shadow_views.len(), MAX_LOCAL_SHADOW_VIEWS);
        // The sun is still the one directional caster.
        assert_eq!(lights.uniforms.shadow_caster_index, 0);
        let err = match scene(5, 3) {
            Err(e) => e,
            Ok(_) => panic!("expected RENDER_SHADOW_BUDGET_EXCEEDED"),
        };
        assert_eq!(err.code(), "RENDER_SHADOW_BUDGET_EXCEEDED");
        match err {
            RenderError::ShadowBudgetExceeded { views, casters } => {
                assert_eq!(views, 33);
                let kinds: Vec<_> = casters.iter().map(|(_, k, v)| (*k, *v)).collect();
                assert_eq!(kinds[..5], [("point", 6); 5]);
                assert_eq!(kinds[5..], [("spot", 1); 3]);
            }
            other => panic!("{other:?}"),
        }
    }

    /// A scene with no `casts_shadow: true` light (including the zero-light
    /// fallback case) must leave `shadow_caster_index` at the "none" sentinel,
    /// so the shader's shadow branch never runs.
    #[test]
    fn zero_shadow_casters_leaves_shadow_caster_index_at_minus_one() {
        let mut world = hecs::World::new();
        world.spawn(camera_at(Vec3::new(0.0, 0.0, 5.0)));
        world.spawn((Transform::default(), directional_light(false)));

        let lights = extract_scene(&world, 16, 16, EnvironmentSettings::default())
            .unwrap()
            .lights;
        assert_eq!(lights.uniforms.shadow_caster_index, -1);
    }

    #[test]
    fn invalid_light_probes_are_structured_errors() {
        let ok = probe(Vec3::splat(2.0), Vec3::splat(0.5));
        let turned = Transform {
            rotation: glam::Quat::from_rotation_y(0.5),
            ..Transform::default()
        };
        let scaled = Transform {
            scale: Vec3::splat(2.0),
            ..Transform::default()
        };
        let cases = [
            (
                Transform::default(),
                probe(Vec3::new(2.0, 0.0, 2.0), Vec3::ZERO),
                "size",
            ),
            (
                Transform::default(),
                probe(Vec3::new(2.0, -1.0, 2.0), Vec3::ZERO),
                "size",
            ),
            (
                Transform::default(),
                probe(Vec3::new(f32::NAN, 1.0, 1.0), Vec3::ZERO),
                "size",
            ),
            (
                Transform::default(),
                probe(Vec3::splat(2.0), Vec3::new(0.0, -0.1, 0.0)),
                "blend_distance",
            ),
            (
                Transform::default(),
                probe(Vec3::splat(2.0), Vec3::new(0.0, 0.0, 1.5)),
                "blend_distance",
            ),
            (
                Transform::default(),
                probe(Vec3::splat(2.0), Vec3::splat(f32::INFINITY)),
                "blend_distance",
            ),
            (turned, ok, "rotation"),
            (scaled, ok, "scale"),
            (
                Transform::from_position(Vec3::new(f32::NAN, 0.0, 0.0)),
                ok,
                "position",
            ),
        ];
        for (transform, probe, field) in cases {
            let mut world = hecs::World::new();
            world.spawn((transform, probe));
            match extract_probes(&world) {
                Err(e @ RenderError::InvalidLightProbe { .. }) => {
                    assert_eq!(e.code(), "RENDER_INVALID_LIGHT_PROBE");
                    assert!(e.to_string().contains(field), "{e}");
                }
                other => panic!("{probe:?} at {transform:?}: {other:?}"),
            }
        }
        // Half the side is allowed; so is a box with no blend.
        let mut world = hecs::World::new();
        world.spawn((
            Transform::default(),
            probe(Vec3::splat(2.0), Vec3::splat(1.0)),
        ));
        world.spawn((Transform::default(), probe(Vec3::splat(0.01), Vec3::ZERO)));
        assert_eq!(extract_probes(&world).unwrap().len(), 2);
    }

    #[test]
    fn more_than_max_light_probes_is_a_structured_error() {
        let mut world = hecs::World::new();
        for i in 0..MAX_LIGHT_PROBES {
            world.spawn((
                Transform::from_position(Vec3::new(i as f32, 0.0, 0.0)),
                probe(Vec3::ONE, Vec3::ZERO),
            ));
        }
        assert_eq!(extract_probes(&world).unwrap().len(), MAX_LIGHT_PROBES);
        world.spawn((Transform::default(), probe(Vec3::ONE, Vec3::ZERO)));
        let error = extract_probes(&world).unwrap_err();
        assert!(
            matches!(error, RenderError::TooManyLightProbes(17)),
            "{error:?}"
        );
        assert_eq!(error.code(), "RENDER_TOO_MANY_LIGHT_PROBES");
    }

    #[test]
    fn camera_override_selects_named_camera_and_reports_unknown_or_ambiguous() {
        let mut world = hecs::World::new();
        let (ta, ca) = camera_at(Vec3::new(2.0, 1.0, 4.0));
        let (tb, cb) = camera_at(Vec3::new(-3.0, 2.0, 5.0));
        world.spawn((engine_core::SceneName("cam-a".into()), ta, ca));
        world.spawn((engine_core::SceneName("cam-b".into()), tb, cb));

        let extract_with = |world: &hecs::World, cam: Option<&RenderCamera>| {
            super::extract_scene(
                world,
                16,
                16,
                EnvironmentSettings::default(),
                &mut DrawableCache::default(),
                &mut TerrainGeometries::default(),
                None,
                cam,
            )
        };
        assert_eq!(
            extract_with(&world, None).err().unwrap().code(),
            "RENDER_MULTIPLE_CAMERAS"
        );
        let a = extract_with(&world, Some(&RenderCamera::Named("cam-a".into()))).unwrap();
        let b = extract_with(&world, Some(&RenderCamera::Named("cam-b".into()))).unwrap();
        assert_eq!(a.camera_pos, Vec3::new(2.0, 1.0, 4.0));
        assert_eq!(b.camera_pos, Vec3::new(-3.0, 2.0, 5.0));

        let missing = extract_with(&world, Some(&RenderCamera::Named("nope".into())))
            .err()
            .unwrap();
        assert_eq!(missing.code(), "RENDER_UNKNOWN_CAMERA");
        match missing {
            RenderError::UnknownCamera {
                camera,
                available,
                relative_to,
                ..
            } => {
                assert_eq!(camera, "nope");
                assert!(!relative_to);
                assert_eq!(available, vec!["cam-a", "cam-b"]);
            }
            other => panic!("unexpected: {other:?}"),
        }

        // Duplicate name is also rejected loudly.
        world.spawn((engine_core::SceneName("cam-a".into()), ta, ca));
        let dup = extract_with(&world, Some(&RenderCamera::Named("cam-a".into())))
            .err()
            .unwrap();
        assert_eq!(dup.code(), "RENDER_UNKNOWN_CAMERA");
    }

    #[test]
    fn camera_view_override_inherits_post_settings_and_supports_relative_to() {
        let mut world = hecs::World::new();
        let (t, mut base) = camera_at(Vec3::new(0.0, 2.0, 5.0));
        base.exposure = -0.9;
        base.bloom = 0.08;
        base.far = 500.0;
        base.fov_y_degrees = 50.0;
        world.spawn((engine_core::SceneName("camera".into()), t, base));
        // Anchor entity rotated 90° — `relative_to` uses world-space offset so
        // entity rotation does not spin the camera.
        world.spawn((
            engine_core::SceneName("hiker/body".into()),
            Transform {
                position: Vec3::new(10.0, 1.0, 20.0),
                rotation: glam::Quat::from_rotation_y(std::f32::consts::FRAC_PI_2),
                scale: Vec3::ONE,
            },
        ));

        let view = RenderCamera::View {
            position: Vec3::new(3.0, 1.5, 0.0),
            target: Vec3::new(0.0, 0.9, 0.0),
            relative_to: Some("hiker/body".into()),
            fov_y_degrees: None,
        };
        let scene = super::extract_scene(
            &world,
            32,
            16,
            EnvironmentSettings::default(),
            &mut DrawableCache::default(),
            &mut TerrainGeometries::default(),
            None,
            Some(&view),
        )
        .unwrap();
        assert_eq!(scene.camera_pos, Vec3::new(13.0, 2.5, 20.0));
        assert_eq!(scene.tonemap.exposure, -0.9);
        assert_eq!(scene.tonemap.bloom, 0.08);

        // Unknown `relative_to` fails with RENDER_UNKNOWN_CAMERA (`relative_to: true`).
        let bad_anchor = RenderCamera::View {
            position: Vec3::new(1.0, 1.0, 1.0),
            target: Vec3::ZERO,
            relative_to: Some("missing".into()),
            fov_y_degrees: None,
        };
        let err = super::extract_scene(
            &world,
            32,
            16,
            EnvironmentSettings::default(),
            &mut DrawableCache::default(),
            &mut TerrainGeometries::default(),
            None,
            Some(&bad_anchor),
        )
        .err()
        .unwrap();
        assert_eq!(err.code(), "RENDER_UNKNOWN_CAMERA");
        assert!(matches!(
            err,
            RenderError::UnknownCamera {
                relative_to: true,
                ..
            }
        ));

        // Works even on a world with no Camera entity at all.
        let empty = hecs::World::new();
        let standalone = RenderCamera::View {
            position: Vec3::new(0.0, 2.0, 5.0),
            target: Vec3::ZERO,
            relative_to: None,
            fov_y_degrees: Some(45.0),
        };
        let scene = super::extract_scene(
            &empty,
            16,
            16,
            EnvironmentSettings::default(),
            &mut DrawableCache::default(),
            &mut TerrainGeometries::default(),
            None,
            Some(&standalone),
        )
        .unwrap();
        assert_eq!(scene.camera_pos, Vec3::new(0.0, 2.0, 5.0));
    }
}
