//! A character on stairs people build (ADR-0131).

use engine_core::sim::Sim;
use engine_core::Transform;
use engine_physics::{
    BodyType, CharacterSettings, Collider, ColliderShape, PhysicsState, RigidBody,
};
use glam::Vec3;

const DT: f32 = 1.0 / 60.0;

fn body(body_type: BodyType) -> RigidBody {
    RigidBody {
        body_type,
        linear_damping: 0.0,
        angular_damping: 0.0,
    }
}

/// Steps up along +X from x = 0, each a solid block to the floor, the last
/// one 12 m deep.
struct Stairs {
    steps: usize,
    rise: f32,
    tread: f32,
}

impl Stairs {
    fn top(&self) -> f32 {
        self.steps as f32 * self.rise
    }

    /// The same surface as the blocks', risers and treads, two triangles
    /// each.
    fn mesh(&self, store: &std::path::Path) -> ColliderShape {
        let mut positions: Vec<[f32; 3]> = Vec::new();
        for i in 0..self.steps {
            let (x, y) = (self.tread * i as f32, self.rise * i as f32);
            let end = if i + 1 == self.steps {
                x + 12.0
            } else {
                x + self.tread
            };
            let top = y + self.rise;
            for ([ax, ay], [bx, by]) in [([x, y], [x, top]), ([x, top], [end, top])] {
                positions.extend([
                    [ax, ay, -12.0],
                    [ax, ay, 12.0],
                    [bx, by, 12.0],
                    [bx, by, -12.0],
                ]);
            }
        }
        let quads = positions.len() as u32 / 4;
        let mesh = engine_assets::mesh::MeshData {
            normals: vec![[0.0, 1.0, 0.0]; positions.len()],
            uvs: vec![[0.0, 0.0]; positions.len()],
            indices: (0..quads)
                .flat_map(|q| [0, 1, 2, 0, 2, 3].map(|i| q * 4 + i))
                .collect(),
            positions,
        };
        let bytes = engine_assets::mesh::encode(&mesh).unwrap();
        let hash = engine_assets::AssetStore::new(store).put(&bytes).unwrap();
        ColliderShape::Mesh {
            mesh: hash.parse().unwrap(),
        }
    }
}

struct Walk {
    sim: Sim,
    character: hecs::Entity,
    vertical: f32,
    /// The height of its centre, standing on the floor.
    standing: f32,
}

impl Walk {
    fn new(stairs: &Stairs, radius: f32, settings: CharacterSettings) -> Self {
        Self::on(stairs, None, radius, settings)
    }

    /// On `stairs` of boxes, or as one triangle mesh in the store `mesh`.
    fn on(
        stairs: &Stairs,
        mesh: Option<&std::path::Path>,
        radius: f32,
        settings: CharacterSettings,
    ) -> Self {
        let mut sim = Sim::new(1, DT);
        sim.scheduler_mut()
            .add_tick_start("physics", engine_physics::physics_sync);
        sim.scheduler_mut()
            .add_system("physics", engine_physics::physics_step);
        sim.world.spawn((
            Transform::default(),
            body(BodyType::Fixed),
            Collider::new(ColliderShape::HalfSpace {}),
        ));
        for i in 0..if mesh.is_some() { 0 } else { stairs.steps } {
            let last = i + 1 == stairs.steps;
            let deep = if last { 12.0 } else { stairs.tread };
            let high = stairs.rise * (i + 1) as f32;
            sim.world.spawn((
                Transform::from_position(Vec3::new(
                    stairs.tread * i as f32 + deep / 2.0,
                    high / 2.0,
                    0.0,
                )),
                body(BodyType::Fixed),
                Collider::new(ColliderShape::Box {
                    half_extents: Vec3::new(deep / 2.0, high / 2.0, 12.0),
                }),
            ));
        }
        if let Some(store) = mesh {
            sim.resources
                .insert(engine_core::AssetsDir(store.to_path_buf()));
            sim.world.spawn((
                Transform::default(),
                body(BodyType::Fixed),
                Collider::new(stairs.mesh(store)),
            ));
        }
        let character = sim.world.spawn((
            Transform::from_position(Vec3::new(-1.0, 0.95, 0.0)),
            body(BodyType::KinematicPositionBased),
            Collider::new(ColliderShape::Capsule {
                half_height: 0.9 - radius,
                radius,
            }),
            settings,
        ));
        sim.step().unwrap();
        let mut walk = Self {
            sim,
            character,
            vertical: 0.0,
            standing: 0.0,
        };
        for _ in 0..30 {
            walk.tick(Vec3::ZERO);
        }
        walk.standing = walk.at().y;
        walk
    }

    fn at(&self) -> Vec3 {
        self.sim
            .world
            .get::<&Transform>(self.character)
            .unwrap()
            .position
    }

    /// A tick at `velocity`, under gravity, as a controller drives it.
    fn tick(&mut self, velocity: Vec3) {
        self.vertical -= 9.81 * DT;
        let physics = self.sim.resources.get_mut::<PhysicsState>().unwrap();
        let moved = physics
            .move_character(self.character, (velocity + Vec3::Y * self.vertical) * DT)
            .unwrap();
        if moved.grounded {
            self.vertical = self.vertical.max(0.0);
        }
        self.sim.step().unwrap();
    }

    /// The height climbed after walking far enough to be past the top, the
    /// most it rose in a tick, and how many ticks it got nowhere in.
    fn climb(&mut self, stairs: &Stairs, velocity: Vec3) -> (f32, f32, usize) {
        let way = 1.0 + stairs.tread * stairs.steps as f32 + 1.0;
        let ticks = (way / velocity.x / DT) as usize + 30;
        let (mut highest, mut stuck) = (0.0_f32, 0);
        for _ in 0..ticks {
            let before = self.at();
            self.tick(velocity);
            let moved = self.at() - before;
            highest = highest.max(moved.y);
            stuck += usize::from(moved.x < 0.1 * velocity.x * DT && moved.y < 1e-4);
        }
        (self.at().y - self.standing, highest, stuck)
    }
}

fn steps_of(step_height: f32) -> CharacterSettings {
    CharacterSettings {
        step_height,
        ..CharacterSettings::default()
    }
}

/// Climbs every one of `stairs` walking and running, without falling back,
/// jerking up a whole step in a tick, or standing still on the way.
fn climbs(stairs: &Stairs, radius: f32, settings: CharacterSettings) {
    for speed in [1.4, 3.5, 6.0] {
        let what = format!(
            "{} steps of {} over {}, radius {radius}, {settings:?}, at {speed} m/s",
            stairs.steps, stairs.rise, stairs.tread
        );
        let mut walk = Walk::new(stairs, radius, settings);
        let (up, most, stuck) = walk.climb(stairs, Vec3::X * speed);
        assert!((up - stairs.top()).abs() < 0.01, "{what}: climbed {up}");
        assert!(most < 0.8 * stairs.rise, "{what}: rose {most} in a tick");
        assert!(stuck <= 2, "{what}: stood still for {stuck} ticks");
    }
}

/// What a town's porches have, and what stopped a player at each one.
#[test]
fn a_porch_step_and_a_porch_are_climbed() {
    for (steps, tread) in [(1, 0.30), (2, 0.30), (2, 0.33), (3, 0.33), (6, 0.28)] {
        let stairs = Stairs {
            steps,
            rise: 0.15,
            tread,
        };
        climbs(&stairs, 0.35, steps_of(0.30));
    }
}

#[test]
fn stairs_people_build_are_climbed_by_any_size_of_player() {
    for radius in [0.3, 0.35, 0.4] {
        for step_height in [0.25, 0.3] {
            for rise in [0.15, 0.18] {
                for tread in [0.25, 0.28, 0.33, 0.41] {
                    let stairs = Stairs {
                        steps: 4,
                        rise,
                        tread,
                    };
                    climbs(&stairs, radius, steps_of(step_height));
                }
            }
        }
    }
}

#[test]
fn stairs_modelled_as_one_mesh_are_climbed_too() {
    let store = std::env::temp_dir().join(format!("weft-mesh-stairs-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&store);
    for (steps, rise, tread) in [
        (2, 0.15, 0.33),
        (4, 0.15, 0.30),
        (4, 0.18, 0.25),
        (3, 0.2, 0.4),
    ] {
        let stairs = Stairs { steps, rise, tread };
        for speed in [1.4, 3.5, 6.0] {
            let mut walk = Walk::on(&stairs, Some(&store), 0.35, steps_of(0.30));
            let (up, _, stuck) = walk.climb(&stairs, Vec3::X * speed);
            let what = format!("{steps} of {rise} over {tread} at {speed}");
            assert!((up - stairs.top()).abs() < 0.01, "{what}: climbed {up}");
            assert!(stuck <= 2, "{what}: stood still for {stuck} ticks");
        }
    }
    let _ = std::fs::remove_dir_all(store);
}

/// At an angle, a stair's edge is met by the capsule's flank.
#[test]
fn a_porch_is_climbed_at_an_angle() {
    let stairs = Stairs {
        steps: 3,
        rise: 0.15,
        tread: 0.33,
    };
    for side in [0.3, 1.0] {
        let mut walk = Walk::new(&stairs, 0.35, steps_of(0.30));
        let (up, _, stuck) = walk.climb(&stairs, Vec3::new(1.4, 0.0, 1.4 * side));
        assert!((up - stairs.top()).abs() < 0.01, "{side}: climbed {up}");
        assert!(stuck <= 2, "{side}: {stuck}");
    }
}

/// It used to drop through the top step onto the one below as it crossed
/// its lip, and walk on inside the block.
#[test]
fn a_climb_never_falls_through_the_step_it_is_on() {
    for tread in [0.28, 0.30, 0.33, 0.36] {
        for hundredths in 0..25 {
            let stairs = Stairs {
                steps: 2,
                rise: 0.2,
                tread,
            };
            let speed = 1.3 + hundredths as f32 * 0.01;
            let mut walk = Walk::new(&stairs, 0.35, steps_of(0.25));
            let (up, ..) = walk.climb(&stairs, Vec3::X * speed);
            assert!((up - 0.4).abs() < 0.01, "{tread} at {speed}: {up}");
        }
    }
}

#[test]
fn min_step_width_is_the_narrowest_tread_it_climbs() {
    let stairs = |tread| Stairs {
        steps: 4,
        rise: 0.15,
        tread,
    };
    let wide = |min_step_width| CharacterSettings {
        min_step_width,
        ..steps_of(0.30)
    };
    for (tread, least) in [(0.15, 0.2), (0.25, 0.3), (0.33, 0.35)] {
        let mut walk = Walk::new(&stairs(tread), 0.35, wide(least));
        let (up, ..) = walk.climb(&stairs(tread), Vec3::X * 1.4);
        // All it can do is ride a little way up the first edge.
        assert!(up < 0.1, "{tread} under {least}: climbed {up}");
    }
    climbs(&stairs(0.33), 0.35, wide(0.32));
    // One step has no next riser, however wide a tread is asked for.
    let kerb = Stairs {
        steps: 1,
        ..stairs(0.0)
    };
    climbs(&kerb, 0.35, wide(1.0));
}

#[test]
fn a_rise_over_step_height_still_stops_it() {
    for (rise, tread) in [(0.27, 0.33), (0.32, 0.41)] {
        let stairs = Stairs {
            steps: 2,
            rise,
            tread,
        };
        let mut walk = Walk::new(&stairs, 0.35, steps_of(0.25));
        let (up, ..) = walk.climb(&stairs, Vec3::X * 3.5);
        assert!(up < 0.02, "{rise}: climbed {up}");
    }
}

/// A low step against a wall: the body doesn't fit on it, so it stays down
/// rather than perching on the edge.
#[test]
fn a_ledge_too_shallow_to_stand_on_in_front_of_a_wall_is_not_mounted() {
    let stairs = Stairs {
        steps: 1,
        rise: 0.15,
        tread: 0.0,
    };
    let mut walk = Walk::new(&stairs, 0.35, steps_of(0.30));
    walk.sim.world.spawn((
        Transform::from_position(Vec3::new(1.25, 1.5, 0.0)),
        body(BodyType::Fixed),
        Collider::new(ColliderShape::Box {
            half_extents: Vec3::new(1.0, 1.5, 3.0),
        }),
    ));
    let (up, ..) = walk.climb(&stairs, Vec3::X * 1.4);
    assert!(up < 0.02, "climbed {up}");
}

#[test]
fn min_step_width_is_read_checked_and_left_out_of_a_dump_at_its_default() {
    let read = |json| serde_json::from_value::<CharacterSettings>(json);
    let plain = read(serde_json::json!({ "step_height": 0.25 })).unwrap();
    assert_eq!(plain, steps_of(0.25));
    assert_eq!(plain.min_step_width, 0.2);
    let dumped = serde_json::to_value(plain).unwrap();
    assert!(dumped.get("min_step_width").is_none(), "{dumped}");
    let wide = read(serde_json::json!({ "min_step_width": 0.3 })).unwrap();
    assert_eq!(wide.min_step_width, 0.3);
    assert!(read(serde_json::json!({ "min_step_width": -0.1 })).is_err());
}
