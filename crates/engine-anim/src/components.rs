use serde::{Deserialize, Serialize};

/// Drives skeletal playback for an entity: which skeleton/clip asset (by
/// content hash) to sample, and simple play/loop/speed state. Scene-
/// authorable — see `crate::system::animation_step`, which advances `time`
/// every tick and writes the resulting `JointPalette`.
///
/// One clip plays at a time. Writing another hash to `clip` switches to
/// it at the next tick: a cut, or with `fade` a crossfade from the pose
/// the old clip was in, which keeps playing underneath until it's gone
/// (ADR-0061). `time` is the new clip's: a script that wants the new clip
/// from its start writes `time = 0` with it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Animator {
    pub skeleton: String,
    pub clip: String,
    #[serde(default = "default_true")]
    pub playing: bool,
    #[serde(default = "default_true")]
    pub looping: bool,
    #[serde(default = "default_speed")]
    pub speed: f32,
    /// Seconds into the clip; authorable as a start offset, otherwise
    /// mutated in place by `animation_step` every tick.
    #[serde(default)]
    pub time: f32,
    /// Seconds a change of `clip` crossfades over (ADR-0061); 0 cuts.
    #[serde(default)]
    pub fade: f32,
    /// Written by `animation_step`, not authored: the clip it sampled last
    /// tick and how far into it, which is how it tells that `clip`
    /// changed, and where the outgoing clip was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sampled: Option<ClipTime>,
    /// Written by `animation_step`: the clip fading out during a
    /// crossfade, and how long the fade has run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fading: Option<Fading>,
}

/// A clip and a time in it, seconds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClipTime {
    pub clip: String,
    pub time: f32,
}

/// The outgoing side of a crossfade: its clip still advancing at the
/// Animator's speed, and `elapsed` seconds of the `fade`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Fading {
    pub clip: String,
    pub time: f32,
    pub elapsed: f32,
}

fn default_true() -> bool {
    true
}

fn default_speed() -> f32 {
    1.0
}
