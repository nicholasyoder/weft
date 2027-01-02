//! Footsteps (ADR-0101): a sound where a foot comes down, of the ground it
//! comes down on.

use std::collections::BTreeMap;

use engine_assets::AssetStore;
use engine_core::scheduler::{SystemArgs, SystemError};
use engine_core::{entity_label, AssetsDir, JointPalette, SoundEvent, SoundEventQueue, Transform};
use engine_physics::{ground_at, surface_of, PhysicsState, QueryFilter};
use glam::{Mat4, Vec3};
use rand::Rng;
use serde::{Deserialize, Serialize};

use crate::components::Animator;
use crate::events::AnimationEvents;
use crate::foot_ik::FootIk;
use crate::locomotion::{FootEventKind, LocomotionEvents};
use crate::system::AnimCache;

/// Plays a one-shot for each of an [`Animator`]'s clip events that is a foot
/// coming down, where that foot is, from the sounds of what's under it
/// (`engine_physics::ground_at`). The entity's `AudioSpatial` says how far
/// it carries. `footsteps_step` runs after "animation" and before "audio".
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "FootstepsFields")]
pub struct Footsteps {
    /// Which joint each event puts down: `{ foot_down_left = "Bip01 L Toe0" }`.
    /// May be empty when `procedural = true` (reads [`LocomotionEvents`]).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub feet: BTreeMap<String, String>,
    /// When true, triggers footsteps directly from [`LocomotionEvents`]
    /// touchdown events instead of clip [`AnimationEvents`].
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub procedural: bool,
    /// The clips of each surface, by the names the terrain's layers give
    /// theirs. One is picked at random, never the same twice running.
    pub surfaces: BTreeMap<String, Vec<String>>,
    /// The surface heard where the ground has none of these names, or
    /// isn't terrain (a rock, a floor).
    pub default: String,
    /// The figure's ground speeds (m/s) that `volume` and `pitch` go from
    /// and to.
    pub pace: [f32; 2],
    pub volume: [f32; 2],
    /// How fast the clips play, 1 as recorded.
    pub pitch: [f32; 2],
    /// How much each step's volume and pitch stray either way, as shares.
    pub vary: [f32; 2],
    /// Landing from the air (its `FootIk`'s `airborne`), one step this many
    /// times as loud, between the feet. 0 is silent.
    pub landing: f32,
    /// Written by `footsteps_step`: how fast the figure goes over the
    /// ground, m/s, eased.
    #[serde(skip_serializing_if = "is_zero")]
    pub speed: f32,
    /// Written by `footsteps_step`: where the figure was, x and z.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub was: Option<[f32; 2]>,
    /// Written by `footsteps_step`: seconds in the air, or since it landed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub airborne: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub landed: Option<f32>,
    /// Written by `footsteps_step`: the last step heard.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last: Option<Footstep>,
}

/// A step as it was heard.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Footstep {
    pub tick: u64,
    /// The clip event, or `"landing"`.
    pub event: String,
    /// The key of `surfaces` it was picked from.
    pub surface: String,
    pub clip: String,
    pub position: Vec3,
    pub volume: f32,
    pub pitch: f32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FootstepsFields {
    #[serde(default)]
    feet: BTreeMap<String, String>,
    #[serde(default)]
    procedural: bool,
    surfaces: BTreeMap<String, Vec<String>>,
    default: String,
    #[serde(default = "default_pace")]
    pace: [f32; 2],
    #[serde(default = "ones")]
    volume: [f32; 2],
    #[serde(default = "ones")]
    pitch: [f32; 2],
    #[serde(default)]
    vary: [f32; 2],
    #[serde(default)]
    landing: f32,
    #[serde(default)]
    speed: f32,
    #[serde(default)]
    was: Option<[f32; 2]>,
    #[serde(default)]
    airborne: Option<f32>,
    #[serde(default)]
    landed: Option<f32>,
    #[serde(default)]
    last: Option<Footstep>,
}

fn default_pace() -> [f32; 2] {
    [0.0, 3.0]
}

fn ones() -> [f32; 2] {
    [1.0; 2]
}

fn is_zero(value: &f32) -> bool {
    *value == 0.0
}

impl TryFrom<FootstepsFields> for Footsteps {
    type Error = String;

    fn try_from(f: FootstepsFields) -> Result<Self, String> {
        let steps = Footsteps {
            feet: f.feet,
            procedural: f.procedural,
            surfaces: f.surfaces,
            default: f.default,
            pace: f.pace,
            volume: f.volume,
            pitch: f.pitch,
            vary: f.vary,
            landing: f.landing,
            speed: f.speed,
            was: f.was,
            airborne: f.airborne,
            landed: f.landed,
            last: f.last,
        };
        steps.validate().map_err(|why| format!("Footsteps {why}"))?;
        Ok(steps)
    }
}

impl Footsteps {
    /// What a scene's are checked for at load, and those built in Rust each
    /// tick.
    pub fn validate(&self) -> Result<(), String> {
        if self.feet.is_empty() && !self.procedural {
            return Err("feet is empty: no event would be a step".to_string());
        }
        if let Some((name, _)) = self.surfaces.iter().find(|(_, clips)| clips.is_empty()) {
            return Err(format!("surfaces.{name} has no clips"));
        }
        if !self.surfaces.contains_key(&self.default) {
            let names: Vec<&str> = self.surfaces.keys().map(String::as_str).collect();
            return Err(format!(
                "default '{}' isn't one of its surfaces ({})",
                self.default,
                names.join(", ")
            ));
        }
        let [from, to] = self.pace;
        if !(from.is_finite() && to.is_finite() && 0.0 <= from && from < to) {
            return Err(format!(
                "pace must be two speeds, 0 or more, the second the higher (got [{from}, {to}])"
            ));
        }
        if !self.volume.iter().all(|v| v.is_finite() && *v >= 0.0) {
            return Err(format!(
                "volume must be finite and non-negative (got {:?})",
                self.volume
            ));
        }
        if !self.pitch.iter().all(|p| (0.25..=4.0).contains(p)) {
            return Err(format!(
                "pitch must be from 0.25 to 4 (got {:?})",
                self.pitch
            ));
        }
        if !self.vary.iter().all(|v| (0.0..=0.5).contains(v)) {
            return Err(format!("vary must be from 0 to 0.5 (got {:?})", self.vary));
        }
        if !(self.landing.is_finite() && self.landing >= 0.0) {
            return Err(format!(
                "landing must be finite and non-negative (got {})",
                self.landing
            ));
        }
        Ok(())
    }
}

/// Seconds the figure's speed is eased over: about a step's.
const EASE: f32 = 0.25;
/// Metres over or under the terrain a foot is off it: on a rock, say.
const OFF_TERRAIN: f32 = 0.3;
/// Seconds in the air from which coming down is a landing, not a bump.
const FLIGHT: f32 = 0.15;
/// Seconds after a landing that a foot coming down is part of it.
const SETTLING: f32 = 0.15;

/// Queues the tick's footsteps for "audio" (ADR-0101).
pub fn footsteps_step(args: &mut SystemArgs) -> Result<(), SystemError> {
    let mut figures: Vec<(hecs::Entity, Footsteps)> = args
        .world
        .query::<&Footsteps>()
        .iter()
        .map(|(e, f)| (e, f.clone()))
        .collect();
    figures.sort_by_key(|(e, _)| e.to_bits());
    for (entity, mut steps) in figures {
        let label = || entity_label(args.world, entity);
        steps.validate().map_err(|why| {
            let label = label();
            let message = format!("entity {label}'s Footsteps {why}");
            SystemError::new("ANIMATION_INVALID_FOOTSTEPS", message).with_entity(label)
        })?;
        let Ok(figure) = args.world.get::<&Transform>(entity).map(|t| *t) else {
            continue;
        };
        let here = [figure.position.x, figure.position.z];
        if let Some(was) = steps.was {
            let speed = (here[0] - was[0]).hypot(here[1] - was[1]) / args.dt;
            steps.speed += (speed - steps.speed) * (1.0 - (-args.dt / EASE).exp());
            if steps.speed < 1e-4 {
                steps.speed = 0.0;
            }
        } else {
            // Its first tick: reads the ground's heights and masks now, as
            // the scene starts, not in the middle of a walk at its first
            // step.
            ground_at(args.world, args.resources, here[0], here[1])?;
        }
        steps.was = Some(here);

        if steps.procedural {
            let loco_events = args
                .world
                .get::<&LocomotionEvents>(entity)
                .ok()
                .map(|e| e.foot_events.clone())
                .unwrap_or_default();
            for fe in loco_events {
                if fe.kind != FootEventKind::Touchdown {
                    continue;
                }
                let position = fe.position;
                let surface = match fe.surface.filter(|s| steps.surfaces.contains_key(s)) {
                    Some(s) => s,
                    None => {
                        let ground = ground_at(args.world, args.resources, position.x, position.z)?;
                        ground
                            .filter(|g| (g.height - position.y).abs() < OFF_TERRAIN)
                            .and_then(|g| g.surface)
                            .filter(|s| steps.surfaces.contains_key(s))
                            .unwrap_or_else(|| steps.default.clone())
                    }
                };
                let clips = &steps.surfaces[&surface];
                let last = steps.last.as_ref().map(|l| l.clip.as_str());
                let others: Vec<&String> =
                    clips.iter().filter(|c| Some(c.as_str()) != last).collect();
                let clip = match others.as_slice() {
                    [] => clips[0].clone(),
                    others => others[args.rng.gen_range(0..others.len())].clone(),
                };
                let [from, to] = steps.pace;
                let eff_speed = steps.speed.max(fe.impact_speed);
                let t = ((eff_speed - from) / (to - from)).clamp(0.0, 1.0);
                let mut at_pace = |[a, b]: [f32; 2], vary: f32| {
                    (a + (b - a) * t) * (1.0 + vary * args.rng.gen_range(-1.0f32..=1.0))
                };
                let volume = at_pace(steps.volume, steps.vary[0]);
                let pitch = at_pace(steps.pitch, steps.vary[1]);
                args.resources
                    .get_or_insert_with(SoundEventQueue::default)
                    .0
                    .push(
                        SoundEvent::new(entity, clip.clone())
                            .with_volume(volume)
                            .at(position)
                            .with_speed(pitch),
                    );
                steps.last = Some(Footstep {
                    tick: args.tick,
                    event: format!("foot_down_{}", fe.leg_id),
                    surface,
                    clip,
                    position,
                    volume,
                    pitch,
                });
            }
            if let Ok(mut current) = args.world.get::<&mut Footsteps>(entity) {
                if *current != steps {
                    *current = steps;
                }
            }
            continue;
        }

        let airborne = args
            .world
            .get::<&FootIk>(entity)
            .is_ok_and(|ik| ik.airborne);
        let mut down: Vec<(String, Vec<String>)> = Vec::new();
        if airborne {
            steps.airborne = Some(steps.airborne.unwrap_or(0.0) + args.dt);
            steps.landed = None;
        } else {
            steps.landed = steps.landed.map(|t| t + args.dt).filter(|t| *t < SETTLING);
            if steps.airborne.take().is_some_and(|t| t >= FLIGHT) {
                steps.landed = Some(0.0);
                if steps.landing > 0.0 {
                    let joints = steps.feet.values().cloned().collect();
                    down.push(("landing".to_string(), joints));
                }
            }
            if steps.landed.is_none() {
                if let Ok(events) = args.world.get::<&AnimationEvents>(entity) {
                    for event in &events.fired {
                        if let Some(joint) = steps.feet.get(&event.name) {
                            down.push((event.name.clone(), vec![joint.clone()]));
                        }
                    }
                }
            }
        }
        for (event, joints) in down {
            let Some(position) = joints_at(args, entity, &figure, &joints)? else {
                continue;
            };
            let hit = args.resources.get::<PhysicsState>().and_then(|physics| {
                let exclude = physics.has_body(entity).then_some(entity);
                let filter = QueryFilter::new().exclude(exclude.as_slice());
                physics
                    .cast_ray_filtered(
                        position + Vec3::Y * 0.25,
                        Vec3::NEG_Y,
                        0.25 + OFF_TERRAIN,
                        &filter,
                    )
                    .ok()
                    .flatten()
            });
            let tagged = match hit {
                Some(hit) => surface_of(args.world, args.resources, hit.entity, hit.point)?,
                None => None,
            };
            let surface = match tagged.filter(|s| steps.surfaces.contains_key(s)) {
                Some(s) => s,
                None => {
                    let ground = ground_at(args.world, args.resources, position.x, position.z)?;
                    ground
                        .filter(|g| (g.height - position.y).abs() < OFF_TERRAIN)
                        .and_then(|g| g.surface)
                        .filter(|s| steps.surfaces.contains_key(s))
                        .unwrap_or_else(|| steps.default.clone())
                }
            };
            let clips = &steps.surfaces[&surface];
            // Any but the one just heard.
            let last = steps.last.as_ref().map(|l| l.clip.as_str());
            let others: Vec<&String> = clips.iter().filter(|c| Some(c.as_str()) != last).collect();
            let clip = match others.as_slice() {
                [] => clips[0].clone(),
                others => others[args.rng.gen_range(0..others.len())].clone(),
            };
            let [from, to] = steps.pace;
            let t = ((steps.speed - from) / (to - from)).clamp(0.0, 1.0);
            let mut at_pace = |[a, b]: [f32; 2], vary: f32| {
                (a + (b - a) * t) * (1.0 + vary * args.rng.gen_range(-1.0f32..=1.0))
            };
            let mut volume = at_pace(steps.volume, steps.vary[0]);
            let pitch = at_pace(steps.pitch, steps.vary[1]);
            if event == "landing" {
                volume *= steps.landing;
            }
            args.resources
                .get_or_insert_with(SoundEventQueue::default)
                .0
                .push(
                    SoundEvent::new(entity, clip.clone())
                        .with_volume(volume)
                        .at(position)
                        .with_speed(pitch),
                );
            steps.last = Some(Footstep {
                tick: args.tick,
                event,
                surface,
                clip,
                position,
                volume,
                pitch,
            });
        }
        if let Ok(mut current) = args.world.get::<&mut Footsteps>(entity) {
            if *current != steps {
                *current = steps;
            }
        }
    }
    Ok(())
}

/// The mean of `joints`' places in the world, on the pose as drawn; `None`
/// before the figure has one.
fn joints_at(
    args: &mut SystemArgs,
    entity: hecs::Entity,
    figure: &Transform,
    joints: &[String],
) -> Result<Option<Vec3>, SystemError> {
    let Some(dir) = args.resources.get::<AssetsDir>().map(|a| a.0.clone()) else {
        return Ok(None);
    };
    let Ok(hash) = args
        .world
        .get::<&Animator>(entity)
        .map(|a| a.skeleton.clone())
    else {
        return Ok(None);
    };
    let label = || entity_label(args.world, entity);
    let skeleton = args
        .resources
        .get_or_insert_with(AnimCache::default)
        .skeleton(&AssetStore::new(dir), &hash)
        .map_err(|e| e.with_entity(label()))?;
    let Ok(palette) = args.world.get::<&JointPalette>(entity) else {
        return Ok(None);
    };
    let place =
        Mat4::from_scale_rotation_translation(figure.scale, figure.rotation, figure.position);
    let mut sum = Vec3::ZERO;
    for name in joints {
        let joint = skeleton.joint_named(name).map_err(|why| {
            let label = label();
            let message =
                format!("entity {label}'s Footsteps names joint '{name}', but its skeleton {why}");
            SystemError::new("ANIMATION_UNKNOWN_JOINT", message).with_entity(label)
        })?;
        let Some(matrix) = palette.matrices.get(joint) else {
            return Ok(None);
        };
        let rest = Mat4::from_cols_array_2d(&skeleton.joints[joint].inverse_bind_matrix).inverse();
        let model = Mat4::from_cols_array_2d(matrix) * rest;
        sum += place.transform_point3(model.w_axis.truncate());
    }
    Ok(Some(sum / joints.len() as f32))
}
