//! Walking the hiker headless: no window or GPU. `Input` is injected the
//! way the live loop would, into the real scene on the trail's hillside.
//!
//! The ground's collider reads its heightmap from a store (ADR-0070), and
//! stepping the scene samples the hiker's clips (the engine's "animation"
//! system), so each test gets a store holding the trail's committed
//! heightmap and the fixture store's skeleton and walk clip
//! (`tests/fixtures/store`). The idle clip is 1.46 MB (hiker P13), too
//! big for a fixture, so these hold W from the first tick and never stand
//! still with the animation sampled; the stop test takes the store away
//! once the ground is built, which leaves the clip choice to check
//! without sampling it.

use std::path::{Path, PathBuf};

use engine_anim::{Animator, PosedBy};
use engine_controller::FirstPerson;
use engine_core::sim::Sim;
use engine_core::{AssetsDir, Camera, Input, JointPalette, KeyCode, SceneName, Transform};
use engine_physics::PhysicsState;
use glam::{Quat, Vec3};
use hiker::hiker::{Gait, Hiker};
use hiker::orbit::OrbitCamera;

const ROOT: &str = env!("CARGO_MANIFEST_DIR");
/// The walk clip's hash, the one clip besides the skeleton in the fixture
/// store.
const WALK: &str = "a9fd6cfefd54c91bec7c78e7cb42fcc7726c0acbdbc51709de26b1ca58f78461";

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
    let (name, _, _) = the_hiker(&sim);
    assert_eq!(
        name, "hiker/body",
        "the body carries the Hiker and Animator"
    );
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
fn holding_w_walks_up_the_trail_playing_the_walk() {
    let mut sim = load();
    let start = body(&sim);
    hold(&mut sim, &[KeyCode::W]);
    sim.run(120).unwrap();
    let fp = controller(&sim);
    let (ahead, _) = view(&fp);
    let moved = body(&sim) - start;
    let along = moved.dot(ahead);
    // 1.4 m/s for 2 s, less ~0.1 m getting up to speed, and the bench's
    // edges the capsule slides along (2.42 m).
    assert!((2.2..2.85).contains(&along), "walked {along} m: {moved}");
    assert!((moved - ahead * along).length() < 0.4, "{moved}");

    let (_, hiker, a) = the_hiker(&sim);
    assert_eq!(hiker.gait, Gait::Walk);
    assert_eq!(a.clip, "walk");
    assert_eq!(a.clip_hash("walk"), Ok(WALK));
    assert!(
        (a.speed - 1.0).abs() < 1e-5,
        "plays the walk at its own pace"
    );
    let parts = parts(&sim);
    // The animation system sampled it into a pose, once, for every part.
    assert!(parts[0].palette.is_some(), "no joint palette");
    assert_posed_as_one(&parts);
    assert!(heading(parts[0].transform.rotation).dot(ahead) > 0.99);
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

#[test]
fn letting_go_stops_and_crossfades_to_the_idle() {
    let mut sim = load();
    hold(&mut sim, &[KeyCode::W, KeyCode::LeftShift]);
    sim.step().unwrap();
    // The run clip isn't in the fixture: past the first tick (the ground
    // built), take the store away and the animation system skips
    // sampling, leaving the clip choice.
    sim.resources.remove::<AssetsDir>();
    sim.run(89).unwrap();
    let (_, hiker, a) = the_hiker(&sim);
    assert_eq!(hiker.gait, Gait::Run);
    assert_eq!(a.clip, "run");
    assert!((a.speed - 3.07 / 3.07).abs() < 0.01, "{}", a.speed);
    hold(&mut sim, &[]);
    sim.run(30).unwrap();
    let (_, hiker, a) = the_hiker(&sim);
    assert_eq!(hiker.gait, Gait::Idle);
    assert_eq!(a.clip, "idle");
    assert_eq!(a.fade, 0.25, "crossfades");
    // Unsampled without a store, the parts still move as one.
    assert_posed_as_one(&parts(&sim));
}
