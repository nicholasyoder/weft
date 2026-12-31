//! Layers over an [`crate::Animator`]'s clip (ADR-0099): a clip of their
//! own, on all of the figure or one joint and what hangs from it, that
//! replaces the pose there or is added to it. Breathing over any gait, a
//! look around while walking.

use std::collections::BTreeMap;
use std::sync::Arc;

use engine_assets::animation::{AnimationClip, JointTrack};
use engine_assets::skeleton::{Joint, Skeleton};
use engine_core::scheduler::SystemError;
use glam::{Quat, Vec3};
use serde::{Deserialize, Serialize};

use crate::components::{clip_hash_in, ClipTime, Fading};
use crate::sampling::{local_pose, Pose};

/// What a layer does to the pose under it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LayerMode {
    /// The layer's clip in place of the pose, by the layer's weight.
    #[default]
    Replace,
    /// What the layer's clip has done since its first frame, added to the
    /// pose: each joint turned, moved and scaled by as much again.
    Additive,
}

/// One clip laid over an `Animator`'s, on a clock of its own. Layers go on
/// in order, each over the ones before, after the animator's own clip and
/// crossfade and before [`crate::FootIk`]. They never move the figure: the
/// skeleton's first root joint, which carries the ground motion, is left
/// as it is.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "LayerFields")]
pub struct AnimationLayer {
    /// A key of the `Animator`'s `clips`. Writing another switches to it,
    /// crossfaded over `fade`.
    pub clip: String,
    pub mode: LayerMode,
    /// The joint, by name, it's limited to, with every joint below it; the
    /// whole figure without one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub joint: Option<String>,
    /// How much of the layer shows, 0 to 1.
    pub weight: f32,
    /// Seconds the layer takes from none to all of it when `weight`
    /// changes, and that a change of `clip` crossfades over; 0 cuts.
    pub fade: f32,
    pub looping: bool,
    /// Its own: the `Animator`'s `speed` is its clip's.
    pub speed: f32,
    /// Seconds a looping clip rests on its last frame before going round
    /// again.
    pub pause: f32,
    /// Seconds into the clip (and, past its end, into the pause).
    pub time: f32,
    /// Written by `animation_step`: the weight showing, on its way to
    /// `weight`. A layer without one starts at its `weight`; write 0 on a
    /// new one to fade it in.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shown: Option<f32>,
    /// Written by `animation_step`, like the `Animator`'s.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sampled: Option<ClipTime>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fading: Option<Fading>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LayerFields {
    clip: String,
    #[serde(default)]
    mode: LayerMode,
    #[serde(default)]
    joint: Option<String>,
    #[serde(default = "one")]
    weight: f32,
    #[serde(default)]
    fade: f32,
    #[serde(default = "yes")]
    looping: bool,
    #[serde(default = "one")]
    speed: f32,
    #[serde(default)]
    pause: f32,
    #[serde(default)]
    time: f32,
    #[serde(default)]
    shown: Option<f32>,
    #[serde(default)]
    sampled: Option<ClipTime>,
    #[serde(default)]
    fading: Option<Fading>,
}

fn one() -> f32 {
    1.0
}

fn yes() -> bool {
    true
}

impl TryFrom<LayerFields> for AnimationLayer {
    type Error = String;

    fn try_from(f: LayerFields) -> Result<Self, String> {
        let layer = AnimationLayer {
            clip: f.clip,
            mode: f.mode,
            joint: f.joint,
            weight: f.weight,
            fade: f.fade,
            looping: f.looping,
            speed: f.speed,
            pause: f.pause,
            time: f.time,
            shown: f.shown,
            sampled: f.sampled,
            fading: f.fading,
        };
        layer
            .validate()
            .map_err(|why| format!("Animator layer '{}': {why}", layer.clip))?;
        Ok(layer)
    }
}

impl AnimationLayer {
    /// A looping layer showing all of `clip`, over the whole figure.
    pub fn new(clip: impl Into<String>, mode: LayerMode) -> Self {
        Self {
            clip: clip.into(),
            mode,
            joint: None,
            weight: 1.0,
            fade: 0.0,
            looping: true,
            speed: 1.0,
            pause: 0.0,
            time: 0.0,
            shown: None,
            sampled: None,
            fading: None,
        }
    }

    /// What a scene's layer is checked for at load, and one built in Rust
    /// each tick.
    pub fn validate(&self) -> Result<(), String> {
        if self.joint.as_deref() == Some("") {
            return Err("joint is empty; leave it out for the whole figure".to_string());
        }
        for (field, value) in [("weight", Some(self.weight)), ("shown", self.shown)] {
            if let Some(value) = value.filter(|v| !(0.0..=1.0).contains(v)) {
                return Err(format!("{field} must be from 0 to 1 (got {value})"));
            }
        }
        for (field, value) in [("fade", self.fade), ("pause", self.pause)] {
            if !(value.is_finite() && value >= 0.0) {
                return Err(format!(
                    "{field} must be a finite, non-negative number of seconds (got {value})"
                ));
            }
        }
        for (field, value) in [("speed", self.speed), ("time", self.time)] {
            if !value.is_finite() {
                return Err(format!("{field} must be a finite number (got {value})"));
            }
        }
        Ok(())
    }

    /// The clips it names, for the `Animator`'s check of its set.
    pub(crate) fn clip_names(&self) -> impl Iterator<Item = &String> {
        [
            Some(&self.clip),
            self.sampled.as_ref().map(|s| &s.clip),
            self.fading.as_ref().map(|f| &f.clip),
        ]
        .into_iter()
        .flatten()
    }

    /// Its clock `step` seconds on, in a clip of `duration`.
    fn clock(&self, time: f32, step: f32, duration: f32) -> f32 {
        let length = if self.looping {
            duration + self.pause
        } else {
            duration
        };
        crate::system::advance(time, step, length, self.looping)
    }

    /// One tick: its clock, its weight and its crossfade moved on, and what
    /// it lays over the pose, `None` when none of it shows. `clip` reads a
    /// clip by its hash; `playing` is the `Animator`'s.
    pub(crate) fn advance(
        &mut self,
        clips: &BTreeMap<String, String>,
        skeleton: &Skeleton,
        playing: bool,
        dt: f32,
        mut clip: impl FnMut(&str) -> Result<Arc<AnimationClip>, SystemError>,
    ) -> Result<Option<LayerPose>, SystemError> {
        self.validate()
            .map_err(|why| SystemError::new("ANIMATION_INVALID_LAYER", why))?;
        let mut read = |name: &str| {
            let hash = clip_hash_in(clips, name).map_err(|why| {
                SystemError::new("ANIMATION_UNKNOWN_CLIP", format!("the Animator {why}"))
            })?;
            clip(hash)
        };
        let joint = match &self.joint {
            None => None,
            Some(name) => Some(skeleton.joint_named(name).map_err(|why| {
                SystemError::new("ANIMATION_UNKNOWN_JOINT", format!("the skeleton {why}"))
            })?),
        };
        let playing_clip = read(&self.clip)?;

        if let Some(sampled) = self.sampled.take().filter(|s| s.clip != self.clip) {
            self.fading = (self.fade > 0.0).then_some(Fading {
                clip: sampled.clip,
                time: sampled.time,
                elapsed: 0.0,
            });
        }
        let step = if playing { dt * self.speed } else { 0.0 };
        self.time = self.clock(self.time, step, playing_clip.duration);
        self.sampled = Some(ClipTime {
            clip: self.clip.clone(),
            time: self.time,
        });

        let mut from = None;
        if let Some(mut fading) = self.fading.take() {
            fading.elapsed += dt;
            if fading.elapsed < self.fade {
                let outgoing = read(&fading.clip)?;
                fading.time = self.clock(fading.time, step, outgoing.duration);
                let t = fading.elapsed / self.fade;
                from = Some((outgoing, fading.time, t * t * (3.0 - 2.0 * t)));
                self.fading = Some(fading);
            }
        }

        let shown = self.shown.unwrap_or(self.weight);
        let most = if self.fade > 0.0 { dt / self.fade } else { 1.0 };
        let shown = shown + (self.weight - shown).clamp(-most, most);
        self.shown = Some(shown);
        Ok((shown > 0.0).then_some(LayerPose {
            clip: playing_clip,
            time: self.time,
            from,
            weight: shown,
            mode: self.mode,
            joint,
        }))
    }
}

/// A layer as it is this tick, ready to lay over a pose.
pub(crate) struct LayerPose {
    clip: Arc<AnimationClip>,
    /// Past the clip's end it's at its last frame.
    time: f32,
    /// During a crossfade, the clip fading out, its time, and the weight of
    /// the one fading in.
    from: Option<(Arc<AnimationClip>, f32, f32)>,
    weight: f32,
    mode: LayerMode,
    joint: Option<usize>,
}

impl LayerPose {
    /// Lays it over `poses`, the skeleton's local poses.
    pub(crate) fn apply(&self, skeleton: &Skeleton, poses: &mut [Pose]) {
        let to = Source::new(skeleton, &self.clip, self.time, self.mode);
        let from = self
            .from
            .as_ref()
            .map(|(clip, time, weight)| (Source::new(skeleton, clip, *time, self.mode), *weight));
        // Root-first: a joint's parent has been decided before it.
        let mut under = vec![false; poses.len()];
        for (i, joint) in skeleton.joints.iter().enumerate() {
            under[i] = match self.joint {
                None => true,
                Some(top) => i == top || joint.parent.is_some_and(|p| under[p as usize]),
            };
            // The first joint is the first root, which carries the ground
            // motion (ADR-0088): not a layer's to touch.
            if i == 0 || !under[i] {
                continue;
            }
            let mut layer = to.pose(joint, i);
            if let Some((from, weight)) = &from {
                layer = from.pose(joint, i).blend(&layer, *weight);
            }
            poses[i] = match self.mode {
                LayerMode::Replace => poses[i].blend(&layer, self.weight),
                LayerMode::Additive => poses[i].add(&layer, self.weight),
            };
        }
    }
}

/// One clip of a layer at a time, by joint.
struct Source<'a> {
    tracks: Vec<Option<&'a JointTrack>>,
    time: f32,
    mode: LayerMode,
}

impl<'a> Source<'a> {
    fn new(skeleton: &Skeleton, clip: &'a AnimationClip, time: f32, mode: LayerMode) -> Self {
        let mut tracks = vec![None; skeleton.joints.len()];
        for track in &clip.tracks {
            if let Some(slot) = tracks.get_mut(track.joint as usize) {
                *slot = slot.or(Some(track));
            }
        }
        Self { tracks, time, mode }
    }

    /// The joint's local pose, or for an additive layer how far it is from
    /// the clip's first frame.
    fn pose(&self, joint: &Joint, index: usize) -> Pose {
        let at = |time| local_pose(joint, self.tracks[index], time);
        match self.mode {
            LayerMode::Replace => at(self.time),
            LayerMode::Additive => at(self.time).since(&at(0.0)),
        }
    }
}

impl Pose {
    /// What takes `first` to this pose, in the parent joint's space.
    fn since(&self, first: &Pose) -> Pose {
        let ratio = |now: f32, first: f32| if first == 0.0 { 1.0 } else { now / first };
        Pose {
            translation: self.translation - first.translation,
            rotation: self.rotation * first.rotation.inverse(),
            scale: Vec3::new(
                ratio(self.scale.x, first.scale.x),
                ratio(self.scale.y, first.scale.y),
                ratio(self.scale.z, first.scale.z),
            ),
        }
    }

    /// This pose with `weight` of `change`, a [`Pose::since`], on top.
    fn add(&self, change: &Pose, weight: f32) -> Pose {
        Pose {
            translation: self.translation + change.translation * weight,
            rotation: (Quat::IDENTITY.lerp(change.rotation, weight) * self.rotation).normalize(),
            scale: self.scale * Vec3::ONE.lerp(change.scale, weight),
        }
    }
}
