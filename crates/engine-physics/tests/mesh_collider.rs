//! Triangle-mesh colliders (ADR-0121): a stored mesh's own surface, hit by
//! rays and sweeps, stood on and bounced off, scaled and turned with its
//! entity, and refused when there's nothing of it to touch.

use std::path::PathBuf;

use engine_assets::mesh::MeshData;
use engine_assets::AssetStore;
use engine_core::sim::Sim;
use engine_core::{AssetsDir, Transform};
use engine_physics::{
    physics_step, physics_sync, BodyType, CastShape, Collider, ColliderShape, InitialVelocity,
    PhysicsState, QueryFilter, RigidBody,
};
use glam::{Quat, Vec3};

/// A sim over an asset store of its own, removed when dropped.
struct World {
    sim: Sim,
    dir: PathBuf,
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl World {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("weft-mesh-{name}-{}", std::process::id()));
        let mut sim = Sim::new(1, 1.0 / 60.0);
        sim.scheduler_mut().add_tick_start("physics", physics_sync);
        sim.scheduler_mut().add_system("physics", physics_step);
        sim.resources.insert(AssetsDir(dir.clone()));
        Self { sim, dir }
    }

    fn store(&self, positions: &[[f32; 3]], indices: &[u32]) -> ColliderShape {
        let mesh = MeshData {
            positions: positions.to_vec(),
            normals: vec![[0.0, 1.0, 0.0]; positions.len()],
            uvs: vec![[0.0, 0.0]; positions.len()],
            indices: indices.to_vec(),
        };
        let bytes = engine_assets::mesh::encode(&mesh).unwrap();
        let hash = AssetStore::new(&self.dir).put(&bytes).unwrap();
        ColliderShape::Mesh {
            mesh: hash.parse().unwrap(),
        }
    }

    /// A 2 m square in the ground plane facing up, as 8 × 8 cells.
    fn floor(&self) -> ColliderShape {
        let mut positions = Vec::new();
        let mut indices = Vec::new();
        for z in 0..=8u32 {
            for x in 0..=8u32 {
                positions.push([x as f32 * 0.25 - 1.0, 0.0, z as f32 * 0.25 - 1.0]);
                if x < 8 && z < 8 {
                    let a = z * 9 + x;
                    indices.extend([a, a + 9, a + 1, a + 1, a + 9, a + 10]);
                }
            }
        }
        self.store(&positions, &indices)
    }

    fn body(&mut self, body_type: BodyType, collider: Collider, at: Transform) -> hecs::Entity {
        self.sim.world.spawn((
            RigidBody {
                body_type,
                linear_damping: 0.0,
                angular_damping: 0.0,
            },
            collider,
            at,
        ))
    }

    fn fixed(&mut self, shape: ColliderShape, at: Transform) -> hecs::Entity {
        self.body(BodyType::Fixed, Collider::new(shape), at)
    }

    fn throw(&mut self, radius: f32, from: Vec3, velocity: Vec3) -> hecs::Entity {
        let ball = Collider::new(ColliderShape::Sphere { radius });
        let ball = self.body(BodyType::Dynamic, ball, Transform::from_position(from));
        let velocity = InitialVelocity::linear(velocity);
        self.sim.world.insert_one(ball, velocity).unwrap();
        ball
    }

    fn physics(&self) -> &PhysicsState {
        self.sim.resources.get().unwrap()
    }

    fn at(&self, entity: hecs::Entity) -> Vec3 {
        let transform = self.sim.world.get::<&Transform>(entity).unwrap();
        transform.position
    }

    /// What a ray straight down from `height` finds: how high, and its
    /// normal.
    fn under(&self, x: f32, z: f32) -> Option<(f32, Vec3)> {
        let from = Vec3::new(x, 50.0, z);
        self.physics()
            .cast_ray_filtered(from, Vec3::NEG_Y, 100.0, &QueryFilter::new())
            .unwrap()
            .map(|hit| (hit.point.y, hit.normal))
    }

    fn fails(&mut self) -> (String, String) {
        let (_, error) = self.sim.step().unwrap_err();
        (error.code.to_string(), error.message)
    }
}

fn scaled(scale: Vec3) -> Transform {
    Transform {
        scale,
        ..Transform::default()
    }
}

#[test]
fn rays_sweeps_and_overlaps_meet_the_surface() {
    let mut world = World::new("queries");
    let floor = world.floor();
    let mut collider = Collider::new(floor);
    collider.membership = 2;
    let floor = world.body(BodyType::Fixed, collider, scaled(Vec3::new(5.0, 1.0, 5.0)));
    world.sim.step().unwrap();

    let (y, normal) = world.under(4.3, -2.1).unwrap();
    assert!(y.abs() < 1e-4 && normal.abs_diff_eq(Vec3::Y, 1e-4));
    assert!(world.under(5.2, 0.0).is_none(), "past its scaled edge");

    let physics = world.physics();
    let sphere = CastShape::Sphere { radius: 0.5 };
    let sweep = |filter: QueryFilter| {
        let from = Vec3::new(1.1, 3.0, 0.7);
        physics
            .cast_shape_filtered(sphere, from, Quat::IDENTITY, Vec3::NEG_Y, 9.0, &filter)
            .unwrap()
    };
    let hit = sweep(QueryFilter::new()).unwrap();
    assert_eq!(hit.entity, floor);
    assert!((hit.distance - 2.5).abs() < 1e-3, "{hit:?}");
    assert!(hit.normal.abs_diff_eq(Vec3::Y, 1e-3), "{hit:?}");
    assert!(sweep(QueryFilter::new().mask(2)).is_some());
    assert!(sweep(QueryFilter::new().mask(1)).is_none());
    assert!(sweep(QueryFilter::new().exclude(&[floor])).is_none());

    let blast = |y: f32| {
        physics
            .overlap_shape(sphere, Vec3::Y * y, Quat::IDENTITY, &QueryFilter::new())
            .unwrap()
    };
    let found = blast(0.3);
    assert_eq!(found.len(), 1);
    assert!((found[0].distance - 0.3).abs() < 1e-4, "{found:?}");
    assert!(blast(0.6).is_empty());
}

#[test]
fn it_is_scaled_mirrored_turned_and_moved_with_its_entity() {
    let mut world = World::new("transform");
    // A ramp from (0, 0) up to (1, 1) along +X, a metre wide.
    let ramp = world.store(
        &[
            [0.0, 0.0, 0.0],
            [1.0, 1.0, 0.0],
            [1.0, 1.0, 1.0],
            [0.0, 0.0, 1.0],
        ],
        &[0, 2, 1, 0, 3, 2],
    );
    // 4 m long, 2 m high.
    world.fixed(ramp, scaled(Vec3::new(4.0, 2.0, 1.0)));
    // Mirrored along X: up toward -X, and its top still its front.
    let mirrored = Transform {
        position: Vec3::Z * 10.0,
        scale: Vec3::new(-4.0, 2.0, 1.0),
        ..Transform::default()
    };
    world.fixed(ramp, mirrored);
    // A quarter turn about +Y: up toward -Z. Raised by its offset.
    let mut raised = Collider::new(ramp);
    raised.offset = Vec3::Y * 3.0;
    let turned = Transform {
        position: Vec3::X * 20.0,
        rotation: Quat::from_rotation_y(std::f32::consts::FRAC_PI_2),
        ..Transform::default()
    };
    let turned = world.body(BodyType::Fixed, raised, turned);
    world.sim.step().unwrap();
    let height = |world: &World, x, z| world.under(x, z).map(|(y, _)| (y * 1e3).round() / 1e3);
    assert_eq!(height(&world, 1.0, 0.5), Some(0.5));
    assert_eq!(height(&world, 3.0, 0.5), Some(1.5));
    assert_eq!(height(&world, -3.0, 10.5), Some(1.5));
    assert_eq!(height(&world, 1.0, 10.5), None);
    assert_eq!(height(&world, 20.5, -0.25), Some(3.25));

    // A ball dropped on the mirrored one is held up by it.
    let ball = Collider::new(ColliderShape::Sphere { radius: 0.2 });
    let ball = world.body(
        BodyType::Dynamic,
        ball,
        Transform::from_position(Vec3::new(-2.0, 1.6, 10.5)),
    );
    world.sim.run(20).unwrap();
    assert!(world.at(ball).y > 0.5, "{}", world.at(ball));

    // Scaled while it stands: the collider follows.
    world.sim.world.get::<&mut Transform>(turned).unwrap().scale = Vec3::splat(2.0);
    world.sim.step().unwrap();
    assert_eq!(height(&world, 21.5, -1.5), Some(4.5));
    // And its other fields change without its mesh being read again.
    std::fs::remove_dir_all(&world.dir).unwrap();
    world
        .sim
        .world
        .get::<&mut Collider>(turned)
        .unwrap()
        .friction = 0.9;
    world.sim.step().unwrap();
    assert_eq!(height(&world, 21.5, -1.5), Some(4.5));
}

#[test]
fn bodies_rest_slide_and_bounce_on_it() {
    let mut world = World::new("bodies");
    let floor = world.floor();
    let mut bouncy = Collider::new(floor);
    bouncy.restitution = 1.0;
    bouncy.friction = 0.0;
    world.body(BodyType::Fixed, bouncy, scaled(Vec3::new(10.0, 1.0, 10.0)));
    let cube = ColliderShape::Box {
        half_extents: Vec3::splat(0.25),
    };
    let crate_ = world.body(
        BodyType::Dynamic,
        Collider::new(cube),
        Transform::from_position(Vec3::new(0.1, 0.26, 0.1)),
    );
    let mut ball = Collider::new(ColliderShape::Sphere { radius: 0.2 });
    ball.restitution = 1.0;
    let ball = world.body(
        BodyType::Dynamic,
        ball,
        Transform::from_position(Vec3::new(3.0, 2.2, 3.0)),
    );
    // Without friction a puck crosses every seam at one speed and height.
    let mut ice = Collider::new(cube);
    ice.friction = 0.0;
    let puck = world.body(
        BodyType::Dynamic,
        ice,
        Transform::from_position(Vec3::new(-8.0, 0.25, -3.1)),
    );
    let slide = InitialVelocity::linear(Vec3::X * 5.0);
    world.sim.world.insert_one(puck, slide).unwrap();

    let (mut lowest, mut rebound) = (f32::MAX, 0.0_f32);
    let (mut lifted, mut turned) = (0.0_f32, 0.0_f32);
    for _ in 0..120 {
        world.sim.step().unwrap();
        let y = world.at(ball).y;
        lowest = lowest.min(y);
        if lowest < 0.5 {
            rebound = rebound.max(y);
        }
        let transform = *world.sim.world.get::<&Transform>(puck).unwrap();
        lifted = lifted.max((transform.position.y - 0.25).abs());
        turned = turned.max(transform.rotation.angle_between(Quat::IDENTITY));
    }
    assert!(lowest > 0.1, "{lowest}");
    assert!(rebound > 1.6, "{rebound}");
    assert!((world.at(crate_).y - 0.25).abs() < 0.02);
    assert!(lifted < 0.01 && turned < 0.02, "{lifted} {turned}");
    assert!((world.at(puck).x - 2.0).abs() < 0.3, "{}", world.at(puck));
}

#[test]
fn what_is_not_a_surface_is_refused_by_name() {
    let corner = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]];
    let at = Transform::default;

    let mut world = World::new("empty");
    let empty = world.store(&[], &[]);
    world.fixed(empty, at());
    let (code, message) = world.fails();
    assert_eq!(code, "PHYSICS_INVALID_COLLIDER");
    assert!(message.contains("no triangle with any area"), "{message}");

    let mut world = World::new("slivers");
    // A point, a line, and one vertex twice.
    let line = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [2.0, 0.0, 0.0]];
    let slivers = world.store(&line, &[0, 0, 0, 0, 1, 2, 1, 1, 2]);
    world.fixed(slivers, at());
    assert_eq!(world.fails().0, "PHYSICS_INVALID_COLLIDER");

    // One good triangle among them is enough.
    let mut world = World::new("one_good");
    let good = world.store(&corner, &[0, 0, 1, 0, 2, 1]);
    world.fixed(good, at());
    world.sim.step().unwrap();
    assert!(world.under(0.2, 0.2).is_some());

    let mut world = World::new("lines");
    let lines = world.store(&corner, &[0, 1]);
    world.fixed(lines, at());
    let (code, message) = world.fails();
    assert_eq!(code, "PHYSICS_INVALID_COLLIDER");
    assert!(message.contains("isn't made of triangles"), "{message}");

    for (name, scale) in [
        ("flat", Vec3::new(0.0, 1.0, 1.0)),
        ("nan", Vec3::new(1.0, f32::NAN, 1.0)),
    ] {
        let mut world = World::new(name);
        let mesh = world.store(&corner, &[0, 2, 1]);
        world.fixed(mesh, scaled(scale));
        assert_eq!(world.fails().0, "PHYSICS_INVALID_COLLIDER", "{name}");
    }

    let mut world = World::new("moving");
    let mesh = world.store(&corner, &[0, 2, 1]);
    world.body(BodyType::Dynamic, Collider::new(mesh), at());
    let (code, message) = world.fails();
    assert_eq!(code, "PHYSICS_INVALID_COLLIDER");
    assert!(message.contains("needs a fixed body"), "{message}");

    let mut world = World::new("missing");
    let mesh = "ab".repeat(32).parse().unwrap();
    world.fixed(ColliderShape::Mesh { mesh }, at());
    let (code, message) = world.fails();
    assert_eq!(code, "ASSET_NOT_FOUND");
    assert!(message.contains("mesh collider"), "{message}");

    let mut world = World::new("storeless");
    let mesh = world.store(&corner, &[0, 2, 1]);
    world.sim.resources.remove::<AssetsDir>();
    world.fixed(mesh, at());
    assert_eq!(world.fails().0, "PHYSICS_NO_ASSET_STORE");
}

/// A mesh stored before ADR-0084 isn't checked when it's decoded, so its
/// collider is: a vertex it doesn't have is an error, not a panic.
#[test]
fn an_old_mesh_naming_a_vertex_it_lacks_is_refused() {
    let mut world = World::new("old");
    // bincode's `MeshData`: each list its length (u64), then its items.
    let mut bytes = Vec::new();
    bytes.extend(1u64.to_le_bytes());
    bytes.extend([0u8; 12]);
    bytes.extend(1u64.to_le_bytes());
    bytes.extend([0u8; 12]);
    bytes.extend(1u64.to_le_bytes());
    bytes.extend([0u8; 8]);
    bytes.extend(3u64.to_le_bytes());
    for i in [0u32, 1, 7] {
        bytes.extend(i.to_le_bytes());
    }
    let hash = AssetStore::new(&world.dir).put(&bytes).unwrap();
    let mesh = hash.parse().unwrap();
    world.fixed(ColliderShape::Mesh { mesh }, Transform::default());
    let (code, message) = world.fails();
    assert_eq!(code, "PHYSICS_INVALID_COLLIDER");
    assert!(message.contains("names vertex 1 of 1"), "{message}");
}

/// Thrown at it, a small body isn't through it before it's noticed, a mesh
/// being a surface with nothing behind it.
#[test]
fn what_is_thrown_at_it_hard_does_not_go_through() {
    for (radius, speed) in [(0.05, 20.0), (0.05, 40.0), (0.2, 40.0)] {
        for start in [1.0, 1.1, 1.17] {
            let mut world = World::new("thrown");
            let floor = world.floor();
            world.fixed(floor, scaled(Vec3::new(5.0, 1.0, 5.0)));
            let ball = world.throw(radius, Vec3::Y * start, Vec3::Y * -speed);
            world.sim.run(60).unwrap();
            let y = world.at(ball).y;
            assert!((y - radius).abs() < 1e-3, "{radius} {speed} {start}: {y}");
        }
    }
}

/// A triangle holds dynamic bodies up on the side it's drawn from only:
/// from behind they go through, while rays and sweeps meet both sides.
#[test]
fn from_behind_bodies_go_through_and_queries_do_not() {
    let mut world = World::new("behind");
    let floor = world.floor();
    world.fixed(floor, scaled(Vec3::new(5.0, 1.0, 5.0)));
    let ball = world.throw(0.2, Vec3::Y * -1.0, Vec3::Y * 6.0);
    world.sim.run(40).unwrap();
    assert!(world.at(ball).y > 0.7, "{}", world.at(ball));
    world.sim.run(80).unwrap();
    assert!((world.at(ball).y - 0.2).abs() < 1e-3, "{}", world.at(ball));

    let filter = QueryFilter::new();
    let from = Vec3::new(1.1, -3.0, 0.7);
    let ray = world
        .physics()
        .cast_ray_filtered(from, Vec3::Y, 9.0, &filter);
    let ray = ray.unwrap().unwrap();
    assert!((ray.distance - 3.0).abs() < 1e-3, "{ray:?}");
    assert!(ray.normal.abs_diff_eq(Vec3::NEG_Y, 1e-3), "{ray:?}");
    let sphere = CastShape::Sphere { radius: 0.5 };
    let sweep =
        world
            .physics()
            .cast_shape_filtered(sphere, from, Quat::IDENTITY, Vec3::Y, 9.0, &filter);
    let sweep = sweep.unwrap().unwrap();
    assert!((sweep.distance - 2.5).abs() < 1e-3, "{sweep:?}");
}
