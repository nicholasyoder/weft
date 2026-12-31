//! Walking the hiker headless: no window or GPU. `Input` is injected the
//! way the live loop would, into the real scene on the trail's hillside.
//! The character is the engine's third-person controller, gait and camera
//! (ADR-0090), set up by the scene.
//!
//! The ground's collider reads its heightmap from a store (ADR-0070), and
//! stepping the scene samples the hiker's clips (the engine's "animation"
//! system), which carry the body (root motion, ADR-0088), so each test
//! gets a store holding the trail's committed heightmap and the fixture
//! store: the skeleton and every clip the scene names
//! (`tests/fixtures/store`, ADR-0097).

use std::path::{Path, PathBuf};

use engine_anim::{Animator, MovedBy, PosedBy, RootMotion, StateMachine};
use engine_controller::{ThirdPerson, ThirdPersonCamera};
use engine_core::sim::Sim;
use engine_core::{AssetsDir, Camera, Input, JointPalette, KeyCode, SceneName, Transform};
use engine_physics::PhysicsState;
use glam::{Mat4, Quat, Vec3};

const ROOT: &str = env!("CARGO_MANIFEST_DIR");
/// The walk clip's hash, in the fixture store.
const WALK: &str = "b29097d5ef84472cac27fbaeb6c08152b64856a0f0a0744d3cf15f5a49f2b6ca";
/// The skeleton's.
const SKELETON: &str = "006cad011751081809e9aaaa9210c018838ae76c9df86592dcc8419f78bb692b";

/// A store holding the ground's heightmap and the fixture's clips, made
/// once per test binary.
fn store() -> &'static Path {
    static STORE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    STORE.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("hiker-walk-store-{}", std::process::id()));
        let store = engine_assets::AssetStore::new(&dir);
        let png = Path::new(ROOT).join("../trail/assets-src/hillside-height.png");
        engine_assets::import_heightmap(&png, &store).unwrap();
        copy_fixture(&dir);
        dir
    })
}

fn copy_fixture(to: &Path) {
    let fixture = Path::new(ROOT).join("tests/fixtures/store");
    for shard in std::fs::read_dir(fixture).unwrap() {
        let shard = shard.unwrap().path();
        let dest = to.join(shard.file_name().unwrap());
        std::fs::create_dir_all(&dest).unwrap();
        for blob in std::fs::read_dir(&shard).unwrap() {
            let blob = blob.unwrap().path();
            std::fs::copy(&blob, dest.join(blob.file_name().unwrap())).unwrap();
        }
    }
}

fn load() -> Sim {
    load_scene(&Path::new(ROOT).join("scenes/hiker.toml"))
}

fn load_scene(scene: &Path) -> Sim {
    let (components, systems) = hiker::registry();
    let mut sim = engine_scene::load(scene, 1, &components, &systems)
        .unwrap_or_else(|e| panic!("{e:?}"))
        .0;
    sim.resources.insert(AssetsDir(store().to_path_buf()));
    engine_scene::settle_on_ground(&mut sim, scene).unwrap_or_else(|e| panic!("{e:?}"));
    // The body starts 1.5 cm over the trail, and stands from its first
    // tick (hiker P19).
    sim
}

fn player(sim: &Sim) -> hecs::Entity {
    let mut q = sim.world.query::<&ThirdPerson>();
    let (entity, _) = q.iter().next().expect("no player");
    entity
}

fn body(sim: &Sim) -> Vec3 {
    sim.world.get::<&Transform>(player(sim)).unwrap().position
}

fn controller(sim: &Sim) -> ThirdPerson {
    (*sim.world.get::<&ThirdPerson>(player(sim)).unwrap()).clone()
}

fn rig(sim: &Sim) -> ThirdPersonCamera {
    let mut q = sim.world.query::<&ThirdPersonCamera>();
    *q.iter().next().expect("no third-person camera").1
}

/// A part of the hiker, as the world has it.
struct Part {
    name: String,
    transform: Transform,
    palette: Option<JointPalette>,
    posed_by: Option<String>,
}

/// Every part of the hiker, by name: the prefab's entities.
fn parts(sim: &Sim) -> Vec<Part> {
    let mut parts: Vec<Part> = sim
        .world
        .query::<(
            &SceneName,
            &Transform,
            Option<&JointPalette>,
            Option<&PosedBy>,
        )>()
        .iter()
        .filter(|(_, (n, ..))| n.0.starts_with("hiker/"))
        .map(|(_, (n, t, palette, posed))| Part {
            name: n.0.clone(),
            transform: *t,
            palette: palette.cloned(),
            posed_by: posed.map(|p| p.animator.clone()),
        })
        .collect();
    parts.sort_by(|a, b| a.name.cmp(&b.name));
    parts
}

/// The hiker's one `StateMachine` and `Animator`, and the entity's name:
/// the world has exactly one of each.
fn the_hiker(sim: &Sim) -> (String, StateMachine, Animator) {
    let mut q = sim.world.query::<(&SceneName, &StateMachine, &Animator)>();
    let found: Vec<_> = q
        .iter()
        .map(|(_, (n, h, a))| (n.0.clone(), h.clone(), a.clone()))
        .collect();
    assert_eq!(found.len(), 1, "one StateMachine and Animator");
    assert_eq!(
        sim.world.query::<&Animator>().iter().count(),
        1,
        "one animator for the character"
    );
    found.into_iter().next().unwrap()
}

/// The head and hair are posed by the body: its Transform and, once it's
/// been sampled, its joint palette.
fn assert_posed_as_one(parts: &[Part]) {
    let body = parts.iter().find(|p| p.name == "hiker/body").unwrap();
    assert_eq!(body.posed_by, None);
    for part in parts.iter().filter(|p| p.name != "hiker/body") {
        assert_eq!(
            part.posed_by.as_deref(),
            Some("hiker/body"),
            "{}",
            part.name
        );
        assert_eq!(part.transform, body.transform, "{}", part.name);
        assert_eq!(part.palette, body.palette, "{}", part.name);
    }
}

fn camera(sim: &Sim) -> (Vec3, Vec3) {
    let mut q = sim
        .world
        .query::<(&ThirdPersonCamera, &Transform, &Camera)>();
    let (_, (_, t, c)) = q.iter().next().expect("no third-person camera");
    (t.position, c.target)
}

fn hold(sim: &mut Sim, keys: &[KeyCode]) {
    let mut input = Input::default();
    for &key in keys {
        input.set_held(key, true);
    }
    sim.resources.insert(input);
}

/// Where the model faces on the ground (it faces +Z unturned).
fn heading(rotation: Quat) -> Vec3 {
    let f = rotation * Vec3::Z;
    Vec3::new(f.x, 0.0, f.z).normalize()
}

/// Horizontal unit vectors along the camera's view and to its right.
fn view(sim: &Sim) -> (Vec3, Vec3) {
    let yaw = Quat::from_rotation_y(rig(sim).yaw);
    (yaw * Vec3::NEG_Z, yaw * Vec3::X)
}

#[test]
fn the_hiker_is_three_parts_on_the_body_facing_up_the_trail() {
    let mut sim = load();
    // Two ticks: standing, and starting to walk.
    hold(&mut sim, &[KeyCode::W]);
    sim.step().unwrap();
    assert_eq!(the_hiker(&sim).1.state, "idle");
    // Placed 1.5 cm over the trail, the body stood from its first tick
    // (hiker P19): the walk asked for at the ground's acceleration.
    let wish = controller(&sim).wish.length();
    assert!((wish - 8.0 / 60.0).abs() < 1e-4, "{wish}");
    sim.step().unwrap();
    let parts = parts(&sim);
    let names: Vec<&str> = parts.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["hiker/body", "hiker/hair", "hiker/head"]);
    let (name, hiker, a) = the_hiker(&sim);
    assert_eq!(
        name, "hiker/body",
        "the body part carries the StateMachine and Animator"
    );
    // Asked to walk from standing: the walk's start, its motion left for
    // the body (ADR-0088), which is moved by this animator.
    assert_eq!(
        (hiker.state.as_str(), a.clip.as_str()),
        ("walk_start", "walk_start")
    );
    assert!(!a.looping, "a start plays once");
    let moved_by = sim
        .world
        .get::<&MovedBy>(player(&sim))
        .unwrap()
        .animator
        .clone();
    assert_eq!(moved_by, "hiker/body");
    assert!(parts[0].palette.is_some(), "the body was sampled");
    assert_posed_as_one(&parts);
    let feet = body(&sim) - Vec3::Y * 0.915;
    assert!(
        parts[0].transform.position.abs_diff_eq(feet, 1e-5),
        "at {}",
        parts[0].transform.position
    );
    let (ahead, _) = view(&sim);
    assert!(heading(parts[0].transform.rotation).dot(ahead) > 0.99);
}

#[test]
fn holding_w_starts_then_walks_up_the_trail_carried_by_the_clips() {
    let mut sim = load();
    let start = body(&sim);
    hold(&mut sim, &[KeyCode::W]);
    sim.run(120).unwrap();
    let (ahead, _) = view(&sim);
    let moved = body(&sim) - start;
    let along = moved.dot(ahead);
    // The start's 0.61 m in its 0.967 s, then the walk at 1.40 m/s for
    // the rest of the 2 s (the clips' own ground motion: ADR-0088), up
    // the slope through the character physics.
    assert!((1.85..2.25).contains(&along), "walked {along} m: {moved}");
    assert!((moved - ahead * along).length() < 0.4, "{moved}");

    let (_, hiker, a) = the_hiker(&sim);
    assert_eq!(hiker.state, "move");
    assert_eq!(a.clip, "walk");
    assert!(a.looping);
    assert_eq!(a.clip_hash("walk"), Ok(WALK));
    // At its own pace: a cycle of its 1.067 s in 64 ticks.
    let phase = |sim: &Sim| the_hiker(sim).1.playing[0].phase;
    let was = phase(&sim);
    sim.run(64).unwrap();
    assert!((phase(&sim) - was).abs() < 0.01, "{was}, {}", phase(&sim));
    // What the walk covered last tick, which moves the body this one: a
    // walking step forward.
    let entity = sim
        .world
        .query::<&StateMachine>()
        .iter()
        .next()
        .map(|(e, _)| e)
        .unwrap();
    let motion = *sim.world.get::<&RootMotion>(entity).unwrap();
    let step = motion.translation.dot(ahead) * 60.0;
    assert!((0.8..2.2).contains(&step), "{motion:?}: {step} m/s");
    let parts = parts(&sim);
    // The animation system sampled it into a pose, once, for every part.
    assert!(parts[0].palette.is_some(), "no joint palette");
    assert_posed_as_one(&parts);
    assert!(heading(parts[0].transform.rotation).dot(ahead) > 0.99);
}

/// The point the clips' toes (the two lowest joints at rest, besides the
/// ground joint) are at in the world, from the body's pose.
fn toes(sim: &Sim) -> [(Vec3, f32); 2] {
    let skeleton = engine_assets::skeleton::decode(
        &engine_assets::AssetStore::new(store())
            .get(SKELETON)
            .unwrap(),
    )
    .unwrap();
    let rest: Vec<Vec3> = skeleton
        .joints
        .iter()
        .map(|j| {
            Mat4::from_cols_array_2d(&j.inverse_bind_matrix)
                .inverse()
                .w_axis
                .truncate()
        })
        .collect();
    let mut lowest: Vec<usize> = (1..rest.len()).collect();
    lowest.sort_by(|a, b| rest[*a].y.total_cmp(&rest[*b].y));
    let body = parts(sim).into_iter().next().unwrap();
    let palette = body.palette.unwrap();
    let t = body.transform;
    let place = Mat4::from_scale_rotation_translation(t.scale, t.rotation, t.position);
    let player_entity = player(sim);
    let physics = sim.resources.required::<PhysicsState>();
    [lowest[0], lowest[1]].map(|j| {
        let local = Mat4::from_cols_array_2d(&palette.matrices[j]).transform_point3(rest[j]);
        let world = place.transform_point3(local);
        let ground_y = physics
            .cast_ray(world + Vec3::Y * 0.6, Vec3::NEG_Y, 2.0, Some(player_entity))
            .unwrap()
            .map_or(t.position.y, |hit| hit.point.y);
        (world, world.y - ground_y)
    })
}

/// Starting, walking and stopping, a foot that's down stays where it is
/// (ADR-0088): the body is carried by the clips' ground motion, so the
/// toes of a planted foot move no faster than they do in the clip as
/// authored (Rocketbox's roll their toes at up to ~0.35 m/s), against
/// 1.4 m/s walking. A stop begins in step with the walk and ends at
/// rest.
#[test]
fn starts_and_stops_plant_their_feet() {
    let mut sim = load();
    hold(&mut sim, &[KeyCode::W]);
    let mut gaits = vec![];
    // The toes the last two ticks, latest first.
    let mut before: Vec<[(Vec3, f32); 2]> = Vec::new();
    let mut fastest_planted = 0.0f32;
    let mut stop_from = None;
    for tick in 0..400 {
        if tick == 150 {
            hold(&mut sim, &[]);
        }
        sim.step().unwrap();
        let (_, hiker, a) = the_hiker(&sim);
        if gaits.last() != Some(&hiker.state) {
            gaits.push(hiker.state.clone());
            if hiker.state == "walk_stop" {
                stop_from = Some(body(&sim));
            }
        }
        let now = toes(&sim);
        if let [last, earlier] = before.as_slice() {
            // Down this tick and the two before: planted, not still
            // landing (a toe settling through the last centimetre moves
            // with the clip's own step).
            for i in 0..2 {
                let ((p, h), (q, was), (_, first)) = (now[i], last[i], earlier[i]);
                if h < 0.009 && was < 0.009 && first < 0.009 {
                    let speed = (p - q).with_y(0.0).length() * 60.0;
                    fastest_planted = fastest_planted.max(speed);
                }
            }
        }
        before.insert(0, now);
        before.truncate(2);
        // The stop's end is where the idle (not in the fixture) begins.
        if hiker.state == "walk_stop" && a.time >= 2.0 {
            break;
        }
    }
    assert_eq!(
        gaits,
        ["idle", "walk_start", "move", "walk_stop"],
        "start, walk, stop"
    );
    assert!(
        fastest_planted < 0.5,
        "a planted toe slid at {fastest_planted} m/s"
    );
    let stopped = (body(&sim) - stop_from.unwrap()).with_y(0.0).length();
    // The rest of the stop's 1.39 m from where it began in step (its
    // first 0.55 s are the walk's).
    assert!(
        (0.3..1.4).contains(&stopped),
        "the stop covered {stopped} m"
    );
    let motion = {
        let mut q = sim.world.query::<(&StateMachine, &RootMotion)>();
        *q.iter().next().unwrap().1 .1
    };
    assert!(
        motion.translation.length() < 1e-3,
        "still moving: {motion:?}"
    );
}

#[test]
fn the_hiker_turns_to_face_the_way_it_goes_and_the_camera_stays() {
    let mut sim = load();
    let yaw = rig(&sim).yaw;
    // Forward and right together: half right, relative to the camera, by a
    // 1.3 s turn into the walk.
    hold(&mut sim, &[KeyCode::W, KeyCode::D]);
    sim.run(90).unwrap();
    assert_eq!(rig(&sim).yaw, yaw, "WASD doesn't turn the camera");
    let (ahead, right) = view(&sim);
    let want = (ahead + right).normalize();
    let parts = parts(&sim);
    assert_posed_as_one(&parts);
    let facing = heading(parts[0].transform.rotation);
    assert!(facing.dot(want) > 0.99, "faces {facing}, not {want}");
    // And the camera is still behind the view, not behind the hiker.
    let (eye, target) = camera(&sim);
    assert!((target - eye).normalize().dot(ahead) > 0.9);
}

#[test]
fn the_camera_orbits_behind_and_is_kept_out_of_the_ground() {
    let mut sim = load();
    hold(&mut sim, &[KeyCode::W]);
    sim.run(10).unwrap();
    let (ahead, right) = view(&sim);
    let pivot = body(&sim) + Vec3::Y * 0.65;
    let (eye, _) = camera(&sim);
    let back = eye - pivot;
    // 3.6 m back along the view (pitched down 0.12) and 0.5 m right.
    assert!(
        (back.length() - (3.6f32 * 3.6 + 0.25).sqrt()).abs() < 0.01,
        "{back}"
    );
    assert!(
        back.dot(ahead) < -3.4 && (back.dot(right) - 0.5).abs() < 0.01,
        "{back}"
    );
    assert!(back.y > 0.3, "{back}");

    // Looking up as far as the orbit goes puts the camera below the
    // pivot, under the ground at 3.6 m: the sphere cast pulls it in, at
    // once (hiker P11, P18).
    let entity = player(&sim);
    let camera_entity = {
        let mut q = sim.world.query::<&ThirdPersonCamera>();
        q.iter().next().unwrap().0
    };
    sim.world
        .get::<&mut ThirdPersonCamera>(camera_entity)
        .unwrap()
        .pitch = 1.4;
    sim.step().unwrap();
    assert_eq!(rig(&sim).pitch, 0.6, "pitch clamped to the orbit");
    let pivot = body(&sim) + Vec3::Y * 0.65;
    let (eye, _) = camera(&sim);
    let reach = (eye - pivot).length();
    assert!(reach < 3.5, "not pulled in: {}", eye - pivot);
    let physics = sim.resources.required::<PhysicsState>();
    let above = physics
        .cast_ray(eye + Vec3::Y * 5.0, Vec3::NEG_Y, 10.0, Some(entity))
        .unwrap()
        .expect("no ground under the camera");
    assert!(
        above.distance > 5.2,
        "the camera's sphere is in the ground: {}",
        above.distance
    );

    // Looking level again, it eases back out rather than snapping.
    sim.world
        .get::<&mut ThirdPersonCamera>(camera_entity)
        .unwrap()
        .pitch = -0.12;
    sim.step().unwrap();
    let pivot = body(&sim) + Vec3::Y * 0.65;
    let first = (camera(&sim).0 - pivot).length();
    assert!(first < 3.3, "snapped back out: {first}");
    sim.run(150).unwrap();
    let pivot = body(&sim) + Vec3::Y * 0.65;
    let later = (camera(&sim).0 - pivot).length();
    assert!(later > 3.5, "never let out: {later}");
}

/// ADR-0089, ADR-0090: the tick's scroll zooms the orbit, a notch (one
/// line) away from the player 15% closer, within the orbit's range, and
/// the camera eases there; no scroll leaves the distance where it was.
#[test]
fn the_wheel_zooms_the_camera_within_its_range() {
    // Walking: the fixture store has the walk's clips, not the idle's.
    let mut sim = load();
    hold(&mut sim, &[KeyCode::W]);
    sim.run(5).unwrap();
    let distance = |sim: &Sim| rig(sim).distance;
    let scroll = |sim: &mut Sim, lines: f32| {
        let mut input = Input::default();
        input.set_held(KeyCode::W, true);
        input.set_scroll(lines);
        sim.resources.insert(input);
        sim.step().unwrap();
    };
    assert_eq!(distance(&sim), 3.6);

    scroll(&mut sim, 2.0);
    let near = 3.6 * 0.85 * 0.85;
    assert!((distance(&sim) - near).abs() < 1e-4, "{}", distance(&sim));
    let zoomed = rig(&sim).zoomed.unwrap();
    assert!(zoomed > near + 0.3, "eases, not snaps: {zoomed}");
    for _ in 0..90 {
        scroll(&mut sim, 0.0);
    }
    assert_eq!(rig(&sim).zoomed, Some(distance(&sim)));
    let pivot = body(&sim) + Vec3::Y * 0.65;
    let (eye, _) = camera(&sim);
    assert!(
        ((eye - pivot).length() - (near * near + 0.25).sqrt()).abs() < 0.01,
        "{}",
        eye - pivot
    );

    assert!((distance(&sim) - near).abs() < 1e-4);
    scroll(&mut sim, -30.0);
    assert_eq!(distance(&sim), 8.0);
    scroll(&mut sim, 30.0);
    assert_eq!(distance(&sim), 1.5);
}

#[test]
fn running_and_letting_go_runs_then_stops_to_the_idle() {
    let mut sim = load();
    hold(&mut sim, &[KeyCode::W, KeyCode::LeftShift]);
    sim.run(90).unwrap();
    let (_, hiker, a) = the_hiker(&sim);
    assert_eq!(hiker.state, "move");
    assert_eq!(a.clip, "run");
    // The clip carries it at its own 3.07 m/s, a cycle's mean.
    let at = body(&sim);
    sim.run(46).unwrap();
    let speed = (body(&sim) - at).with_y(0.0).length() * 60.0 / 46.0;
    assert!((2.6..3.4).contains(&speed), "ran at {speed} m/s");

    // Let go, the run's stop plays out into the idle, and it stands.
    hold(&mut sim, &[]);
    let mut gaits = vec![];
    for _ in 0..180 {
        sim.step().unwrap();
        let gait = the_hiker(&sim).1.state;
        if gaits.last() != Some(&gait) {
            gaits.push(gait.clone());
        }
    }
    assert_eq!(gaits, ["run_out", "run_stop", "idle"]);
    assert_eq!(the_hiker(&sim).2.clip, "idle");
    let at = body(&sim);
    sim.run(30).unwrap();
    let drift = (body(&sim) - at).length();
    assert!(drift < 1e-3, "drifted {drift} m standing");
    assert_posed_as_one(&parts(&sim));
}

/// On the trail's steepest ~28% slope (segment 71->72, +27.3% grade),
/// Foot IK lowers the pelvis and plants both the uphill and downhill toes
/// onto the terrain instead of sinking/floating ~10 cm (hiker P5, ADR-0095).
#[test]
fn foot_ik_plants_uphill_and_downhill_feet_on_the_steepest_slope() {
    let skeleton = engine_assets::skeleton::decode(
        &engine_assets::AssetStore::new(store())
            .get(SKELETON)
            .unwrap(),
    )
    .unwrap();
    let rest: Vec<Vec3> = skeleton
        .joints
        .iter()
        .map(|j| {
            Mat4::from_cols_array_2d(&j.inverse_bind_matrix)
                .inverse()
                .w_axis
                .truncate()
        })
        .collect();
    // Rocketbox L Toe0 (12) and R Toe0 (13), rest height 2.4 mm above sole.
    let toe_indices = [12_usize, 13_usize];

    // Segment 71->72 of the trail: +27.3% grade, heading northeast.
    let start = Vec3::new(-35.52, 32.83, -26.90);
    let ahead = (Vec3::new(-32.11, 34.19, -30.52) - start)
        .with_y(0.0)
        .normalize();
    let yaw = (-ahead.x).atan2(-ahead.z);

    let run_slope_walk = |with_ik: bool| -> (Vec<[f32; 2]>, Vec<[f32; 2]>, f32) {
        let mut sim = load();
        let p_ent = player(&sim);
        let body_ent = sim
            .world
            .query::<&SceneName>()
            .iter()
            .find(|(_, n)| n.0 == "hiker/body")
            .unwrap()
            .0;
        if !with_ik {
            sim.world
                .remove_one::<engine_anim::FootIk>(body_ent)
                .unwrap();
        }
        // Place player capsule and camera facing straight up the 27.3% grade.
        sim.world.get::<&mut Transform>(p_ent).unwrap().position = start + Vec3::Y * 0.95;
        sim.world.get::<&mut ThirdPerson>(p_ent).unwrap().facing = yaw;
        let cam_ent = sim
            .world
            .query::<&ThirdPersonCamera>()
            .iter()
            .next()
            .unwrap()
            .0;
        sim.world
            .get::<&mut ThirdPersonCamera>(cam_ent)
            .unwrap()
            .yaw = yaw;

        hold(&mut sim, &[KeyCode::W]);
        // Settle onto the slope for 20 ticks, then measure across 120 ticks
        // (~2 full walk strides up the 27% slope).
        let mut deepest_pelvis = 0.0_f32;
        let mut heights_per_tick = Vec::new();
        let mut local_ys_per_tick = Vec::new();
        for tick in 0..140 {
            sim.step().unwrap();
            if tick < 20 {
                continue;
            }
            if with_ik {
                assert_posed_as_one(&parts(&sim));
                if let Some(off) = sim
                    .world
                    .get::<&engine_anim::FootIk>(body_ent)
                    .unwrap()
                    .pelvis_offset
                {
                    deepest_pelvis = deepest_pelvis.min(off);
                }
            }
            let body_part = parts(&sim)
                .into_iter()
                .find(|p| p.name == "hiker/body")
                .unwrap();
            let palette = body_part.palette.unwrap();
            let t = body_part.transform;
            let place = Mat4::from_scale_rotation_translation(t.scale, t.rotation, t.position);
            let physics = sim.resources.required::<PhysicsState>();

            let mut heights = [0.0_f32; 2];
            let mut local_ys = [0.0_f32; 2];
            for (slot, &j) in toe_indices.iter().enumerate() {
                let local =
                    Mat4::from_cols_array_2d(&palette.matrices[j]).transform_point3(rest[j]);
                let world = place.transform_point3(local);
                let ground = physics
                    .cast_ray(world + Vec3::Y * 0.8, Vec3::NEG_Y, 2.5, Some(p_ent))
                    .unwrap()
                    .expect("terrain under toe")
                    .point
                    .y;
                heights[slot] = world.y - ground;
                local_ys[slot] = local.y;
            }
            heights_per_tick.push(heights);
            local_ys_per_tick.push(local_ys);
        }
        (heights_per_tick, local_ys_per_tick, deepest_pelvis)
    };

    let (no_ik_heights, anim_local_ys, _) = run_slope_walk(false);
    let (ik_heights, _, pelvis_drop) = run_slope_walk(true);

    let (mut no_ik_sink, mut no_ik_float) = (0.0_f32, 0.0_f32);
    let (mut ik_sink, mut ik_float) = (0.0_f32, 0.0_f32);
    let mut ik_abs_sum = 0.0_f32;
    let mut planted_samples = 0usize;
    for ((no_h, ik_h), anim_y) in no_ik_heights.iter().zip(&ik_heights).zip(&anim_local_ys) {
        for slot in 0..2 {
            // Only judge toes that the animation clip itself has planted
            // (`anim_y < 0.01`, i.e. flat-ground sole height ~2.4 mm).
            if anim_y[slot] < 0.01 {
                planted_samples += 1;
                no_ik_sink = no_ik_sink.min(no_h[slot]);
                no_ik_float = no_ik_float.max(no_h[slot]);
                ik_sink = ik_sink.min(ik_h[slot]);
                ik_float = ik_float.max(ik_h[slot]);
                ik_abs_sum += ik_h[slot].abs();
            }
        }
    }
    assert!(planted_samples > 40, "expected plenty of planted ticks");
    let ik_mean_abs = ik_abs_sum / planted_samples as f32;

    // Without Foot IK, the uphill planted toe sinks (~10 cm) and the downhill
    // planted toe floats (~13.5 cm) on the 27.3% slope.
    assert!(
        no_ik_sink < -0.06,
        "expected significant uphill sink without FootIk (got {no_ik_sink:.4} m)"
    );
    assert!(
        no_ik_float > 0.06,
        "expected significant downhill float without FootIk (got {no_ik_float:.4} m)"
    );
    // With Foot IK, uphill sink is eliminated (< 1.5 cm), worst downhill float
    // across convex heightfield ridges drops from ~13.5 cm to < 3.2 cm (mean
    // planted height error < 1.5 cm), and the pelvis lowers to keep the
    // downhill leg within reach.
    assert!(
        ik_sink > -0.015,
        "FootIk uphill planted toe still sank by {:.1} cm (without IK: {:.1} cm)",
        -ik_sink * 100.0,
        -no_ik_sink * 100.0
    );
    assert!(
        ik_float < 0.032,
        "FootIk downhill planted toe still floated by {:.1} cm (without IK: {:.1} cm)",
        ik_float * 100.0,
        no_ik_float * 100.0
    );
    assert!(
        ik_mean_abs < 0.016,
        "FootIk mean planted toe height error {:.2} cm is too high",
        ik_mean_abs * 100.0
    );
    assert!(
        pelvis_drop < -0.04,
        "expected pelvis to lower on 27% slope, got {pelvis_drop:.4} m"
    );
}

/// Something rigid on the hiker's back (ADR-0098, hiker P6): a box as a
/// part of the prefab, held by the joint `Bip01 Spine2`, stays on it
/// through a start, the walk, a turn and a stop, on the pose of the same
/// tick, foot IK and all. The shipped scene has none yet, so this is it
/// with one added.
#[test]
fn a_box_on_the_spine_stays_on_the_back() {
    let scenes = Path::new(ROOT).join("scenes");
    let hillside = format!("prefab_files = [{:?}]", scenes.join("hillside.toml"));
    let pack = r#"[[prefab.hiker.part]]
name = "pack"
components.MeshRef = { mesh = "cube", in_light_probes = false }
components.Material = { color = [0.55, 0.12, 0.05] }
# Spine2's axes: x up the back, y out of the chest, z to the left.
[prefab.hiker.part.components.AttachedTo]
joint = "Bip01 Spine2"
offset = { position = [0.02, -0.24, 0.0], scale = [0.46, 0.18, 0.3] }

"#;
    let before = "# The body the player moves";
    let scene = std::fs::read_to_string(scenes.join("hiker.toml")).unwrap();
    assert!(scene.contains(before));
    let scene = scene
        .replace("prefab_files = [\"hillside.toml\"]", &hillside)
        .replacen(before, &format!("{pack}{before}"), 1);
    let path = store().join("pack.toml");
    std::fs::write(&path, scene).unwrap();
    let mut sim = load_scene(&path);

    let skeleton = engine_assets::AssetStore::new(store()).get(SKELETON);
    let skeleton = engine_assets::skeleton::decode(&skeleton.unwrap()).unwrap();
    let spine = skeleton.joint_named("Bip01 Spine2").unwrap();
    let bound = Mat4::from_cols_array_2d(&skeleton.joints[spine].inverse_bind_matrix).inverse();
    let mut tipped = 0.0f32;
    for tick in 0..260 {
        match tick {
            20 => hold(&mut sim, &[KeyCode::W]),
            110 => hold(&mut sim, &[KeyCode::W, KeyCode::A]),
            170 => hold(&mut sim, &[]),
            _ => {}
        }
        sim.step().unwrap();
        let parts = parts(&sim);
        let names: Vec<&str> = parts.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(
            names,
            ["hiker/body", "hiker/hair", "hiker/head", "hiker/pack"]
        );
        let (body, pack) = (&parts[0], &parts[3]);
        assert!(pack.palette.is_none() && pack.posed_by.is_none());
        let t = body.transform;
        let figure = Mat4::from_scale_rotation_translation(t.scale, t.rotation, t.position);
        let palette = &body.palette.as_ref().unwrap().matrices;
        let joint = figure * Mat4::from_cols_array_2d(&palette[spine]) * bound;
        let want = joint.transform_point3(Vec3::new(0.02, -0.24, 0.0));
        let at = pack.transform.position;
        assert!(at.distance(want) < 1e-3, "tick {tick}: {at}, not {want}");
        // Behind the figure and over its hips, whichever way it faces.
        let from = at - t.position;
        let back = -from.dot(heading(t.rotation));
        assert!((0.1..0.45).contains(&back), "tick {tick}: {back} m behind");
        assert!(
            (1.0..1.45).contains(&from.y),
            "tick {tick}: {} m up",
            from.y
        );
        assert!(pack.transform.scale.distance(Vec3::new(0.46, 0.18, 0.3)) < 1e-3);
        let up = pack.transform.rotation * Vec3::X;
        tipped = tipped.max(up.angle_between(Vec3::Y).to_degrees());
    }
    assert!((1.0..25.0).contains(&tipped), "tipped {tipped} degrees");
}

/// The hiker breathes at every gait and looks around now and then, on
/// layers over the clips from `Bip01 Spine1` up (ADR-0099, hiker P4):
/// where it goes, how its feet are planted and everything below the chest
/// is bit for bit what it is without them.
#[test]
fn breathing_and_looking_around_leave_the_walk_alone() {
    let skeleton = engine_assets::AssetStore::new(store()).get(SKELETON);
    let skeleton = engine_assets::skeleton::decode(&skeleton.unwrap()).unwrap();
    let chest = skeleton.joint_named("Bip01 Spine1").unwrap();
    let head = skeleton.joint_named("Bip01 Head").unwrap();
    let above: Vec<bool> = (0..skeleton.joints.len())
        .map(|joint| {
            let mut up = Some(joint);
            while let Some(j) = up.filter(|&j| j != chest) {
                up = skeleton.joints[j].parent.map(usize::from);
            }
            up.is_some()
        })
        .collect();

    // As shipped, and with its layers changed.
    let hiker = |change: fn(&mut Animator)| {
        let sim = load();
        let mut animators = sim.world.query::<&mut Animator>();
        change(animators.iter().next().unwrap().1);
        drop(animators);
        sim
    };
    let mut plain = hiker(|a| a.layers.clear());
    let mut breathing = hiker(|a| {
        let clips: Vec<&str> = a.layers.iter().map(|l| l.clip.as_str()).collect();
        assert_eq!(clips, ["breathe", "idle_look"]);
        a.layers.truncate(1);
    });
    // The look from its start, rather than some seconds in.
    let mut looking = hiker(|a| a.layers[1].time = 0.0);

    let turned = |sim: &Sim, joint: usize| {
        let palette = parts(sim)[0].palette.clone().unwrap();
        Mat4::from_cols_array_2d(&palette.matrices[joint])
            .to_scale_rotation_translation()
            .1
    };
    let mut gaits = vec![];
    // The most each gait's chest has breathed, and the head looked.
    let (mut breathed, mut looked) = (vec![], 0.0f32);
    for tick in 0..480 {
        let keys: &[KeyCode] = match tick {
            0..60 => &[],
            60..200 => &[KeyCode::W],
            200..330 => &[KeyCode::W, KeyCode::LeftShift],
            _ => &[],
        };
        for sim in [&mut plain, &mut breathing, &mut looking] {
            hold(sim, keys);
            sim.step().unwrap();
        }
        let gait = the_hiker(&plain).1.state;
        if gaits.last() != Some(&gait) {
            gaits.push(gait.clone());
            breathed.push(0.0f32);
        }
        let before = parts(&plain);
        for sim in [&breathing, &looking] {
            assert_eq!(body(sim), body(&plain), "tick {tick}");
            let now = parts(sim);
            assert_posed_as_one(&now);
            assert_eq!(now[0].transform, before[0].transform, "tick {tick}");
            let palettes = [&now[0], &before[0]].map(|p| p.palette.as_ref().unwrap());
            for (joint, above) in above.iter().enumerate() {
                if !above {
                    assert_eq!(
                        palettes[0].matrices[joint], palettes[1].matrices[joint],
                        "tick {tick}: joint {joint}"
                    );
                }
            }
        }
        let off = |sim: &Sim, joint| {
            let angle = turned(sim, joint).angle_between(turned(&plain, joint));
            angle.to_degrees()
        };
        let most = breathed.last_mut().unwrap();
        *most = most.max(off(&breathing, chest));
        looked = looked.max(off(&looking, head));
    }
    assert_eq!(
        gaits,
        ["idle", "walk_start", "move", "run_out", "run_stop", "idle"]
    );
    for (gait, degrees) in gaits.iter().zip(&breathed) {
        // Let go just as the run's stop can be joined, that's a moment.
        if gait == "run_out" {
            continue;
        }
        assert!((0.1..3.0).contains(degrees), "{gait:?}: {degrees} degrees");
    }
    assert!((15.0..90.0).contains(&looked), "looked {looked} degrees");
}
