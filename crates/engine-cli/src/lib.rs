pub mod cli;
pub mod commands;
pub mod diagnostics;
pub mod frame_times;
pub mod game;
pub mod import;
pub mod live;
pub mod ops;
pub mod package;
pub mod recording;
pub mod registry;
pub mod scenarios;
pub mod sim;
pub mod testbed;
pub mod watch;

/// How `render` repeats a frame to time it (ADR-0075), scales detail
/// (ADR-0092), and overrides its viewpoint (ADR-0093).
pub use engine_render::{Detail, FrameRepeat, RenderCamera};

pub use game::Game;
pub use import::{
    import_asset_with, BoundsSummary, ImportOptions, ImportResult, ImportedClipSummary,
    ImportedPartSummary, ImpostorSummary, LodLevelSummary, LodSummary, NodeTransformSummary,
    TextureUse,
};
pub use ops::{
    run_and_dump, run_and_dump_snapshots, run_and_dump_snapshots_with_assets_dir,
    run_and_dump_with_assets_dir, verify_scenario_determinism,
    verify_scenario_determinism_with_assets_dir, CameraParam, CameraViewSpec, DetailParam,
    DeterminismFailure, DeterminismResult, ImportRequest, ImportResponse, InspectRequest,
    InspectResponse, MixRequest, MixResponse, RenderRequest, RenderResponse, RenderedSequence,
    ReplayRequest, ReplayResponse, Response, RunRequest, RunResponse, TestRequest, TestResponse,
};
pub(crate) use sim::step_and_dispatch_with_input;
pub use sim::{script_file, SimSource};

/// The default asset store directory every batch command used before any
/// of it needed one — kept as one named constant so the many `_with_
/// assets_dir`-less wrappers (and `Game::new`) stay in sync.
pub(crate) const DEFAULT_ASSETS_DIR: &str = "assets";
