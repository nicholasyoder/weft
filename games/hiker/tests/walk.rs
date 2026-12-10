//! Walking the hiker headless: no window or GPU. `Input` is injected the
//! way the live loop would, into the real scene on the trail's hillside.
//!
//! The ground's collider reads its heightmap from a store (ADR-0070), and
//! stepping the scene samples the hiker's clips (the engine's "animation"
//! system), which carry the body (root motion, ADR-0088), so each test
//! gets a store holding the trail's committed heightmap and the fixture
//! store's skeleton and the walk, walk_start and walk_stop clips
//! (`tests/fixtures/store`). The idle clip is 1.46 MB (hiker P13), too
//! big for a fixture, so these hold W from the first tick and never stand
//! still with the animation sampled; the run test takes the store away
//! once the ground is built, which leaves the clip choice to check
//! without sampling it.

use std::path::{Path, PathBuf};

use engine_anim::{Animator, MovedBy, PosedBy, RootMotion};
use engine_controller::FirstPerson;
use engine_core::sim::Sim;
use engine_core::{AssetsDir, Camera, Input, JointPalette, KeyCode, SceneName, Transform};
use engine_physics::PhysicsState;
use glam::{Mat4, Quat, Vec3};
use hiker::hiker::{Gait, Hiker};
use hiker::orbit::OrbitCamera;

const ROOT: &str = env!("CARGO_MANIFEST_DIR");
/// The walk clip's hash, in the fixture store.
const WALK: &str = "14e569ced992b94ed5480a6656bf25c5adb0383547ba139be5b359937a29a14d";
/// The skeleton's.
const SKELETON: &str = "e0aa18d348f09dd4dbde645158ab0235855b2d218daa96b0be5437fa98556d08";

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
    let (components, systems) = hiker::registry();
    let scene = Path::new(ROOT).join("scenes/hiker.toml");
    let mut sim = engine_scene::load(&scene, 1, &components, &systems)
        .unwrap_or_else(|e| panic!("{e:?}"))
        .0;
    sim.resources.insert(AssetsDir(store().to_path_buf()));
    engine_scene::settle_on_ground(&mut sim, &scene).unwrap_or_else(|e| panic!("{e:?}"));
    // The body starts 1.5 cm over the tread, so its first tick would be
    // in the air, at the controller's air acceleration, too slow to start
    // walking: the idle would be sampled. Start it on the ground.
    let entity = player(&sim);
    sim.world.get::<&mut FirstPerson>(entity).unwrap().grounded = true;
    sim
}

fn player(sim: &Sim) -> hecs::Entity {
    let mut q = sim.world.query::<&FirstPerson>();
    let (entity, _) = q.iter().next().expect("no player");
    entity
}

fn body(sim: &Sim) -> Vec3 {
    sim.world.get::<&Transform>(player(sim)).unwrap().position
}

fn controller(sim: &Sim) -> FirstPerson {
    *sim.world.get::<&FirstPerson>(player(sim)).unwrap()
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

/// The hiker's one `Hiker` and `Animator`, and the entity's name: the
/// world has exactly one of each.
fn the_hiker(sim: &Sim) -> (String, Hiker, Animator) {
    let mut q = sim.world.query::<(&SceneName, &Hiker, &Animator)>();
    let found: Vec<_> = q
        .iter()
        .map(|(_, (n, h, a))| (n.0.clone(), h.clone(), a.clone()))
        .collect();
    assert_eq!(found.len(), 1, "one Hiker and Animator");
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
    let mut q = sim.world.query::<(&OrbitCamera, &Transform, &Camera)>();
    let (_, (_, t, c)) = q.iter().next().expect("no orbit camera");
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

/// Horizontal unit vectors along the controller's view and to its right.
fn view(fp: &FirstPerson) -> (Vec3, Vec3) {
    let yaw = Quat::from_rotation_y(fp.yaw);
    (yaw * Vec3::NEG_Z, yaw * Vec3::X)
}

#[test]
fn the_hiker_is_three_parts_on_the_body_facing_up_the_trail() {
    let mut sim = load();
    // One tick: starting to walk, so the idle is never sampled.
    hold(&mut sim, &[KeyCode::W]);
    sim.step().unwrap();
    let parts = parts(&sim);
    let names: Vec<&str> = parts.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["hiker/body", "hiker/hair", "hiker/head"]);
    let (name, hiker, a) = the_hiker(&sim);
    assert_eq!(
        name, "hiker/body",
        "the body carries the Hiker and Animator"
    );
    // Asked to walk from standing: the walk's start, its motion left for
    // the body (ADR-0088), which is moved by this animator.
    assert_eq!(
        (hiker.gait, a.clip.as_str()),
        (Gait::WalkStart, "walk_start")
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
    let (ahead, _) = view(&controller(&sim));
    assert!(heading(parts[0].transform.rotation).dot(ahead) > 0.99);
}

#[test]
fn holding_w_starts_then_walks_up_the_trail_carried_by_the_clips() {
    let mut sim = load();
    let start = body(&sim);
    hold(&mut sim, &[KeyCode::W]);
    sim.run(120).unwrap();
    let fp = controller(&sim);
    let (ahead, _) = view(&fp);
    let moved = body(&sim) - start;
    let along = moved.dot(ahead);
    // The start's 0.61 m in its 0.967 s, then the walk at 1.40 m/s for
    // the rest of the 2 s (the clips' own ground motion: ADR-0088), up
    // the slope through the character physics.
    assert!((1.85..2.25).contains(&along), "walked {along} m: {moved}");
    assert!((moved - ahead * along).length() < 0.4, "{moved}");

    let (_, hiker, a) = the_hiker(&sim);
    assert_eq!(hiker.gait, Gait::Walk);
    assert_eq!(a.clip, "walk");
    assert!(a.looping);
    assert_eq!(a.clip_hash("walk"), Ok(WALK));
    assert!(
        (a.speed - 1.0).abs() < 1e-5,
        "plays the walk at its own pace"
    );
    // What the walk covered last tick, which moves the body this one: a
    // walking step forward.
    let entity = sim
        .world
        .query::<&Hiker>()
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
    [lowest[0], lowest[1]].map(|j| {
        let local = Mat4::from_cols_array_2d(&palette.matrices[j]).transform_point3(rest[j]);
        (place.transform_point3(local), local.y)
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
    let mut before: Option<[(Vec3, f32); 2]> = None;
    let mut fastest_planted = 0.0f32;
    let mut stop_from = None;
    for tick in 0..400 {
        if tick == 150 {
            hold(&mut sim, &[]);
        }
        sim.step().unwrap();
        let (_, hiker, a) = the_hiker(&sim);
        if gaits.last() != Some(&hiker.gait) {
            gaits.push(hiker.gait);
            if hiker.gait == Gait::WalkStop {
                stop_from = Some(body(&sim));
            }
        }
        let now = toes(&sim);
        if let Some(before) = before {
            // Down this tick and the one before: planted, not landing.
            for ((p, h), (q, was)) in now.iter().zip(&before) {
                if *h < 0.009 && *was < 0.009 {
                    let speed = (*p - *q).with_y(0.0).length() * 60.0;
                    fastest_planted = fastest_planted.max(speed);
                }
            }
        }
        before = Some(now);
        // The stop's end is where the idle (not in the fixture) begins.
        if hiker.gait == Gait::WalkStop && a.time >= 2.0 {
            break;
        }
    }
    assert_eq!(
        gaits,
        [Gait::WalkStart, Gait::Walk, Gait::WalkStop],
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
        let mut q = sim.world.query::<(&Hiker, &RootMotion)>();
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
    let yaw = controller(&sim).yaw;
    // Forward and right together: half right, relative to the camera.
    hold(&mut sim, &[KeyCode::W, KeyCode::D]);
    sim.run(60).unwrap();
    let fp = controller(&sim);
    assert_eq!(fp.yaw, yaw, "WASD doesn't turn the camera");
    let (ahead, right) = view(&fp);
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
    let fp = controller(&sim);
    let (ahead, right) = view(&fp);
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
    // pivot, under the ground at 3.6 m: the ray pulls it in.
    let entity = player(&sim);
    sim.world.get::<&mut FirstPerson>(entity).unwrap().pitch = 1.4;
    sim.step().unwrap();
    assert_eq!(controller(&sim).pitch, 0.6, "pitch clamped to the orbit");
    let pivot = body(&sim) + Vec3::Y * 0.65;
    let (eye, _) = camera(&sim);
    let reach = (eye - pivot).length();
    assert!(reach < 3.5, "not pulled in: {}", eye - pivot);
    let physics = sim.resources.required::<PhysicsState>();
    let above = physics
        .cast_ray(eye + Vec3::Y * 5.0, Vec3::NEG_Y, 10.0, Some(entity))
        .unwrap()
        .expect("no ground under the camera");
    assert!(above.distance > 5.0, "the camera is under the ground");
}

/// ADR-0089: the tick's scroll zooms the orbit, a notch (one line) away
/// from the player 15% closer, within the orbit's range; no scroll leaves
/// the distance where it was.
#[test]
fn the_wheel_zooms_the_camera_within_its_range() {
    // Walking: the fixture store has the walk's clips, not the idle's.
    let mut sim = load();
    hold(&mut sim, &[KeyCode::W]);
    sim.run(5).unwrap();
    let distance = |sim: &Sim| {
        let mut q = sim.world.query::<&OrbitCamera>();
        q.iter().next().expect("no orbit camera").1.distance
    };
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
    let pivot = body(&sim) + Vec3::Y * 0.65;
    let (eye, _) = camera(&sim);
    assert!(
        ((eye - pivot).length() - (near * near + 0.25).sqrt()).abs() < 0.01,
        "{}",
        eye - pivot
    );

    scroll(&mut sim, 0.0);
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
    sim.step().unwrap();
    // The run clips aren't in the fixture: past the first tick (the ground
    // built), take the store away and the animation system skips
    // sampling, leaving the clip choice; a start or a stop with no clip
    // playing counts as ended, and with nothing playing nothing moves
    // the body.
    sim.resources.remove::<AssetsDir>();
    // The start's first tick of motion, left before the store went, is
    // the last.
    sim.step().unwrap();
    let at = body(&sim);
    sim.run(88).unwrap();
    assert!(
        (body(&sim) - at).with_y(0.0).length() < 1e-4,
        "moved unplayed"
    );
    let (_, hiker, a) = the_hiker(&sim);
    assert_eq!(hiker.gait, Gait::Run);
    assert_eq!(a.clip, "run");
    assert!(a.sync, "walk to run in step");
    assert!((a.speed - 3.07 / 3.07).abs() < 0.01, "{}", a.speed);
    hold(&mut sim, &[]);
    sim.run(30).unwrap();
    let (_, hiker, a) = the_hiker(&sim);
    assert_eq!(hiker.gait, Gait::Idle);
    assert_eq!(a.clip, "idle");
    // Unsampled without a store, the parts still move as one.
    assert_posed_as_one(&parts(&sim));
}
