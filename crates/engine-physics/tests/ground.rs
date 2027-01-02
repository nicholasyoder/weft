//! What the ground is at a point (ADR-0101), over made-up terrains whose
//! masks are plain regions: which layer shows, its share, its surface, and
//! that moved, turned, stacked and edited terrains answer for themselves.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use engine_assets::{AssetStore, Heightmap};
use engine_core::{AssetsDir, Resources, SceneName, Terrain, Transform};
use engine_physics::{ground_at, Ground};
use glam::{Quat, Vec3};
use serde_json::json;

struct Rig {
    world: hecs::World,
    resources: Resources,
    store: AssetStore,
    dir: PathBuf,
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Rig {
    fn new() -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("weft-ground-{}-{n}", std::process::id()));
        let mut resources = Resources::default();
        resources.insert(AssetsDir(dir.clone()));
        Self {
            world: hecs::World::new(),
            resources,
            store: AssetStore::new(&dir),
            dir,
        }
    }

    /// A `side` x `side` gray image, `value` (0 to 1) at each (column, row).
    fn image(&self, side: u32, value: impl Fn(u32, u32) -> f32) -> String {
        let samples = (0..side)
            .flat_map(|r| (0..side).map(move |c| (c, r)))
            .map(|(c, r)| (value(c, r) * 65535.0).round() as u16)
            .collect();
        let map = Heightmap {
            width: side,
            depth: side,
            samples,
        };
        self.store.put(&map.encode_png().unwrap()).unwrap()
    }

    /// 40 m x 20 m, rising 0 to 4 m along +x. Over `soil`: `grass` on the
    /// east half (x > 0), a nameless layer on the south half of that
    /// (z > 0), and `stone` in the north-west corner.
    fn terrain(&self) -> Terrain {
        let east = self.image(16, |c, _| f32::from(c >= 8));
        let south_east = self.image(16, |c, r| f32::from(c >= 8 && r >= 8));
        let corner = self.image(16, |c, r| f32::from(c < 4 && r < 4));
        serde_json::from_value(json!({
            "heightmap": self.image(5, |c, _| c as f32 / 4.0),
            "size": [40.0, 20.0],
            "height_range": [0.0, 4.0],
            "layers": [
                { "surface": "soil" },
                { "surface": "grass", "mask": east },
                { "mask": south_east },
                { "surface": "stone", "mask": corner, "height_blend": 0.0 },
            ],
        }))
        .unwrap()
    }

    fn at(&mut self, x: f32, z: f32) -> Option<Ground> {
        ground_at(&self.world, &mut self.resources, x, z).unwrap()
    }
}

#[test]
fn a_point_is_the_layer_painted_there_at_the_terrains_height() {
    let mut rig = Rig::new();
    let terrain = rig.terrain();
    let entity = rig.world.spawn((terrain, Transform::default()));
    for (x, z, layer, surface) in [
        (-5.0, 5.0, 0, Some("soil")),
        (-5.0, -5.0, 0, Some("soil")),
        (10.0, -5.0, 1, Some("grass")),
        (10.0, 5.0, 2, None),
        (-16.0, -8.0, 3, Some("stone")),
        // The very corners.
        (-20.0, -10.0, 3, Some("stone")),
        (20.0, 10.0, 2, None),
    ] {
        let ground = rig.at(x, z).unwrap();
        assert_eq!(ground.entity, entity);
        assert_eq!(ground.layer, layer, "at {x}, {z}: {ground:?}");
        assert_eq!(ground.surface.as_deref(), surface);
        let mut want = vec![0.0; 4];
        want[layer] = 1.0;
        assert_eq!(ground.weights, want, "at {x}, {z}");
        let height = (x + 20.0) / 40.0 * 4.0;
        assert!((ground.height - height).abs() < 1e-3, "{ground:?}");
        let normal = Vec3::new(-0.1, 1.0, 0.0).normalize();
        assert!(ground.normal.distance(normal) < 1e-3, "{ground:?}");
    }
    for (x, z) in [(20.1, 0.0), (0.0, -10.1), (f32::NAN, 0.0)] {
        assert_eq!(rig.at(x, z), None, "at {x}, {z}");
    }
}

/// Across an edge the shares always sum to 1, go one way only, and turn
/// over where the mask is a half.
#[test]
fn an_edges_shares_cross_where_the_mask_is_a_half() {
    let mut rig = Rig::new();
    let terrain = rig.terrain();
    rig.world.spawn((terrain, Transform::default()));
    let mut before = 0.0;
    for i in 0..=200 {
        let x = -2.01 + i as f32 * 0.02;
        let ground = rig.at(x, -5.0).unwrap();
        assert!((ground.weights.iter().sum::<f32>() - 1.0).abs() < 1e-5);
        let grass = ground.weights[1];
        assert!(grass >= before - 1e-6, "{grass} after {before} at {x}");
        before = grass;
        let want = if x < 0.0 { "soil" } else { "grass" };
        assert_eq!(ground.surface.as_deref(), Some(want), "at {x}");
    }
    assert!(before > 0.999, "{before}");
}

/// Two layers of one surface are that surface where neither alone is most.
#[test]
fn layers_that_share_a_surface_add_up() {
    let mut rig = Rig::new();
    let mut terrain = rig.terrain();
    terrain.layers.truncate(3);
    // Half and half, then a little under half over both.
    for (layer, share, surface) in [(1, 0.5, "soil"), (2, 0.45, "stone")] {
        terrain.layers[layer].mask = Some(rig.image(4, |_, _| share));
        terrain.layers[layer].surface = Some(surface.into());
        terrain.layers[layer].height_blend = 0.0;
    }
    rig.world.spawn((terrain, Transform::default()));
    let ground = rig.at(0.0, 0.0).unwrap();
    assert_eq!(ground.layer, 2, "{ground:?}");
    assert_eq!(ground.surface.as_deref(), Some("soil"), "{ground:?}");
}

#[test]
fn a_moved_and_turned_terrain_and_the_highest_of_two_are_the_ground() {
    let mut rig = Rig::new();
    let turned = Transform {
        position: Vec3::new(100.0, 7.0, -50.0),
        rotation: Quat::from_rotation_y(std::f32::consts::FRAC_PI_2),
        ..Transform::default()
    };
    let terrain = rig.terrain();
    rig.world.spawn((terrain.clone(), turned));
    for (local, surface) in [
        (Vec3::new(10.0, 0.0, -5.0), Some("grass")),
        (Vec3::new(-16.0, 0.0, -8.0), Some("stone")),
        (Vec3::new(-5.0, 0.0, 5.0), Some("soil")),
    ] {
        let at = turned.position + turned.rotation * local;
        let ground = rig.at(at.x, at.z).unwrap();
        assert_eq!(ground.surface.as_deref(), surface, "{ground:?}");
        assert!((ground.height - (7.0 + (local.x + 20.0) * 0.1)).abs() < 1e-3);
        let normal = turned.rotation * Vec3::new(-0.1, 1.0, 0.0).normalize();
        assert!(ground.normal.distance(normal) < 1e-3);
    }
    assert_eq!(rig.at(0.0, 0.0), None);

    let mut deck = terrain;
    deck.layers.truncate(1);
    let over = Transform::from_position(Vec3::new(100.0, 20.0, -50.0));
    let over = rig.world.spawn((deck, over));
    assert_eq!(rig.at(100.0, -50.0).unwrap().entity, over);
    rig.world.get::<&mut Transform>(over).unwrap().position.y = -20.0;
    assert_ne!(rig.at(100.0, -50.0).unwrap().entity, over);
}

/// What's kept between calls follows an edit to the terrain at once.
#[test]
fn an_edited_terrain_answers_as_edited() {
    let mut rig = Rig::new();
    let terrain = rig.terrain();
    let everywhere = rig.image(4, |_, _| 1.0);
    let entity = rig.world.spawn((terrain, Transform::default()));
    let before = rig.at(-5.0, 5.0).unwrap();
    assert_eq!(before.surface.as_deref(), Some("soil"));
    {
        let mut terrain = rig.world.get::<&mut Terrain>(entity).unwrap();
        terrain.layers[1].mask = Some(everywhere);
        terrain.height_range = [10.0, 10.5];
    }
    let after = rig.at(-5.0, 5.0).unwrap();
    assert_eq!(after.surface.as_deref(), Some("grass"));
    assert!((10.0..10.5).contains(&after.height), "{after:?}");
}

#[test]
fn a_terrain_that_cant_be_read_fails_naming_it() {
    let mut rig = Rig::new();
    let terrain = rig.terrain();
    let missing = "ab".repeat(32);
    type Edit = fn(&mut Terrain, &mut Transform, &str);
    let cases: [(Edit, &str); 3] = [
        (
            |t, _, hash| t.heightmap = hash.to_string(),
            "ASSET_NOT_FOUND",
        ),
        (
            |t, _, hash| t.layers[1].mask = Some(hash.to_string()),
            "ASSET_NOT_FOUND",
        ),
        (
            |_, at, _| at.scale = Vec3::splat(2.0),
            "PHYSICS_INVALID_COLLIDER",
        ),
    ];
    for (edit, code) in cases {
        let (mut terrain, mut at) = (terrain.clone(), Transform::default());
        edit(&mut terrain, &mut at, &missing);
        rig.world.clear();
        rig.world.spawn((SceneName("hill".into()), terrain, at));
        let error = ground_at(&rig.world, &mut rig.resources, 0.0, 0.0).unwrap_err();
        assert_eq!(error.code(), code, "{error}");
        assert!(error.to_string().contains("hill"), "{error}");
    }

    rig.world.clear();
    assert_eq!(rig.at(0.0, 0.0), None);
    let hill = (SceneName("hill".into()), terrain, Transform::default());
    rig.world.spawn(hill);
    let error = ground_at(&rig.world, &mut Resources::default(), 0.0, 0.0).unwrap_err();
    assert_eq!(error.code(), "PHYSICS_NO_ASSET_STORE");
}

/// What fire goes round (ADR-0130) of a terrain: its triangles in the box
/// asked about, where they are in the world.
#[test]
fn a_terrains_triangles_near_a_fire_are_on_it() {
    let mut rig = Rig::new();
    let turn = Quat::from_rotation_y(0.5);
    let middle = Vec3::new(3.0, 1.0, -2.0);
    let body = json!({ "body_type": "fixed" });
    let collider = json!({ "shape": { "kind": "terrain" } });
    rig.world.spawn((
        Transform {
            position: middle,
            rotation: turn,
            ..Transform::default()
        },
        rig.terrain(),
        serde_json::from_value::<engine_physics::RigidBody>(body).unwrap(),
        serde_json::from_value::<engine_physics::Collider>(collider).unwrap(),
    ));
    let mut rng = engine_core::rng::seeded(1);
    engine_physics::physics_sync(&mut engine_core::scheduler::SystemArgs {
        world: &mut rig.world,
        rng: &mut rng,
        resources: &mut rig.resources,
        dt: 1.0 / 60.0,
        tick: 0,
    })
    .unwrap();
    let physics = rig.resources.get::<engine_physics::PhysicsState>().unwrap();
    let (low, high) = (middle - 2.0, middle + 5.0);
    let found = physics.fixed_solids(low, high);
    assert!(!found.is_empty() && found.len() < 32, "{}", found.len());
    for solid in found {
        let engine_core::FireSolid::Triangle(corners) = solid else {
            panic!("{solid:?}");
        };
        for p in corners {
            let q = turn.inverse() * (p - middle);
            assert!((q.y - (q.x + 20.0) / 10.0).abs() < 1e-3, "{p} {q}");
        }
    }
    assert!(physics
        .fixed_solids(Vec3::splat(80.0), Vec3::splat(90.0))
        .is_empty());
}

#[test]
fn surface_of_reads_tagged_colliders_and_falls_back_to_terrain_layers() {
    let mut rig = Rig::new();
    let terrain_entity = rig.world.spawn((
        rig.terrain(),
        Transform::default(),
        engine_physics::RigidBody {
            body_type: engine_physics::BodyType::Fixed,
            linear_damping: 0.0,
            angular_damping: 0.0,
        },
        engine_physics::Collider::new(engine_physics::ColliderShape::Terrain {}),
    ));
    let wood_floor = rig.world.spawn((
        Transform::default(),
        engine_physics::RigidBody {
            body_type: engine_physics::BodyType::Fixed,
            linear_damping: 0.0,
            angular_damping: 0.0,
        },
        engine_physics::Collider::new(engine_physics::ColliderShape::Box {
            half_extents: Vec3::new(2.0, 0.1, 2.0),
        })
        .with_surface("wood"),
    ));
    let untagged = rig.world.spawn((
        Transform::default(),
        engine_physics::RigidBody {
            body_type: engine_physics::BodyType::Fixed,
            linear_damping: 0.0,
            angular_damping: 0.0,
        },
        engine_physics::Collider::new(engine_physics::ColliderShape::Box {
            half_extents: Vec3::new(1.0, 1.0, 1.0),
        }),
    ));

    assert_eq!(
        engine_physics::surface_of(&rig.world, &mut rig.resources, wood_floor, Vec3::ZERO)
            .unwrap()
            .as_deref(),
        Some("wood")
    );
    assert_eq!(
        engine_physics::surface_of(&rig.world, &mut rig.resources, untagged, Vec3::ZERO).unwrap(),
        None
    );
    assert_eq!(
        engine_physics::surface_of(
            &rig.world,
            &mut rig.resources,
            terrain_entity,
            Vec3::new(10.0, 0.0, -5.0),
        )
        .unwrap()
        .as_deref(),
        Some("grass")
    );
    assert_eq!(
        engine_physics::surface_of(
            &rig.world,
            &mut rig.resources,
            terrain_entity,
            Vec3::new(-5.0, 0.0, 5.0),
        )
        .unwrap()
        .as_deref(),
        Some("soil")
    );
}

#[test]
fn character_move_reports_ground_entity_across_surfaces_steps_jumps_and_despawn() {
    use engine_core::sim::Sim;
    use engine_physics::{
        physics_step, physics_sync, surface_of, BodyType, CharacterSettings, Collider,
        ColliderShape, PhysicsState, RigidBody,
    };

    let mut sim = Sim::new(1, 1.0 / 60.0);
    sim.scheduler_mut()
        .add_tick_start("physics", physics_sync)
        .add_system("physics", physics_step);

    let fixed = RigidBody {
        body_type: BodyType::Fixed,
        linear_damping: 0.0,
        angular_damping: 0.0,
    };
    let concrete = sim.world.spawn((
        Transform::from_position(Vec3::new(0.0, -0.5, 0.0)),
        fixed,
        Collider::new(ColliderShape::Box {
            half_extents: Vec3::new(3.0, 0.5, 3.0),
        })
        .with_surface("concrete"),
    ));
    let wood_porch = sim.world.spawn((
        Transform::from_position(Vec3::new(6.0, -0.35, 0.0)),
        fixed,
        Collider::new(ColliderShape::Box {
            half_extents: Vec3::new(3.0, 0.5, 3.0),
        })
        .with_surface("wood"),
    ));
    let player = sim.world.spawn((
        Transform::from_position(Vec3::new(0.0, 0.95, 0.0)),
        RigidBody {
            body_type: BodyType::KinematicPositionBased,
            linear_damping: 0.0,
            angular_damping: 0.0,
        },
        Collider::new(ColliderShape::Capsule {
            half_height: 0.6,
            radius: 0.3,
        }),
        CharacterSettings {
            step_height: 0.3,
            ..CharacterSettings::default()
        },
    ));
    sim.step().unwrap();

    // Settle onto the concrete pad, then rest on it (rests_on_ground branch).
    let mut last = None;
    for _ in 0..10 {
        last = Some(
            sim.resources
                .get_mut::<PhysicsState>()
                .unwrap()
                .move_character(player, Vec3::new(0.0, -0.05, 0.0))
                .unwrap(),
        );
        sim.step().unwrap();
    }
    let settled = last.unwrap();
    assert!(settled.grounded);
    assert_eq!(settled.ground, Some(concrete));
    assert_eq!(
        sim.resources
            .get::<PhysicsState>()
            .unwrap()
            .ground_entity(player),
        Some(concrete)
    );
    let pos = sim.world.get::<&Transform>(player).unwrap().position;
    assert_eq!(
        surface_of(&sim.world, &mut sim.resources, concrete, pos)
            .unwrap()
            .as_deref(),
        Some("concrete")
    );

    // Walk across and step up 0.15 m onto the wooden porch.
    for _ in 0..90 {
        sim.resources
            .get_mut::<PhysicsState>()
            .unwrap()
            .move_character(player, Vec3::new(0.06, -0.03, 0.0))
            .unwrap();
        sim.step().unwrap();
    }
    assert_eq!(
        sim.resources
            .get::<PhysicsState>()
            .unwrap()
            .ground_entity(player),
        Some(wood_porch)
    );

    // Jump straight up: airborne has no ground entity.
    let jump = sim
        .resources
        .get_mut::<PhysicsState>()
        .unwrap()
        .move_character(player, Vec3::new(0.0, 0.5, 0.0))
        .unwrap();
    assert!(!jump.grounded);
    assert_eq!(jump.ground, None);
    assert_eq!(
        sim.resources
            .get::<PhysicsState>()
            .unwrap()
            .ground_entity(player),
        None
    );
    sim.step().unwrap();

    // Land back on the wood porch, then despawn the porch: ground_entity clears.
    for _ in 0..25 {
        sim.resources
            .get_mut::<PhysicsState>()
            .unwrap()
            .move_character(player, Vec3::new(0.0, -0.05, 0.0))
            .unwrap();
        sim.step().unwrap();
    }
    assert_eq!(
        sim.resources
            .get::<PhysicsState>()
            .unwrap()
            .ground_entity(player),
        Some(wood_porch)
    );
    sim.world.despawn(wood_porch).unwrap();
    sim.step().unwrap();
    assert_eq!(
        sim.resources
            .get::<PhysicsState>()
            .unwrap()
            .ground_entity(player),
        None
    );
}
