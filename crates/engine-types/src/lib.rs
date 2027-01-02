//! Leaf crate for the small set of types that exist purely so a
//! producer/consumer crate pair (e.g. `engine-anim` → `engine-render` for
//! `JointPalette`) can share a type without either depending on the other,
//! or on all of `engine-core`'s heavier simulation-kernel surface (`hecs`
//! re-export, `Resources`, `Scheduler`/`Sim`) just to name one type. No
//! dependency on `engine-core` or anything else in the workspace — see
//! `docs/roadmap/debt-cleanup-plan.md`'s Phase 3. `engine-core` re-exports
//! everything here for convenience, so existing `engine_core::Transform`
//! (etc.) call sites are unaffected.

pub mod assets_dir;
pub mod audio_events;
pub mod audio_settings;
pub mod camera;
mod combustion;
mod combustion_kinds;
mod combustion_track;
pub mod environment_settings;
pub mod fluid;
pub mod ground;
pub mod hud;
pub mod input;
pub mod joint_palette;
pub mod live_water;
pub mod mouse;
pub mod optic;
pub mod ribbon;
pub mod scatter;
pub mod stream;
pub mod sway;
pub mod terrain;
pub mod transform;
pub mod water;

pub use assets_dir::AssetsDir;
pub use audio_events::{SoundEvent, SoundEventQueue};
pub use audio_settings::{
    AudioGroup, AudioSettings, DEFAULT_MUFFLED_CUTOFF, DEFAULT_MUFFLED_VOLUME,
    DEFAULT_REVERB_DAMPING, DEFAULT_REVERB_ROOM, MUFFLED_CUTOFFS, REVERB_ROOMS,
};
pub use camera::{Camera, Tonemap, DEFAULT_MSAA, DEFAULT_SHADOW_DISTANCE};
pub use combustion::{
    Combustion, Debris, FireLight, FireSource, Fuel, Sparks, FUELS, MAX_DEBRIS, MAX_FIRE_SOURCES,
    MAX_SPARKS,
};
pub use combustion_kinds::MuzzleFlash;
pub use combustion_track::{CombustionTrack, CombustionTrackSummary, FireSolid, FIRE_HISTORY};
pub use environment_settings::{
    AmbientOcclusion, AmbientOcclusionQuality, EnvironmentSettings, Haze, HazeColor, Wind,
};
pub use fluid::{
    Decal, DecalShape, DropEnd, DropMark, Droplet, DropletBurst, FluidEvent, FluidEventQueue,
    FluidProfile, Fluids, Thrown, ThrownSummary, BUILT_IN_FLUIDS, DROP_GRAVITY, MAX_BURST_DROPS,
};
pub use ground::{GroundAnchor, Grounded, MAX_GROUNDED_FEET};
pub use hud::{Anchor, HudQuad, ViewportSize};
pub use input::{Input, KeyCode, MouseButton, SCROLL_PIXELS_PER_LINE};
pub use joint_palette::JointPalette;
pub use live_water::{Block, Falls, LiquidBox, LiveWater, Pour, Spring, MAX_BLOCKS, MAX_SPRINGS};
pub use mouse::MouseDelta;
pub use optic::{
    FocalPlane, Optic, OpticKind, OpticMode, ReticleKind, DEFAULT_OPTIC_RESOLUTION,
    MAX_OPTIC_MAGNIFICATION, MAX_OPTIC_RESOLUTION, MIN_OPTIC_RESOLUTION,
};
pub use ribbon::{
    Ribbon, RibbonBlend, RibbonFacing, RibbonPattern, RibbonPoint, RibbonSummary, RibbonTrail,
    MAX_RIBBON_POINTS,
};
pub use scatter::{
    Scatter, ScatterPlacement, ScatterSummary, DEFAULT_SCATTER_CELL, MAX_SCATTER_PLACEMENTS,
};
pub use stream::{
    across_speed, falling, mouths_in, Mouth, Station, Stream, StreamCourse, StreamPoint,
    MAX_MOUTHS, MAX_STREAM_POINTS,
};
pub use sway::{Sway, SwayPivot, MAX_SWAY_FREQUENCY, MIN_SWAY_FREQUENCY};
pub use terrain::{Terrain, TerrainLayer, MAX_TERRAIN_LAYERS};
pub use transform::Transform;
pub use water::{
    Disturber, FluidVolume, Ripples, RipplesSummary, StreamBodies, WaterPoint, WaterRipples,
    WaterSurface, Wave, Waves, CHOP_COUNT, WATER_GRAVITY, WAVE_COUNT,
};
