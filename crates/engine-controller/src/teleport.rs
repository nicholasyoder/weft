//! Putting a controlled body somewhere else within a tick (ADR-0128): a
//! respawn, a portal, a checkpoint.

use engine_core::scheduler::{SystemArgs, SystemError};
use engine_core::{entity_label, entity_named, Resources, Transform};
use engine_physics::{PhysicsError, PhysicsState};
use glam::{Vec2, Vec3};
use serde::{Deserialize, Serialize};

use crate::first_person::{self, FirstPerson, PITCH_LIMIT};
use crate::third_person::{self, ThirdPerson, ThirdPersonCamera};

/// Where to put a `FirstPerson` or `ThirdPerson` body. Given to
/// [`teleport`], it's there at once. As a component on the body it's there
/// as `first_person` or `third_person` next begins, which takes it off: for
/// a script, or a scene.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(try_from = "TeleportFields")]
pub struct Teleport {
    /// The body's origin, in the world.
    pub position: Vec3,
    /// Which way it then looks, radians about +Y, 0 down -Z; as it did
    /// without one. A `ThirdPerson` faces that way, and its camera looks it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub yaw: Option<f32>,
    /// Radians, positive up, held to what the view can take.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pitch: Option<f32>,
    /// Whether it goes on as it was going: through a portal. At rest
    /// otherwise.
    pub keep_velocity: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TeleportFields {
    position: Vec3,
    #[serde(default)]
    yaw: Option<f32>,
    #[serde(default)]
    pitch: Option<f32>,
    #[serde(default)]
    keep_velocity: bool,
}

impl TryFrom<TeleportFields> for Teleport {
    type Error = String;

    fn try_from(f: TeleportFields) -> Result<Self, String> {
        let to = Teleport {
            position: f.position,
            yaw: f.yaw,
            pitch: f.pitch,
            keep_velocity: f.keep_velocity,
        };
        to.validate()?;
        Ok(to)
    }
}

impl Teleport {
    /// To `position` at rest, looking as it does.
    pub fn to(position: Vec3) -> Self {
        Self {
            position,
            ..Self::default()
        }
    }

    /// Looking this way once there.
    pub fn looking(self, yaw: f32, pitch: f32) -> Self {
        Self {
            yaw: Some(yaw),
            pitch: Some(pitch),
            ..self
        }
    }

    /// Going on as it was going.
    pub fn keeping_velocity(self) -> Self {
        Self {
            keep_velocity: true,
            ..self
        }
    }

    /// Whether it's somewhere. The error is a sentence naming the field.
    pub fn validate(&self) -> Result<(), String> {
        for (name, finite) in [
            ("position", self.position.is_finite()),
            ("yaw", self.yaw.is_none_or(f32::is_finite)),
            ("pitch", self.pitch.is_none_or(f32::is_finite)),
        ] {
            if !finite {
                return Err(format!("Teleport {name} must be finite (got {self:?})"));
            }
        }
        Ok(())
    }
}

/// Puts `body`, a `FirstPerson` or a `ThirdPerson`, where `to` says, now:
/// its physics body, `Transform`, children and model, its look and its
/// camera's, and its speed. From any system, before or after its
/// controller's and "physics": a move it was making this tick is dropped,
/// and it goes on from there on the next.
///
/// Fails, with nothing moved, with `CONTROLLER_INVALID_TELEPORT` (not
/// finite, or `body` has neither controller) and as
/// [`PhysicsState::teleport`] does.
pub fn teleport(
    world: &mut hecs::World,
    resources: &mut Resources,
    body: hecs::Entity,
    to: &Teleport,
) -> Result<(), SystemError> {
    let invalid = |reason: String| {
        let label = entity_label(world, body);
        SystemError::new(
            "CONTROLLER_INVALID_TELEPORT",
            format!("entity {label} can't be teleported: {reason}"),
        )
        .with_entity(label)
    };
    to.validate().map_err(invalid)?;
    let mut first = world.get::<&FirstPerson>(body).ok().map(|fp| *fp);
    let mut third = world.get::<&ThirdPerson>(body).ok().map(|tp| (*tp).clone());
    if first.is_none() && third.is_none() {
        return Err(invalid(
            "it has neither a FirstPerson nor a ThirdPerson. PhysicsState::teleport puts any \
             body somewhere"
                .to_string(),
        ));
    }
    let mut rotation = None;
    if let Some(fp) = &mut first {
        fp.yaw = to.yaw.unwrap_or(fp.yaw);
        fp.pitch = to
            .pitch
            .map_or(fp.pitch, |p| p.clamp(-PITCH_LIMIT, PITCH_LIMIT));
        // It looks for the ground where it is now as it next moves.
        fp.grounded = false;
        if !to.keep_velocity {
            fp.velocity = Vec2::ZERO;
            fp.vertical = 0.0;
        }
    }
    if let Some(tp) = &mut third {
        tp.facing = to.yaw.unwrap_or(tp.facing);
        tp.grounded = false;
        tp.blocked = false;
        if !to.keep_velocity {
            tp.wish = Vec2::ZERO;
            tp.velocity = Vec2::ZERO;
            tp.vertical = 0.0;
        }
        if tp.model.is_none() {
            rotation = Some(tp.rotation());
        }
    }
    let Some(physics) = resources.get_mut::<PhysicsState>() else {
        return Err(PhysicsError::UnknownBody {
            entity: String::new(),
        }
        .named(world, body)
        .into());
    };
    physics.teleport(world, body, to.position, rotation)?;

    if let Some(fp) = first {
        if let Ok(mut c) = world.get::<&mut FirstPerson>(body) {
            *c = fp;
        }
        first_person::place_cameras(world);
    }
    if let Some(tp) = third {
        // A name that isn't one is the system's to report.
        let figure = tp.model.as_ref().and_then(|m| entity_named(world, m));
        if let Some(mut at) = figure.and_then(|e| world.get::<&mut Transform>(e).ok()) {
            let rotation = tp.rotation();
            at.position = to.position + rotation * tp.model_offset;
            at.rotation = rotation;
        }
        if let Ok(mut c) = world.get::<&mut ThirdPerson>(body) {
            *c = tp;
        }
        // The cameras are behind the first of these bodies.
        let followed = world
            .query::<&ThirdPerson>()
            .iter()
            .map(|(e, _)| e)
            .min_by_key(|e| e.to_bits());
        if followed == Some(body) {
            for (_, camera) in world.query_mut::<&mut ThirdPersonCamera>() {
                camera.yaw = to.yaw.unwrap_or(camera.yaw);
                camera.pitch = to.pitch.map_or(camera.pitch, |p| {
                    p.clamp(camera.min_pitch, camera.max_pitch)
                });
                // What pulled it in was there, not here.
                camera.pulled_in = 0.0;
            }
            third_person::place_cameras(world, resources.get::<PhysicsState>(), 0.0)?;
        }
        engine_core::place_children(world)?;
    }
    Ok(())
}

/// Does what the `Teleport`s on `C`'s bodies ask, and takes them off.
pub(crate) fn teleport_asked<C: hecs::Component>(args: &mut SystemArgs) -> Result<(), SystemError> {
    let mut asked: Vec<(hecs::Entity, Teleport)> = args
        .world
        .query::<(&Teleport, &C)>()
        .iter()
        .map(|(e, (to, _))| (e, *to))
        .collect();
    asked.sort_by_key(|(e, _)| e.to_bits());
    for (body, to) in asked {
        teleport(args.world, args.resources, body, &to)?;
        let _ = args.world.remove_one::<Teleport>(body);
    }
    Ok(())
}
