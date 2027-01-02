//! Combustion (ADR-0130) from a scene file: fired by a script, asleep until
//! then and after, its entity gone with its smoke, what's fixed solid to
//! it, and what's refused.

use std::path::{Path, PathBuf};

use engine_cli::{Game, InspectRequest, Response, RunRequest, SimSource, TestRequest};
use engine_core::sim::Sim;
use engine_core::{entity_named, Combustion, CombustionTrack, FireSolid};
use serde_json::Value;

const ASSETS: &str = "tests/fixtures/assets";
/// The imported box, a 1 m cube.
const BOX: &str = "d334da34b651685ed83d89c075b95722078b178df4da1228e12a9ff9b4a90225";

/// A scene of its own, and its directory, removed when dropped.
struct Scene(PathBuf);

impl Scene {
    fn new(name: &str, entities: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("weft-fire-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let text = format!(
            "[[system]]\nname = \"physics\"\n[[system]]\nname = \"combustion\"\n{entities}"
        );
        std::fs::write(dir.join("scene.toml"), text).unwrap();
        Self(dir)
    }

    fn path(&self) -> PathBuf {
        self.0.join("scene.toml")
    }

    fn inspect(&self, ticks: u64) -> Value {
        let request = InspectRequest {
            scene: Some(self.path()),
            ticks: Some(ticks),
            ..Default::default()
        };
        Game::engine().inspect_op(request).unwrap().into_json()
    }

    fn sim(&self) -> Sim {
        Game::engine()
            .build_sim(SimSource::Scene(self.path()), 1, Path::new(ASSETS))
            .unwrap()
    }
}

impl Drop for Scene {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn components<'a>(dump: &'a Value, name: &str) -> Option<&'a Value> {
    let entities = dump["entities"].as_array().unwrap();
    let found = entities
        .iter()
        .find(|e| e["components"]["SceneName"] == name);
    found.map(|e| &e["components"])
}

#[test]
fn a_gun_sleeps_between_bursts_and_a_blast_takes_its_entity_with_it() {
    let scene = Scene::new("both", "");
    let script = scene.0.join("gun.lua");
    std::fs::write(
        &script,
        "function on_tick(c, tick)\n  if tick == 4 or tick == 10 then\n    \
         return { Combustion = { fire = true } }\n  end\nend\n",
    )
    .unwrap();
    let text = std::fs::read_to_string(scene.path()).unwrap()
        + &format!(
            "[[entity]]\nname = \"gun\"\ncomponents.Transform = {{}}\n\
             components.Script = {{ path = {script:?}, function = \"on_tick\" }}\n\
             components.Combustion = {{ fuel = \"propellant\", triggered = true, linger = 0.2, \
             sources = [{{ duration = 0.05 }}] }}\n\
             [[entity]]\nname = \"blast\"\ncomponents.Transform = {{}}\n\
             components.Combustion = {{ fuel = \"explosive\", despawn = true, linger = 0.5, \
             start = 0.1, sources = [{{ duration = 0.05 }}] }}\n"
        );
    std::fs::write(scene.path(), text).unwrap();

    let track =
        |dump: &Value, name: &str| components(dump, name).unwrap()["CombustionTrack"].clone();
    let dump = scene.inspect(5);
    assert_eq!(track(&dump, "gun")["awake"], false);
    assert_eq!(track(&dump, "blast")["awake"], false);
    // The script's write at tick 4 is taken up in tick 5.
    let dump = scene.inspect(6);
    assert_eq!(track(&dump, "gun")["awake"], true);
    assert_eq!(track(&dump, "gun")["shots"], 1);
    assert!(components(&dump, "gun").unwrap()["Combustion"]["fire"].is_null());
    assert_eq!(track(&scene.inspect(12), "gun")["shots"], 2);
    // From tick 11: 3 of it coming in, and 12 of what lingers.
    assert_eq!(track(&scene.inspect(26), "gun")["awake"], true);
    let dump = scene.inspect(27);
    assert_eq!(track(&dump, "gun")["awake"], false);
    // Lit at 0.1 s and out 0.55 s later: there through tick 38.
    assert_eq!(track(&scene.inspect(39), "blast")["awake"], true);
    assert!(components(&scene.inspect(40), "blast").is_none());

    let request = TestRequest {
        scene: Some(scene.path()),
        ..Default::default()
    };
    let same = Game::engine().test_op(request).unwrap().into_json();
    assert_eq!(same["status"], "pass");
}

fn fixed(name: &str, transform: &str, collider: &str) -> String {
    format!(
        "[[entity]]\nname = \"{name}\"\ncomponents.Transform = {{ {transform} }}\n\
         components.RigidBody = {{ body_type = \"fixed\" }}\n\
         components.Collider = {{ {collider} }}\n"
    )
}

const FIRE: &str = "[[entity]]\nname = \"fire\"\ncomponents.Transform = {}\n\
     components.Combustion = { size = [4, 4, 4], sources = [{}] }\n";

fn solids(sim: &Sim) -> Vec<FireSolid> {
    let mut tracks = sim.world.query::<&CombustionTrack>();
    let (_, track) = tracks.iter().next().unwrap();
    track.solids().to_vec()
}

#[test]
fn whats_fixed_near_it_is_solid_to_it_and_nothing_else() {
    let shape = |kind: &str| format!("shape = {{ kind = {kind} }}");
    let mut entities = FIRE.to_string();
    for (name, x, kind) in [
        (
            "box",
            1.0,
            "\"box\", half_extents = [0.1, 1, 1]".to_string(),
        ),
        ("ball", -1.0, "\"sphere\", radius = 0.5".to_string()),
        (
            "post",
            0.5,
            "\"cylinder\", half_height = 1, radius = 0.1".to_string(),
        ),
        (
            "pill",
            -0.5,
            "\"capsule\", half_height = 1, radius = 0.1".to_string(),
        ),
        ("ground", 0.0, "\"half_space\"".to_string()),
        ("mesh", 1.5, format!("\"mesh\", mesh = \"{BOX}\"")),
        ("far", 90.0, "\"sphere\", radius = 0.5".to_string()),
    ] {
        entities += &fixed(name, &format!("position = [{x}, 0, 0]"), &shape(&kind));
    }
    let ball = shape("\"sphere\", radius = 0.5");
    entities += &fixed("sensor", "", &format!("{ball}, sensor = true"));
    entities += &fixed("ghost", "", &format!("{ball}, filter = 0"));
    entities += &fixed("crate", "position = [0, 3, 0]", &ball).replace("fixed", "dynamic");
    let scene = Scene::new("solids", &entities);
    let mut sim = scene.sim();
    sim.step().unwrap();
    let found = solids(&sim);
    let count = |is: fn(&FireSolid) -> bool| found.iter().filter(|s| is(s)).count();
    assert_eq!(count(|s| matches!(s, FireSolid::Box { .. })), 1);
    assert_eq!(count(|s| matches!(s, FireSolid::Ball { .. })), 1);
    assert_eq!(count(|s| matches!(s, FireSolid::Cylinder { .. })), 1);
    assert_eq!(count(|s| matches!(s, FireSolid::Capsule { .. })), 1);
    assert_eq!(count(|s| matches!(s, FireSolid::Below { .. })), 1);
    // A cube's twelve.
    assert_eq!(count(|s| matches!(s, FireSolid::Triangle(_))), 12);

    // A door that's taken out of the way is found out in the next tick.
    let door = entity_named(&sim.world, "box").unwrap();
    sim.world.despawn(door).unwrap();
    sim.step().unwrap();
    let found = solids(&sim);
    assert!(!found.iter().any(|s| matches!(s, FireSolid::Box { .. })));
    // And one that isn't to have any has none.
    let text = std::fs::read_to_string(scene.path()).unwrap();
    std::fs::write(
        scene.path(),
        text.replace("size = [4", "solids = false, size = [4"),
    )
    .unwrap();
    let mut sim = scene.sim();
    sim.step().unwrap();
    assert!(solids(&sim).is_empty());
}

#[test]
fn a_bad_one_is_refused_at_load_or_by_the_system() {
    for (name, fields, says) in [
        ("aim", "aim = [0, 0, 0, 3]", "aim"),
        ("linger", "linger = -1", "linger"),
        ("anchor", "anchor = [0, 0, 2]", "anchor"),
        ("key", "trigered = true", "trigered"),
    ] {
        let entity = FIRE.replace("size = [4, 4, 4]", fields);
        let scene = Scene::new(name, &entity);
        let request = RunRequest {
            scene: Some(scene.path()),
            ..Default::default()
        };
        let Err(error) = Game::engine().run_op(request) else {
            panic!("{name} loads");
        };
        assert_eq!(error.code, "SCENE_COMPONENT_ERROR", "{name}");
        assert!(error.message.contains(says), "{name}: {}", error.message);
    }
    let scene = Scene::new("rust", FIRE);
    let mut sim = scene.sim();
    sim.step().unwrap();
    for (_, it) in sim.world.query_mut::<&mut Combustion>() {
        it.cells = 7;
    }
    let (system, error) = sim.step().unwrap_err();
    assert_eq!(system, "combustion");
    assert_eq!(error.code, "COMBUSTION_INVALID");
    assert!(error.message.contains("'fire'"), "{}", error.message);
}
