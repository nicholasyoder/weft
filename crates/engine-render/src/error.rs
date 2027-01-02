use crate::gpu::{
    MAX_DECALS, MAX_LIGHTS, MAX_LIGHT_PROBES, MAX_LOCAL_SHADOW_VIEWS, MAX_SINGLE_VIEW_CONE_DEGREES,
};
use crate::particles::MAX_PARTICLES;

#[derive(Debug, thiserror::Error)]
pub enum RenderError {
    #[error("scene has no Camera entity — add one (Transform + Camera components) to render it")]
    NoCamera,
    #[error("scene has {0} Camera entities — exactly one is required to render")]
    MultipleCameras(usize),
    /// `--camera` / `RenderContext::set_camera` named a camera entity or a
    /// `relative_to` anchor that doesn't exist, lacks the required component,
    /// or matches more than one entity (ADR-0093).
    #[error("{reason}")]
    UnknownCamera {
        camera: String,
        available: Vec<String>,
        relative_to: bool,
        reason: String,
    },
    #[error("scene has {0} Light entities — at most {MAX_LIGHTS} are supported per scene")]
    TooManyLights(usize),
    #[error(
        "scene has {0} directional Light entities with casts_shadow = true — at most 1 is supported per scene (spot and point lights have their own budget)"
    )]
    MultipleShadowCasters(usize),
    #[error(
        "the scene's spot and point lights with casts_shadow = true need {views} shadow views — at most {MAX_LOCAL_SHADOW_VIEWS} are supported per scene (a spot takes 1, or one per cube face its cone reaches when wider than {MAX_SINGLE_VIEW_CONE_DEGREES} degrees; a point light takes 6)"
    )]
    ShadowBudgetExceeded {
        views: usize,
        /// Every local caster: its entity, its `type`, and its views.
        casters: Vec<(String, &'static str, usize)>,
    },
    #[error("entity {entity} has an invalid Camera: {reason}")]
    InvalidCamera { entity: String, reason: String },
    #[error("the scene's Camera has a non-finite exposure ({0}) — exposure must be a finite number of stops")]
    InvalidExposure(f32),
    #[error(
        "the scene's Camera has bloom = {0} — bloom must be a finite strength from 0 (off) to 1"
    )]
    InvalidBloom(f32),
    #[error(
        "the scene's Camera has shadow_distance = {shadow_distance} — it must be a finite distance in meters beyond the camera's near plane ({near})"
    )]
    InvalidShadowDistance { shadow_distance: f32, near: f32 },
    #[error(
        "the scene's Camera has msaa = {0} — it must be 1 (off), 2, 4, 8, or 16 samples per pixel"
    )]
    InvalidMsaa(u32),
    #[error("the scene's Camera asks for msaa = {requested}, which this GPU adapter doesn't support for the HDR target — supported sample counts here are {supported:?} (4 works everywhere)")]
    MsaaUnsupported { requested: u32, supported: Vec<u32> },
    #[error("the scene's [environment] table is invalid: {0}")]
    InvalidEnvironment(String),
    #[error("entity {entity} has an invalid Material: {reason}")]
    InvalidMaterial { entity: String, reason: String },
    /// A drawn mesh's `Transform` with a non-finite position, rotation or
    /// scale, whose bounds would be NaN and silently culled.
    #[error("entity {entity} has an invalid Transform: {reason}")]
    InvalidTransform { entity: String, reason: String },
    #[error("entity {entity} has an invalid Light: {reason}")]
    InvalidLight { entity: String, reason: String },
    /// A `MeshRef.lod` that can't be drawn (ADR-0068): one a scene file
    /// would have failed to load, built in Rust.
    #[error("entity {entity} has an invalid MeshRef.lod: {reason}")]
    InvalidMeshLod { entity: String, reason: String },
    /// A `Terrain` that can't be drawn (ADR-0070): one a scene file would
    /// have failed to load, built in Rust, or one whose `Transform` isn't
    /// of scale 1.
    #[error("entity {entity} has an invalid Terrain: {reason}")]
    InvalidTerrain { entity: String, reason: String },
    /// A `Scatter` that can't be drawn (ADR-0078): one a scene file would
    /// have failed to load, built in Rust, or on a skinned mesh.
    #[error("entity {entity} has an invalid Scatter: {reason}")]
    InvalidScatter { entity: String, reason: String },
    /// A `Sway` that can't be drawn (ADR-0082): one a scene file would
    /// have failed to load, built in Rust, or on a skinned mesh.
    #[error("entity {entity} has an invalid Sway: {reason}")]
    InvalidSway { entity: String, reason: String },
    /// A `ViewModel` that can't be drawn (ADR-0122): built in Rust with a
    /// component a scene file refuses beside it.
    #[error("entity {entity} has an invalid ViewModel: {reason}")]
    InvalidViewModel { entity: String, reason: String },
    /// An `Optic` built in Rust that a scene file refuses or that exceeds GPU
    /// limits.
    #[error("entity {entity} has an invalid Optic: {reason}")]
    InvalidOptic { entity: String, reason: String },
    /// A `HudQuad` built in Rust that a scene file refuses (ADR-0123).
    #[error("entity {entity} has an invalid HudQuad: {reason}")]
    InvalidHudQuad { entity: String, reason: String },
    /// More instances in one frame than a visible-list entry can index
    /// (ADR-0078): every drawable and every scatter placement at each of
    /// its levels of detail.
    #[error("the scene has {instances} drawable instances (each scatter placement at each of its levels counts); at most {max} can be drawn")]
    TooManyInstances { instances: usize, max: usize },
    #[error("entity {entity} has an invalid LightProbe: {reason}")]
    InvalidLightProbe { entity: String, reason: String },
    #[error(
        "scene has {0} LightProbe entities — at most {MAX_LIGHT_PROBES} are supported per scene"
    )]
    TooManyLightProbes(usize),
    #[error("entity {entity} has an invalid ParticleEmitter: {reason}")]
    InvalidParticleEmitter { entity: String, reason: String },
    #[error("entity {entity} has an invalid Decal: {reason}")]
    InvalidDecal { entity: String, reason: String },
    #[error("entity {entity} has an invalid FluidVolume: {reason}")]
    InvalidWater { entity: String, reason: String },
    #[error("entity {entity} has an invalid Stream: {reason}")]
    InvalidStream { entity: String, reason: String },
    #[error("entity {entity} has an invalid LiveWater: {reason}")]
    InvalidLiveWater { entity: String, reason: String },
    #[error("entity {entity} has an invalid LiquidBox: {reason}")]
    InvalidLiquidBox { entity: String, reason: String },
    #[error("entity {entity} has an invalid Combustion: {reason}")]
    InvalidCombustion { entity: String, reason: String },
    #[error("entity {entity} has an invalid Ribbon: {reason}")]
    InvalidRibbon { entity: String, reason: String },
    /// A `Beam` built in Rust that a scene file refuses (ADR-0127).
    #[error("entity {entity} has an invalid Beam: {reason}")]
    InvalidBeam { entity: String, reason: String },
    #[error("entity {entity} names unknown fluid '{fluid}' (there are {})", .available.join(", "))]
    UnknownFluid {
        entity: String,
        fluid: String,
        available: Vec<String>,
    },
    #[error("the scene has {0} decals showing, landed drops included — at most {MAX_DECALS} can be drawn")]
    TooManyDecals(usize),
    #[error("the scene's ParticleEmitters can have up to {0} particles alive at once — at most {MAX_PARTICLES} are supported per scene (each emitter counts floor(rate * lifetime) + 1)")]
    TooManyParticles(usize),
    #[error(
        "can't render at {width}x{height} — each side must be from 1 to {max} pixels on this GPU"
    )]
    InvalidSize { width: u32, height: u32, max: u32 },
    #[error("detail {0:?} must be a finite number greater than 0, or \"resolution\"")]
    InvalidDetail(String),
    #[error("failed to find a compatible GPU adapter: {0}")]
    AdapterRequestFailed(String),
    #[error("failed to create a GPU device: {0}")]
    DeviceRequestFailed(String),
    /// The GPU stopped responding to this process: a driver timeout reset
    /// it, say, after a frame that ran too long.
    #[error("the GPU device was lost: {0}")]
    DeviceLost(String),
    /// A GPU error nothing checked for up front: an engine bug, or the GPU
    /// out of memory.
    #[error("the GPU reported an error: {0}")]
    GpuError(String),
    #[error("failed to read back the rendered frame: {0}")]
    ReadbackFailed(String),
    #[error("failed to create a window surface: {0}")]
    SurfaceCreateFailed(String),
    #[error("failed to acquire the next surface frame: {0}")]
    SurfaceAcquireFailed(String),
    #[error("failed to write PNG to '{path}': {source}")]
    EncodeFailed {
        path: String,
        #[source]
        source: image::ImageError,
    },
    /// A video asked for (ADR-0129) where no `ffmpeg` is on the `PATH`.
    #[error("there's no ffmpeg on the PATH to make a video with: install it, or name a .png for numbered frames")]
    NoFfmpeg,
    #[error("failed to write the video '{path}': {reason}")]
    VideoFailed { path: String, reason: String },
    /// An image too big for one of this device's textures: a decoded
    /// texture, or a heightmap (one normal texel per sample).
    #[error(
        "{what} '{hash}' is {width}x{height}, but this GPU's textures are at most {max} on a side"
    )]
    TextureTooLarge {
        what: &'static str,
        hash: String,
        width: u32,
        height: u32,
        max: u32,
    },
    /// A compressed texture in a slot it wasn't compressed for (ADR-0106):
    /// its color space, and how its mips were averaged, are the other's.
    #[error(
        "texture '{hash}' was compressed as {stored}, but is used as {used} — import it again with texture_use = \"{used}\""
    )]
    TextureUseMismatch {
        hash: String,
        stored: &'static str,
        used: &'static str,
    },
    #[error(transparent)]
    AssetLoadFailed(#[from] engine_assets::AssetError),
    #[error("failed to parse font: {0}")]
    FontParseFailed(String),
    #[error(
        "mesh/skin vertex count mismatch: mesh has {mesh} vertices, skin has {skin} — they must come from the same glTF primitive import"
    )]
    SkinVertexCountMismatch { mesh: usize, skin: usize },
    #[error(
        "mesh/tangent vertex count mismatch: mesh has {mesh} vertices, tangent data has {tangent} — they must come from the same glTF primitive import"
    )]
    TangentVertexCountMismatch { mesh: usize, tangent: usize },
}

impl RenderError {
    /// `TextureTooLarge` unless `width`x`height` fits `device`'s 2D textures.
    pub(crate) fn check_texture_size(
        device: &wgpu::Device,
        what: &'static str,
        hash: &str,
        (width, height): (u32, u32),
    ) -> Result<(), Self> {
        let max = device.limits().max_texture_dimension_2d;
        if width <= max && height <= max {
            return Ok(());
        }
        Err(Self::TextureTooLarge {
            what,
            hash: hash.to_string(),
            width,
            height,
            max,
        })
    }

    /// `TextureUseMismatch` unless `texture` was compressed as `used`.
    pub(crate) fn check_texture_use(
        hash: &str,
        texture: &engine_assets::CompressedTexture,
        used: engine_assets::texture_filter::TextureKind,
    ) -> Result<(), Self> {
        if texture.kind() == used {
            return Ok(());
        }
        Err(Self::TextureUseMismatch {
            hash: hash.to_string(),
            stored: texture.kind().as_str(),
            used: used.as_str(),
        })
    }

    /// Swaps each entity's raw id for its `engine_core::entity_label`, so
    /// the validators deep in extraction don't each need the world. Only
    /// an error pays for the search.
    pub(crate) fn naming_entities(mut self, world: &hecs::World) -> Self {
        let rename = |id: &mut String| {
            let found = world
                .iter()
                .map(|e| e.entity())
                .find(|e| format!("{e:?}") == *id);
            if let Some(entity) = found {
                *id = engine_core::entity_label(world, entity);
            }
        };
        match &mut self {
            Self::InvalidCamera { entity, .. }
            | Self::InvalidMaterial { entity, .. }
            | Self::InvalidTransform { entity, .. }
            | Self::InvalidLight { entity, .. }
            | Self::InvalidMeshLod { entity, .. }
            | Self::InvalidTerrain { entity, .. }
            | Self::InvalidScatter { entity, .. }
            | Self::InvalidSway { entity, .. }
            | Self::InvalidViewModel { entity, .. }
            | Self::InvalidOptic { entity, .. }
            | Self::InvalidHudQuad { entity, .. }
            | Self::InvalidLightProbe { entity, .. }
            | Self::InvalidDecal { entity, .. }
            | Self::InvalidWater { entity, .. }
            | Self::InvalidStream { entity, .. }
            | Self::InvalidLiveWater { entity, .. }
            | Self::InvalidLiquidBox { entity, .. }
            | Self::InvalidCombustion { entity, .. }
            | Self::InvalidRibbon { entity, .. }
            | Self::InvalidBeam { entity, .. }
            | Self::UnknownFluid { entity, .. }
            | Self::InvalidParticleEmitter { entity, .. } => rename(entity),
            Self::ShadowBudgetExceeded { casters, .. } => {
                casters.iter_mut().for_each(|(entity, ..)| rename(entity));
            }
            _ => {}
        }
        self
    }

    pub fn code(&self) -> &'static str {
        match self {
            Self::NoCamera => "RENDER_NO_CAMERA",
            Self::MultipleCameras(_) => "RENDER_MULTIPLE_CAMERAS",
            Self::UnknownCamera { .. } => "RENDER_UNKNOWN_CAMERA",
            Self::TooManyLights(_) => "RENDER_TOO_MANY_LIGHTS",
            Self::MultipleShadowCasters(_) => "RENDER_MULTIPLE_SHADOW_CASTERS",
            Self::ShadowBudgetExceeded { .. } => "RENDER_SHADOW_BUDGET_EXCEEDED",
            Self::InvalidCamera { .. } => "RENDER_INVALID_CAMERA",
            Self::InvalidExposure(_) => "RENDER_INVALID_EXPOSURE",
            Self::InvalidBloom(_) => "RENDER_INVALID_BLOOM",
            Self::InvalidShadowDistance { .. } => "RENDER_INVALID_SHADOW_DISTANCE",
            Self::InvalidMsaa(_) => "RENDER_INVALID_MSAA",
            Self::MsaaUnsupported { .. } => "RENDER_MSAA_UNSUPPORTED",
            Self::InvalidEnvironment(_) => "RENDER_INVALID_ENVIRONMENT",
            Self::InvalidMaterial { .. } => "RENDER_INVALID_MATERIAL",
            Self::InvalidTransform { .. } => "RENDER_INVALID_TRANSFORM",
            Self::InvalidLight { .. } => "RENDER_INVALID_LIGHT",
            Self::InvalidMeshLod { .. } => "RENDER_INVALID_MESH_LOD",
            Self::InvalidTerrain { .. } => "RENDER_INVALID_TERRAIN",
            Self::InvalidScatter { .. } => "RENDER_INVALID_SCATTER",
            Self::InvalidSway { .. } => "RENDER_INVALID_SWAY",
            Self::InvalidViewModel { .. } => "RENDER_INVALID_VIEW_MODEL",
            Self::InvalidOptic { .. } => "RENDER_INVALID_OPTIC",
            Self::InvalidHudQuad { .. } => "RENDER_INVALID_HUD_QUAD",
            Self::TooManyInstances { .. } => "RENDER_TOO_MANY_INSTANCES",
            Self::InvalidLightProbe { .. } => "RENDER_INVALID_LIGHT_PROBE",
            Self::TooManyLightProbes(_) => "RENDER_TOO_MANY_LIGHT_PROBES",
            Self::InvalidDecal { .. } => "RENDER_INVALID_DECAL",
            Self::InvalidWater { .. } => "RENDER_INVALID_FLUID_VOLUME",
            Self::InvalidStream { .. } => "RENDER_INVALID_STREAM",
            Self::InvalidLiveWater { .. } => "RENDER_INVALID_LIVE_WATER",
            Self::InvalidLiquidBox { .. } => "RENDER_INVALID_LIQUID_BOX",
            Self::InvalidCombustion { .. } => "RENDER_INVALID_COMBUSTION",
            Self::InvalidRibbon { .. } => "RENDER_INVALID_RIBBON",
            Self::InvalidBeam { .. } => "RENDER_INVALID_BEAM",
            Self::UnknownFluid { .. } => "RENDER_UNKNOWN_FLUID",
            Self::TooManyDecals(_) => "RENDER_TOO_MANY_DECALS",
            Self::InvalidParticleEmitter { .. } => "RENDER_INVALID_PARTICLE_EMITTER",
            Self::TooManyParticles(_) => "RENDER_TOO_MANY_PARTICLES",
            Self::InvalidSize { .. } => "RENDER_INVALID_SIZE",
            Self::InvalidDetail(_) => "RENDER_INVALID_DETAIL",
            Self::AdapterRequestFailed(_) => "RENDER_ADAPTER_ERROR",
            Self::DeviceRequestFailed(_) => "RENDER_DEVICE_ERROR",
            Self::DeviceLost(_) => "RENDER_DEVICE_LOST",
            Self::GpuError(_) => "RENDER_GPU_ERROR",
            Self::ReadbackFailed(_) => "RENDER_READBACK_ERROR",
            Self::SurfaceCreateFailed(_) => "RENDER_SURFACE_CREATE_ERROR",
            Self::SurfaceAcquireFailed(_) => "RENDER_SURFACE_ACQUIRE_ERROR",
            Self::EncodeFailed { .. } => "RENDER_ENCODE_ERROR",
            Self::NoFfmpeg => "RENDER_NO_FFMPEG",
            Self::VideoFailed { .. } => "RENDER_VIDEO_ERROR",
            Self::AssetLoadFailed(_) | Self::TextureTooLarge { .. } => "RENDER_ASSET_ERROR",
            Self::TextureUseMismatch { .. } => "RENDER_TEXTURE_USE_MISMATCH",
            Self::FontParseFailed(_) => "RENDER_FONT_PARSE_ERROR",
            Self::SkinVertexCountMismatch { .. } => "RENDER_SKIN_VERTEX_MISMATCH",
            Self::TangentVertexCountMismatch { .. } => "RENDER_TANGENT_VERTEX_MISMATCH",
        }
    }
}
