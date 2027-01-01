//! Things to drop in the water: stones the player throws, and a boulder the
//! pier's hoist lets go of again and again.

use engine_controller::FirstPerson;
use engine_core::scheduler::{SystemArgs, SystemError};
use engine_core::{entity_label, Input, MouseButton, SceneName, Transform};
use engine_physics::{BodyType, Buoyancy, Collider, ColliderShape, PhysicsState, RigidBody};
use engine_render::{Material, MeshRef};
use glam::{Quat, Vec3};
use serde::{Deserialize, Serialize};

/// On the player: the left mouse button (or E) throws a stone.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StoneThrower {
    /// The entity whose mesh and material a stone has, drawn about a metre
    /// across.
    pub like: String,
    /// Metres across.
    pub size: f32,
    /// m/s.
    pub speed: f32,
    /// How many there are at once: past it, the first thrown go.
    pub most: usize,
    /// The system's: thrown so far, whether the button was down, and the
    /// stone still to be pushed off, by entity id.
    #[serde(default)]
    pub thrown: u32,
    #[serde(default)]
    pub held: bool,
    #[serde(default)]
    pub leaving: Option<(u64, [f32; 3])>,
}

/// A stone, by the order they were thrown in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Stone(pub u32);

/// Hangs where it starts for `hang` seconds, falls, and is back there
/// `every` seconds after.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Hoisted {
    pub hang: f32,
    pub every: f32,
    /// kg/m³, once it's let go.
    pub density: f32,
    /// Ticks since it was last hung up: the system's.
    #[serde(default)]
    pub ticks: u32,
    /// Where it hangs: the system's.
    #[serde(default)]
    pub from: Option<Transform>,
}

/// Throws stones and works the hoist. Before "fluids" and "physics".
pub fn stones_system(args: &mut SystemArgs) -> Result<(), SystemError> {
    hoist(args);
    throw(args)
}

/// What a hoisted thing is made of.
type Boulder = (
    SceneName,
    Transform,
    MeshRef,
    Material,
    RigidBody,
    Collider,
    Hoisted,
);

fn hoist(args: &mut SystemArgs) {
    let (mut dropped, mut back) = (Vec::new(), Vec::new());
    for (entity, (transform, hoisted)) in args.world.query_mut::<(&Transform, &mut Hoisted)>() {
        hoisted.from.get_or_insert(*transform);
        let seconds = |s: f32| (s / args.dt).round() as u32;
        if hoisted.ticks == seconds(hoisted.hang) {
            dropped.push((entity, hoisted.density));
        }
        hoisted.ticks += 1;
        if hoisted.ticks > seconds(hoisted.every) {
            back.push(entity);
        }
    }
    for (entity, density) in dropped {
        if let Ok(mut body) = args.world.get::<&mut RigidBody>(entity) {
            body.body_type = BodyType::Dynamic;
        }
        let buoyancy = Buoyancy {
            density,
            ..Buoyancy::default()
        };
        let _ = args.world.insert_one(entity, buoyancy);
    }
    // Hung up again it's a new body: one that fell isn't put back where it
    // started, and physics is right to refuse it.
    back.sort_by_key(|e| e.to_bits());
    for entity in back {
        let Ok(mut whole) = args.world.remove::<Boulder>(entity) else {
            continue;
        };
        let _ = args.world.despawn(entity);
        let (_, at, .., body, _, hoisted) = &mut whole;
        *at = hoisted.from.unwrap_or(*at);
        body.body_type = BodyType::Fixed;
        hoisted.ticks = 0;
        args.world.spawn(whole);
    }
}

fn throw(args: &mut SystemArgs) -> Result<(), SystemError> {
    let pressed = args
        .resources
        .get::<Input>()
        .is_some_and(|i| i.is_button_held(MouseButton::Left) || i.is_held(engine_core::KeyCode::E));
    let Some((who, (mut thrower, at, look))) = args
        .world
        .query::<(&StoneThrower, &Transform, &FirstPerson)>()
        .iter()
        .map(|(e, (t, at, fp))| (e, (t.clone(), *at, (fp.forward(), fp.eye_offset))))
        .min_by_key(|(e, _)| e.to_bits())
    else {
        return Ok(());
    };
    // The one thrown last tick is a body now: one tick's force sends it off.
    if let Some((bits, velocity)) = thrower.leaving.take() {
        let stone = hecs::Entity::from_bits(bits).filter(|e| args.world.contains(*e));
        if let (Some(stone), Some(physics)) = (stone, args.resources.get_mut::<PhysicsState>()) {
            let mass = physics
                .mass(stone)
                .map_err(|e| e.named(args.world, stone))?;
            physics
                .apply_force(stone, Vec3::from(velocity) * mass / args.dt, true)
                .map_err(|e| e.named(args.world, stone))?;
        }
    }
    if pressed && !thrower.held {
        let (look, eye) = look;
        let looks = {
            let mut query = args.world.query::<(&SceneName, &MeshRef, &Material)>();
            let found = query.iter().find(|(_, (n, ..))| n.0 == thrower.like);
            found.map(|(_, (_, mesh, material))| (mesh.clone(), material.clone()))
        };
        let Some((mut mesh, material)) = looks else {
            let label = entity_label(args.world, who);
            return Err(SystemError::new(
                "LAKE_UNKNOWN_STONE",
                format!(
                    "entity '{label}': StoneThrower.like names '{}', which has no mesh",
                    thrower.like
                ),
            )
            .with_entity(label));
        };
        mesh.visible = true;
        let n = thrower.thrown;
        let from = Transform {
            position: at.position + Vec3::Y * eye + look * 0.6,
            rotation: Quat::from_rotation_y(n as f32 * 2.4) * Quat::from_rotation_x(n as f32),
            scale: Vec3::splat(thrower.size),
        };
        let stone = args.world.spawn((
            Stone(n),
            SceneName(format!("stone_{n}")),
            from,
            mesh,
            material,
            RigidBody {
                body_type: BodyType::Dynamic,
                linear_damping: 0.0,
                angular_damping: 0.3,
            },
            Collider::new(ColliderShape::Box {
                half_extents: Vec3::new(0.38, 0.32, 0.34) * thrower.size,
            }),
            Buoyancy {
                density: 2600.0,
                drag: 0.5,
                ..Buoyancy::default()
            },
        ));
        let velocity = look * thrower.speed + Vec3::Y * 2.0;
        thrower.leaving = Some((stone.to_bits().get(), velocity.to_array()));
        thrower.thrown += 1;
        let mut all: Vec<(Stone, hecs::Entity)> = args
            .world
            .query::<&Stone>()
            .iter()
            .map(|(e, s)| (*s, e))
            .collect();
        all.sort_by_key(|(s, _)| *s);
        for (_, old) in &all[..all.len().saturating_sub(thrower.most)] {
            let _ = args.world.despawn(*old);
        }
    }
    thrower.held = pressed;
    *args
        .world
        .get::<&mut StoneThrower>(who)
        .expect("it was there") = thrower;
    Ok(())
}

impl engine_cli::registry::Named for StoneThrower {
    const NAME: &'static str = "StoneThrower";
}

impl engine_cli::registry::Named for Hoisted {
    const NAME: &'static str = "Hoisted";
}
