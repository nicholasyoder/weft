//! The first-person controller driven tick by tick on its own, with
//! physics and no scene: it walks, climbs, jumps, falls and slides as it
//! should, and when no key is held on ground it can stand on, the body
//! and the camera come to rest *exactly*: not a bit of their `Transform`
//! changes from one tick to the next. A camera that moves by a fraction
//! of a millimetre every frame has every view culled again and the sun's
//! shadow cascades redrawn, in a window, for nothing.

use engine_controller::{
    first_person_camera_system, first_person_system, FirstPerson, FirstPersonCamera,
};
use engine_core::sim::Sim;
use engine_core::{Camera, Input, KeyCode, Transform};
use engine_physics::{physics_step, physics_sync, BodyType, Collider, ColliderShape, RigidBody};
use glam::{Quat, Vec3};

/// Capsule centre above the ground it stands on: half-height 0.6 plus
/// radius 0.3, plus rapier's skin (1% of its 1.8 m height).
const STANDING: f32 = 0.918;

fn fixed(sim: &mut Sim, shape: ColliderShape, offset: Vec3, transform: Transform) {
    let mut collider = Collider::new(shape);
    collider.offset = offset;
    sim.world.spawn((
        RigidBody {
            body_type: BodyType::Fixed,
            linear_damping: 0.0,
            angular_damping: 0.0,
        },
        collider,
        transform,
    ));
}

/// A world with a half-space ground at y=0 (or none) and the player, as
/// the scenes have it, dropped at `at`, facing −Z.
struct World {
    sim: Sim,
    player: hecs::Entity,
    camera: hecs::Entity,
}

impl World {
    fn new(ground: bool) -> Self {
        let mut sim = Sim::new(1, 1.0 / 60.0);
        sim.scheduler_mut()
            .add_tick_start("physics", physics_sync)
            .add_system("first_person", first_person_system)
            .add_system("physics", physics_step)
            .add_system("first_person_camera", first_person_camera_system);
        if ground {
            fixed(
                &mut sim,
                ColliderShape::HalfSpace {},
                Vec3::ZERO,
                Transform::default(),
            );
        }
        let camera: Camera = serde_json::from_str(r#"{"target": [0.0, 0.0, -1.0]}"#).unwrap();
        let camera = sim
            .world
            .spawn((Transform::default(), camera, FirstPersonCamera {}));
        Self {
            sim,
            player: hecs::Entity::DANGLING,
            camera,
        }
    }

    fn drop_player(&mut self, at: Vec3) {
        self.player = self.sim.world.spawn((
            Transform::from_position(at),
            RigidBody {
                body_type: BodyType::KinematicPositionBased,
                linear_damping: 0.0,
                angular_damping: 0.0,
            },
            Collider::new(ColliderShape::Capsule {
                half_height: 0.6,
                radius: 0.3,
            }),
            FirstPerson::default(),
        ));
    }

    /// A box whose top face, `size` across, is centred on `top` and tilted
    /// `degrees` about +Z (falling toward +X).
    fn slab(&mut self, top: Vec3, size: f32, degrees: f32) {
        fixed(
            &mut self.sim,
            ColliderShape::Box {
                half_extents: Vec3::new(size / 2.0, 0.5, size / 2.0),
            },
            Vec3::new(0.0, -0.5, 0.0),
            Transform {
                rotation: Quat::from_rotation_z(-degrees.to_radians()),
                ..Transform::from_position(top)
            },
        );
    }

    fn hold(&mut self, keys: &[KeyCode]) {
        let mut input = Input::default();
        for &key in keys {
            input.set_held(key, true);
        }
        self.sim.resources.insert(input);
    }

    fn run(&mut self, ticks: u64) {
        self.sim.run(ticks).unwrap();
    }

    fn body(&self) -> Transform {
        *self.sim.world.get::<&Transform>(self.player).unwrap()
    }

    fn controller(&self) -> FirstPerson {
        *self.sim.world.get::<&FirstPerson>(self.player).unwrap()
    }

    fn eye(&self) -> (Transform, Camera) {
        let transform = *self.sim.world.get::<&Transform>(self.camera).unwrap();
        let camera = *self.sim.world.get::<&Camera>(self.camera).unwrap();
        (transform, camera)
    }

    /// With nothing held, settles for half a second and then holds the
    /// body's and the camera's poses bit for bit for ten seconds. Returns
    /// where it rests.
    fn comes_to_rest_exactly(&mut self) -> Vec3 {
        self.hold(&[]);
        self.run(30);
        let (body, eye) = (self.body(), self.eye());
        for tick in 0..600 {
            self.run(1);
            assert_eq!(self.body(), body, "body, {tick} ticks after resting");
            assert_eq!(self.eye(), eye, "camera, {tick} ticks after resting");
            assert!(self.controller().grounded);
        }
        body.position
    }
}

#[test]
fn standing_on_flat_ground_the_body_and_camera_hold_still_exactly() {
    let mut world = World::new(true);
    world.drop_player(Vec3::new(0.0, 1.0, 5.0));
    let rest = world.comes_to_rest_exactly();
    assert!((rest.y - STANDING).abs() < 1e-3, "{rest}");
    assert_eq!((rest.x, rest.z), (0.0, 5.0));
    assert_eq!(world.eye().0.position, rest + Vec3::Y * 0.75);
}

#[test]
fn it_walks_stops_and_comes_to_rest_exactly() {
    let mut world = World::new(true);
    world.drop_player(Vec3::new(0.0, 1.0, 5.0));
    world.run(30);
    world.hold(&[KeyCode::W]);
    world.run(120);
    let walked = world.body().position;
    // Two seconds at 1.4 m/s, less the ~0.18 s getting up to speed.
    assert!((5.0 - walked.z - 2.67).abs() < 0.05, "{walked}");
    let rest = world.comes_to_rest_exactly();
    // A stop from walking pace takes ~8 cm.
    assert!(
        (walked.z - rest.z - 0.08).abs() < 0.03,
        "{walked} -> {rest}"
    );
    assert!((rest.y - STANDING).abs() < 1e-3, "{rest}");
}

#[test]
fn it_jumps_its_jump_height_lands_and_comes_to_rest_exactly() {
    let mut world = World::new(true);
    world.drop_player(Vec3::new(0.0, 1.0, 5.0));
    world.comes_to_rest_exactly();
    world.hold(&[KeyCode::Space]);
    let mut top = f32::MIN;
    for _ in 0..60 {
        world.run(1);
        top = top.max(world.body().position.y);
    }
    // 0.4 m, give or take a tick of the rise.
    assert!((top - STANDING - 0.4).abs() < 0.03, "rose to {top}");
    // Holding Space doesn't jump again: it lands and rests.
    let rest = world.comes_to_rest_exactly();
    assert!((rest.y - STANDING).abs() < 1e-3, "{rest}");
}

#[test]
fn on_a_walkable_slope_it_climbs_and_comes_to_rest_without_creeping() {
    for degrees in [10.0f32, 25.0, 40.0] {
        let mut world = World::new(false);
        world.slab(Vec3::ZERO, 40.0, degrees);
        world.drop_player(Vec3::new(0.0, 1.5, 0.0));
        let landed = world.comes_to_rest_exactly();
        // Facing uphill (−X), a second of walking climbs it.
        world
            .sim
            .world
            .get::<&mut FirstPerson>(world.player)
            .unwrap()
            .yaw = std::f32::consts::FRAC_PI_2;
        world.hold(&[KeyCode::W]);
        world.run(60);
        let climbed = world.body().position;
        // Up the slope, not along it at its own height: rapier slows a
        // climb as it steepens (~0.7 m a second at 40°).
        let across = landed.x - climbed.x;
        let rise = climbed.y - landed.y;
        assert!(
            across > 0.6 && rise > 0.95 * across * degrees.to_radians().tan(),
            "{degrees}°: {landed} -> {climbed}"
        );
        let rest = world.comes_to_rest_exactly();
        assert!(
            (rest - climbed).length() < 0.15,
            "{degrees}°: stopped at {rest} from {climbed}"
        );
    }
}

#[test]
fn on_a_slope_too_steep_to_stand_on_it_slides_down() {
    let mut world = World::new(false);
    world.slab(Vec3::ZERO, 40.0, 55.0);
    world.drop_player(Vec3::new(0.0, 1.5, 0.0));
    world.run(60);
    let from = world.body().position;
    world.run(60);
    let to = world.body().position;
    assert!(
        to.x - from.x > 0.03 && from.y - to.y > 0.05,
        "{from} -> {to}"
    );
}

#[test]
fn it_walks_off_a_ledge_falls_and_comes_to_rest_on_the_ground_below() {
    let mut world = World::new(true);
    // A 1 m high box, 4 m across, its top centred at the origin.
    world.slab(Vec3::new(0.0, 1.0, 0.0), 4.0, 0.0);
    world.drop_player(Vec3::new(0.0, 2.5, 0.0));
    let on_top = world.comes_to_rest_exactly();
    assert!((on_top.y - 1.0 - STANDING).abs() < 1e-3, "{on_top}");
    // Off the −Z edge, 2 m away, and a few steps on.
    world.hold(&[KeyCode::W]);
    let mut fell = false;
    for _ in 0..150 {
        world.run(1);
        fell |= world.controller().vertical < -2.0;
    }
    assert!(fell, "never fell");
    let below = world.comes_to_rest_exactly();
    assert!(below.z < -2.3, "{below}");
    assert!((below.y - STANDING).abs() < 1e-3, "{below}");
}
