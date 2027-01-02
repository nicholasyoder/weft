//! A ray can't slip between a terrain's triangles (ADR-0131).

use engine_assets::{AssetStore, Heightmap, TerrainGrid};
use engine_core::sim::Sim;
use engine_core::{AssetsDir, Terrain, Transform};
use engine_physics::{
    BodyType, Collider, ColliderShape, PhysicsState, QueryFilter, RaycastHit, RigidBody,
};
use glam::{Quat, Vec3};
use rand::{Rng, SeedableRng};

const SAMPLES: u32 = 101;
/// Not a whole number of metres a cell, so grid lines round.
const SIZE: [f32; 2] = [142.0, 139.0];

struct Scratch(std::path::PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Ground {
    sim: Sim,
    entity: hecs::Entity,
    grid: TerrainGrid,
    place: Transform,
    _dir: Scratch,
}

fn fixed() -> RigidBody {
    RigidBody {
        body_type: BodyType::Fixed,
        linear_damping: 0.0,
        angular_damping: 0.0,
    }
}

/// Rough ground, 0 to 9 m high, at `place`.
fn ground(name: &str, place: Transform) -> Ground {
    let dir = std::env::temp_dir().join(format!("weft-terrain-rays-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut rng = rand_chacha::ChaCha8Rng::seed_from_u64(7);
    let map = Heightmap {
        width: SAMPLES,
        depth: SAMPLES,
        samples: (0..SAMPLES * SAMPLES)
            .map(|i| {
                let (c, r) = ((i % SAMPLES) as f32, (i / SAMPLES) as f32);
                let hills = 0.5 + 0.25 * (c * 0.13).sin() + 0.2 * (r * 0.17).cos();
                (hills * 60_000.0) as u16 + rng.gen_range(0..3_000)
            })
            .collect(),
    };
    let store = AssetStore::new(&dir);
    let hash = store.put(&map.encode_png().unwrap()).unwrap();
    let terrain: Terrain = serde_json::from_value(serde_json::json!({
        "heightmap": hash, "size": SIZE, "height_range": [0.0, 9.0], "layers": [{}],
    }))
    .unwrap();
    let grid = TerrainGrid::new(&map, terrain.size, terrain.height_range);
    let mut sim = Sim::new(0, 1.0 / 60.0);
    sim.resources.insert(AssetsDir(dir.clone()));
    sim.scheduler_mut()
        .add_system("physics", engine_physics::physics_step);
    let entity = sim.world.spawn((
        place,
        fixed(),
        Collider::new(ColliderShape::Terrain {}),
        terrain,
    ));
    sim.step().unwrap();
    Ground {
        sim,
        entity,
        grid,
        place,
        _dir: Scratch(dir),
    }
}

impl Ground {
    fn cast(&self, from: Vec3, way: Vec3, far: f32) -> Option<RaycastHit> {
        let physics = self.sim.resources.required::<PhysicsState>();
        let filtered = physics
            .cast_ray_filtered(from, way, far, &QueryFilter::new())
            .unwrap();
        let plain = physics.cast_ray(from, way.normalize(), far, None).unwrap();
        assert_eq!(filtered.is_some(), plain.is_some(), "{from} {way}");
        filtered
    }

    /// Straight down, and up from below, at a point of the terrain's own.
    fn hit_both_ways(&self, x: f32, z: f32) {
        let up = self.place.rotation * Vec3::Y;
        let on = |y| self.place.position + self.place.rotation * Vec3::new(x, y, z);
        let height = self.grid.height_at(x, z);
        for (from, way) in [(on(40.0), -up), (on(-40.0), up)] {
            let hit = self
                .cast(from, way, 100.0)
                .unwrap_or_else(|| panic!("through the ground at ({x}, {z}) going {way}"));
            assert_eq!(hit.entity, self.entity);
            let off = (hit.point - on(height)).length();
            assert!(off < 2e-3, "({x}, {z}) going {way}: {off} m off");
            assert!(hit.normal.dot(way) < 0.0, "{}", hit.normal);
        }
    }
}

/// Every vertex, the middle and a third of every edge, and along every
/// diagonal, the border included.
fn all_along_the_grid(ground: &Ground) {
    let cells = SAMPLES - 1;
    let line = |size: f32, at: f32| size * (at / cells as f32 - 0.5);
    let point = |c: f32, r: f32| (line(SIZE[0], c), line(SIZE[1], r));
    for row in 0..SAMPLES {
        for column in 0..SAMPLES {
            let (c, r) = (column as f32, row as f32);
            let mut points = vec![(c, r)];
            for part in [1.0 / 3.0, 0.5] {
                points.push((c + part, r));
                points.push((c, r + part));
                points.push((c + part, r + 1.0 - part));
            }
            for (c, r) in points {
                if c <= cells as f32 && r <= cells as f32 {
                    let (x, z) = point(c, r);
                    ground.hit_both_ways(x, z);
                }
            }
        }
    }
}

#[test]
fn rays_straight_down_the_grids_own_lines_all_hit() {
    all_along_the_grid(&ground("centred", Transform::default()));
}

#[test]
fn and_on_a_terrain_moved_and_turned() {
    let place = Transform {
        position: Vec3::new(33.3, -2.7, 71.9),
        rotation: Quat::from_rotation_y(0.7),
        scale: Vec3::ONE,
    };
    all_along_the_grid(&ground("turned", place));
}

/// A town's 0.1 m grid of places, as its audit found the holes.
#[test]
fn and_at_round_numbers_all_over_it() {
    let ground = ground("round", Transform::default());
    for i in -700..=700 {
        for j in (-690..=690).step_by(23) {
            ground.hit_both_ways(i as f32 * 0.1, j as f32 * 0.1);
        }
    }
    ground.hit_both_ways(14.5, -14.2);
}

/// A slanting ray's hit is on the surface, and nothing of the surface is
/// over the ray before it.
#[test]
fn slanting_rays_hit_the_first_ground_they_meet() {
    let ground = ground("slanted", Transform::default());
    let mut rng = rand_chacha::ChaCha8Rng::seed_from_u64(3);
    let mut hits = 0;
    for n in 0..3_000 {
        let from = Vec3::new(
            rng.gen_range(-60.0..60.0),
            rng.gen_range(9.5..20.0),
            rng.gen_range(-60.0..60.0),
        );
        // Along the grid's own axes and diagonal too.
        let way = match n % 4 {
            0 => Vec3::new(1.0, -0.2, 0.0),
            1 => Vec3::new(0.0, -0.2, -1.0),
            _ => Vec3::new(
                rng.gen_range(-1.0..1.0),
                rng.gen_range(-0.6..-0.02),
                rng.gen_range(-1.0..1.0),
            ),
        }
        .normalize();
        let hit = ground.cast(from, way, 300.0);
        let over = |t: f32| {
            let p = from + way * t;
            let inside = p.x.abs() <= SIZE[0] / 2.0 && p.z.abs() <= SIZE[1] / 2.0;
            inside.then(|| p.y - ground.grid.height_at(p.x, p.z))
        };
        let end = hit.map_or(300.0, |hit| hit.distance);
        let mut t = 0.0;
        while t < end - 0.01 {
            assert!(
                over(t).is_none_or(|h| h > -1e-3),
                "{from} {way}: under at {t} of {end}"
            );
            t += 0.25;
        }
        if let Some(hit) = hit {
            hits += 1;
            assert!(
                over(hit.distance).is_none_or(|h| h.abs() < 2e-3),
                "{from} {way}"
            );
        }
    }
    assert!(hits > 1_500, "{hits}");
}

#[test]
fn what_should_miss_still_misses() {
    let ground = ground("misses", Transform::default());
    let (x, z) = (SIZE[0] / 2.0, SIZE[1] / 2.0);
    for (x, z) in [
        (x + 0.01, 0.0),
        (-x - 0.01, 3.0),
        (0.0, z + 0.01),
        (5.0, -z - 0.01),
    ] {
        assert_eq!(ground.cast(Vec3::new(x, 40.0, z), Vec3::NEG_Y, 100.0), None);
    }
    let high = Vec3::new(0.0, 40.0, 0.0);
    assert_eq!(ground.cast(high, Vec3::NEG_Y, 20.0), None, "too short");
    assert_eq!(ground.cast(high, Vec3::Y, 100.0), None, "the other way");
    assert_eq!(ground.cast(high, Vec3::X, 500.0), None, "over it");
}

/// What stands on the ground is hit before it, the ground before what's
/// under it, and a filter that leaves the ground out goes through it.
#[test]
fn a_terrain_takes_its_turn_among_other_things() {
    let mut ground = ground("among", Transform::default());
    let cube = |half| {
        Collider::new(ColliderShape::Box {
            half_extents: Vec3::splat(half),
        })
    };
    let mut spawn = |y| {
        let at = Transform::from_position(Vec3::new(0.0, y, 0.0));
        ground.sim.world.spawn((at, fixed(), cube(0.5)))
    };
    let (over, under) = (spawn(20.0), spawn(-20.0));
    ground.sim.step().unwrap();
    let from = Vec3::new(0.0, 40.0, 0.0);
    let hits = |exclude: &[hecs::Entity]| {
        let physics = ground.sim.resources.required::<PhysicsState>();
        let filter = QueryFilter::new().exclude(exclude);
        let hit = physics.cast_ray_filtered(from, Vec3::NEG_Y, 100.0, &filter);
        hit.unwrap().map(|hit| hit.entity)
    };
    assert_eq!(hits(&[]), Some(over));
    assert_eq!(hits(&[over]), Some(ground.entity));
    assert_eq!(hits(&[over, ground.entity]), Some(under));

    ground.sim.world.despawn(ground.entity).unwrap();
    ground.sim.step().unwrap();
    let physics = ground.sim.resources.required::<PhysicsState>();
    let filter = [over];
    let hit = physics
        .cast_ray_filtered(
            from,
            Vec3::NEG_Y,
            100.0,
            &QueryFilter::new().exclude(&filter),
        )
        .unwrap();
    assert_eq!(hit.unwrap().entity, under, "a despawned terrain is gone");
}
