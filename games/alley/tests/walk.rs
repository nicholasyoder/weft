//! Walking the alley with the shared first-person controller
//! (engine-controller, ADR-0046), headless: no window, GPU or asset store
//! (scene load doesn't read assets). `Input` is injected the way the live
//! loop would. The controller's own tuning is pinned by the campsite's
//! tests; these check the alley's layout: the walls, the gate, the mouth's
//! barriers and the props hold the player in, and the street is walkable
//! end to end.

use std::path::Path;

use engine_controller::{FirstPerson, FirstPersonCamera};
use engine_core::sim::Sim;
use engine_core::{Input, KeyCode, Transform};
use glam::{Vec2, Vec3};

/// The capsule's centre standing on the street (half-height 0.6 + radius
/// 0.3, plus rapier's skin).
const STANDING: f32 = 0.915;
const RADIUS: f32 = 0.3;

fn load() -> Sim {
    let (components, systems) = alley::registry();
    let scene = Path::new(env!("CARGO_MANIFEST_DIR")).join("scenes/alley.toml");
    engine_scene::load(&scene, 1, &components, &systems)
        .unwrap_or_else(|e| panic!("{e:?}"))
        .0
}

fn player(sim: &Sim) -> hecs::Entity {
    let mut q = sim.world.query::<&FirstPerson>();
    let (entity, _) = q.iter().next().expect("no player");
    entity
}

fn body(sim: &Sim) -> Vec3 {
    sim.world.get::<&Transform>(player(sim)).unwrap().position
}

fn hold(sim: &mut Sim, keys: &[KeyCode]) {
    let mut input = Input::default();
    for &key in keys {
        input.set_held(key, true);
    }
    sim.resources.insert(input);
}

/// The scene with the player moved to `at` on the street, facing `toward`,
/// settled for half a second. Physics registers the body on the first
/// step, so the move is made before it.
fn standing_at(at: Vec2, toward: Vec2) -> Sim {
    let mut sim = load();
    let entity = player(&sim);
    sim.world.get::<&mut Transform>(entity).unwrap().position = Vec3::new(at.x, 1.0, at.y);
    let facing = (toward - at).normalize();
    {
        let mut fp = sim.world.get::<&mut FirstPerson>(entity).unwrap();
        fp.yaw = (-facing.x).atan2(-facing.y);
        fp.pitch = 0.0;
    }
    sim.run(30).unwrap();
    sim
}

/// Jogs forward for `ticks` and returns where the body ended up.
fn jog(sim: &mut Sim, ticks: u64) -> Vec3 {
    hold(sim, &[KeyCode::W, KeyCode::LeftShift]);
    sim.run(ticks).unwrap();
    body(sim)
}

#[test]
fn the_player_starts_on_the_street_looking_down_the_alley() {
    let mut sim = load();
    sim.run(120).unwrap();
    let p = body(&sim);
    assert!((p.y - STANDING).abs() < 0.01, "{p}");
    assert!((p.x).abs() < 0.01 && (p.z - 17.0).abs() < 0.01, "{p}");
    let mut q = sim
        .world
        .query::<(&FirstPersonCamera, &Transform, &engine_render::Camera)>();
    let (_, (_, eye, camera)) = q.iter().next().unwrap();
    assert!((eye.position.y - 1.665).abs() < 0.01, "{}", eye.position);
    let look = (camera.target - eye.position).normalize();
    assert!(look.z < -0.99, "looking along {look}, not toward the gate");
}

/// The middle of the street is clear from the mouth to the gate: a jog
/// from the start reaches the gate, ~38 m on, and the gate stops it.
#[test]
fn the_street_is_clear_to_the_gate_and_the_gate_is_shut() {
    let mut sim = standing_at(Vec2::new(0.0, 17.0), Vec2::new(0.0, -21.0));
    let end = jog(&mut sim, 15 * 60);
    assert!(
        (-20.95 + 0.05 + RADIUS - 0.03..-20.0).contains(&end.z),
        "ended at {end}"
    );
    assert!((end.y - STANDING).abs() < 0.01, "{end}");
}

/// Where a jog square at a wall (x = ±3) stops: the capsule's side at the
/// wall's front-most surface there, `proud` metres in front of its plane
/// (negative in a recess).
fn stop_short_of(proud: f32) -> f32 {
    3.0 - proud - RADIUS
}

/// Jogs from the street's middle at `z` square at the wall on `side`
/// (-1 west, 1 east) and checks the capsule stops at the surface the
/// player sees there, `proud` of the wall's plane: not short of it (an
/// invisible wall) and not into it.
fn assert_stops_at(z: f32, side: f32, proud: f32, what: &str) {
    let mut sim = standing_at(Vec2::new(0.0, z), Vec2::new(side * 10.0, z));
    let end = jog(&mut sim, 120);
    let reached = end.x * side;
    let expected = stop_short_of(proud);
    assert!(
        reached <= expected + 0.005 && reached > expected - 0.03,
        "{what} (z = {z}): stopped {reached:.3} m out toward x = {}, expected {expected:.3}",
        side * 3.0
    );
    assert!((end.z - z).abs() < 0.02, "{what}: slid to {end}");
}

/// Jogging straight at a plain stretch of either wall, the capsule stops
/// at its dado: the apartments' 2 cm proud of the wall, the factory's
/// 10 cm (alley M2: the walls' colliders are their modules', not one box
/// a few cm proud of the wall plane).
#[test]
fn the_walls_stop_the_player_at_their_dado() {
    for (z, side, proud, what) in [
        (16.5, -1.0, 0.02, "west f0c01, plain"),
        (-4.5, -1.0, 0.02, "west f0c08, plain"),
        (-13.5, -1.0, 0.02, "west f0c11, plain"),
        (-1.5, -1.0, 0.08, "west f0c07, a window's sill"),
        (16.5, 1.0, 0.10, "east f0c12, under a window"),
        (-4.5, 1.0, 0.10, "east f0c05, under a window"),
        (-1.5, 1.0, 0.10, "east f0c06, plain"),
    ] {
        assert_stops_at(z, side, proud, what);
    }
}

/// The doors stand in recesses, and the player steps into them up to the
/// leaf: the apartments' doors are 15 cm behind the wall (their handles 5
/// cm off it; the double door's meet in its middle), the factory's 8 cm
/// behind it (18 cm behind its dado), and its garage's doors 28-29 cm.
/// The old one-box walls stopped the player 5 cm in front of all of them.
#[test]
fn the_player_steps_into_doorways() {
    for (z, side, proud, what) in [
        (13.5, -1.0, -0.15, "west f0c02, the small door"),
        (
            1.5,
            -1.0,
            -0.10,
            "west f0c06, the double door, at its handles",
        ),
        (-11.1, -1.0, -0.15, "west f0c10, the offset door"),
        (1.5, 1.0, -0.08, "east f0c07, the door"),
        (-17.0, 1.0, -0.28, "east f0c01, the garage's side door"),
        (-14.0, 1.0, -0.29, "east f0c01, the roller garage door"),
    ] {
        assert_stops_at(z, side, proud, what);
    }
}

/// A doorway is as wide as it looks: the small door's opening is 0.98 m
/// between its jambs (z 13.01 to 13.99), its handle at z 13.10-13.24.
/// Jogging at the wall reaches the leaf where the capsule clears the
/// jambs and the handle, and stops at the jambs' faces either side of it.
/// (The handle is closer to its jamb than the capsule's radius, so a jog
/// at it glances off the jamb's corner first.)
#[test]
fn a_doorway_is_as_wide_as_it_looks() {
    for (z, proud, what) in [
        (13.67, -0.15, "the small door's leaf, clear of its handle"),
        (14.055, 0.05, "the small door's left jamb"),
        (12.945, 0.05, "the small door's right jamb"),
    ] {
        assert_stops_at(z, -1.0, proud, what);
    }
}

/// Walking along a wall with a hand on it, heading 10 degrees into it, past
/// windows' sills (6 cm prouder than the apartments' dado), and the seams
/// between the modules' boxes every 3 m: the player keeps the pace they'd
/// keep in the open, so no edge between boxes catches a sliding capsule,
/// and stays against the wall.
#[test]
fn walking_along_the_walls_nothing_snags() {
    // (side, from z, to z, the closest the wall lets the capsule's axis):
    // stretches with no doorway, prop or downpipe on them.
    for (side, from, to, closest) in [
        (-1.0f32, 11.6f32, 6.4f32, stop_short_of(0.08)),
        (-1.0, -3.7, -8.6, stop_short_of(0.08)),
        (-1.0, 14.3, 17.8, stop_short_of(0.02)),
        (1.0, -5.6, -0.4, stop_short_of(0.10)),
        (1.0, 15.4, 18.6, stop_short_of(0.10)),
    ] {
        let along = (to - from).signum();
        let heading = Vec2::new(
            side * 10f32.to_radians().sin(),
            along * 10f32.to_radians().cos(),
        );
        let start = Vec2::new(side * (closest - 0.2), from);
        let ticks = ((to - from).abs() / 3.5 * 60.0) as u64;
        // The same walk in the open, for the pace.
        let mut open = standing_at(Vec2::new(0.0, from), Vec2::new(0.0, from) + heading);
        let free = (jog(&mut open, ticks).z - from).abs();
        let mut sim = standing_at(start, start + heading);
        let end = jog(&mut sim, ticks);
        let went = (end.z - from) * along;
        assert!(
            went > free * 0.97,
            "along x = {} from z = {from}: went {went:.2} m of the {free:.2} it would in the open, ended at {end}",
            side * 3.0
        );
        assert!(
            (end.x * side - closest).abs() < 0.03,
            "along x = {} from z = {from}: ended at {end}, not against the wall ({closest:.3})",
            side * 3.0
        );
    }
}

/// The far end: the gate's piers' pedestals (13 cm proud), the gate (5 cm
/// in front of the end wall, its bars and rails 7 cm thick) and the end
/// wall's dado (10 cm) each stop the player at their faces.
#[test]
fn the_gate_and_its_piers_stop_the_player_at_their_faces() {
    for (x, face, what) in [
        (-2.4f32, -21.0 + 0.10, "the end wall's dado"),
        (-1.7, -21.0 + 0.13, "the left pier's pedestal"),
        (0.0, -20.95 + 0.035, "the gate"),
        (1.0, -20.95 + 0.035, "the gate's right leaf"),
        (1.7, -21.0 + 0.13, "the right pier's pedestal"),
    ] {
        // From past the west wall's last downpipe (z = -18).
        let mut sim = standing_at(Vec2::new(x, -18.5), Vec2::new(x, -30.0));
        let end = jog(&mut sim, 150);
        let expected = face + RADIUS;
        assert!(
            end.z >= expected - 0.005 && end.z < expected + 0.03 && (end.x - x).abs() < 0.02,
            "{what}: ended at {end}, expected z = {expected:.3}"
        );
    }
}

/// The props along the walls are solid where they're seen: jogging at
/// each from the street's middle stops at its side.
#[test]
fn the_props_stop_the_player_at_their_sides() {
    // (z, side, where the capsule's axis stops along x, what)
    for (z, side, stop, what) in [
        (4.2f32, -1.0f32, -2.224 + RADIUS, "the bin"),
        (3.4, -1.0, -2.158 + RADIUS, "the rusty bin"),
        (7.5, 1.0, 2.68 - 0.222 - RADIUS, "the cabinet"),
        (
            -7.5,
            1.0,
            3.0 - RADIUS,
            "the shutter's curtain (set back to the wall's face, M3)",
        ),
    ] {
        let mut sim = standing_at(Vec2::new(0.0, z), Vec2::new(side * 10.0, z));
        // Arrived by tick 65. Pushed on into a round bin, the capsule
        // slides round it, slowly and then faster, so where it ends after
        // longer depends on the last bits of its start (ADR-0080 moved the
        // body in its first tick, and the bin's slide passed 4 cm by tick
        // 120).
        let end = jog(&mut sim, 80);
        assert!(
            (end.x - stop).abs() < 0.045,
            "{what}: ended at {end}, expected x = {stop:.3}"
        );
    }
}

/// The stacked tyres are round: jogging at them, the capsule glances off
/// and slides round them, but never into them.
#[test]
fn the_tyres_are_solid() {
    let mut sim = standing_at(Vec2::new(0.0, -19.2), Vec2::new(10.0, -19.2));
    hold(&mut sim, &[KeyCode::W, KeyCode::LeftShift]);
    let mut closest = f32::MAX;
    for _ in 0..120 {
        sim.run(1).unwrap();
        let p = body(&sim);
        closest = closest.min(Vec2::new(p.x - 2.3, p.z + 19.15).length());
    }
    // The upper tyre's edge (0.3 m round its centre) and the capsule's.
    assert!(
        closest > 0.3 + RADIUS - 0.03,
        "came within {closest} of the tyres' middle"
    );
}

/// Nothing lets the player out: jogging into the walls at a slant every
/// 1.5 m from end to end, both ways along them, the capsule never gets
/// further than the deepest door recess (the garage's, 0.29 m behind the
/// wall plane).
#[test]
fn the_walls_have_no_gaps() {
    let mut z = -19.5f32;
    while z <= 19.5 {
        for side in [-1.0f32, 1.0] {
            for along in [-1.0f32, 1.0] {
                let at = Vec2::new(0.0, z);
                let mut sim = standing_at(at, at + Vec2::new(side, along * 0.5));
                let end = jog(&mut sim, 100);
                assert!(
                    end.x * side <= stop_short_of(-0.29) + 0.005,
                    "from z = {z}, toward x = {} heading {along}: got to {end}",
                    side * 3.0
                );
            }
        }
        z += 1.5;
    }
}

/// The alley's mouth is closed: jogging back toward it from the start
/// stops short of the barriers.
#[test]
fn the_mouth_is_closed() {
    let mut sim = standing_at(Vec2::new(0.0, 17.0), Vec2::new(0.0, 30.0));
    let end = jog(&mut sim, 180);
    assert!(
        end.z < 20.3 - RADIUS + 0.03 && end.z > 19.0,
        "ended at {end}"
    );
}

/// The player can't leave the alley for the cross street or the yard
/// (scenes/street.toml): jogging and jumping at the mouth and at the gate,
/// straight on and slanting into the corners, from the middle and from
/// beside each wall, the body ends inside the alley's ends (the fence at
/// z = 21.22, the gate's leaves at -20.95) and between its walls.
#[test]
fn the_player_cannot_leave_the_alley() {
    for (from_z, to_z) in [(17.0f32, 40.0f32), (-17.0, -40.0)] {
        for x in [-2.5f32, 0.0, 2.5] {
            for slant in [-12.0f32, 0.0, 12.0] {
                let mut sim = standing_at(Vec2::new(x, from_z), Vec2::new(x + slant, to_z));
                for _ in 0..8 {
                    hold(&mut sim, &[KeyCode::W, KeyCode::LeftShift, KeyCode::Space]);
                    sim.run(15).unwrap();
                    hold(&mut sim, &[KeyCode::W, KeyCode::LeftShift]);
                    sim.run(15).unwrap();
                }
                let end = body(&sim);
                assert!(
                    end.z < 21.22 && end.z > -20.95 && end.x.abs() < 3.0,
                    "from ({x}, {from_z}) toward ({}, {to_z}): got to {end}",
                    x + slant
                );
            }
        }
    }
}

/// The covered car blocks: jogging into its side from the street stops at
/// its box.
#[test]
fn the_car_blocks_the_player() {
    let mut sim = standing_at(Vec2::new(-1.0, 12.0), Vec2::new(5.0, 12.0));
    let end = jog(&mut sim, 120);
    // The car's widest box, 1.75 m wide between the wheel arches.
    assert!(
        end.x < 1.02 - RADIUS + 0.03 && end.x > 0.5,
        "ended at {end}"
    );
}

/// The downpipes are solid where they're seen: jogging at each from the
/// street's middle stops at the pipe, 21 cm out from the wall on its axis
/// (8 cm round), and its shoe's kick at the foot, not at the wall behind
/// it.
#[test]
fn the_downpipes_stop_the_player() {
    // (side, z): the west wall's at its joints 9, 24 and 39, the east's at
    // 9, 24 and 36 (scenes/fittings.toml).
    for (side, z) in [
        (-1.0f32, 12.0f32),
        (-1.0, -3.0),
        (-1.0, -18.0),
        (1.0, -12.0),
        (1.0, 3.0),
        (1.0, 15.0),
    ] {
        let mut sim = standing_at(Vec2::new(0.0, z), Vec2::new(side * 10.0, z));
        let end = jog(&mut sim, 120);
        // Stopped by the shoe's kick at the foot (39 cm out from the
        // wall, met by the capsule's rounded bottom), never past the
        // pipe's face (29 cm out), and straight on.
        let gap = 3.0 - end.x * side - RADIUS;
        assert!(
            (0.29..0.45).contains(&gap) && (end.z - z).abs() < 0.02,
            "the downpipe at x = {}, z = {z}: ended at {end}, {gap:.3} m short of the wall",
            side * 3.0
        );
    }
}
