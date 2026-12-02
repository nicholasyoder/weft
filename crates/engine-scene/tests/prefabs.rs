//! Prefabs (ADR-0035): `[prefab.<name>]` definitions, inline or in
//! `prefab_files`, expanded at load into ordinary entities. Covers the
//! expansion rules (merge, Transform composition, parts and naming, file
//! resolution, determinism) and every structured error.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use engine_core::inspect::world_to_json;
use engine_core::Transform;
use engine_scene::{ComponentRegistry, SceneError, SystemRegistry};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Position {
    x: f32,
    y: f32,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Tag {
    label: String,
    #[serde(default)]
    weight: f32,
}

macro_rules! component {
    ($ty:ty, $name:literal, $load:ident, $dump:ident) => {
        fn $load(v: Value, b: &mut hecs::EntityBuilder) -> Result<(), serde_json::Error> {
            b.add(serde_json::from_value::<$ty>(v)?);
            Ok(())
        }
        fn $dump(e: &hecs::EntityRef) -> Option<(&'static str, Value)> {
            e.get::<&$ty>()
                .map(|c| ($name, serde_json::to_value(&*c).unwrap()))
        }
    };
}
component!(Position, "Position", load_position, dump_position);
component!(Tag, "Tag", load_tag, dump_tag);
component!(Transform, "Transform", load_transform, dump_transform);

fn registries() -> (ComponentRegistry, SystemRegistry) {
    let mut components = ComponentRegistry::new();
    components
        .register("Position", load_position, dump_position)
        .register("Tag", load_tag, dump_tag)
        .register("Transform", load_transform, dump_transform);
    (components, SystemRegistry::new())
}

/// A fresh scratch directory per call, so a scene and its prefab files can
/// sit side by side with relative paths between them.
fn scratch_dir() -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "engine-scene-prefab-test-{}-{n}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn write(dir: &Path, name: &str, contents: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, contents).unwrap();
    path
}

/// The loaded world's entities, as `inspect` dumps them.
fn load(path: &Path) -> Vec<Value> {
    let (components, systems) = registries();
    let (sim, dumpers) = engine_scene::load(path, 1, &components, &systems)
        .unwrap_or_else(|e| panic!("{} failed to load: {e}", path.display()));
    let json = world_to_json(&sim.world, sim.tick, 1, &dumpers);
    json["entities"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["components"].clone())
        .collect()
}

fn load_err(path: &Path) -> SceneError {
    let (components, systems) = registries();
    match engine_scene::load(path, 1, &components, &systems) {
        Err(e) => e,
        Ok(_) => panic!("{} should fail to load", path.display()),
    }
}

fn names(entities: &[Value]) -> Vec<&str> {
    entities
        .iter()
        .map(|e| e["SceneName"].as_str().unwrap())
        .collect()
}

const ROCK: &str = r#"
[prefab.rock.components.Position]
x = 1.0
y = 2.0
[prefab.rock.components.Tag]
label = "rock"
weight = 5.0
"#;

#[test]
fn an_instance_gets_the_prefabs_components_and_is_named_after_itself() {
    let dir = scratch_dir();
    let scene = write(
        &dir,
        "scene.toml",
        &format!(
            r#"{ROCK}
[[entity]]
name = "plain"
[entity.components.Position]
x = 0.0
y = 0.0

[[entity]]
name = "rock_a"
prefab = "rock"
"#
        ),
    );
    let entities = load(&scene);
    assert_eq!(names(&entities), ["plain", "rock_a"]);
    assert_eq!(entities[1]["Position"], json!({ "x": 1.0, "y": 2.0 }));
    assert_eq!(
        entities[1]["Tag"],
        json!({ "label": "rock", "weight": 5.0 })
    );
    assert_eq!(entities[1]["ScenePrefab"], "rock");
    assert!(
        entities[0].get("ScenePrefab").is_none(),
        "a plain entity has no ScenePrefab: {}",
        entities[0]
    );
}

#[test]
fn overrides_replace_fields_one_by_one_and_can_add_components() {
    let dir = scratch_dir();
    let scene = write(
        &dir,
        "scene.toml",
        &format!(
            r#"{ROCK}
[prefab.marker.components.Tag]
label = "marker"

[[entity]]
name = "heavy"
prefab = "rock"
components.Tag = {{ weight = 50.0 }}
components.Position = {{ y = -1.0 }}

[[entity]]
name = "placed_marker"
prefab = "marker"
components.Position = {{ x = 3.0, y = 4.0 }}
"#
        ),
    );
    let entities = load(&scene);
    // The fields the instance didn't set come from the prefab.
    assert_eq!(entities[0]["Position"], json!({ "x": 1.0, "y": -1.0 }));
    assert_eq!(
        entities[0]["Tag"],
        json!({ "label": "rock", "weight": 50.0 })
    );
    // A component the prefab doesn't have is added whole.
    assert_eq!(entities[1]["Position"], json!({ "x": 3.0, "y": 4.0 }));
    assert_eq!(entities[1]["Tag"]["label"], "marker");
}

#[test]
fn a_lone_transform_passes_through_and_nested_ones_compose() {
    let dir = scratch_dir();
    let scene = write(
        &dir,
        "scene.toml",
        r#"
[prefab.bare.components.Tag]
label = "bare"

# A prefab with its own frame: lifted 1 m and doubled.
[prefab.raised.components.Tag]
label = "raised"
[prefab.raised.components.Transform]
position = [0.0, 1.0, 0.0]
scale = [2.0, 2.0, 2.0]

[[entity]]
name = "bare"
prefab = "bare"
components.Transform = { position = [5.0, 0.0, 0.0], rotation = [0.0, 0.6, 0.0, 0.8] }

[[entity]]
name = "unplaced"
prefab = "raised"

[[entity]]
name = "raised"
prefab = "raised"
components.Transform = { position = [10.0, 0.0, 0.0], scale = [3.0, 3.0, 3.0] }
"#,
    );
    let entities = load(&scene);
    let transform = |i: usize| -> Transform {
        serde_json::from_value(entities[i]["Transform"].clone()).unwrap()
    };
    let as_written: Transform = serde_json::from_value(
        json!({ "position": [5.0, 0.0, 0.0], "rotation": [0.0, 0.6, 0.0, 0.8] }),
    )
    .unwrap();
    assert_eq!(
        transform(0),
        as_written,
        "with nothing to compose, the instance's Transform is taken as written"
    );
    assert_eq!(transform(1).position.y, 1.0);
    assert_eq!(transform(1).scale.x, 2.0);
    // The prefab's 1 m lift is in its own frame, so the instance's 3x
    // scale makes it 3 m.
    let raised = transform(2);
    assert_eq!(raised.position.to_array(), [10.0, 3.0, 0.0]);
    assert_eq!(raised.scale.to_array(), [6.0, 6.0, 6.0]);
}

const CRATE: &str = r#"
[prefab.crate.components.Tag]
label = "crate"
weight = 1.0

[[prefab.crate.part]]
name = "body"
[prefab.crate.part.components.Position]
x = 0.0
y = 0.0

[[prefab.crate.part]]
name = "lid"
[prefab.crate.part.components.Tag]
label = "lid"
[prefab.crate.part.components.Transform]
position = [0.0, 0.5, 0.0]
rotation = [0.0, 0.0, 0.6, 0.8]
"#;

#[test]
fn multi_part_instances_expand_in_part_order_with_shared_components() {
    let dir = scratch_dir();
    let scene = write(
        &dir,
        "scene.toml",
        &format!(
            r#"{CRATE}
[[entity]]
name = "first"

[[entity]]
name = "crate"
prefab = "crate"
components.Transform = {{ position = [2.0, 0.0, 0.0], scale = [2.0, 2.0, 2.0] }}

[[entity]]
name = "last"

[[entity]]
name = "red_crate"
prefab = "crate"
[entity.parts.lid.components.Tag]
weight = 9.0
"#
        ),
    );
    let entities = load(&scene);
    assert_eq!(
        names(&entities),
        [
            "first",
            "crate/body",
            "crate/lid",
            "last",
            "red_crate/body",
            "red_crate/lid"
        ]
    );
    // Shared components reach every part; a part's own fields win.
    assert_eq!(
        entities[1]["Tag"],
        json!({ "label": "crate", "weight": 1.0 })
    );
    assert_eq!(entities[2]["Tag"], json!({ "label": "lid", "weight": 1.0 }));
    assert_eq!(entities[1]["ScenePrefab"], "crate");
    assert_eq!(entities[2]["ScenePrefab"], "crate");

    // The body has no Transform of its own, so it's the instance's.
    assert_eq!(entities[1]["Transform"]["position"], json!([2.0, 0.0, 0.0]));
    // The lid's 0.5 m lift doubles with the instance's scale.
    let lid: Transform = serde_json::from_value(entities[2]["Transform"].clone()).unwrap();
    assert_eq!(lid.position.to_array(), [2.0, 1.0, 0.0]);
    assert_eq!(lid.scale.to_array(), [2.0, 2.0, 2.0]);

    // A per-part override touches only that part of that instance.
    assert_eq!(entities[5]["Tag"], json!({ "label": "lid", "weight": 9.0 }));
    assert_eq!(entities[4]["Tag"]["weight"], 1.0);
    assert_eq!(entities[2]["Tag"]["weight"], 1.0);
    // An instance without a Transform leaves the body without one.
    assert!(entities[4].get("Transform").is_none());
}

#[test]
fn prefab_files_resolve_against_the_scene_and_serve_several_scenes() {
    let dir = scratch_dir();
    write(&dir, "lib/props.toml", ROCK);
    write(&dir, "lib/crates.toml", CRATE);
    let scene_text = r#"
prefab_files = ["lib/props.toml", "lib/crates.toml"]

[[entity]]
name = "rock"
prefab = "rock"

[[entity]]
name = "crate"
prefab = "crate"
"#;
    let a = write(&dir, "a.toml", scene_text);
    let b = write(
        &dir,
        "nested/b.toml",
        &scene_text.replace("lib/", "../lib/"),
    );

    let (components, systems) = registries();
    let (_, _, files) = engine_scene::load_with_files(&a, 1, &components, &systems).unwrap();
    assert_eq!(
        files,
        [dir.join("lib/props.toml"), dir.join("lib/crates.toml")]
    );

    let from_a = load(&a);
    assert_eq!(names(&from_a), ["rock", "crate/body", "crate/lid"]);
    assert_eq!(from_a, load(&b), "the same library expands the same way");
}

#[test]
fn expansion_is_deterministic() {
    let dir = scratch_dir();
    write(&dir, "props.toml", CRATE);
    let scene = write(
        &dir,
        "scene.toml",
        &format!(
            "prefab_files = [\"props.toml\"]\n{ROCK}\n{}",
            (0..20)
                .map(|i| format!(
                    "[[entity]]\nname = \"e{i}\"\nprefab = \"{}\"\ncomponents.Transform = {{ position = [{i}.0, 0.0, 0.0] }}\n",
                    if i % 3 == 0 { "crate" } else { "rock" }
                ))
                .collect::<String>()
        ),
    );
    let first = load(&scene);
    assert_eq!(first.len(), 27);
    for _ in 0..3 {
        assert_eq!(load(&scene), first);
    }
}

/// Each case is a scene body (plus, optionally, a `props.toml`), the code
/// it must fail with, and a fragment the message must contain.
fn assert_fails(scene: &str, props: Option<&str>, code: &str, mentions: &str) -> SceneError {
    let dir = scratch_dir();
    if let Some(props) = props {
        write(&dir, "props.toml", props);
    }
    let path = write(&dir, "scene.toml", scene);
    let err = load_err(&path);
    assert_eq!(err.code(), code, "{err}");
    let message = err.to_string();
    assert!(message.contains(mentions), "{code}: {message}");
    err
}

#[test]
fn an_unknown_prefab_names_the_ones_that_exist() {
    let err = assert_fails(
        &format!("{ROCK}\n[[entity]]\nname = \"r\"\nprefab = \"rok\"\n"),
        None,
        "SCENE_UNKNOWN_PREFAB",
        "'rok'",
    );
    let SceneError::UnknownPrefab {
        entity, available, ..
    } = err
    else {
        panic!("wrong variant: {err:?}")
    };
    assert_eq!(entity, "r");
    assert_eq!(available, ["rock"]);
}

#[test]
fn a_prefab_defined_twice_is_an_error_wherever_the_two_are() {
    assert_fails(
        &format!("prefab_files = [\"props.toml\"]\n{ROCK}"),
        Some(ROCK),
        "SCENE_DUPLICATE_PREFAB",
        "props.toml",
    );
    let err = assert_fails(
        "prefab_files = [\"props.toml\", \"props.toml\"]\n",
        Some(ROCK),
        "SCENE_DUPLICATE_PREFAB",
        "'rock'",
    );
    let SceneError::DuplicatePrefab { defined_in, .. } = err else {
        panic!("wrong variant: {err:?}")
    };
    assert!(defined_in.iter().all(|f| f.ends_with("props.toml")));
}

#[test]
fn prefab_file_errors_name_the_file() {
    let err = assert_fails(
        "prefab_files = [\"missing.toml\"]\n",
        None,
        "SCENE_PREFAB_READ_ERROR",
        "missing.toml",
    );
    assert!(
        matches!(err, SceneError::PrefabReadFailed { file, .. } if file.ends_with("missing.toml"))
    );
    assert_fails(
        "prefab_files = [\"props.toml\"]\n",
        Some("[prefab.rock.components.Tag\n"),
        "SCENE_PREFAB_PARSE_ERROR",
        "props.toml",
    );
    // A library holds prefabs only: no entities, and no includes of its
    // own, so there's no include cycle to chase.
    assert_fails(
        "prefab_files = [\"props.toml\"]\n",
        Some("prefab_files = [\"props.toml\"]\n"),
        "SCENE_PREFAB_PARSE_ERROR",
        "prefab_files",
    );
    assert_fails(
        "prefab_files = [\"props.toml\"]\n",
        Some("[[entity]]\nname = \"stray\"\n"),
        "SCENE_PREFAB_PARSE_ERROR",
        "entity",
    );
}

#[test]
fn malformed_prefab_definitions_fail_even_when_unused() {
    assert_fails(
        "[prefab.empty]\n",
        None,
        "SCENE_PREFAB_ERROR",
        "no components and no parts",
    );
    assert_fails(
        "[[prefab.p.part]]\nname = \"a\"\n[[prefab.p.part]]\nname = \"a\"\n",
        None,
        "SCENE_PREFAB_ERROR",
        "two parts named 'a'",
    );
    assert_fails(
        "[[prefab.p.part]]\nname = \"a/b\"\n",
        None,
        "SCENE_PREFAB_ERROR",
        "'a/b'",
    );
    assert_fails(
        "[[prefab.p.part]]\nname = \"\"\n",
        None,
        "SCENE_PREFAB_ERROR",
        "non-empty",
    );
    // Parts can't instantiate other prefabs: no nesting, so no recursion.
    assert_fails(
        "[[prefab.p.part]]\nname = \"a\"\nprefab = \"p\"\n",
        None,
        "SCENE_PARSE_ERROR",
        "prefab",
    );
    // A misspelled key is denied rather than ignored.
    assert_fails(
        "[prefab.p.component.Tag]\nlabel = \"x\"\n",
        None,
        "SCENE_PARSE_ERROR",
        "component",
    );
}

#[test]
fn bad_instances_fail_with_the_entity_and_part() {
    let crate_instance =
        |extra: &str| format!("{CRATE}\n[[entity]]\nname = \"c\"\nprefab = \"crate\"\n{extra}");

    let err = assert_fails(
        &crate_instance("components.Tag = { weight = 2.0 }\n"),
        None,
        "SCENE_PREFAB_INSTANCE_ERROR",
        "[entity.parts.<part>.components.Tag]",
    );
    assert!(
        matches!(&err, SceneError::InvalidInstance { entity, part: None, .. } if entity == "c")
    );

    let err = assert_fails(
        &crate_instance("[entity.parts.handle.components.Tag]\nweight = 2.0\n"),
        None,
        "SCENE_PREFAB_INSTANCE_ERROR",
        "(parts: body, lid)",
    );
    assert!(matches!(&err, SceneError::InvalidInstance { part: Some(p), .. } if p == "handle"));

    assert_fails(
        &crate_instance("[entity.parts.lid.components.Transform]\nposition = [0.0, 1.0, 0.0]\n"),
        None,
        "SCENE_PREFAB_INSTANCE_ERROR",
        "`Transform` on part 'lid'",
    );
    // The lid is rotated, so a non-uniform placement would shear it.
    assert_fails(
        &crate_instance("components.Transform = { scale = [1.0, 2.0, 1.0] }\n"),
        None,
        "SCENE_PREFAB_INSTANCE_ERROR",
        "shear",
    );
    assert_fails(
        &format!("{ROCK}\n[[entity]]\nname = \"r\"\nprefab = \"rock\"\n[entity.parts.top.components.Tag]\nweight = 1.0\n"),
        None,
        "SCENE_PREFAB_INSTANCE_ERROR",
        "has no parts",
    );
    assert_fails(
        "[[entity]]\nname = \"r\"\n[entity.parts.top.components.Tag]\nlabel = \"x\"\n",
        None,
        "SCENE_PREFAB_INSTANCE_ERROR",
        "without a `prefab`",
    );
    assert_fails(
        &format!("{ROCK}\n[[entity]]\nname = \"r\"\nprefabs = \"rock\"\n"),
        None,
        "SCENE_PARSE_ERROR",
        "prefabs",
    );
}

#[test]
fn component_errors_on_an_instance_name_the_prefab() {
    let err = assert_fails(
        "[prefab.p.components.Tag]\nlabel = 3\n[[entity]]\nname = \"bad\"\nprefab = \"p\"\n",
        None,
        "SCENE_COMPONENT_ERROR",
        "entity 'bad' (prefab 'p') component 'Tag'",
    );
    assert!(
        matches!(err, SceneError::ComponentDeserializeFailed { prefab: Some(p), .. } if p == "p")
    );
    assert_fails(
        "[[prefab.p.part]]\nname = \"a\"\n[prefab.p.part.components.Nope]\n[[entity]]\nname = \"bad\"\nprefab = \"p\"\n",
        None,
        "SCENE_UNKNOWN_COMPONENT",
        "entity 'bad/a' (prefab 'p')",
    );
    // A plain entity's message is unchanged.
    assert_fails(
        "[[entity]]\nname = \"bad\"\n[entity.components.Tag]\nlabel = 3\n",
        None,
        "SCENE_COMPONENT_ERROR",
        "entity 'bad' component 'Tag'",
    );
}
