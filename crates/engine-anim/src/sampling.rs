use engine_assets::animation::{AnimationClip, GroundMotion, JointTrack};
use engine_assets::skeleton::{Joint, Skeleton};
use glam::{Mat4, Quat, Vec3};

use crate::layers::LayerPose;

/// Samples `clip` against `skeleton` at `time` (seconds), returning one
/// skinning matrix per joint, in `skeleton`'s root-first order — each
/// entry is `joint_world * inverse_bind_matrix`, ready to upload as a GPU
/// joint palette.
///
/// A **pure function**: identical `(skeleton, clip, time)` always produces
/// identical output, with no dependency on tick count, RNG, or wall-clock
/// time. This is deliberate — it's what makes `animation_step` (which
/// calls this once per animated entity per tick) deterministic for free,
/// and what makes this function directly unit-testable without a `Sim`.
pub fn sample(skeleton: &Skeleton, clip: &AnimationClip, time: f32) -> Vec<Mat4> {
    let model = sample_layered_model(skeleton, &[Part::whole((clip, time))], None, &[]);
    with_inverse_binds(skeleton, model)
}

/// Like [`sample`], for a crossfade (ADR-0061): `from` at `from_time`
/// blended into `to` at `to_time` by `weight` (0 is all `from`, 1 all
/// `to`), joint by joint in local space (translation and scale lerped,
/// rotation nlerped along the shorter arc), before composing. Equally
/// pure.
pub fn sample_blend(
    skeleton: &Skeleton,
    from: (&AnimationClip, f32),
    to: (&AnimationClip, f32),
    weight: f32,
) -> Vec<Mat4> {
    let model = sample_layered_model(
        skeleton,
        &Part::crossfade(to, Some((from, weight))),
        None,
        &[],
    );
    with_inverse_binds(skeleton, model)
}

/// A clip at a time, for [`sample_moving`].
pub type ClipAt<'a> = (&'a AnimationClip, f32);

/// The pose for an `Animator` whose root motion is on (ADR-0088): `to` at
/// its time, blended from `from` by `weight` during a crossfade as
/// [`sample_blend`] does, with each clip's root joint taken back over the
/// ground by the clip's motion so far (so the pose stays over the
/// entity), then every root moved by `offset`, the motion the entity
/// hasn't yet been moved by. A clip without a root-motion track is sampled
/// as authored. Equally pure.
pub fn sample_moving(
    skeleton: &Skeleton,
    to: ClipAt,
    from: Option<(ClipAt, f32)>,
    offset: GroundMotion,
) -> Vec<Mat4> {
    let model = sample_layered_model(skeleton, &Part::crossfade(to, from), Some(offset), &[]);
    with_inverse_binds(skeleton, model)
}

/// One state of the pose (ADR-0100): a clip at a time, or two mixed, laid
/// over the parts before it.
pub(crate) struct Part<'a> {
    pub(crate) at: ClipAt<'a>,
    /// Another, and its share.
    pub(crate) mixed: Option<(ClipAt<'a>, f32)>,
    /// How much of the parts before it this one covers; the first covers
    /// everything.
    pub(crate) over: f32,
}

impl<'a> Part<'a> {
    pub(crate) fn whole(at: ClipAt<'a>) -> Self {
        Self {
            at,
            mixed: None,
            over: 1.0,
        }
    }

    /// `from` giving way to `to`, `weight` of it there.
    pub(crate) fn crossfade(to: ClipAt<'a>, from: Option<(ClipAt<'a>, f32)>) -> Vec<Self> {
        let over = from.map_or(1.0, |(_, weight)| weight);
        let to = Part {
            over,
            ..Self::whole(to)
        };
        let from = from.map(|(from, _)| Self::whole(from));
        from.into_iter().chain([to]).collect()
    }
}

/// The model-space joint transforms of a whole tick (ADR-0099, ADR-0100):
/// `parts` in order, each laid over the ones before, as authored or,
/// `in_place`, over the entity and moved by the offset as
/// [`sample_moving`] has it; then each of `layers` in order.
pub(crate) fn sample_layered_model(
    skeleton: &Skeleton,
    parts: &[Part],
    in_place: Option<GroundMotion>,
    layers: &[LayerPose],
) -> Vec<Mat4> {
    let at = |(clip, time): ClipAt| match in_place {
        Some(_) => in_place_poses(skeleton, clip, time),
        None => local_poses(skeleton, clip, time),
    };
    let mut poses: Option<Vec<Pose>> = None;
    for part in parts {
        let mut own = at(part.at);
        if let Some((other, share)) = part.mixed {
            own = blend(&own, &at(other), share);
        }
        poses = Some(match poses {
            Some(under) => blend(&under, &own, part.over),
            None => own,
        });
    }
    let mut poses = poses.expect("a pose has a part");
    for layer in layers {
        layer.apply(skeleton, &mut poses);
    }
    model_matrices(skeleton, &poses, in_place.unwrap_or(GroundMotion::IDENTITY))
}

/// Each joint's rest pose composed root-first into model space.
pub(crate) fn rest_model_poses(skeleton: &Skeleton) -> Vec<Mat4> {
    let poses: Vec<Pose> = skeleton
        .joints
        .iter()
        .map(|joint| Pose {
            translation: Vec3::from(joint.local_rest_transform.translation),
            rotation: Quat::from_array(joint.local_rest_transform.rotation),
            scale: Vec3::from(joint.local_rest_transform.scale),
        })
        .collect();
    model_matrices(skeleton, &poses, GroundMotion::IDENTITY)
}

/// `clip`'s local poses at `time`, its root-motion joint taken back by the
/// clip's ground motion from its start to `time` (ADR-0088).
fn in_place_poses(skeleton: &Skeleton, clip: &AnimationClip, time: f32) -> Vec<Pose> {
    let mut poses = local_poses(skeleton, clip, time);
    if let Some(motion) = &clip.root_motion {
        if let Some(pose) = poses.get_mut(motion.joint as usize) {
            let back = motion.sample(time).inverse();
            pose.translation = back.apply(pose.translation);
            pose.rotation = back.rotation() * pose.rotation;
        }
    }
    poses
}

/// Two poses blended joint by joint by `weight` (0 is all `a`).
fn blend(a: &[Pose], b: &[Pose], weight: f32) -> Vec<Pose> {
    a.iter().zip(b).map(|(a, b)| a.blend(b, weight)).collect()
}

/// One joint's local transform.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Pose {
    pub(crate) translation: Vec3,
    pub(crate) rotation: Quat,
    pub(crate) scale: Vec3,
}

impl Pose {
    /// `weight` of the way to `to` (0 is all this one).
    pub(crate) fn blend(&self, to: &Pose, weight: f32) -> Pose {
        Pose {
            translation: self.translation.lerp(to.translation, weight),
            rotation: self.rotation.lerp(to.rotation, weight),
            scale: self.scale.lerp(to.scale, weight),
        }
    }
}

fn local_poses(skeleton: &Skeleton, clip: &AnimationClip, time: f32) -> Vec<Pose> {
    skeleton
        .joints
        .iter()
        .enumerate()
        .map(|(i, joint)| {
            let track = clip.tracks.iter().find(|t| t.joint as usize == i);
            local_pose(joint, track, time)
        })
        .collect()
}

/// Composes local poses root-first into model-space matrices, every root
/// moved by `offset`.
fn model_matrices(skeleton: &Skeleton, poses: &[Pose], offset: GroundMotion) -> Vec<Mat4> {
    let offset = (offset != GroundMotion::IDENTITY).then(|| offset.to_mat4());
    let mut world: Vec<Mat4> = Vec::with_capacity(skeleton.joints.len());
    for (joint, pose) in skeleton.joints.iter().zip(poses) {
        let local =
            Mat4::from_scale_rotation_translation(pose.scale, pose.rotation, pose.translation);
        world.push(match (joint.parent, offset) {
            (Some(parent), _) => world[parent as usize] * local,
            (None, Some(offset)) => offset * local,
            (None, None) => local,
        });
    }
    world
}

/// Each joint's model-space matrix times its inverse bind matrix.
pub(crate) fn with_inverse_binds(skeleton: &Skeleton, world: Vec<Mat4>) -> Vec<Mat4> {
    world
        .into_iter()
        .zip(&skeleton.joints)
        .map(|(world_matrix, joint)| {
            world_matrix * Mat4::from_cols_array_2d(&joint.inverse_bind_matrix)
        })
        .collect()
}

pub(crate) fn local_pose(joint: &Joint, track: Option<&JointTrack>, time: f32) -> Pose {
    let rest = &joint.local_rest_transform;
    let translation = track
        .and_then(|t| t.translation.as_ref())
        .map(|keys| keys.sample(time))
        .unwrap_or_else(|| Vec3::from(rest.translation));
    let rotation = track
        .and_then(|t| t.rotation.as_ref())
        .map(|keys| keys.sample(time))
        .unwrap_or_else(|| Quat::from_array(rest.rotation));
    let scale = track
        .and_then(|t| t.scale.as_ref())
        .map(|keys| keys.sample(time))
        .unwrap_or_else(|| Vec3::from(rest.scale));
    Pose {
        translation,
        rotation,
        scale,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_assets::animation::Keyframes;

    fn identity_trs() -> engine_assets::skeleton::Trs {
        engine_assets::skeleton::Trs {
            translation: [0.0, 0.0, 0.0],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0, 1.0, 1.0],
        }
    }

    fn identity_mat4() -> [[f32; 4]; 4] {
        [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ]
    }

    /// A single root joint whose X translation is keyframed 0 -> 10 over
    /// t in [0, 1].
    fn moving_root_skeleton_and_clip() -> (Skeleton, AnimationClip) {
        let skeleton = Skeleton {
            joints: vec![Joint {
                name: None,
                parent: None,
                inverse_bind_matrix: identity_mat4(),
                local_rest_transform: identity_trs(),
            }],
        };
        let clip = AnimationClip {
            duration: 1.0,
            tracks: vec![JointTrack {
                joint: 0,
                translation: Some(Keyframes {
                    times: vec![0.0, 1.0],
                    values: vec![[0.0, 0.0, 0.0], [10.0, 0.0, 0.0]],
                }),
                rotation: None,
                scale: None,
            }],
            root_motion: None,
        };
        (skeleton, clip)
    }

    #[test]
    fn same_input_twice_produces_identical_output() {
        let (skeleton, clip) = moving_root_skeleton_and_clip();
        let a = sample(&skeleton, &clip, 0.37);
        let b = sample(&skeleton, &clip, 0.37);
        assert_eq!(a, b);
    }

    #[test]
    fn interpolates_at_the_midpoint_between_two_keyframes() {
        let (skeleton, clip) = moving_root_skeleton_and_clip();
        let matrices = sample(&skeleton, &clip, 0.5);
        let translation = matrices[0].w_axis.truncate();
        assert!((translation.x - 5.0).abs() < 1e-5, "got {translation:?}");
    }

    #[test]
    fn holds_the_boundary_value_before_first_and_after_last_keyframe() {
        let (skeleton, clip) = moving_root_skeleton_and_clip();
        let before = sample(&skeleton, &clip, -1.0);
        let after = sample(&skeleton, &clip, 5.0);
        assert!((before[0].w_axis.x - 0.0).abs() < 1e-5);
        assert!((after[0].w_axis.x - 10.0).abs() < 1e-5);
    }

    #[test]
    fn a_joint_with_no_track_falls_back_to_its_rest_pose() {
        let skeleton = Skeleton {
            joints: vec![Joint {
                name: None,
                parent: None,
                inverse_bind_matrix: identity_mat4(),
                local_rest_transform: engine_assets::skeleton::Trs {
                    translation: [1.0, 2.0, 3.0],
                    rotation: [0.0, 0.0, 0.0, 1.0],
                    scale: [1.0, 1.0, 1.0],
                },
            }],
        };
        let clip = AnimationClip {
            duration: 1.0,
            tracks: vec![],
            root_motion: None,
        };
        let matrices = sample(&skeleton, &clip, 0.5);
        assert_eq!(matrices[0].w_axis.truncate(), Vec3::new(1.0, 2.0, 3.0));
    }

    #[test]
    fn a_child_joint_composes_with_its_parent_world_transform() {
        let skeleton = Skeleton {
            joints: vec![
                Joint {
                    name: None,
                    parent: None,
                    inverse_bind_matrix: identity_mat4(),
                    local_rest_transform: engine_assets::skeleton::Trs {
                        translation: [10.0, 0.0, 0.0],
                        ..identity_trs()
                    },
                },
                Joint {
                    name: None,
                    parent: Some(0),
                    inverse_bind_matrix: identity_mat4(),
                    local_rest_transform: engine_assets::skeleton::Trs {
                        translation: [0.0, 1.0, 0.0],
                        ..identity_trs()
                    },
                },
            ],
        };
        let clip = AnimationClip {
            duration: 1.0,
            tracks: vec![],
            root_motion: None,
        };
        let matrices = sample(&skeleton, &clip, 0.0);
        assert_eq!(matrices[1].w_axis.truncate(), Vec3::new(10.0, 1.0, 0.0));
    }

    #[test]
    fn a_blend_is_its_ends_at_weights_zero_and_one() {
        let (skeleton, clip) = moving_root_skeleton_and_clip();
        let a = sample(&skeleton, &clip, 0.2);
        let b = sample(&skeleton, &clip, 0.8);
        let at = |w| sample_blend(&skeleton, (&clip, 0.2), (&clip, 0.8), w);
        assert!(at(0.0)[0].abs_diff_eq(a[0], 1e-6));
        assert!(at(1.0)[0].abs_diff_eq(b[0], 1e-6));
        assert!((at(0.5)[0].w_axis.x - 5.0).abs() < 1e-5);
    }
}
