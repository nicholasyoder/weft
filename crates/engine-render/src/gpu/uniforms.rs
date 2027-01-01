use super::shadows::SHADOW_CASCADES;
use crate::ibl;

/// One light's GPU-side representation, laid out as four `vec4<f32>`s —
/// a 64-byte stride that matches WGSL's `array<GpuLight>` layout with no
/// manual padding. The fourth vec4 came with spot lights (ADR-0050).
#[repr(C)]
#[derive(Debug, Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct GpuLight {
    /// xyz: direction the light travels (directional) or world-space
    /// position (point, spot). w: the kind, `LIGHT_DIRECTIONAL`,
    /// `LIGHT_POINT` or `LIGHT_SPOT` — the shader reads this tag to pick
    /// which falloff to apply.
    pub(super) pos_or_dir: [f32; 4],
    /// rgb: light color. w: intensity multiplier.
    pub(super) color_intensity: [f32; 4],
    /// x: point or spot range (unused for directional). y, z: a spot's
    /// cone as glTF's `lightAngleScale` and `lightAngleOffset` (see
    /// `spot_cone`); zero otherwise. w: a spot or point light's shadow
    /// slot (ADR-0051): 0 for none, else its first view in the shadow-view
    /// list plus 1.
    pub(super) range: [f32; 4],
    /// xyz: the unit direction a spot's light travels, in world space
    /// (zero for other kinds). w: a local shadow's cube-face mask
    /// (ADR-0051, `LocalShadow::mask`): 0 for a spot's one view.
    pub(super) spot_dir: [f32; 4],
}

/// `GpuLight::pos_or_dir.w` for each kind (ADR-0050). The shader tests
/// `< 0.5` for directional and `> 1.5` for spot.
pub(super) const LIGHT_DIRECTIONAL: f32 = 0.0;
pub(super) const LIGHT_POINT: f32 = 1.0;
pub(super) const LIGHT_SPOT: f32 = 2.0;

/// One light probe as `probes` holds it (binding 10 of the lighting group,
/// ADR-0054): `GpuProbe` in the shaders.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct GpuProbe {
    /// xyz: the box's least corner. w: 1 for box projection.
    pub(super) box_min: [f32; 4],
    /// xyz: the box's greatest corner. w: zero.
    pub(super) box_max: [f32; 4],
    /// xyz: the capture point, the box's centre. w: zero.
    pub(super) position: [f32; 4],
    /// xyz: the blend distance along each axis. w: zero.
    pub(super) blend: [f32; 4],
    /// `ibl::ProbeIbl::sh_local`: local radiance (rgb), sky visibility (w).
    pub(super) sh_local: [[f32; 4]; 9],
    /// `ibl::ProbeIbl::sh_bounce`.
    pub(super) sh_bounce: [[f32; 4]; 9],
}

/// One local shadow view as `shadow_views` holds it (binding 9 of the
/// lighting group, ADR-0051).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct GpuShadowView {
    pub(super) view_proj: [[f32; 4]; 4],
    /// x: one texel's world size per meter of view depth. y, z: the
    /// normal offset and depth bias, in those texels. w: zero.
    pub(super) params: [f32; 4],
}

/// The lighting bind group's uniform (binding 0): per-frame lighting state
/// other than the light list itself.
#[repr(C)]
#[derive(Debug, Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct LightingUniforms {
    /// The directional shadow caster's cascades (ADR-0052), nearest first:
    /// each one's light-space view-projection matrix and, in `params`, x
    /// its texel's world size, y and z the normal offset and depth bias in
    /// those texels, w the view depth its slice ends at. Meaningless when
    /// `shadow_caster_index < 0`.
    pub(super) cascades: [GpuShadowView; SHADOW_CASCADES],
    /// The view depth at which each cascade starts blending into the next
    /// (or, for the last, fading out), one per lane.
    pub(super) cascade_blend: [f32; 4],
    /// xyz: the camera's position, from which the shader measures a
    /// receiver's view depth to pick its cascade. w: unused.
    pub(super) shadow_camera: [f32; 4],
    /// xyz: the camera's unit view direction. w: unused.
    pub(super) shadow_forward: [f32; 4],
    /// Number of entries in `Lights::list` (the storage buffer is larger).
    pub(super) count: u32,
    /// Index into `Lights::list` of the scene's directional shadow caster,
    /// or `-1` if none. `extract_scene` guarantees at most one; a local
    /// caster's shadow is its slot in `GpuLight` instead (ADR-0051).
    pub(super) shadow_caster_index: i32,
    pub(super) _pad: [u32; 2],
    /// Image-based lighting (ADR-0031). x: environment intensity (the
    /// map's `map_intensity`, or the fallback's `intensity`). y, z:
    /// cos/sin of the map's rotation around +Y. w: the prefiltered
    /// specular cube's last mip (roughness 1).
    pub(super) ibl: [f32; 4],
    /// Diffuse irradiance (E/π) as 9 SH coefficients, rgb — see
    /// `ibl::Ibl::irradiance_sh`. Filled in by `draw()` from the cached
    /// environment, since `extract_scene` doesn't load assets.
    pub(super) irradiance_sh: [[f32; 4]; 9],
    /// The crossfade's second environment, `map_b` (ADR-0040). x: its
    /// intensity. y, z: cos/sin of its rotation. w: `map_blend`, the
    /// weight of `map_b`; at 0 the shader never reads the rest.
    pub(super) ibl_b: [f32; 4],
    /// `map_b`'s irradiance SH, like `irradiance_sh`.
    pub(super) irradiance_sh_b: [[f32; 4]; 9],
    /// The ground below the horizon (ADR-0045). rgb: its radiance. w: 1
    /// when there is one; at 0 the shader never reads it or the lobe.
    pub(super) ground: [f32; 4],
    /// `ibl::ground_lobe()`, four entries per vec4: the share of each
    /// prefiltered level's lobe below the horizon. Zero without a ground.
    pub(super) ground_lobe: [[f32; 4]; GROUND_LOBE_VEC4S],
    /// Light probes (ADR-0054). x: how many of `probes` are live; at 0
    /// the shader reads nothing of them. y, z, w: zero.
    pub(super) probe_count: [f32; 4],
    /// rgb: the scale on the probes' bounce layer, the sky's irradiance
    /// on an upward plane over π (`sky_irradiance`). w: zero.
    pub(super) probe_bounce: [f32; 4],
    /// Distance haze (ADR-0071). x: the extinction per metre at the
    /// camera's height. y: `height_falloff`. z: `start_distance`. w: 1
    /// with haze. Only the pipelines built with the shaders' `HAZE`
    /// override read this and what follows.
    pub(super) haze: [f32; 4],
    /// xyz: the camera's position, where every view ray starts. w: zero.
    pub(super) haze_origin: [f32; 4],
    /// rgb: the sun's irradiance times `sun_scatter`. w: `sun_anisotropy`.
    pub(super) haze_sun: [f32; 4],
    /// xyz: the unit direction toward the sun. w: zero.
    pub(super) haze_sun_dir: [f32; 4],
    /// The inscattered color by direction, in the world's frame:
    /// `HAZE_AZIMUTHS` entries per row of `ibl::HAZE_ELEVATIONS`, rgb.
    /// Built by `haze_sky_table` each frame.
    pub(super) haze_sky: [[f32; 4]; HAZE_SKY_VEC4S],
    /// Clusters across, down and deep, and the words each takes
    /// (ADR-0109). `clusters::Clusters` fills in this and the next two.
    pub(super) cluster_grid: [u32; 4],
    /// x, y: tiles a pixel. z, w: log2(depth)'s scale and bias to a slice.
    pub(super) cluster_scale: [f32; 4],
    /// x: decals. y: the lights' words in a cluster.
    pub(super) decal_count: [u32; 4],
}

/// A decal as the shaders read it (binding 15 of the lighting group,
/// ADR-0109): `GpuDecal` in pbr_fragment.wgsl, which says what each is.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct GpuDecal {
    /// The world into its box, a row an axis.
    pub(super) rows: [[f32; 4]; 3],
    pub(super) sphere: [f32; 4],
    pub(super) up: [f32; 4],
    pub(super) body: [f32; 4],
    pub(super) dry: [f32; 4],
    pub(super) film: [f32; 4],
    pub(super) surface: [f32; 4],
    pub(super) shape: [f32; 4],
    pub(super) look: [f32; 4],
}

/// Entries per row of the frame's haze table (ADR-0071), every 15°.
pub(super) const HAZE_AZIMUTHS: usize = 24;
/// `haze_sky`'s length in vec4s.
pub(super) const HAZE_SKY_VEC4S: usize = HAZE_AZIMUTHS * ibl::HAZE_ELEVATIONS.len();

/// `ground_lobe`'s length in vec4s.
pub(super) const GROUND_LOBE_VEC4S: usize =
    ibl::SPECULAR_LEVELS as usize * ibl::GROUND_LOBE_ENTRIES / 4;

#[repr(C)]
#[derive(Debug, Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct ScreenUniform {
    pub(super) size: [f32; 2],
    pub(super) _pad: [f32; 2],
}

/// `tonemap_shader.wgsl`'s uniform — see that file for each field.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct TonemapParams {
    pub(super) exposure_scale: f32,
    pub(super) curve: u32,
    pub(super) encode_srgb: u32,
    pub(super) bloom_strength: f32,
    pub(super) bloom_scale: f32,
    pub(super) _pad: [u32; 3],
}

/// One particle as `particle_shader.wgsl` reads it, per instance.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct ParticleInstance {
    /// xyz: world-space center. w: billboard width in meters.
    pub(super) center_size: [f32; 4],
    /// rgb: linear radiance. w: 1 if the emitter has a sprite texture.
    pub(super) color_textured: [f32; 4],
}

/// A particle in the see-through pass (ADR-0108): `ParticleInput` in
/// see_through_particles.wgsl.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct SeeThroughParticle {
    pub(super) center_size: [f32; 4],
    pub(super) color_textured: [f32; 4],
    /// `[opacity, soft_distance, lit, alpha]`.
    pub(super) mode: [f32; 4],
    /// xyz: how far it's drawn out, in the world. w: 1 for a drop, whose
    /// edge is its own, 0 for a puff (ADR-0110).
    pub(super) streak: [f32; 4],
}

/// `particle_shader.wgsl`'s per-frame uniform — see that file.
#[repr(C)]
#[derive(Debug, Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct ParticleFrameUniform {
    pub(super) view_proj: [[f32; 4]; 4],
    pub(super) right: [f32; 4],
    pub(super) up: [f32; 4],
    /// `LightingUniforms::haze` and `haze_origin` (ADR-0071): a particle's
    /// light is dimmed by the haze between it and the camera.
    pub(super) haze: [f32; 4],
    pub(super) haze_origin: [f32; 4],
}

/// `sky_shader.wgsl`'s uniform — see that file for each field.
#[repr(C)]
#[derive(Debug, Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct SkyParams {
    pub(super) inv_view_proj: [[f32; 4]; 4],
    pub(super) params: [f32; 4],
    pub(super) params_b: [f32; 4],
    pub(super) sun: [f32; 4],
    pub(super) sun_radiance: [f32; 4],
}
