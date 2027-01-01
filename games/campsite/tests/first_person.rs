//! Headless checks of the campsite scene with the game's own registry: no
//! window, GPU, or asset store needed (scene load doesn't read assets).
//! `Input`/`MouseDelta` are injected the way the live loop would.
//!
//! The controller tests pin the real-scale tuning documented in
//! engine-controller's `first_person` module (ADR-0046): walking and jogging speeds, how fast the body
//! gets up to speed and stops, the jump, the step height, and that no prop
//! can be walked through.

use std::path::Path;

use engine_controller::{FirstPerson, FirstPersonCamera};
use engine_core::sim::Sim;
use engine_core::{Input, KeyCode, MouseDelta, Transform};
use engine_physics::{BodyType, Collider, ColliderShape, RigidBody};
use engine_render::Camera;
use glam::{Vec2, Vec3};

/// The capsule's centre when standing on the ground (half-height 0.6 +
/// radius 0.3), plus rapier's small skin offset.
const STANDING: f32 = 0.915;
const RADIUS: f32 = 0.3;

fn load() -> Sim {
    let (components, systems) = campsite::registry();
    let scene = Path::new(env!("CARGO_MANIFEST_DIR")).join("scenes/campsite.toml");
    engine_scene::load(&scene, 1, &components, &systems)
        .unwrap_or_else(|e| panic!("{e:?}"))
        .0
}

/// The one entity carrying marker component `M`. Scene entity names
/// (`SceneName`) are private to engine-scene, so tests find entities by
/// component instead.
fn only<M: hecs::Component, T: hecs::Component + Copy>(sim: &Sim) -> T {
    let mut q = sim.world.query::<(&M, &T)>();
    let mut it = q.iter();
    let (_, (_, value)) = it.next().expect("no matching entity");
    assert!(it.next().is_none(), "more than one matching entity");
    *value
}

fn player(sim: &Sim) -> hecs::Entity {
    let mut q = sim.world.query::<&FirstPerson>();
    let (entity, _) = q.iter().next().expect("no player");
    entity
}

fn body(sim: &Sim) -> Transform {
    only::<FirstPerson, Transform>(sim)
}

fn controller(sim: &Sim) -> FirstPerson {
    only::<FirstPerson, FirstPerson>(sim)
}

fn eye(sim: &Sim) -> (Transform, Camera) {
    (
        only::<FirstPersonCamera, Transform>(sim),
        only::<FirstPersonCamera, Camera>(sim),
    )
}

fn hold(sim: &mut Sim, keys: &[KeyCode]) {
    let mut input = Input::default();
    for &key in keys {
        input.set_held(key, true);
    }
    sim.resources.insert(input);
}

/// Loads the scene with the player moved to `at` (on the ground), facing
/// `toward`, and lets it settle for half a second.
fn standing_at(at: Vec2, toward: Vec2) -> Sim {
    let mut sim = load();
    let entity = player(&sim);
    let facing = (toward - at).normalize();
    {
        let mut transform = sim.world.get::<&mut Transform>(entity).unwrap();
        transform.position = Vec3::new(at.x, 1.0, at.y);
    }
    {
        let mut fp = sim.world.get::<&mut FirstPerson>(entity).unwrap();
        // forward() at pitch 0 is (−sin yaw, 0, −cos yaw).
        fp.yaw = (-facing.x).atan2(-facing.y);
        fp.pitch = 0.0;
    }
    sim.run(30).unwrap();
    sim
}

fn horizontal_speed(sim: &mut Sim, ticks: u64) -> f32 {
    let before = body(sim).position;
    sim.run(ticks).unwrap();
    let after = body(sim).position;
    Vec2::new(after.x - before.x, after.z - before.z).length() / (ticks as f32 * sim.dt)
}

#[test]
fn player_settles_on_the_ground_with_the_camera_at_eye_height() {
    let mut sim = load();
    sim.run(120).unwrap();
    let body = body(&sim);
    // The ground collider's top is the visible plane, y=0 (P7).
    assert!(
        (body.position.y - STANDING).abs() < 0.01,
        "{}",
        body.position
    );
    let (eye, _) = eye(&sim);
    // 0.75 above the capsule's centre: a 1.75 m adult's eyes.
    assert!((eye.position.y - 1.665).abs() < 0.01, "{}", eye.position);
    assert!(controller(&sim).grounded);
}

/// Walking is 1.4 m/s, reached within a fifth of a second; letting go
/// stops within ~0.12 s and 10 cm, so it neither lurches nor skates.
#[test]
fn walking_gets_up_to_speed_quickly_and_stops_without_sliding() {
    let mut sim = standing_at(Vec2::new(0.0, 5.0), Vec2::new(0.0, 10.0));
    hold(&mut sim, &[KeyCode::W]);
    sim.run(12).unwrap();
    assert!(
        (controller(&sim).velocity.length() - 1.4).abs() < 1e-4,
        "{:?}",
        controller(&sim).velocity
    );
    let speed = horizontal_speed(&mut sim, 60);
    assert!((speed - 1.4).abs() < 0.01, "walked at {speed} m/s");

    hold(&mut sim, &[]);
    let released = body(&sim).position;
    sim.run(8).unwrap();
    assert_eq!(controller(&sim).velocity, Vec2::ZERO);
    let slide = body(&sim).position - released;
    assert!(slide.length() < 0.1, "slid {slide} after letting go");
    let still = body(&sim).position;
    sim.run(30).unwrap();
    assert!((body(&sim).position - still).length() < 1e-3);
}

/// Shift jogs at 3.5 m/s, but only forward. A diagonal is no faster than
/// straight ahead.
#[test]
fn shift_jogs_forward_only_and_diagonals_are_not_faster() {
    let mut sim = standing_at(Vec2::new(0.0, 5.0), Vec2::new(0.0, 15.0));
    hold(&mut sim, &[KeyCode::W, KeyCode::LeftShift]);
    sim.run(30).unwrap();
    let speed = horizontal_speed(&mut sim, 60);
    assert!((speed - 3.5).abs() < 0.02, "jogged at {speed} m/s");

    let mut sim = standing_at(Vec2::new(0.0, 5.0), Vec2::new(0.0, 0.0));
    hold(&mut sim, &[KeyCode::S, KeyCode::RightShift]);
    sim.run(30).unwrap();
    let speed = horizontal_speed(&mut sim, 30);
    assert!((speed - 1.4).abs() < 0.01, "backed off at {speed} m/s");

    let mut sim = standing_at(Vec2::new(0.0, 5.0), Vec2::new(0.0, 15.0));
    hold(&mut sim, &[KeyCode::W, KeyCode::D]);
    sim.run(30).unwrap();
    let speed = horizontal_speed(&mut sim, 30);
    assert!(
        (speed - 1.4).abs() < 0.01,
        "walked diagonally at {speed} m/s"
    );
}

#[test]
fn w_walks_where_the_player_faces_and_the_mouse_turns_the_view() {
    let mut sim = load();
    sim.run(60).unwrap();
    let start = body(&sim);

    hold(&mut sim, &[KeyCode::W]);
    sim.run(30).unwrap();
    let walked = body(&sim);
    // Yaw 0 faces −Z: half a second at up to 1.4 m/s.
    assert!(
        walked.position.z < start.position.z - 0.5,
        "{}",
        walked.position
    );
    assert!((walked.position.x - start.position.x).abs() < 0.01);

    // Mouse right turns right (yaw decreases), so the camera looks toward
    // +X. 1366 counts is a quarter turn at the default sensitivity.
    let mut input = Input::default();
    input.set_mouse_delta(MouseDelta {
        dx: 1366.0,
        dy: 0.0,
    });
    sim.resources.insert(input);
    sim.step().unwrap();
    let (eye, camera) = eye(&sim);
    let look = camera.target - eye.position;
    assert!(look.x > 0.95 && look.z.abs() < 0.01, "{look}");
}

/// A 0.4 m jump: up and back down to standing in ~0.57 s. Holding Space
/// doesn't bounce; a fresh press jumps again.
#[test]
fn space_jumps_forty_centimetres_once_per_press() {
    let mut sim = standing_at(Vec2::new(0.0, 5.0), Vec2::new(0.0, 10.0));
    hold(&mut sim, &[KeyCode::Space]);
    let mut peak = f32::MIN;
    let mut landed_after = None;
    for tick in 1..=90 {
        sim.step().unwrap();
        let y = body(&sim).position.y;
        peak = peak.max(y);
        if landed_after.is_none() && tick > 5 && controller(&sim).grounded {
            landed_after = Some(tick);
        }
    }
    let rise = peak - STANDING;
    assert!((rise - 0.4).abs() < 0.03, "rose {rise} m");
    let landed_after = landed_after.expect("never landed");
    assert!(
        (32..=37).contains(&landed_after),
        "landed after {landed_after} ticks"
    );
    assert!((body(&sim).position.y - STANDING).abs() < 0.01);

    hold(&mut sim, &[]);
    sim.step().unwrap();
    hold(&mut sim, &[KeyCode::Space]);
    sim.run(10).unwrap();
    assert!(body(&sim).position.y > STANDING + 0.2, "no second jump");
}

/// Spawns a fixed box `height` tall and 0.2 m deep across the path at
/// z = 6.5, and puts the player behind it at z = 5, facing it.
fn log_ahead(height: f32) -> Sim {
    let mut sim = load();
    let mut log = Collider::new(ColliderShape::Box {
        half_extents: Vec3::new(1.0, height / 2.0, 0.1),
    });
    log.offset = Vec3::new(0.0, height / 2.0, 0.0);
    sim.world.spawn((
        RigidBody {
            body_type: BodyType::Fixed,
            linear_damping: 0.0,
            angular_damping: 0.0,
        },
        log,
        Transform::from_position(Vec3::new(0.0, 0.0, 6.5)),
    ));
    let entity = player(&sim);
    sim.world.get::<&mut Transform>(entity).unwrap().position = Vec3::new(0.0, 1.0, 5.0);
    sim.world.get::<&mut FirstPerson>(entity).unwrap().yaw = std::f32::consts::PI;
    sim.run(30).unwrap();
    sim
}

/// Walks for `ticks` with `keys` held and returns the highest the body got.
fn walk(sim: &mut Sim, keys: &[KeyCode], ticks: u32) -> f32 {
    hold(sim, keys);
    let mut highest = f32::MIN;
    for _ in 0..ticks {
        sim.step().unwrap();
        highest = highest.max(body(sim).position.y);
    }
    highest
}

/// A root or a pebble (6 cm) is walked over: the capsule's round bottom
/// rides up it. A 20 cm log stops the player until a jump clears it.
#[test]
fn low_bumps_are_walked_over_and_a_log_needs_a_jump() {
    let mut sim = log_ahead(0.06);
    let highest = walk(&mut sim, &[KeyCode::W], 150);
    assert!(
        body(&sim).position.z > 7.5,
        "stuck at the bump: {}",
        body(&sim).position
    );
    assert!(highest < STANDING + 0.07, "highest point {highest}");

    let mut sim = log_ahead(0.2);
    walk(&mut sim, &[KeyCode::W], 150);
    let blocked = body(&sim).position;
    assert!(
        blocked.z < 6.2 && (blocked.y - STANDING).abs() < 0.01,
        "{blocked}"
    );

    walk(&mut sim, &[KeyCode::W, KeyCode::Space], 60);
    walk(&mut sim, &[KeyCode::W], 60);
    let over = body(&sim).position;
    assert!(over.z > 7.0 && (over.y - STANDING).abs() < 0.01, "{over}");
}

#[test]
fn the_fire_pit_blocks_the_player() {
    let mut sim = load();
    sim.run(60).unwrap();
    hold(&mut sim, &[KeyCode::W, KeyCode::LeftShift]);
    // The pit is round (a cylinder of radius 0.72 at the origin), so a
    // player walking at it slides around it rather than stopping dead.
    // Either way, the capsule never gets inside it.
    let mut closest = f32::MAX;
    for _ in 0..240 {
        sim.step().unwrap();
        let p = body(&sim).position;
        closest = closest.min(p.x.hypot(p.z));
    }
    assert!(
        closest > 0.72 + RADIUS - 0.03,
        "walked into the fire pit: closest approach {closest}, ended at {}",
        body(&sim).position
    );
}

/// A fixed prop's footprint: how far a point on the ground plane is
/// outside it (negative inside), and how tall it is.
struct Footprint {
    center: Vec3,
    rotation: glam::Quat,
    shape: ColliderShape,
}

impl Footprint {
    fn distance(&self, p: Vec3) -> f32 {
        let local = self.rotation.inverse() * (p - self.center);
        match self.shape {
            ColliderShape::Box { half_extents } => {
                let d = Vec2::new(
                    local.x.abs() - half_extents.x,
                    local.z.abs() - half_extents.z,
                );
                if d.x > 0.0 || d.y > 0.0 {
                    d.max(Vec2::ZERO).length()
                } else {
                    d.x.max(d.y)
                }
            }
            ColliderShape::Cylinder { radius, .. } => local.x.hypot(local.z) - radius,
            ColliderShape::Sphere { radius } => local.x.hypot(local.z) - radius,
            ColliderShape::Capsule { radius, .. } => local.x.hypot(local.z) - radius,
            // Ground, not a prop: never the nearest footprint.
            ColliderShape::HalfSpace {}
            | ColliderShape::Terrain {}
            | ColliderShape::Mesh { .. } => f32::MAX,
        }
    }
}

fn props(sim: &Sim) -> Vec<Footprint> {
    sim.world
        .query::<(&RigidBody, &Collider, &Transform)>()
        .iter()
        // Sensors (the firewood) don't block the walk; see tests/firewood.rs.
        .filter(|(_, (rb, c, _))| {
            rb.body_type == BodyType::Fixed && !c.shape.is_infinite() && !c.sensor
        })
        .map(|(_, (_, c, t))| Footprint {
            center: t.position + t.rotation * c.offset,
            rotation: t.rotation,
            shape: c.shape,
        })
        .collect()
}

/// Walks and jogs straight at every prop from 2.5 m out, and checks the
/// capsule reaches it but never gets inside any prop's collider, and never
/// ends up standing on one: none of them is low enough to step onto.
#[test]
fn no_prop_can_be_walked_through_or_stepped_onto() {
    let sim = load();
    let footprints = props(&sim);
    assert_eq!(footprints.len(), 8);
    // (prop, start): from the open side of the clearing where the way is
    // clear, square to a face for the boxes (the crate is turned 45°).
    let approaches = [
        (Vec2::new(0.0, 0.0), Vec2::new(0.0, 2.5)),     // fire pit
        (Vec2::new(-1.9, 0.4), Vec2::new(-1.9, 2.9)),   // bench
        (Vec2::new(2.0, -1.3), Vec2::new(0.2, -3.1)),   // crate
        (Vec2::new(2.7, -0.2), Vec2::new(3.4, 2.2)),    // barrel
        (Vec2::new(-3.5, -3.0), Vec2::new(-5.0, -0.5)), // boulder
        (Vec2::new(4.5, -4.5), Vec2::new(5.5, -1.7)),   // boulder_2
        (Vec2::new(1.2, 1.6), Vec2::new(1.2, 4.1)),     // stone
        (Vec2::new(-1.0, -1.4), Vec2::new(-1.0, -3.9)), // stone_2
    ];
    for (target, from) in approaches {
        let prop = footprints
            .iter()
            .min_by(|a, b| {
                let d = |f: &Footprint| (Vec2::new(f.center.x, f.center.z) - target).length();
                d(a).total_cmp(&d(b))
            })
            .unwrap();
        for step_height in [0.0_f32, 0.25] {
            for keys in [&[KeyCode::W][..], &[KeyCode::W, KeyCode::LeftShift]] {
                let mut sim = standing_at(from, target);
                if step_height > 0.0 {
                    let player = sim.world.query::<&FirstPerson>().iter().next().unwrap().0;
                    sim.world
                        .insert_one(
                            player,
                            engine_physics::CharacterSettings {
                                step_height,
                                ..engine_physics::CharacterSettings::default()
                            },
                        )
                        .unwrap();
                    sim.step().unwrap();
                }
                hold(&mut sim, keys);
                let mut closest = f32::MAX;
                for _ in 0..180 {
                    sim.step().unwrap();
                    let p = body(&sim).position;
                    for other in &footprints {
                        let d = other.distance(p);
                        assert!(
                            d > RADIUS - 0.03,
                            "walking from {from} at {target} (step_height={step_height}, {keys:?}): the capsule at {p} is {d} m from a prop at {}",
                            other.center
                        );
                    }
                    // Sliding round a box's corner must never lift the capsule
                    // (campsite P24, ADR-0094); the lowest prop is 28.9 cm.
                    assert!(
                        (p.y - STANDING).abs() < 0.03,
                        "walking from {from} at {target} (step_height={step_height}, {keys:?}): climbed to {p}"
                    );
                    closest = closest.min(prop.distance(p));
                }
                assert!(
                    closest < RADIUS + 0.05,
                    "walking from {from} at {target} (step_height={step_height}, {keys:?}): never reached it, closest {closest} m"
                );
            }
        }
    }
}

/// Every prop's collider stands on the ground rather than sinking into it
/// or floating (P7): scanned props have their origin at the base, and their
/// colliders are offset up to match. The firewood is scanned standing up
/// and laid on its side, so a box's height is measured along world Y.
#[test]
fn prop_colliders_sit_on_the_ground() {
    let sim = load();
    let mut checked = 0;
    for (_, (rb, collider, transform)) in sim
        .world
        .query::<(&RigidBody, &Collider, &Transform)>()
        .iter()
    {
        if rb.body_type != BodyType::Fixed {
            continue;
        }
        let center = transform.position.y + (transform.rotation * collider.offset).y;
        let half_height = match collider.shape {
            ColliderShape::Terrain {} | ColliderShape::Mesh { .. } => {
                unreachable!("the campsite has no terrain and no mesh colliders")
            }
            ColliderShape::HalfSpace {} => {
                // The ground: its surface is the visible plane.
                assert!(center.abs() < 1e-4, "ground surface at {center}");
                assert_eq!(transform.rotation, glam::Quat::IDENTITY);
                checked += 1;
                continue;
            }
            ColliderShape::Box { half_extents } => {
                let up = transform.rotation.inverse() * Vec3::Y;
                (up * half_extents).abs().element_sum()
            }
            // Upright, as every round prop here is.
            ColliderShape::Cylinder { half_height, .. } => half_height,
            ColliderShape::Sphere { radius } => radius,
            ColliderShape::Capsule {
                half_height,
                radius,
            } => half_height + radius,
        };
        let bottom = center - half_height;
        assert!(
            (-0.1..=0.01).contains(&bottom),
            "a collider's bottom is at y={bottom}, at {}",
            transform.position
        );
        checked += 1;
    }
    assert!(checked >= 13, "only {checked} fixed colliders");
}
