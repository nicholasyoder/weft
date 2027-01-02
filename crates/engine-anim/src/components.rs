use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::events::{self, ClipEvent};
use crate::layers::AnimationLayer;

/// Drives skeletal playback for a skeleton: which skeleton and which of
/// its named clips to sample, and simple play/loop/speed state.
/// Scene-authorable — see `crate::system::animation_step`, which advances
/// `time` every tick and writes the resulting `JointPalette`.
///
/// One `Animator` poses every skinned mesh on its skeleton (ADR-0087): its
/// own entity's, and every entity with a [`PosedBy`] naming it, each of
/// which takes this entity's `Transform` and `JointPalette` every tick. In
/// a multi-part prefab it's a placement, like `Transform`: the expansion
/// puts it on the placement's first skinned entity and a `PosedBy` on
/// the other skinned ones.
///
/// Clips are by name (ADR-0087): `clips` maps each name the import gave a
/// clip to its hash, and `clip` names the one playing. Writing another
/// name to `clip` switches to it at the next tick: a cut, or with `fade` a
/// crossfade from the pose the old clip was in, which keeps playing
/// underneath until it's gone (ADR-0061). `time` is the new clip's: a
/// script that wants the new clip from its start writes `time = 0` with
/// it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "AnimatorFields")]
pub struct Animator {
    pub skeleton: String,
    /// The clips it can play: name → clip hash, as the import named them.
    /// Empty for a procedural-only rig driven from its skeleton's rest pose.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub clips: BTreeMap<String, String>,
    /// The name of the clip playing, a key of `clips` (empty when `clips` is
    /// empty and the skeleton starts from its rest pose).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub clip: String,
    pub playing: bool,
    pub looping: bool,
    pub speed: f32,
    /// Seconds into the clip; authorable as a start offset, otherwise
    /// mutated in place by `animation_step` every tick.
    pub time: f32,
    /// Seconds a change of `clip` crossfades over (ADR-0061); 0 cuts.
    pub fade: f32,
    /// What the clips' ground motion does (ADR-0088): `off` (the default)
    /// plays them as authored, their root moving away from the entity;
    /// `transform` moves the entity's `Transform` by it every tick;
    /// `controller` leaves it in [`RootMotion`] for a body's controller
    /// to move by on the next tick (a [`MovedBy`] body). Either way but
    /// `off`, the pose stays over the entity.
    #[serde(default, skip_serializing_if = "RootMotionMode::is_off")]
    pub root_motion: RootMotionMode,
    /// Whether a change of `clip` starts the new clip at the phase the old
    /// one was at (its time over its length), instead of at `time`
    /// (ADR-0088): a walk's stride carried into the run.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sync: bool,
    /// Clips laid over this one, in order (ADR-0099): breathing over any
    /// gait, a look around on the upper body. Not dumped when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub layers: Vec<AnimationLayer>,
    /// Named moments of the clips (ADR-0100), by the clip's name: a foot
    /// coming down. The ones passed each tick are in the entity's
    /// [`crate::AnimationEvents`], which it only has with some here.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub events: BTreeMap<String, Vec<ClipEvent>>,
    /// Written by `animation_step`, not authored: the clip it sampled last
    /// tick (by name) and how far into it, which is how it tells that
    /// `clip` changed, and where the outgoing clip was.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sampled: Option<ClipTime>,
    /// Written by `animation_step`: the clip fading out during a
    /// crossfade (by name), and how long the fade has run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fading: Option<Fading>,
}

impl Animator {
    /// An animator playing `clip` from `clips`, looping at speed 1 with no
    /// fade: what a scene's `{ skeleton, clips, clip }` loads as.
    pub fn new(
        skeleton: impl Into<String>,
        clips: BTreeMap<String, String>,
        clip: impl Into<String>,
    ) -> Self {
        Self {
            skeleton: skeleton.into(),
            clips,
            clip: clip.into(),
            playing: true,
            looping: true,
            speed: 1.0,
            time: 0.0,
            fade: 0.0,
            root_motion: RootMotionMode::Off,
            sync: false,
            layers: Vec::new(),
            events: BTreeMap::new(),
            sampled: None,
            fading: None,
        }
    }

    /// An animator starting from `skeleton`'s rest pose with no clips, for
    /// procedural rigs (`LeggedLocomotion`, `JointOverrides`).
    pub fn rest_pose(skeleton: impl Into<String>) -> Self {
        Self {
            skeleton: skeleton.into(),
            clips: BTreeMap::new(),
            clip: String::new(),
            playing: true,
            looping: true,
            speed: 1.0,
            time: 0.0,
            fade: 0.0,
            root_motion: RootMotionMode::Off,
            sync: false,
            layers: Vec::new(),
            events: BTreeMap::new(),
            sampled: None,
            fading: None,
        }
    }

    /// Whether this animator poses its skeleton purely from rest pose (no clips).
    pub fn is_rest_pose(&self) -> bool {
        self.clips.is_empty() && self.clip.is_empty()
    }

    /// The hash of the clip named `name`, or why there's none: the
    /// message lists the names there are.
    pub fn clip_hash(&self, name: &str) -> Result<&str, String> {
        clip_hash_in(&self.clips, name)
    }
}

/// [`Animator::clip_hash`], in its `clips` alone.
pub(crate) fn clip_hash_in<'a>(
    clips: &'a BTreeMap<String, String>,
    name: &str,
) -> Result<&'a str, String> {
    clips.get(name).map(String::as_str).ok_or_else(|| {
        format!(
            "has no clip named '{name}' (clips: {})",
            clips.keys().cloned().collect::<Vec<_>>().join(", ")
        )
    })
}

/// A skinned mesh posed by another entity's [`Animator`] (ADR-0087): every
/// tick, after the animator is sampled, this entity takes its
/// `Transform` and `JointPalette`, so the two draw as one body. `animator`
/// is that entity's scene name (its `SceneName`, or for one spawned
/// without a name, the id `inspect` shows, like `3v1`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "PosedByFields")]
pub struct PosedBy {
    pub animator: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PosedByFields {
    animator: String,
}

impl TryFrom<PosedByFields> for PosedBy {
    type Error = String;

    fn try_from(f: PosedByFields) -> Result<Self, String> {
        if f.animator.is_empty() {
            return Err("PosedBy animator must name an entity with an Animator".to_string());
        }
        Ok(PosedBy {
            animator: f.animator,
        })
    }
}

/// What an [`Animator`]'s clips' ground motion does (ADR-0088).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RootMotionMode {
    /// The clip as authored: its root moves away from the entity.
    #[default]
    Off,
    /// The motion moves the entity's `Transform`, every tick.
    Transform,
    /// The motion is left in the entity's [`RootMotion`] for a body's
    /// controller to move by on the next tick; the pose is drawn ahead
    /// of the entity by it until then.
    Controller,
}

impl RootMotionMode {
    pub fn is_off(&self) -> bool {
        *self == RootMotionMode::Off
    }
}

/// The ground motion an [`Animator`]'s clips made over its last tick
/// (ADR-0088), written by `animation_step` when its `root_motion` isn't
/// `off`: `translation` in world space (metres, the entity's rotation and
/// scale applied), `turn` in radians about the entity's up (positive
/// turns +Z toward +X). With `root_motion = "transform"` it's already
/// applied; with `"controller"` it's for a body's controller to move by
/// on the next tick (see [`MovedBy`]). Its velocity is `translation / dt`.
///
/// `pivot` is what the figure stands on (ADR-0096), with `"controller"`
/// and a [`crate::FootIk`] naming its feet: where the planted foot is
/// drawn, over the ground from where `translation` takes the entity's
/// origin, in world axes (y is 0). A controller turning the figure by
/// more than `turn` turns it about there, so the foot stays put. Left out
/// with no foot down, or no `FootIk`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RootMotion {
    pub translation: glam::Vec3,
    pub turn: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pivot: Option<glam::Vec3>,
}

impl RootMotion {
    /// How far the entity's origin moves over the ground when the figure
    /// is turned by `angle` (radians about up) about its [`pivot`]
    /// (ADR-0096), on top of `translation`; `offset` is that origin from
    /// the point the caller moves and turns about (a body's centre, its
    /// model being offset from it). Zero without a pivot.
    ///
    /// [`pivot`]: RootMotion::pivot
    pub fn pivoted(&self, angle: f32, offset: glam::Vec3) -> glam::Vec3 {
        let Some(pivot) = self.pivot else {
            return glam::Vec3::ZERO;
        };
        let from = (offset + pivot).with_y(0.0);
        from - glam::Quat::from_rotation_y(angle) * from
    }
}

/// A body moved by another entity's clips (ADR-0088): its controller
/// (`FirstPerson`) moves it, through the character physics, by the
/// [`RootMotion`] of the `Animator` on the entity named `animator`
/// (named as `inspect` names it), whose `root_motion` must be
/// `"controller"`, instead of by its own walking speed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "PosedByFields")]
pub struct MovedBy {
    pub animator: String,
}

impl TryFrom<PosedByFields> for MovedBy {
    type Error = String;

    fn try_from(f: PosedByFields) -> Result<Self, String> {
        if f.animator.is_empty() {
            return Err("MovedBy animator must name an entity with an Animator".to_string());
        }
        Ok(MovedBy {
            animator: f.animator,
        })
    }
}

/// A clip (by name) and a time in it, seconds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClipTime {
    pub clip: String,
    pub time: f32,
}

/// The outgoing side of a crossfade: its clip (by name) still advancing
/// at the Animator's speed, and `elapsed` seconds of the `fade`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fading {
    pub clip: String,
    pub time: f32,
    pub elapsed: f32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AnimatorFields {
    skeleton: String,
    #[serde(default)]
    clips: BTreeMap<String, String>,
    #[serde(default)]
    clip: String,
    #[serde(default = "default_true")]
    playing: bool,
    #[serde(default = "default_true")]
    looping: bool,
    #[serde(default = "default_speed")]
    speed: f32,
    #[serde(default)]
    time: f32,
    #[serde(default)]
    fade: f32,
    #[serde(default)]
    root_motion: RootMotionMode,
    #[serde(default)]
    sync: bool,
    #[serde(default)]
    layers: Vec<AnimationLayer>,
    #[serde(default)]
    events: BTreeMap<String, Vec<ClipEvent>>,
    #[serde(default)]
    sampled: Option<ClipTime>,
    #[serde(default)]
    fading: Option<Fading>,
}

impl TryFrom<AnimatorFields> for Animator {
    type Error = String;

    fn try_from(f: AnimatorFields) -> Result<Self, String> {
        if f.clips.is_empty() {
            if !f.clip.is_empty() {
                return Err(format!(
                    "Animator clips is empty; cannot play clip '{}'. Map each clip's name \
                     to its hash, or omit both `clips` and `clip` for a rest-pose procedural rig",
                    f.clip
                ));
            }
            if !f.layers.is_empty() {
                return Err("Animator layers require non-empty `clips`".to_string());
            }
            if !f.events.is_empty() {
                return Err("Animator events require non-empty `clips`".to_string());
            }
            if f.sampled.is_some() {
                return Err("Animator sampled requires non-empty `clips`".to_string());
            }
            if f.fading.is_some() {
                return Err("Animator fading requires non-empty `clips`".to_string());
            }
        }
        if let Some(name) = f.clips.keys().find(|n| n.is_empty()) {
            return Err(format!("Animator clips has an empty name ('{name}')"));
        }
        for (field, value) in [("speed", f.speed), ("time", f.time)] {
            if !value.is_finite() {
                return Err(format!(
                    "Animator {field} must be a finite number (got {value})"
                ));
            }
        }
        if !(f.fade.is_finite() && f.fade >= 0.0) {
            return Err(format!(
                "Animator fade must be a finite, non-negative number of seconds (got {})",
                f.fade
            ));
        }
        let animator = Animator {
            skeleton: f.skeleton,
            clips: f.clips,
            clip: f.clip,
            playing: f.playing,
            looping: f.looping,
            speed: f.speed,
            time: f.time,
            fade: f.fade,
            root_motion: f.root_motion,
            sync: f.sync,
            layers: f.layers,
            events: f.events,
            sampled: f.sampled,
            fading: f.fading,
        };
        if !animator.is_rest_pose() {
            let named = [
                Some(("clip", &animator.clip)),
                animator.sampled.as_ref().map(|s| ("sampled.clip", &s.clip)),
                animator.fading.as_ref().map(|s| ("fading.clip", &s.clip)),
            ];
            for (field, name) in named.into_iter().flatten() {
                animator
                    .clip_hash(name)
                    .map_err(|why| format!("Animator {field}: the Animator {why}"))?;
            }
            for (i, layer) in animator.layers.iter().enumerate() {
                for name in layer.clip_names() {
                    animator
                        .clip_hash(name)
                        .map_err(|why| format!("Animator layers[{i}]: the Animator {why}"))?;
                }
            }
            events::validate(&animator.events).map_err(|why| format!("Animator {why}"))?;
            for name in animator.events.keys() {
                animator
                    .clip_hash(name)
                    .map_err(|why| format!("Animator events: the Animator {why}"))?;
            }
        }
        Ok(animator)
    }
}

fn default_true() -> bool {
    true
}

fn default_speed() -> f32 {
    1.0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load(json: &str) -> Result<Animator, String> {
        serde_json::from_str::<Animator>(json).map_err(|e| e.to_string())
    }

    #[test]
    fn a_clip_is_named_from_the_set() {
        let a = load(r#"{"skeleton": "s", "clips": {"walk": "w", "run": "r"}, "clip": "run"}"#)
            .unwrap();
        assert_eq!(a.clip_hash(&a.clip), Ok("r"));
        assert_eq!(a, {
            let mut clips = BTreeMap::new();
            clips.insert("walk".to_string(), "w".to_string());
            clips.insert("run".to_string(), "r".to_string());
            Animator::new("s", clips, "run")
        });
    }

    #[test]
    fn rest_pose_animator_loads_without_clips() {
        let a = load(r#"{"skeleton": "s"}"#).unwrap();
        assert!(a.is_rest_pose());
        assert_eq!(a, Animator::rest_pose("s"));
        let roundtrip: Animator =
            serde_json::from_value(serde_json::to_value(&a).unwrap()).unwrap();
        assert_eq!(roundtrip, a);
    }

    #[test]
    fn bad_animators_fail_to_load_naming_why() {
        for (json, needle) in [
            (
                r#"{"skeleton": "s", "clips": {"walk": "w"}, "clip": "run"}"#,
                "no clip named 'run' (clips: walk)",
            ),
            (r#"{"skeleton": "s", "clips": {}, "clip": "run"}"#, "empty"),
            (r#"{"skeleton": "s", "clip": "w"}"#, "clips"),
            (
                r#"{"skeleton": "s", "clips": {"w": "w"}, "clip": "w", "fade": -1}"#,
                "fade",
            ),
            (
                r#"{"skeleton": "s", "clips": {"w": "w"}, "clip": "w",
                   "fading": {"clip": "x", "time": 0, "elapsed": 0}}"#,
                "fading.clip",
            ),
            (
                r#"{"skeleton": "s", "clips": {"w": "w"}, "clip": "w", "flutter": 1}"#,
                "flutter",
            ),
        ] {
            let err = load(json).unwrap_err();
            assert!(err.contains(needle), "{json}: {err}");
        }
    }

    #[test]
    fn posed_by_names_an_animator() {
        let p: PosedBy = serde_json::from_str(r#"{"animator": "hiker/body"}"#).unwrap();
        assert_eq!(p.animator, "hiker/body");
        assert!(serde_json::from_str::<PosedBy>(r#"{"animator": ""}"#).is_err());
        assert!(serde_json::from_str::<PosedBy>(r#"{"animator": "a", "x": 1}"#).is_err());
    }
}
