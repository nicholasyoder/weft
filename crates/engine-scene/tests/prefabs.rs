//! Prefabs (ADR-0035): `[prefab.<name>]` definitions, inline or in
//! `prefab_files`, expanded at load into ordinary entities. Covers the
//! expansion rules (merge, Transform composition, parts and naming, file
//! resolution, determinism) and every structured error.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use engine_core::inspect::sim_to_json;
use engine_core::Transform;
use engine_scene::{ComponentRegistry, PrefabUser, SceneError, SystemRegistry};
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
    let json = sim_to_json(&sim, 1, &dumpers);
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
        used_by, available, ..
    } = err
    else {
        panic!("wrong variant: {err:?}")
    };
    assert_eq!(used_by, PrefabUser::Entity("r".to_string()));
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
    // A file is read once however many times it's listed (ADR-0056), so
    // listing it twice is not a second definition.
    let dir = scratch_dir();
    write(&dir, "props.toml", ROCK);
    let scene = write(
        &dir,
        "scene.toml",
        "prefab_files = [\"props.toml\", \"./props.toml\"]\n[[entity]]\nname = \"r\"\nprefab = \"rock\"\n",
    );
    assert_eq!(load(&scene).len(), 1);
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
    // A library holds prefabs and its own includes only: no entities.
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
    // A part placing a prefab that doesn't exist, used or not (ADR-0056).
    assert_fails(
        "[[prefab.p.part]]\nname = \"a\"\nprefab = \"q\"\n",
        None,
        "SCENE_UNKNOWN_PREFAB",
        "prefab 'p' part 'a' places unknown prefab 'q'",
    );
    // A prefab-level `prefab` (a variant) isn't a thing: nesting is by part.
    assert_fails(
        "[prefab.p]\nprefab = \"q\"\n",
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

// ---------------------------------------------------------------------
// Nested prefabs and library includes (ADR-0056): a part that places
// another prefab, and libraries that list their own `prefab_files`.
// ---------------------------------------------------------------------

/// A small kit, shaped like the alley's facades: modules (one plain, one
/// multi-part with a shared frame that cancels its catalogue position),
/// and a wall placing them per column, plus a plain collider part.
const MODULES: &str = r#"
[prefab.plaster.components.Tag]
label = "plaster"
[prefab.plaster.components.Transform]
position = [0.0, -4.0, 0.0]

[prefab.window.components.Transform]
position = [-12.0, 0.0, 0.0]
[[prefab.window.part]]
name = "frame"
components.Tag = { label = "frame" }
[[prefab.window.part]]
name = "glass"
components.Tag = { label = "glass", weight = 0.5 }
components.Transform = { position = [0.0, 0.0, 0.25] }
"#;

const WALL: &str = r#"
[prefab.wall.components.Tag]
label = "wall"
weight = 9.0

[[prefab.wall.part]]
name = "c0"
prefab = "plaster"
components.Transform = { position = [0.0, 0.0, 0.0] }

[[prefab.wall.part]]
name = "c1"
prefab = "window"
components.Transform = { position = [3.0, 0.0, 0.0] }

[[prefab.wall.part]]
name = "c2"
prefab = "window"
components.Transform = { position = [6.0, 0.0, 0.0] }
[prefab.wall.part.parts.glass.components.Tag]
label = "lit"

[[prefab.wall.part]]
name = "collider"
components.Position = { x = 1.0, y = 2.0 }
"#;

fn kit_scene(entity: &str) -> PathBuf {
    let dir = scratch_dir();
    write(&dir, "kit/modules.toml", MODULES);
    write(
        &dir,
        "kit/walls.toml",
        &format!("prefab_files = [\"modules.toml\"]\n{WALL}"),
    );
    write(
        &dir,
        "scene.toml",
        &format!("prefab_files = [\"kit/walls.toml\"]\n{entity}"),
    )
}

fn by_name<'a>(entities: &'a [Value], name: &str) -> &'a Value {
    entities
        .iter()
        .find(|e| e["SceneName"] == name)
        .unwrap_or_else(|| panic!("no entity {name}"))
}

fn position(entity: &Value) -> [f32; 3] {
    let p = &entity["Transform"]["position"];
    [0, 1, 2].map(|i| p[i].as_f64().unwrap() as f32)
}

#[test]
fn nested_parts_expand_in_place_named_by_their_path() {
    let scene = kit_scene("[[entity]]\nname = \"west\"\nprefab = \"wall\"\n");
    let entities = load(&scene);
    assert_eq!(
        names(&entities),
        [
            "west/c0",
            "west/c1/frame",
            "west/c1/glass",
            "west/c2/frame",
            "west/c2/glass",
            "west/collider",
        ]
    );
    // `ScenePrefab` is the prefab that defines the entity: the module for
    // a module's part, the wall for its own.
    let prefabs: Vec<&str> = entities
        .iter()
        .map(|e| e["ScenePrefab"].as_str().unwrap())
        .collect();
    assert_eq!(
        prefabs,
        ["plaster", "window", "window", "window", "window", "wall"]
    );
}

#[test]
fn transforms_compose_through_every_level() {
    // The wall turned a quarter turn about +Y and doubled: +X becomes -Z.
    let scene = kit_scene(
        r#"[[entity]]
name = "east"
prefab = "wall"
components.Transform = { position = [10.0, 0.0, 0.0], rotation = [0.0, 0.70710677, 0.0, 0.70710677], scale = [2.0, 2.0, 2.0] }
"#,
    );
    let entities = load(&scene);
    // glass in c1: part (0,0,0.25) in the window's frame (-12,0,0), in the
    // column (3,0,0): (-9, 0, 0.25), doubled (-18, 0, 0.5), turned
    // (0.5, 0, 18), placed (10.5, 0, 18).
    let glass = position(by_name(&entities, "east/c1/glass"));
    for (got, want) in glass.iter().zip([10.5, 0.0, 18.0]) {
        assert!((got - want).abs() < 1e-4, "{glass:?}");
    }
    assert_eq!(
        by_name(&entities, "east/c1/glass")["Transform"]["scale"],
        json!([2.0, 2.0, 2.0])
    );
    // A single-entity module: column (0,0,0) over the module's (0,-4,0).
    let plaster = position(by_name(&entities, "east/c0"));
    for (got, want) in plaster.iter().zip([10.0, -8.0, 0.0]) {
        assert!((got - want).abs() < 1e-4, "{plaster:?}");
    }
}

#[test]
fn a_nested_kit_loads_like_the_same_entities_written_flat() {
    // Translations only, so every composed value is exact.
    let nested = kit_scene(
        "[[entity]]\nname = \"w\"\nprefab = \"wall\"\ncomponents.Transform = { position = [100.0, 0.0, 0.0] }\n",
    );
    let flat = write(
        &scratch_dir(),
        "flat.toml",
        r#"
[[entity]]
name = "w/c0"
components.Tag = { label = "plaster", weight = 9.0 }
components.Transform = { position = [100.0, -4.0, 0.0] }
[[entity]]
name = "w/c1/frame"
components.Tag = { label = "frame", weight = 9.0 }
components.Transform = { position = [91.0, 0.0, 0.0] }
[[entity]]
name = "w/c1/glass"
components.Tag = { label = "glass", weight = 0.5 }
components.Transform = { position = [91.0, 0.0, 0.25] }
[[entity]]
name = "w/c2/frame"
components.Tag = { label = "frame", weight = 9.0 }
components.Transform = { position = [94.0, 0.0, 0.0] }
[[entity]]
name = "w/c2/glass"
components.Tag = { label = "lit", weight = 0.5 }
components.Transform = { position = [94.0, 0.0, 0.25] }
[[entity]]
name = "w/collider"
components.Tag = { label = "wall", weight = 9.0 }
components.Position = { x = 1.0, y = 2.0 }
components.Transform = { position = [100.0, 0.0, 0.0] }
"#,
    );
    let mut nested = load(&nested);
    for e in &mut nested {
        e.as_object_mut().unwrap().remove("ScenePrefab");
    }
    assert_eq!(nested, load(&flat));
}

#[test]
fn overrides_reach_any_depth_and_the_outermost_wins() {
    let scene = kit_scene(
        r#"[[entity]]
name = "west"
prefab = "wall"
[entity.parts."c1/glass".components.Tag]
label = "tinted"
[entity.parts."c2/glass".components.Tag]
weight = 2.0
[entity.parts.c0.components.Tag]
weight = 3.0
"#,
    );
    let entities = load(&scene);
    // The instance's override over the module's part.
    assert_eq!(
        by_name(&entities, "west/c1/glass")["Tag"],
        json!({"label": "tinted", "weight": 0.5})
    );
    // The instance's over the wall's own per-part override ("lit"), field
    // by field.
    assert_eq!(
        by_name(&entities, "west/c2/glass")["Tag"],
        json!({"label": "lit", "weight": 2.0})
    );
    // The wall's shared components are the lowest layer: under the module.
    assert_eq!(
        by_name(&entities, "west/c1/frame")["Tag"],
        json!({"label": "frame", "weight": 9.0})
    );
    assert_eq!(
        by_name(&entities, "west/c0")["Tag"],
        json!({"label": "plaster", "weight": 3.0})
    );
}

#[test]
fn overrides_must_name_an_entity_the_instance_spawns() {
    let fails = |entity: &str, code: &str, mentions: &str| {
        let scene = kit_scene(entity);
        let err = load_err(&scene);
        assert_eq!(err.code(), code, "{err}");
        assert!(err.to_string().contains(mentions), "{err}");
        err
    };
    // `c1` is a window, not one entity: name its part.
    let err = fails(
        "[[entity]]\nname = \"w\"\nprefab = \"wall\"\n[entity.parts.c1.components.Tag]\nlabel = \"x\"\n",
        "SCENE_PREFAB_INSTANCE_ERROR",
        "(parts: c0, c1/frame, c1/glass, c2/frame, c2/glass, collider)",
    );
    assert!(matches!(&err, SceneError::InvalidInstance { part: Some(p), .. } if p == "c1"));
    fails(
        "[[entity]]\nname = \"w\"\nprefab = \"wall\"\n[entity.parts.\"c1/glass\".components.Transform]\nposition = [0.0, 1.0, 0.0]\n",
        "SCENE_PREFAB_INSTANCE_ERROR",
        "`Transform` on part 'c1/glass'",
    );
}

/// Writes `MODULES` and a library with `wall` as given, and loads a scene
/// using it, expecting `code`.
fn wall_fails(wall: &str, code: &str, mentions: &str) -> SceneError {
    let dir = scratch_dir();
    write(&dir, "props.toml", &format!("{MODULES}\n{wall}"));
    let scene = write(&dir, "scene.toml", "prefab_files = [\"props.toml\"]\n");
    let err = load_err(&scene);
    assert_eq!(err.code(), code, "{err}");
    assert!(err.to_string().contains(mentions), "{err}");
    err
}

#[test]
fn a_nested_part_is_checked_like_an_instance_even_when_unused() {
    let err = wall_fails(
        "[[prefab.wall.part]]\nname = \"c1\"\nprefab = \"window\"\ncomponents.Tag = { label = \"x\" }\n",
        "SCENE_PREFAB_ERROR",
        "[prefab.wall.part.parts.<part>.components.Tag]",
    );
    assert!(
        matches!(&err, SceneError::InvalidPrefab { prefab, part: Some(p), .. } if prefab == "wall" && p == "c1")
    );
    let err = wall_fails(
        "[[prefab.wall.part]]\nname = \"c1\"\nprefab = \"window\"\n[prefab.wall.part.parts.pane.components.Tag]\nlabel = \"x\"\n",
        "SCENE_PREFAB_ERROR",
        "unknown part 'pane' of prefab 'window' (parts: frame, glass)",
    );
    assert!(matches!(&err, SceneError::InvalidPrefab { part: Some(p), .. } if p == "c1/pane"));
    wall_fails(
        "[[prefab.wall.part]]\nname = \"c1\"\nprefab = \"window\"\n[prefab.wall.part.parts.glass.components.Transform]\nposition = [0.0, 1.0, 0.0]\n",
        "SCENE_PREFAB_ERROR",
        "`Transform` on part 'glass'",
    );
    wall_fails(
        "[[prefab.wall.part]]\nname = \"c1\"\ncomponents.Tag = { label = \"x\" }\n[prefab.wall.part.parts.glass.components.Tag]\nlabel = \"x\"\n",
        "SCENE_PREFAB_ERROR",
        "without a `prefab`",
    );
    let err = wall_fails(
        "[[prefab.wall.part]]\nname = \"c1\"\nprefab = \"windw\"\n",
        "SCENE_UNKNOWN_PREFAB",
        "prefab 'wall' part 'c1' places unknown prefab 'windw'",
    );
    let SceneError::UnknownPrefab { used_by, .. } = err else {
        panic!("wrong variant")
    };
    assert_eq!(
        used_by,
        PrefabUser::Part {
            prefab: "wall".to_string(),
            part: "c1".to_string()
        }
    );
}

#[test]
fn prefabs_that_place_each_other_are_a_cycle_even_when_unused() {
    let err = assert_fails(
        "[[prefab.a.part]]\nname = \"x\"\nprefab = \"b\"\n[[prefab.b.part]]\nname = \"y\"\nprefab = \"c\"\n[[prefab.c.part]]\nname = \"z\"\nprefab = \"a\"\n",
        None,
        "SCENE_PREFAB_CYCLE",
        "a -> b -> c -> a",
    );
    let SceneError::PrefabCycle { chain, .. } = err else {
        panic!("wrong variant")
    };
    assert_eq!(chain, ["a", "b", "c", "a"]);
    assert_fails(
        "[[prefab.a.part]]\nname = \"me\"\nprefab = \"a\"\n",
        None,
        "SCENE_PREFAB_CYCLE",
        "a -> a",
    );
}

#[test]
fn a_shear_deep_in_a_kit_names_the_chain() {
    // A non-uniform column scale over the window's rotated glass.
    let rotated = MODULES.replace(
        "components.Transform = { position = [0.0, 0.0, 0.25] }",
        "components.Transform = { position = [0.0, 0.0, 0.25], rotation = [0.0, 0.0, 0.6, 0.8] }",
    );
    let dir = scratch_dir();
    write(
        &dir,
        "props.toml",
        &format!("{rotated}\n[[prefab.wall.part]]\nname = \"c1\"\nprefab = \"window\"\ncomponents.Transform = {{ scale = [1.0, 2.0, 1.0] }}\n"),
    );
    let scene = write(
        &dir,
        "scene.toml",
        "prefab_files = [\"props.toml\"]\n[[entity]]\nname = \"w\"\nprefab = \"wall\"\n",
    );
    let err = load_err(&scene);
    assert_eq!(err.code(), "SCENE_PREFAB_INSTANCE_ERROR");
    assert!(err.to_string().contains("wall -> window"), "{err}");
    assert!(matches!(&err, SceneError::InvalidInstance { part: Some(p), .. } if p == "c1/glass"));
}

#[test]
fn libraries_include_libraries_relative_to_themselves_once_each() {
    let dir = scratch_dir();
    // scene -> kit/walls.toml -> kit/modules.toml and ../shared.toml;
    // the scene lists shared.toml itself too (a diamond).
    write(&dir, "kit/modules.toml", MODULES);
    write(
        &dir,
        "kit/walls.toml",
        &format!("prefab_files = [\"modules.toml\", \"../shared.toml\"]\n{WALL}"),
    );
    write(&dir, "shared.toml", ROCK);
    let scene = write(
        &dir,
        "scene.toml",
        "prefab_files = [\"shared.toml\", \"kit/walls.toml\"]\n[[entity]]\nname = \"w\"\nprefab = \"wall\"\n[[entity]]\nname = \"r\"\nprefab = \"rock\"\n",
    );
    let (components, systems) = registries();
    let (_, _, files) = engine_scene::load_with_files(&scene, 1, &components, &systems).unwrap();
    assert_eq!(
        files,
        [
            dir.join("shared.toml"),
            dir.join("kit/walls.toml"),
            dir.join("kit/modules.toml"),
        ]
    );
    assert_eq!(load(&scene).len(), 7);
}

#[test]
fn include_errors_name_the_chain() {
    let dir = scratch_dir();
    write(
        &dir,
        "kit/walls.toml",
        "prefab_files = [\"modules.toml\"]\n",
    );
    let scene = write(&dir, "scene.toml", "prefab_files = [\"kit/walls.toml\"]\n");
    let err = load_err(&scene);
    assert_eq!(err.code(), "SCENE_PREFAB_READ_ERROR");
    let SceneError::PrefabReadFailed {
        ref file,
        ref included_from,
        ..
    } = err
    else {
        panic!("wrong variant: {err:?}")
    };
    assert_eq!(file, &dir.join("kit/modules.toml").display().to_string());
    assert_eq!(
        included_from,
        &[dir.join("kit/walls.toml").display().to_string()]
    );
    assert!(err.to_string().contains("included from"), "{err}");

    // A parse error two levels down.
    write(&dir, "kit/modules.toml", "[prefab.x\n");
    let err = load_err(&scene);
    assert!(
        matches!(&err, SceneError::PrefabParseFailed { included_from, .. } if included_from.len() == 1),
        "{err:?}"
    );

    // A library defining a name another library already did.
    write(&dir, "kit/modules.toml", ROCK);
    write(
        &dir,
        "kit/walls.toml",
        &format!("prefab_files = [\"modules.toml\"]\n{ROCK}"),
    );
    let err = load_err(&scene);
    assert_eq!(err.code(), "SCENE_DUPLICATE_PREFAB");
}

#[test]
fn libraries_that_include_each_other_are_a_cycle() {
    let dir = scratch_dir();
    write(&dir, "a.toml", "prefab_files = [\"lib/b.toml\"]\n");
    write(&dir, "lib/b.toml", "prefab_files = [\"../a.toml\"]\n");
    let scene = write(&dir, "scene.toml", "prefab_files = [\"a.toml\"]\n");
    let err = load_err(&scene);
    assert_eq!(err.code(), "SCENE_PREFAB_INCLUDE_CYCLE");
    let SceneError::PrefabIncludeCycle { chain, .. } = err else {
        panic!("wrong variant")
    };
    let a = dir.join("a.toml").display().to_string();
    let b = dir.join("lib/b.toml").display().to_string();
    assert_eq!(chain, [a.clone(), b, a]);

    // A library that includes itself, or the scene that lists it.
    write(&dir, "a.toml", "prefab_files = [\"a.toml\"]\n");
    assert_eq!(load_err(&scene).code(), "SCENE_PREFAB_INCLUDE_CYCLE");
    write(&dir, "a.toml", "prefab_files = [\"scene.toml\"]\n");
    let err = load_err(&scene);
    let SceneError::PrefabIncludeCycle { chain, .. } = err else {
        panic!("wrong variant")
    };
    assert_eq!(chain.first(), chain.last());
    assert!(chain[0].ends_with("scene.toml"));
}

#[test]
fn nested_expansion_is_deterministic() {
    let scene = kit_scene(
        "[[entity]]\nname = \"a\"\nprefab = \"wall\"\n[[entity]]\nname = \"b\"\nprefab = \"window\"\n",
    );
    assert_eq!(load(&scene), load(&scene));
}

/// `load_reaching` reports the libraries a failed load reached, the broken
/// or missing one included, so `--watch` can watch them (ADR-0081).
#[test]
fn a_failed_load_still_reports_the_libraries_it_reached() {
    let dir = scratch_dir();
    write(&dir, "lib/props.toml", ROCK);
    write(&dir, "lib/broken.toml", "[prefab.rock\n");
    let scene = write(
        &dir,
        "scene.toml",
        "prefab_files = [\"lib/props.toml\", \"lib/broken.toml\", \"lib/later.toml\"]\n",
    );
    let (components, systems) = registries();
    let mut reached = Vec::new();
    let result = engine_scene::load_reaching(&scene, 1, &components, &systems, &mut reached);
    assert!(matches!(result, Err(SceneError::PrefabParseFailed { .. })));
    assert_eq!(
        reached,
        [dir.join("lib/props.toml"), dir.join("lib/broken.toml")]
    );

    // A library that doesn't exist yet is reached too.
    write(
        &dir,
        "lib/broken.toml",
        "prefab_files = [\"missing.toml\"]\n",
    );
    let mut reached = Vec::new();
    let result = engine_scene::load_reaching(&scene, 1, &components, &systems, &mut reached);
    assert!(matches!(result, Err(SceneError::PrefabReadFailed { .. })));
    assert_eq!(
        reached,
        [
            dir.join("lib/props.toml"),
            dir.join("lib/broken.toml"),
            dir.join("lib/missing.toml")
        ]
    );
}
