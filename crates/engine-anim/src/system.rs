use std::collections::HashMap;
use std::sync::Arc;

use engine_assets::animation::{AnimationClip, GroundMotion};
use engine_assets::skeleton::Skeleton;
use engine_assets::{animation, skeleton, AssetError, AssetStore};
use engine_core::entity_label;
use engine_core::scheduler::{SystemArgs, SystemError};
use engine_core::{AssetsDir, JointPalette, Resources, Transform};
use engine_physics::{BodyType, Collider, PhysicsState, RigidBody};
use glam::Vec3;

use crate::attachment::{self, AttachedTo};
use crate::components::{Animator, ClipTime, Fading, MovedBy, PosedBy, RootMotion, RootMotionMode};
use crate::events::{AnimationEvents, Pass};
use crate::foot_ik::{self, FootIk};
use crate::locomotion::{self, LeggedLocomotion, LocomotionCommand, LocomotionEvents, RigBackend};
use crate::overrides::{self, JointOverrides};
use crate::sampling::{self, Part};
use crate::state_machine::{Clock, Source, StateMachine};

/// Lazily-decoded skeleton/clip data, held in a `Sim`'s `Resources` bag —
/// the same "cache keyed by content hash, decoded once, reused every tick"
/// shape `engine-render`'s `mesh_cache`/`texture_cache`/`font_cache`
/// already use, applied here to a cross-tick simulation resource instead
/// of a render-only one (see ADR-0015). Entries are `Arc`s so a tick can
/// hold a skeleton and two clips at once without re-borrowing the cache.
#[derive(Default)]
pub struct AnimCache {
    skeletons: HashMap<String, Arc<Skeleton>>,
    clips: HashMap<String, Arc<AnimationClip>>,
}

/// Converts an `AssetError` (unresolvable hash, corrupt asset bytes) into
/// the `SystemError` `animation_step` returns — can't be a `From` impl
/// (`SystemError` and `AssetError` are both foreign to this crate, so the
/// orphan rules block it), so it's a plain function instead.
fn to_system_error(e: AssetError) -> SystemError {
    SystemError::new(e.code(), e.to_string())
}

impl AnimCache {
    /// Decodes, checks and caches the skeleton at `hash` if not already
    /// cached. Compare to a missing `AssetsDir` (see `animation_step`),
    /// which *is* a legitimate silent no-op — "no asset store configured at
    /// all" is a valid engine-wide state; "this specific hash doesn't
    /// resolve" is a content bug, reported as a structured `SystemError`
    /// rather than silently ignored or panicking the process.
    pub(crate) fn skeleton(
        &mut self,
        store: &AssetStore,
        hash: &str,
    ) -> Result<Arc<Skeleton>, SystemError> {
        if let Some(skeleton) = self.skeletons.get(hash) {
            return Ok(skeleton.clone());
        }
        let bytes = store.get(hash).map_err(to_system_error)?;
        let decoded = skeleton::decode(&bytes)
            .and_then(|s| check_skeleton(&s).map(|()| s))
            .map_err(to_system_error)?;
        let decoded = Arc::new(decoded);
        self.skeletons.insert(hash.to_string(), decoded.clone());
        Ok(decoded)
    }

    /// Like [`AnimCache::skeleton`], for a clip.
    fn clip(&mut self, store: &AssetStore, hash: &str) -> Result<Arc<AnimationClip>, SystemError> {
        if let Some(clip) = self.clips.get(hash) {
            return Ok(clip.clone());
        }
        let bytes = store.get(hash).map_err(to_system_error)?;
        let decoded = animation::decode(&bytes)
            .and_then(|c| check_clip(&c).map(|()| c))
            .map_err(to_system_error)?;
        let decoded = Arc::new(decoded);
        self.clips.insert(hash.to_string(), decoded.clone());
        Ok(decoded)
    }
}

/// What sampling assumes of a skeleton: every joint's parent comes before
/// it (root-first), so one forward pass composes them.
pub(crate) fn check_skeleton(skeleton: &Skeleton) -> Result<(), AssetError> {
    for (index, joint) in skeleton.joints.iter().enumerate() {
        if let Some(parent) = joint.parent {
            if parent as usize >= index {
                return Err(AssetError::SkeletonDecodeFailed(format!(
                    "joint {index}'s parent {parent} doesn't come before it"
                )));
            }
        }
    }
    Ok(())
}

/// What sampling assumes of a clip: a finite, non-negative duration, and
/// every track non-empty, with one value per time and finite,
/// non-decreasing times.
pub(crate) fn check_clip(clip: &AnimationClip) -> Result<(), AssetError> {
    let fail = |reason: String| Err(AssetError::AnimationDecodeFailed(reason));
    if !(clip.duration.is_finite() && clip.duration >= 0.0) {
        return fail(format!(
            "duration {} is not finite and non-negative",
            clip.duration
        ));
    }
    for track in &clip.tracks {
        let channels = [
            (
                "translation",
                track
                    .translation
                    .as_ref()
                    .map(|k| (&k.times, k.values.len())),
            ),
            (
                "rotation",
                track.rotation.as_ref().map(|k| (&k.times, k.values.len())),
            ),
            (
                "scale",
                track.scale.as_ref().map(|k| (&k.times, k.values.len())),
            ),
        ];
        for (name, channel) in channels {
            let Some((times, values)) = channel else {
                continue;
            };
            let joint = track.joint;
            if times.is_empty() {
                return fail(format!("joint {joint}'s {name} track has no keyframes"));
            }
            if values != times.len() {
                return fail(format!(
                    "joint {joint}'s {name} track has {} times but {values} values",
                    times.len()
                ));
            }
            if times.iter().any(|t| !t.is_finite()) || times.windows(2).any(|w| w[1] < w[0]) {
                return fail(format!(
                    "joint {joint}'s {name} track's times aren't finite and non-decreasing"
                ));
            }
        }
    }
    if let Some(motion) = &clip.root_motion {
        let keys = &motion.keys;
        if keys.times.is_empty()
            || keys.values.len() != keys.times.len()
            || keys.times.iter().any(|t| !t.is_finite())
            || keys.times.windows(2).any(|w| w[1] < w[0])
            || keys.values.iter().flatten().any(|v| !v.is_finite())
        {
            return fail(
                "its root motion isn't keys of finite values at finite, non-decreasing times"
                    .to_string(),
            );
        }
    }
    Ok(())
}

/// Advances every `Animator`'s clock by `dt * speed`, samples its clip
/// (see `sampling::sample`, a pure function — this is what keeps the whole
/// system deterministic), and writes the result as that entity's
/// `JointPalette`, once per animator however many meshes it poses. Then
/// every [`PosedBy`] entity takes its animator's `Transform` and
/// `JointPalette` (ADR-0087), so the meshes of one skeleton draw as one
/// body. Registered into `SystemRegistry` as `"animation"`, mirroring
/// `engine-physics`'s `physics_step` precedent (ADR-0008).
///
/// Sampling is a silent no-op (not an error) if no `AssetsDir` resource is
/// present — e.g. `engine test`/`inspect`/`run` invoked with no asset store
/// configured at all; the followers still follow. Once an `AssetsDir` does
/// exist, an unresolvable or corrupt hash is instead a structured
/// `SystemError` (see `AnimCache::skeleton`/`clip`) — "no asset store at
/// all" is a legitimate engine-wide state, "this specific hash doesn't
/// resolve" is a content bug the caller should see, not a second silent
/// case. A clip name the `Animator`'s set doesn't have is
/// `ANIMATION_UNKNOWN_CLIP`, a `PosedBy` naming no animator
/// `ANIMATION_UNKNOWN_ANIMATOR`, either way with the entity named.
///
/// With `Animator.root_motion` on (ADR-0088), the clips' ground motion
/// over the tick (blended across a crossfade, accumulated across a loop's
/// wrap, scaled by `speed`) is taken out of the pose and moves the
/// entity's `Transform` (`"transform"`), or is left in its `RootMotion`
/// with the pose drawn ahead by it (`"controller"`) for a `MovedBy` body's
/// controller to move by next tick. A clip stored without its ground
/// motion is then `ANIMATION_NO_ROOT_MOTION`.
///
/// An animator's `layers` (ADR-0099) go over its clip before its
/// [`FootIk`], and add nothing to the ground motion.
///
/// A [`StateMachine`] beside an animator chooses and mixes its clips
/// (ADR-0100), and the `events` of whatever clips play are reported in its
/// [`AnimationEvents`].
///
/// Last, once an animator's pose is final (after its [`FootIk`]), every
/// [`AttachedTo`] entity on one of its joints is placed there (ADR-0098),
/// so what a figure carries is on it the same tick.
pub fn animation_step(args: &mut SystemArgs) -> Result<(), SystemError> {
    let attached = attachments(args.world)?;
    if let Some(assets_dir) = args.resources.get::<AssetsDir>() {
        let store = AssetStore::new(assets_dir.0.clone());
        sample_all(
            args.world,
            args.resources,
            &store,
            args.tick,
            args.dt,
            &attached,
        )?;
    } else {
        // Nothing plays, so nothing moves: no `RootMotion` is left for a
        // body to keep moving by (ADR-0088).
        let stale: Vec<hecs::Entity> = args
            .world
            .query::<&RootMotion>()
            .with::<&Animator>()
            .iter()
            .map(|(e, _)| e)
            .collect();
        for entity in stale {
            let _ = args.world.remove_one::<RootMotion>(entity);
        }
    }
    step_articulated_rigs(args.world, args.resources, args.tick, args.dt)?;
    follow(args.world)
}

/// Steps all `RigBackend::ArticulatedNodes` entities (`ChildOf` hierarchies
/// without a skinned `Animator`) in deterministic entity order.
fn step_articulated_rigs(
    world: &mut hecs::World,
    resources: &mut Resources,
    tick: u64,
    dt: f32,
) -> Result<(), SystemError> {
    let mut rigs: Vec<hecs::Entity> = world
        .query::<&LeggedLocomotion>()
        .iter()
        .filter(|(_, l)| l.backend == RigBackend::ArticulatedNodes)
        .map(|(e, _)| e)
        .collect();
    rigs.sort_by_key(|e| e.to_bits());
    for entity in rigs {
        let events =
            locomotion::solver::step_articulated_locomotion(world, resources, entity, tick, dt)?;
        set(world, entity, events);
    }
    Ok(())
}

/// Samples every `Animator` once and writes its entity's `JointPalette`,
/// and with root motion on (ADR-0088) moves its `Transform` or leaves the
/// motion in its `RootMotion`.
fn sample_all(
    world: &mut hecs::World,
    resources: &mut Resources,
    store: &AssetStore,
    tick: u64,
    dt: f32,
    attached: &HashMap<hecs::Entity, Vec<(hecs::Entity, AttachedTo)>>,
) -> Result<(), SystemError> {
    let entities: Vec<hecs::Entity> = world
        .query::<&Animator>()
        .iter()
        .map(|(entity, _)| entity)
        .collect();

    let mut passed = Vec::new();
    for entity in entities {
        let label = || entity_label(world, entity);
        // An asset error names the entity whose `Animator` asked for it.
        let named = |e: SystemError| {
            let label = label();
            SystemError::new(e.code, format!("entity {label}'s Animator: {}", e.message))
                .with_entity(label)
        };
        let unknown_clip = |why: String| {
            let label = label();
            SystemError::new(
                "ANIMATION_UNKNOWN_CLIP",
                format!("entity {label}'s Animator {why}"),
            )
            .with_entity(label)
        };
        let (skeleton, mut model_matrices, motion, mode) = {
            let cache = resources.get_or_insert_with(AnimCache::default);
            let mut animator = world.get::<&mut Animator>(entity).expect(
                "entity came from a query over &Animator taken moments ago on this same world",
            );
            let animator = &mut *animator;
            let skeleton = cache.skeleton(store, &animator.skeleton).map_err(named)?;
            let mode = animator.root_motion;
            let moving = mode != RootMotionMode::Off;
            let no_motion = |name: &str| {
                let label = label();
                SystemError::new(
                    "ANIMATION_NO_ROOT_MOTION",
                    format!(
                        "entity {label}'s Animator has root_motion = \"{}\", but its clip \
                         '{name}' was stored without its ground motion (imported before \
                         root motion was); import it again",
                        serde_json::to_value(mode)
                            .ok()
                            .and_then(|v| v.as_str().map(str::to_string))
                            .unwrap_or_default()
                    ),
                )
                .with_entity(label)
            };
            let machine = world.get::<&mut StateMachine>(entity).ok();
            let (model_matrices, motion) = if animator.is_rest_pose() && machine.is_none() {
                (
                    sampling::rest_model_poses(&skeleton),
                    GroundMotion::IDENTITY,
                )
            } else {
                let (parts, motion, passes) = if let Some(mut machine) = machine {
                    // Its states choose and mix the clips (ADR-0100).
                    let clock = Clock {
                        playing: animator.playing,
                        speed: animator.speed,
                        dt,
                    };
                    let clips = &animator.clips;
                    let sources = machine
                        .step(clips, clock, |name| cache.clip(store, &clips[name]))
                        .map_err(|e| {
                            let label = label();
                            let message = format!("entity {label}'s StateMachine: {}", e.message);
                            SystemError::new(e.code, message).with_entity(label)
                        })?;
                    let drift = drift(world, entity, machine.velocity, dt);
                    let mut motion = GroundMotion::IDENTITY;
                    for source in sources.iter().filter(|_| moving) {
                        let own = source.motion(drift).map_err(no_motion)?;
                        motion = match source.over {
                            1.0 => own,
                            over => motion.lerp(own, over),
                        };
                    }
                    let shown = sources.last().expect("the current state plays");
                    let (clip, time, looping) = shown.mostly();
                    if animator.clip != clip {
                        animator.clip = clip.to_string();
                    }
                    (animator.time, animator.looping) = (time, looping);
                    (animator.sampled, animator.fading) = (None, None);
                    let mut passes = Vec::new();
                    let mut visible = 1.0;
                    for source in sources.iter().rev() {
                        passes.extend(source.passes(visible * source.over));
                        visible *= 1.0 - source.over;
                    }
                    let parts = sources.into_iter().map(PartOf::from).collect();
                    (parts, motion, passes)
                } else {
                    let hash = animator.clip_hash(&animator.clip).map_err(unknown_clip)?;
                    let clip = cache.clip(store, hash).map_err(named)?;
                    if moving && clip.root_motion.is_none() {
                        return Err(no_motion(&animator.clip));
                    }

                    // A changed `clip` (ADR-0061): with a fade, the clip it was
                    // playing becomes the outgoing side of a crossfade, from where
                    // it was; without one, it's a cut. A clip changed again mid-fade
                    // starts a fresh fade from the one that was fading in. With
                    // `sync` the new clip starts at the old one's phase (ADR-0088).
                    if let Some(sampled) = &animator.sampled {
                        if sampled.clip != animator.clip {
                            if animator.sync {
                                let hash =
                                    animator.clip_hash(&sampled.clip).map_err(unknown_clip)?;
                                let old = cache.clip(store, hash).map_err(named)?;
                                let phase = sampled.time / old.duration.max(f32::EPSILON);
                                animator.time = phase * clip.duration;
                            }
                            animator.fading = (animator.fade > 0.0).then(|| Fading {
                                clip: sampled.clip.clone(),
                                time: sampled.time,
                                elapsed: 0.0,
                            });
                        }
                    }

                    let step = if animator.playing {
                        dt * animator.speed
                    } else {
                        0.0
                    };
                    let to_motion = clip.root_motion.as_ref().filter(|_| moving).map(|m| {
                        motion_over(m, clip.duration, animator.time, step, animator.looping)
                    });
                    let before = animator.time;
                    animator.time = advance(before, step, clip.duration, animator.looping);
                    let went = |clip: &str, d: f32, before: f32, after: f32| {
                        let d = d.max(f32::EPSILON);
                        Pass {
                            clip: clip.to_string(),
                            before: before / d,
                            after: after / d,
                            wraps: match animator.looping {
                                true => ((before + step - after) / d).round() as i64,
                                false => 0,
                            },
                            backward: step < 0.0,
                            weight: 1.0,
                            playing_for: f32::INFINITY,
                        }
                    };
                    let mut passes =
                        vec![went(&animator.clip, clip.duration, before, animator.time)];

                    let mut outgoing = None;
                    if let Some(fading) = &animator.fading {
                        let hash = animator.clip_hash(&fading.clip).map_err(unknown_clip)?;
                        outgoing = Some(cache.clip(store, hash).map_err(named)?);
                    }
                    let mut from_motion = None;
                    if let (Some(fading), Some(from)) = (&mut animator.fading, &outgoing) {
                        if moving {
                            let m = from
                                .root_motion
                                .as_ref()
                                .ok_or_else(|| no_motion(&fading.clip))?;
                            from_motion = Some(motion_over(
                                m,
                                from.duration,
                                fading.time,
                                step,
                                animator.looping,
                            ));
                        }
                        let before = fading.time;
                        fading.time = advance(before, step, from.duration, animator.looping);
                        fading.elapsed += dt;
                        passes[0].playing_for = fading.elapsed;
                        passes.push(went(&fading.clip, from.duration, before, fading.time));
                    }
                    if animator
                        .fading
                        .as_ref()
                        .is_some_and(|f| f.elapsed >= animator.fade)
                    {
                        animator.fading = None;
                    }

                    animator.sampled = Some(ClipTime {
                        clip: animator.clip.clone(),
                        time: animator.time,
                    });

                    let blend = match (&animator.fading, outgoing) {
                        (Some(fading), Some(from)) => {
                            let t = (fading.elapsed / animator.fade).clamp(0.0, 1.0);
                            // Smoothstep: the fade eases in and out of both poses.
                            let weight = t * t * (3.0 - 2.0 * t);
                            Some((from, fading.time, weight))
                        }
                        _ => None,
                    };
                    let motion = match (to_motion, from_motion, &blend) {
                        (Some(to), Some(from), Some((_, _, weight))) => from.lerp(to, *weight),
                        (Some(to), _, _) => to,
                        _ => GroundMotion::IDENTITY,
                    };
                    match &blend {
                        Some((_, _, weight)) => {
                            passes[0].weight = *weight;
                            passes[1].weight = 1.0 - weight;
                        }
                        None => passes.truncate(1),
                    }
                    let over = blend.as_ref().map_or(1.0, |(_, _, weight)| *weight);
                    let whole = |clip, time, over| PartOf {
                        clip,
                        time,
                        mixed: None,
                        over,
                    };
                    let mut parts: Vec<PartOf> = Vec::with_capacity(2);
                    parts.extend(blend.map(|(from, time, _)| whole(from, time, 1.0)));
                    parts.push(whole(clip, animator.time, over));
                    (parts, motion, passes)
                };
                if !animator.events.is_empty() {
                    passed.push((entity, animator.events.clone(), passes));
                }
                // With a controller, the pose is drawn ahead of the entity by
                // the motion it'll be moved by next tick.
                let in_place = match mode {
                    RootMotionMode::Off => None,
                    RootMotionMode::Transform => Some(GroundMotion::IDENTITY),
                    RootMotionMode::Controller => Some(motion),
                };
                // The layers (ADR-0099) are only ever pose: `motion` is the
                // clips' own.
                let mut layers = Vec::with_capacity(animator.layers.len());
                for (i, layer) in animator.layers.iter_mut().enumerate() {
                    let read = |hash: &str| cache.clip(store, hash);
                    let laid = layer
                        .advance(&animator.clips, &skeleton, animator.playing, dt, read)
                        .map_err(|e| {
                            named(SystemError::new(
                                e.code,
                                format!("layers[{i}] ('{}'): {}", layer.clip, e.message),
                            ))
                        })?;
                    layers.extend(laid);
                }
                let parts: Vec<Part> = parts.iter().map(PartOf::part).collect();
                let model_matrices =
                    sampling::sample_layered_model(&skeleton, &parts, in_place, &layers);
                (model_matrices, motion)
            };
            (skeleton, model_matrices, motion, mode)
        };

        let ik = world.get::<&FootIk>(entity).ok().map(|c| FootIk::clone(&c));
        // What it stands on (ADR-0096), from the pose as animated: the
        // IK moves a foot up and down only.
        let pivot = ik
            .as_ref()
            .filter(|_| mode == RootMotionMode::Controller)
            .and_then(|ik| foot_ik::planted_point(&skeleton, &model_matrices, ik));
        apply_root_motion(world, entity, mode, motion, pivot);

        if let Some(mut ik) = ik {
            let transform = world
                .get::<&Transform>(entity)
                .ok()
                .map(|t| *t)
                .unwrap_or_default();
            let physics = resources.get::<PhysicsState>();
            let was = ik.clone();
            foot_ik::apply_foot_ik(
                world,
                physics,
                entity,
                transform,
                &skeleton,
                &mut model_matrices,
                &mut ik,
                dt,
            )?;
            if ik != was {
                set(world, entity, ik);
            }
        }

        let skinned_loco = world
            .get::<&LeggedLocomotion>(entity)
            .ok()
            .filter(|l| l.backend == RigBackend::Skinned)
            .map(|l| LeggedLocomotion::clone(&l));
        if let Some(mut loco) = skinned_loco {
            let transform = world
                .get::<&Transform>(entity)
                .ok()
                .map(|t| *t)
                .unwrap_or_default();
            let command = world
                .get::<&LocomotionCommand>(entity)
                .ok()
                .map(|c| LocomotionCommand::clone(&c));
            let was = loco.clone();
            let events: LocomotionEvents = locomotion::solver::apply_skinned_locomotion(
                world,
                resources,
                entity,
                transform,
                &skeleton,
                &mut model_matrices,
                &mut loco,
                command.as_ref(),
                tick,
                dt,
            )?;
            if command.as_ref().is_some_and(|c| !c.impulses.is_empty()) {
                if let Ok(mut cmd) = world.get::<&mut LocomotionCommand>(entity) {
                    cmd.impulses.clear();
                }
            }
            if loco != was {
                set(world, entity, loco);
            }
            set(world, entity, events);
        }

        let joint_overrides = world
            .get::<&JointOverrides>(entity)
            .ok()
            .map(|c| JointOverrides::clone(&c));
        if let Some(overrides) = joint_overrides {
            let transform = world
                .get::<&Transform>(entity)
                .ok()
                .map(|t| *t)
                .unwrap_or_default();
            overrides::apply_joint_overrides(
                world,
                entity,
                transform,
                &skeleton,
                &mut model_matrices,
                &overrides,
            )?;
        }

        for (held, to) in attached.get(&entity).into_iter().flatten() {
            let joint = skeleton.joint_named(&to.joint).map_err(|why| {
                let label = entity_label(world, *held);
                SystemError::new(
                    "ANIMATION_UNKNOWN_JOINT",
                    format!(
                        "entity {label}'s AttachedTo names joint '{}', but animator '{}''s \
                         skeleton {why}",
                        to.joint, to.animator
                    ),
                )
                .with_entity(label)
            })?;
            let animator = world.get::<&Transform>(entity).map(|t| *t);
            let was = world.get::<&Transform>(*held).map(|t| *t);
            let placed = attachment::place(
                &animator.unwrap_or_default(),
                model_matrices[joint],
                &to.offset,
                was.unwrap_or_default().rotation,
            );
            set(world, *held, placed);
            // If this attached entity carries a physics hitbox, verify it is a
            // query-only kinematic collider (`filter == 0`) and immediately
            // refresh its Rapier pose so raycasts see the posed joint on this
            // same tick (ADR-0098 revisit).
            let rb = world.get::<&RigidBody>(*held).ok().map(|b| *b);
            let col = world.get::<&Collider>(*held).ok().map(|c| c.filter);
            if rb.is_some() || col.is_some() {
                let valid = rb.is_some_and(|b| b.body_type == BodyType::KinematicPositionBased)
                    && col == Some(0);
                if !valid {
                    let label = entity_label(world, *held);
                    return Err(SystemError::new(
                        "ANIMATION_ATTACHED_BODY_INVALID",
                        format!(
                            "entity {label}'s AttachedTo carries a physics body that is not a \
                             query-only kinematic hitbox (requires body_type = \
                             \"kinematic_position_based\" and Collider filter = 0)"
                        ),
                    )
                    .with_entity(label));
                }
                if let Some(physics) = resources.get_mut::<PhysicsState>() {
                    if physics.has_body(*held) {
                        physics
                            .sync_attached_hitbox(*held, placed.position, placed.rotation)
                            .map_err(|e| SystemError::from(e.named(world, *held)))?;
                    }
                }
            }
        }

        let matrices = sampling::with_inverse_binds(&skeleton, model_matrices);
        let palette = JointPalette {
            matrices: matrices.into_iter().map(|m| m.to_cols_array_2d()).collect(),
        };
        set(world, entity, palette);
    }
    for (entity, table, passes) in passed {
        let events = world.get::<&AnimationEvents>(entity).map(|e| (*e).clone());
        let mut events = events.unwrap_or_default();
        events.step(&table, passes, dt);
        set(world, entity, events);
    }
    Ok(())
}

/// A [`Part`] of the pose, holding its clips.
struct PartOf {
    clip: Arc<AnimationClip>,
    time: f32,
    mixed: Option<(Arc<AnimationClip>, f32, f32)>,
    over: f32,
}

impl PartOf {
    fn part(&self) -> Part<'_> {
        Part {
            at: (&self.clip, self.time),
            mixed: self
                .mixed
                .as_ref()
                .map(|(clip, time, share)| ((&**clip, *time), *share)),
            over: self.over,
        }
    }
}

impl From<Source> for PartOf {
    fn from(source: Source) -> Self {
        let mut clips = source.clips.into_iter().map(|(_, clip, share)| {
            let time = source.after * clip.duration;
            (clip, time, share)
        });
        let (clip, time, _) = clips.next().expect("a state plays a clip");
        PartOf {
            clip,
            time,
            mixed: clips.next(),
            over: source.over,
        }
    }
}

/// `velocity` (world x and z, m/s) as a tick of ground motion in the
/// entity's own space.
fn drift(
    world: &hecs::World,
    entity: hecs::Entity,
    velocity: Option<[f32; 2]>,
    dt: f32,
) -> GroundMotion {
    let (Some([x, z]), Ok(transform)) = (velocity, world.get::<&Transform>(entity)) else {
        return GroundMotion::IDENTITY;
    };
    let local = transform.rotation.inverse() * Vec3::new(x, 0.0, z) * dt / transform.scale;
    if !local.is_finite() {
        return GroundMotion::IDENTITY;
    }
    GroundMotion {
        x: local.x,
        z: local.z,
        yaw: 0.0,
    }
}

/// What the animator's tick of ground motion does to its entity
/// (ADR-0088): with `transform`, moves it; with `controller`, leaves it in
/// `RootMotion`, in world terms, for a body's controller; with `off`, takes
/// away a `RootMotion` left from before, so nothing moves by a stale one.
/// `pivot` is the planted foot in the drawn pose, in the entity's space.
fn apply_root_motion(
    world: &mut hecs::World,
    entity: hecs::Entity,
    mode: RootMotionMode,
    motion: GroundMotion,
    pivot: Option<Vec3>,
) {
    if mode == RootMotionMode::Off {
        if world.get::<&RootMotion>(entity).is_ok() {
            let _ = world.remove_one::<RootMotion>(entity);
        }
        return;
    }
    let Ok(transform) = world.get::<&Transform>(entity).map(|t| *t) else {
        return;
    };
    let delta = RootMotion {
        translation: transform.rotation * (transform.scale * motion.translation()),
        turn: motion.yaw,
        pivot: pivot.map(|p| {
            (transform.rotation * (transform.scale * (p - motion.translation()))).with_y(0.0)
        }),
    };
    if mode == RootMotionMode::Transform {
        let moved = Transform {
            position: transform.position + delta.translation,
            rotation: (transform.rotation * motion.rotation()).normalize(),
            scale: transform.scale,
        };
        set(world, entity, moved);
    }
    set(world, entity, delta);
}

/// The ground motion a clip makes over `step` seconds of its clock from
/// `time` (ADR-0088): `R(from)⁻¹ · C^n · R(to)`, where `R` is its motion
/// since its start, `C` one whole loop and `n` how many times the clock
/// wrapped. Writing `time` never moves anything: the motion starts from
/// wherever the clock is.
pub(crate) fn motion_over(
    motion: &engine_assets::animation::RootMotion,
    duration: f32,
    time: f32,
    step: f32,
    looping: bool,
) -> GroundMotion {
    let d = duration.max(f32::EPSILON);
    let to = advance(time, step, duration, looping);
    let (from, wraps) = if looping {
        let from = time.rem_euclid(d);
        let laps = |a: f32, b: f32| ((a - b) / d).round() as i64;
        (from, laps(time + step, to) - laps(time, from))
    } else {
        (time.clamp(0.0, d), 0)
    };
    motion
        .sample(from)
        .inverse()
        .then(motion.cycle().repeated(wraps))
        .then(motion.sample(to))
}

/// What a clip in an `Animator`'s set is (ADR-0088): its length, and the
/// ground motion it carries from start to end. The hook a controller reads
/// a clip's speed from, to drive the body from the clip or the clip from
/// the body.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClipInfo {
    /// Seconds.
    pub duration: f32,
    /// In the skeleton's space (before the entity's `Transform`); `None`
    /// for a clip stored before root motion was.
    pub root_motion: Option<GroundMotion>,
}

impl ClipInfo {
    /// Metres a second over the ground, start to end, in the skeleton's
    /// units: how fast the clip carries the body at speed 1.
    pub fn ground_speed(&self) -> Option<f32> {
        let m = self.root_motion?;
        Some(m.translation().length() / self.duration.max(f32::EPSILON))
    }
}

/// The clip named `name` in `animator`'s set, read from the store (and
/// cached, like the animation system's own reads). `None` without an
/// `AssetsDir`, where nothing is sampled either. Fails with
/// `ANIMATION_UNKNOWN_CLIP` for a name not in the set, or the asset's own
/// error; neither names an entity, which the caller adds.
pub fn clip_info(
    resources: &mut engine_core::Resources,
    animator: &Animator,
    name: &str,
) -> Result<Option<ClipInfo>, SystemError> {
    let Some(assets_dir) = resources.get::<AssetsDir>() else {
        return Ok(None);
    };
    let store = AssetStore::new(assets_dir.0.clone());
    let hash = animator
        .clip_hash(name)
        .map_err(|why| SystemError::new("ANIMATION_UNKNOWN_CLIP", format!("the Animator {why}")))?;
    let cache = resources.get_or_insert_with(AnimCache::default);
    let clip = cache.clip(&store, hash)?;
    Ok(Some(ClipInfo {
        duration: clip.duration,
        root_motion: clip.root_motion.as_ref().map(|m| m.cycle()),
    }))
}

/// How far the clip `animator` is playing still turns, from its `time` to
/// its end (radians about up, positive left): what a controller turning
/// on the spot by it scales to land where it wants to face (ADR-0096).
/// `None` as [`clip_info`], and for a clip stored without its motion.
pub fn turn_left_in_clip(
    resources: &mut engine_core::Resources,
    animator: &Animator,
) -> Result<Option<f32>, SystemError> {
    if clip_info(resources, animator, &animator.clip)?.is_none() {
        return Ok(None);
    }
    let clip = animator
        .clip_hash(&animator.clip)
        .ok()
        .and_then(|hash| resources.get::<AnimCache>()?.clips.get(hash).cloned());
    Ok(clip
        .and_then(|c| c.root_motion.clone())
        .map(|m| m.cycle().yaw - m.sample(animator.time).yaw))
}

/// The ground motion that moves `body` this tick (ADR-0088): `None` when
/// it has no [`MovedBy`], else the `RootMotion` its animator left last
/// tick (zero before the animator's first tick). Fails with
/// `ANIMATION_UNKNOWN_ANIMATOR` when the name matches no entity with an
/// `Animator` (or two), and `ANIMATION_ROOT_MOTION_MODE` when that
/// animator's `root_motion` isn't `"controller"`, both naming `body`.
pub fn moved_by(
    world: &hecs::World,
    body: hecs::Entity,
) -> Result<Option<RootMotion>, SystemError> {
    let Ok(name) = world.get::<&MovedBy>(body).map(|m| m.animator.clone()) else {
        return Ok(None);
    };
    let leader = animator_named(world, &animators_by_name(world), &name, body, "MovedBy")?;
    let mode = world
        .get::<&Animator>(leader)
        .map(|a| a.root_motion)
        .unwrap_or_default();
    if mode != RootMotionMode::Controller {
        let label = entity_label(world, body);
        return Err(SystemError::new(
            "ANIMATION_ROOT_MOTION_MODE",
            format!(
                "entity {label}'s MovedBy names animator '{name}', whose root_motion is \
                 \"{}\", not \"controller\": set it to \"controller\" so its motion is \
                 left for this body to move by",
                serde_json::to_value(mode)
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_string))
                    .unwrap_or_default()
            ),
        )
        .with_entity(label));
    }
    Ok(Some(
        world
            .get::<&RootMotion>(leader)
            .map(|m| *m)
            .unwrap_or_default(),
    ))
}

/// Animators by the name `inspect` gives them; `None` for a name two
/// share.
fn animators_by_name(world: &hecs::World) -> HashMap<String, Option<hecs::Entity>> {
    let animators: Vec<hecs::Entity> = world
        .query::<&Animator>()
        .iter()
        .map(|(entity, _)| entity)
        .collect();
    let mut by_name: HashMap<String, Option<hecs::Entity>> = HashMap::new();
    for entity in animators {
        by_name
            .entry(entity_label(world, entity))
            .and_modify(|e| *e = None)
            .or_insert(Some(entity));
    }
    by_name
}

/// The animator `follower`'s `component` (`PosedBy`, `MovedBy`,
/// `AttachedTo`) names, or
/// `ANIMATION_UNKNOWN_ANIMATOR` naming the follower.
fn animator_named(
    world: &hecs::World,
    by_name: &HashMap<String, Option<hecs::Entity>>,
    name: &str,
    follower: hecs::Entity,
    component: &str,
) -> Result<hecs::Entity, SystemError> {
    match by_name.get(name) {
        Some(Some(leader)) => Ok(*leader),
        found => {
            let label = entity_label(world, follower);
            let why = if found.is_some() {
                "more than one entity with an Animator has that name"
            } else {
                "no entity with an Animator has that name"
            };
            Err(SystemError::new(
                "ANIMATION_UNKNOWN_ANIMATOR",
                format!("entity {label}'s {component} names animator '{name}', but {why}"),
            )
            .with_entity(label))
        }
    }
}

/// Every [`AttachedTo`] entity (ADR-0098), by the animator it names.
fn attachments(
    world: &hecs::World,
) -> Result<HashMap<hecs::Entity, Vec<(hecs::Entity, AttachedTo)>>, SystemError> {
    let held: Vec<(hecs::Entity, AttachedTo)> = world
        .query::<&AttachedTo>()
        .iter()
        .map(|(entity, to)| (entity, to.clone()))
        .collect();
    let mut by_animator: HashMap<_, Vec<_>> = HashMap::new();
    if held.is_empty() {
        return Ok(by_animator);
    }
    let by_name = animators_by_name(world);
    for (entity, to) in held {
        let animator = animator_named(world, &by_name, &to.animator, entity, "AttachedTo")?;
        by_animator.entry(animator).or_default().push((entity, to));
    }
    Ok(by_animator)
}

/// Every `PosedBy` entity takes its animator's `Transform` and
/// `JointPalette` (ADR-0087), written only where they differ, so a
/// follower that's already in step isn't marked changed for the renderer.
fn follow(world: &mut hecs::World) -> Result<(), SystemError> {
    let followers: Vec<(hecs::Entity, String)> = world
        .query::<&PosedBy>()
        .iter()
        .map(|(entity, posed)| (entity, posed.animator.clone()))
        .collect();
    if followers.is_empty() {
        return Ok(());
    }
    let by_name = animators_by_name(world);
    for (follower, name) in followers {
        let leader = animator_named(world, &by_name, &name, follower, "PosedBy")?;
        let transform = world.get::<&Transform>(leader).ok().map(|t| *t);
        let palette = world
            .get::<&JointPalette>(leader)
            .ok()
            .map(|p| JointPalette::clone(&p));
        if let Some(transform) = transform {
            set(world, follower, transform);
        }
        if let Some(palette) = palette {
            set(world, follower, palette);
        }
    }
    Ok(())
}

/// Gives `entity` `value`, writing it only when it differs: compared
/// through a shared borrow, since handing the component out mutably marks
/// its row changed for the renderer (ADR-0077).
fn set<T: hecs::Component + PartialEq>(world: &mut hecs::World, entity: hecs::Entity, value: T) {
    let same = world.get::<&T>(entity).map(|current| *current == value);
    match same {
        Ok(true) => {}
        Ok(false) => {
            if let Ok(mut current) = world.get::<&mut T>(entity) {
                *current = value;
            }
        }
        Err(_) => {
            let _ = world.insert_one(entity, value);
        }
    }
}

/// A clip's clock `step` seconds on: wrapped into `[0, duration)` when it
/// loops, held in `[0, duration]` when it doesn't.
pub(crate) fn advance(time: f32, step: f32, duration: f32, looping: bool) -> f32 {
    let duration = duration.max(f32::EPSILON);
    let time = time + step;
    if looping {
        time.rem_euclid(duration)
    } else {
        time.clamp(0.0, duration)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_assets::animation::{JointTrack, Keyframes};
    use engine_assets::skeleton::{Joint, Trs};

    fn clip(times: Vec<f32>, values: Vec<[f32; 4]>) -> AnimationClip {
        AnimationClip {
            duration: 1.0,
            tracks: vec![JointTrack {
                joint: 0,
                translation: None,
                rotation: Some(Keyframes { times, values }),
                scale: None,
            }],
            root_motion: None,
        }
    }

    #[test]
    fn a_clip_sampling_would_panic_on_is_rejected() {
        let q = [0.0, 0.0, 0.0, 1.0];
        assert!(check_clip(&clip(vec![0.0, 1.0], vec![q, q])).is_ok());
        for bad in [
            clip(vec![], vec![]),
            clip(vec![0.0, 1.0], vec![q]),
            clip(vec![1.0, 0.0], vec![q, q]),
            clip(vec![0.0, f32::NAN], vec![q, q]),
        ] {
            let err = check_clip(&bad).unwrap_err();
            assert!(matches!(err, AssetError::AnimationDecodeFailed(_)), "{err}");
        }
    }

    #[test]
    fn a_skeleton_whose_parent_comes_after_its_child_is_rejected() {
        let joint = |parent| Joint {
            name: None,
            parent,
            inverse_bind_matrix: glam::Mat4::IDENTITY.to_cols_array_2d(),
            local_rest_transform: Trs {
                translation: [0.0; 3],
                rotation: [0.0, 0.0, 0.0, 1.0],
                scale: [1.0; 3],
            },
        };
        let ok = Skeleton {
            joints: vec![joint(None), joint(Some(0))],
        };
        assert!(check_skeleton(&ok).is_ok());
        for parents in [[None, Some(1)], [Some(0), None], [None, Some(5)]] {
            let bad = Skeleton {
                joints: parents.into_iter().map(joint).collect(),
            };
            assert!(check_skeleton(&bad).is_err(), "{parents:?}");
        }
    }
}
