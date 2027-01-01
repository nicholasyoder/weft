//! The alley binary is the engine's shared CLI and MCP server over the
//! game's registry (ADR-0029): the documented subcommands and tools load
//! the real alley scene and fail with the same structured errors as
//! `engine`. No window, GPU, or asset store needed: nothing here renders.
//! The one exception is the rat's clips and skeleton, which "animation"
//! reads every tick (ADR-0015), so the commands that step the scene get
//! `--assets-dir` pointing at a fixture store holding just those
//! (`tests/fixtures/store`, P53).

use assert_cmd::Command;
use glam::{Quat, Vec3};
use rmcp::model::CallToolRequestParams;
use rmcp::transport::TokioChildProcess;
use rmcp::ServiceExt;
use serde_json::{json, Map, Value};

const SCENE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/scenes/alley.toml");

/// The buildings past the alley's ends (scenes/street.toml), by instance.
const STREET_BUILDINGS: &[&str] = &[
    "west_frontage/",
    "east_frontage/",
    "across_east/",
    "across_middle/",
    "across_west/",
    "west_end/",
    "east_end/",
    "yard_back/",
    "yard_west/",
    "yard_east/",
    "yard_south_west/",
    "yard_south_east/",
];

/// The rat's skeleton and clips, copied from the store (P53).
const STORE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/store");

/// `alley <args>`, with the fixture store for the commands that step the
/// scene.
fn alley(args: &[&str]) -> std::process::Output {
    let mut command = Command::cargo_bin("alley").unwrap();
    command.args(args);
    if matches!(args.first(), Some(&("run" | "test" | "inspect" | "replay"))) {
        command.args(["--assets-dir", STORE]);
    }
    command.output().unwrap()
}

fn stdout_json(args: &[&str]) -> Value {
    let output = alley(args);
    assert!(
        output.status.success(),
        "`alley {}` failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn entities(world: &Value) -> &Vec<Value> {
    world["entities"].as_array().unwrap()
}

fn named<'a>(world: &'a Value, name: &str) -> &'a Value {
    entities(world)
        .iter()
        .find(|e| e["components"]["SceneName"] == name)
        .unwrap_or_else(|| panic!("no entity '{name}'"))
}

#[test]
fn inspect_defaults_to_the_alley_and_uses_the_shared_controller() {
    let world = stdout_json(&["inspect", "--ticks", "5", "--format", "json"]);
    assert_eq!(world["tick"], 5);
    let player = &named(&world, "player")["components"];
    assert!(player.get("FirstPerson").is_some(), "{player}");
    assert!(named(&world, "camera")["components"]
        .get("FirstPersonCamera")
        .is_some());
    // Dusk: a ground-free sky with a ground standing in for its lower half.
    assert!(world["environment"]["map"].is_string());
    assert!(world["environment"]["ground_albedo"].is_array());
}

/// The dusk-to-night fade shows in `inspect`: its progress on the moon,
/// and the sky's crossfade in the dump's `environment`.
#[test]
fn inspect_shows_dusk_turning_to_night() {
    let early = stdout_json(&["inspect", "--ticks", "5", "--format", "json"]);
    let later = stdout_json(&["inspect", "--ticks", "5400", "--format", "json"]);
    let fade = |world: &Value| named(world, "moon")["components"]["Nightfall"].clone();
    let (p0, p1) = (
        fade(&early)["progress"].as_f64().unwrap(),
        fade(&later)["progress"].as_f64().unwrap(),
    );
    assert!(p0 < 0.001 && (p1 - 0.5).abs() < 1e-4, "{p0} {p1}");
    let blend = |world: &Value| world["environment"]["map_blend"].as_f64().unwrap();
    assert!(blend(&early) < 0.01, "{}", blend(&early));
    // Halfway in stops from the dusk sky to the night sky (0.08 of it).
    let expected = (1.0 - 0.08f64.sqrt()) / (1.0 - 0.08);
    assert!((blend(&later) - expected).abs() < 1e-3, "{}", blend(&later));
    assert!(early["environment"]["map_b"].is_string());
}

/// Every meshed thing but the street is a prefab instance (ADR-0035): the
/// three walls, placing the kits' modules (walls.toml, ADR-0056), and the
/// props (props.toml).
#[test]
fn everything_but_the_street_is_a_prefab_instance() {
    let world = stdout_json(&["inspect", "--ticks", "1", "--format", "json"]);
    let mut per_prefab = std::collections::BTreeMap::<String, usize>::new();
    for entity in entities(&world) {
        let components = &entity["components"];
        let name = components["SceneName"].as_str().unwrap();
        if components.get("MeshRef").is_none() || name == "street" {
            continue;
        }
        let prefab = components["ScenePrefab"]
            .as_str()
            .unwrap_or_else(|| panic!("'{name}' isn't a prefab instance"));
        *per_prefab.entry(prefab.to_string()).or_default() += 1;
    }
    for prefab in [
        "apartments_wall_window_centered_small_01",
        "factory_wall_window_tall_large_01",
        "iron_gate",
        "roller_shutter",
        "wall_lamp",
        "pole_lamp",
        "security_light",
        "barrier",
        "covered_car",
    ] {
        assert!(
            per_prefab.contains_key(prefab),
            "no {prefab}: {per_prefab:?}"
        );
    }
    // The walls are a few hundred pieces between them, from the two kits.
    let from = |kit: &str| -> usize {
        per_prefab
            .iter()
            .filter(|(p, _)| p.starts_with(kit))
            .map(|(_, n)| n)
            .sum()
    };
    assert!(from("apartments_") > 100 && from("factory_") > 200);
}

/// The walls are built from the kits' module prefabs (alley P3): the
/// kits are prefab libraries the fetch imports with `--kit` (ADR-0057),
/// one prefab per module, and walls.toml only places them, a bay per
/// column and storey. No mesh or material is written out in walls.toml,
/// and every wall piece's `ScenePrefab` is its module, from the kit its
/// wall is made of. The kits carry the alley's material settings (from
/// the manifest): AO from the ARM map, one-sided.
#[test]
fn the_walls_are_built_from_the_kits_modules() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let walls = std::fs::read_to_string(root.join("scenes/walls.toml")).unwrap();
    for written_out in ["MeshRef", "asset =", "texture"] {
        assert!(!walls.contains(written_out), "walls.toml has {written_out}");
    }
    // Its only material settings light a window, or clear it (P23).
    for line in walls.lines().filter(|l| l.contains("Material")) {
        let lit = line.contains("emissive") || line.contains("transmission");
        assert!(lit, "{line}");
    }
    let world = stdout_json(&["inspect", "--ticks", "1", "--format", "json"]);
    let mut pieces = 0;
    for e in entities(&world) {
        let c = &e["components"];
        let name = c["SceneName"].as_str().unwrap_or_default();
        // What's behind the windows isn't wall (rooms.toml, P23).
        if name.contains("/rooms/") || name.contains("/room/") {
            continue;
        }
        let kit = match name.split('/').next() {
            Some("west_wall") => "apartments_",
            Some("east_wall" | "end_wall") => "factory_",
            _ => continue,
        };
        if c.get("MeshRef").is_none() {
            continue;
        }
        pieces += 1;
        let module = c["ScenePrefab"].as_str().unwrap_or_default();
        assert!(module.starts_with(kit), "{name} is from {module}");
        let material = &c["Material"];
        assert_eq!(
            material["occlusion_texture"], material["metallic_roughness_texture"],
            "{name}"
        );
        assert_eq!(material["double_sided"], false, "{name}");
    }
    // 441 until M3 put the factory's door behind the shutter (2 pieces).
    assert_eq!(pieces, 443);
    // A bay is named after its storey and column, its pieces after their
    // role in it, and a multi-material module's leaves after the material.
    let module = |name: &str| named(&world, name)["components"]["ScenePrefab"].clone();
    assert_eq!(
        module("west_wall/f0c00/wall"),
        "apartments_wall_window_centered_small_01"
    );
    assert_eq!(
        module("west_wall/f0c00/window/glass"),
        "apartments_window_centered_small_01"
    );
    assert_eq!(
        module("east_wall/f0c01/garage/brick_doors"),
        "factory_door_garage_door_01"
    );
    assert_eq!(
        module("east_wall/f2c04/window/windows_glass"),
        "factory_window_tall_large_01"
    );
}

/// The lamps carry their lights as prefab parts: one warm spot light per
/// street lamp and a cold one at the floodlight, and every light in the
/// alley casts shadows (P7, ADR-0051). The cross street's lamps and the
/// yard's, past the alley's ends, don't: the alley's take 30 of the 32
/// local shadow views (`unshadowed_lights_stop_short_of_the_alley`).
#[test]
fn every_lamp_has_its_light_and_the_alleys_cast_shadows() {
    let world = stdout_json(&["inspect", "--ticks", "1", "--format", "json"]);
    let lights: Vec<(&str, &Value)> = entities(&world)
        .iter()
        .filter_map(|e| {
            let c = &e["components"];
            Some((c["SceneName"].as_str()?, c.get("Light")?))
        })
        .collect();
    // The lit rooms' lamps are apart (`unshadowed_lights_stop_short_of_the_alley`).
    let (rooms, lights): (Vec<_>, Vec<_>) = lights
        .into_iter()
        .partition(|(name, _)| name.ends_with("/room/light"));
    assert_eq!(rooms.len(), 10);
    let names: Vec<&str> = lights.iter().map(|(n, _)| *n).collect();
    assert_eq!(
        names,
        [
            "moon",
            "corner_lamp/light",
            "lamp_west/light",
            "lamp_east/light",
            "lamp_west_2/light",
            "lamp_east_2/light",
            "floodlight/light",
            "street_lamp_1/lamp/light",
            "street_lamp_2/lamp/light",
            "street_lamp_3/lamp/light",
            "street_lamp_4/lamp/light",
            "street_lamp_5/lamp/light",
            "street_lamp_6/lamp/light",
            "yard_lamp/lamp/light",
        ]
    );
    for (name, light) in &lights {
        let outside = name.starts_with("street_lamp_") || name.starts_with("yard_lamp/");
        assert_eq!(light["casts_shadow"], !outside, "{name}");
        if *name != "moon" {
            // Spot lights (ADR-0050, P6): every lamp, the floodlight too,
            // throws straight down under its cap.
            assert_eq!(light["type"], "spot", "{name}");
            let direction = &light["direction"];
            assert!(direction[1].as_f64().unwrap() < 0.0, "{name}: {direction}");
        }
    }
    // The floodlight's light hangs at its bulb, inside the glass under the
    // cap, ~0.22 m off the wall (its instance turns +Z to face the alley,
    // -X), and throws straight down with a cone wide enough to light the
    // wall beside it as well as the street (M1 play-test).
    let flood = named(&world, "floodlight/light");
    let direction = &flood["components"]["Light"]["direction"];
    assert_eq!(
        (
            direction[0].as_f64(),
            direction[1].as_f64(),
            direction[2].as_f64()
        ),
        (Some(0.0), Some(-1.0), Some(0.0))
    );
    let rotation = &flood["components"]["Transform"]["rotation"];
    assert!(
        (rotation[1].as_f64().unwrap() + std::f64::consts::FRAC_1_SQRT_2).abs() < 1e-3,
        "{rotation}"
    );
    let p = &flood["components"]["Transform"]["position"];
    let (x, y) = (p[0].as_f64().unwrap(), p[1].as_f64().unwrap());
    assert!((y - 2.39).abs() < 0.01 && (x - 2.778).abs() < 0.01, "{p}");
    // Its glass is an open-bottomed tube, so every part is double-sided
    // (as its glTF says): seen from below, the tube's inside shows rather
    // than the wall behind it.
    for part in ["body", "bulb", "glass"] {
        let material = &named(&world, &format!("floodlight/{part}"))["components"]["Material"];
        assert_eq!(material["double_sided"], true, "floodlight/{part}");
    }
    // A wall lamp's light hangs at its bulb, ~3.6 m up and 0.6 m off the wall.
    let lamp = named(&world, "lamp_west/light");
    let p = &lamp["components"]["Transform"]["position"];
    let (x, y) = (p[0].as_f64().unwrap(), p[1].as_f64().unwrap());
    assert!((y - 3.574).abs() < 0.01 && (x + 2.386).abs() < 0.01, "{p}");
}

/// The lamps' shadows (P7, ADR-0051) fit the local shadow budget: each
/// street lamp is a wide spot (outer 85 degrees) straight down, which takes
/// the five cube faces its cone reaches, the floodlight too, 30 of 32. A lamp's own lantern (its frame, glass and
/// bulb) surrounds its light, so it opts out of casting: its bars would
/// throw hard wedges across the street, and the glass would shadow
/// everything. The floodlight's glass and bulb opt out the same way.
#[test]
fn the_lamps_shadows_fit_the_budget_and_their_lanterns_cast_none() {
    let world = stdout_json(&["inspect", "--ticks", "1", "--format", "json"]);
    let mut views = 0;
    for e in entities(&world) {
        let c = &e["components"];
        let name = c["SceneName"].as_str().unwrap_or_default();
        if let Some(light) = c
            .get("Light")
            .filter(|l| l["type"] == "spot" && l["casts_shadow"] == true)
        {
            let outer = light["outer_cone_degrees"].as_f64().unwrap();
            views += if outer <= 60.0 { 1 } else { 5 };
            assert_eq!(
                light["direction"][0].as_f64().unwrap() == 0.0
                    && light["direction"][2].as_f64().unwrap() == 0.0,
                outer > 60.0,
                "{name}: a wide lamp throws straight down (five faces)"
            );
        }
        let lamp_part = ["corner_lamp/", "lamp_", "floodlight/"]
            .iter()
            .any(|p| name.starts_with(p));
        if let Some(mesh) = c.get("MeshRef").filter(|_| lamp_part) {
            let part = name.rsplit('/').next().unwrap();
            let opts_out = part == "glass" || part == "bulb" || !name.starts_with("floodlight/");
            assert_eq!(mesh["casts_shadow"], !opts_out, "{name}");
        }
    }
    assert_eq!(views, 30);
    // Everything else casts.
    assert_eq!(
        named(&world, "car/body")["components"]["MeshRef"]["casts_shadow"],
        true
    );
}

/// The walls are one-sided shells facing into the alley, and the moon, in
/// the south-west, sees the west wall's back (alley P31). Every piece of
/// every wall casts shadows from both sides (`two_sided_shadow`,
/// ADR-0053), while staying one-sided where it's seen and lit; nothing
/// else needs it.
#[test]
fn the_walls_cast_shadows_from_both_sides() {
    let world = stdout_json(&["inspect", "--ticks", "1", "--format", "json"]);
    let mut wall_parts = 0;
    for e in entities(&world) {
        let c = &e["components"];
        let Some(mesh) = c.get("MeshRef") else {
            continue;
        };
        let name = c["SceneName"].as_str().unwrap_or_default();
        // The rooms behind them (P23) are solid boxes: a dark one's shade
        // the moon from any side, and a lit one's cast nothing.
        if name.contains("/rooms/") || name.contains("/room/") {
            assert_eq!(mesh["two_sided_shadow"], false, "{name}");
            assert_eq!(mesh["casts_shadow"], name.contains("/rooms/"), "{name}");
            continue;
        }
        let wall = ["west_wall/", "east_wall/", "end_wall/", "end_wall_back/"]
            .iter()
            .chain(STREET_BUILDINGS)
            .any(|p| name.starts_with(p));
        assert_eq!(mesh["two_sided_shadow"], wall, "{name}");
        if wall {
            wall_parts += 1;
            assert_eq!(mesh["casts_shadow"], true, "{name}");
            assert_ne!(c["Material"]["double_sided"], true, "{name}");
        }
    }
    // The alley's walls, the street's buildings, and (M3) the yard's south side:
    // the end wall's yard face and the two buildings' ends.
    assert_eq!(wall_parts, 443 + 1_256 + 115);
}

/// The light probes (ADR-0054, P1): their inner boxes (each box shrunk by
/// its blend) tile the alley between the walls (x = ±3), from the street
/// to over the east wall (12 m), from the gate (z = −21) to the mouth
/// (z = 21), with no gap; every neighbour pair overlaps by its blend, so
/// the two crossfade.
#[test]
fn the_light_probes_fill_the_alley_between_its_walls() {
    let world = stdout_json(&["inspect", "--ticks", "1", "--format", "json"]);
    let mut inner = Vec::new();
    for e in entities(&world) {
        let c = &e["components"];
        let Some(probe) = c.get("LightProbe") else {
            continue;
        };
        let v = |value: &Value| -> [f64; 3] { std::array::from_fn(|i| value[i].as_f64().unwrap()) };
        let (p, size, blend) = (
            v(&c["Transform"]["position"]),
            v(&probe["size"]),
            v(&probe["blend_distance"]),
        );
        assert_eq!(probe["box_projection"], true);
        inner.push((
            std::array::from_fn::<f64, 3, _>(|i| p[i] - size[i] / 2.0 + blend[i]),
            std::array::from_fn::<f64, 3, _>(|i| p[i] + size[i] / 2.0 - blend[i]),
        ));
    }
    assert_eq!(inner.len(), 8);
    let close = |a: f64, b: f64| (a - b).abs() < 1e-4;
    for (min, max) in &inner {
        assert!(close(min[0], -3.0) && close(max[0], 3.0), "{min:?} {max:?}");
    }
    // Every point of the alley's volume is in some probe's inner box or
    // in the blend band between two.
    let covered = |x: f64, y: f64, z: f64| {
        inner.iter().any(|(min, max)| {
            (min[0] - 1.0..=max[0] + 1.0).contains(&x)
                && (min[1] - 1.0..=max[1] + 1.0).contains(&y)
                && (min[2] - 2.0..=max[2] + 2.0).contains(&z)
        })
    };
    for z in (-21..=21).map(f64::from) {
        for y in (0..=12).map(f64::from) {
            assert!(covered(0.0, y, z), "({y}, {z})");
        }
    }
    assert!(inner.iter().any(|(min, _)| close(min[1], 0.0)));
    assert!(inner.iter().any(|(min, _)| close(min[2], -21.0)));
    assert!(inner.iter().any(|(_, max)| close(max[2], 21.0)));
}

#[test]
fn run_and_test_use_the_game_registry() {
    let run = stdout_json(&["run", SCENE, "--ticks", "5", "--format", "json"]);
    assert_eq!(run["status"], "ok");
    let test = stdout_json(&["test", "--ticks", "30", "--format", "json"]);
    assert_eq!(test["status"], "pass");
    assert_eq!(test["source"], SCENE);
}

#[test]
fn errors_keep_the_structured_envelope() {
    let output = alley(&["run", "does-not-exist.toml", "--format", "json"]);
    assert!(!output.status.success());
    let error: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(error["error"]["code"], "SCENE_READ_ERROR");
}

fn args(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        other => panic!("expected a JSON object, got {other}"),
    }
}

#[tokio::test]
async fn mcp_subcommand_serves_the_tools_over_the_game_registry() {
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_alley"));
    command.arg("mcp");
    let transport = TokioChildProcess::new(command).expect("failed to spawn alley mcp");
    let client = ().serve(transport).await.expect("MCP handshake failed");
    let instructions = client
        .peer_info()
        .and_then(|i| i.instructions.clone())
        .unwrap_or_default();
    assert!(instructions.contains("alley"), "{instructions}");

    let inspect = client
        .call_tool(
            CallToolRequestParams::new("weft_inspect")
                .with_arguments(args(json!({ "ticks": 2, "assets_dir": STORE }))),
        )
        .await
        .unwrap();
    assert_ne!(inspect.is_error, Some(true), "{inspect:?}");
    named(&inspect.structured_content.unwrap(), "player");
    client.cancel().await.ok();
}

/// `alley package` ships NOTES.md as the package's credits (ADR-0044), so
/// every asset the manifests fetch is credited there: a Poly Haven asset
/// by its page, a Freesound sound by its source page.
#[test]
fn notes_credit_every_fetched_asset() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let notes =
        std::fs::read_to_string(alley::game().notes.expect("alley packages its notes")).unwrap();
    let field = |line: &str, key: &str| {
        line.strip_prefix(key)
            .map(|v| v.trim().trim_matches('"').to_string())
    };
    let polyhaven = std::fs::read_to_string(root.join("assets-src/polyhaven.toml")).unwrap();
    let ids: Vec<String> = polyhaven
        .lines()
        .filter_map(|l| field(l, "id = "))
        .collect();
    assert!(ids.len() > 10, "{ids:?}");
    for id in ids {
        assert!(
            notes.contains(&format!("https://polyhaven.com/a/{id})")),
            "NOTES.md doesn't credit Poly Haven's {id}"
        );
    }
    let audio = std::fs::read_to_string(root.join("assets-src/audio.toml")).unwrap();
    for source in audio.lines().filter_map(|l| field(l, "source = ")) {
        assert!(
            notes.contains(&format!("({source})")),
            "NOTES.md doesn't credit {source}"
        );
    }
}

/// The gate's opening in the end wall is framed by a pier each side, the
/// kit's pier with its pedestal in the dado and its cap in the crown, and
/// the wall's modules are at their own width (alley P20). Before, each side
/// was the plain wall module squeezed to half width, whose zero-thickness
/// edge showed knife-thin at the opening. The pedestals stand 3 m apart,
/// clear of the gate (2.95 m with its bar).
#[test]
fn the_gate_opening_is_framed_by_piers() {
    let world = stdout_json(&["inspect", "--ticks", "1", "--format", "json"]);
    let c = |name: &str| named(&world, name)["components"].clone();
    for side in ["left", "right"] {
        for (part, module) in [
            ("pier", "factory_wall_pier_standard_01"),
            ("pier_base", "factory_dado_pier_pedestal_01"),
            ("pier_cap", "factory_crown_pier_pedestal_01"),
        ] {
            let piece = c(&format!("end_wall/{side}_{part}"));
            assert_eq!(piece["ScenePrefab"], module, "{side}_{part}");
            // The pier stands 1.7 m either side of the gate's centre line,
            // its pedestal (0.4 m wide) reaching the opening's edge at 1.5 m.
            let x = piece["Transform"]["position"][0].as_f64().unwrap();
            assert!((x.abs() - 1.7).abs() < 1e-4, "{side}_{part}: {x}");
            assert_eq!(x < 0.0, side == "left");
        }
    }
    // Nothing in the end wall is squeezed.
    for e in entities(&world) {
        let c = &e["components"];
        let name = c["SceneName"].as_str().unwrap_or_default();
        if name.starts_with("end_wall/") && c.get("MeshRef").is_some() {
            assert_eq!(c["Transform"]["scale"], json!([1.0, 1.0, 1.0]), "{name}");
        }
    }
}

/// The walls' trims end in the kit's end caps, not cut faces (alley P20),
/// over the end wall (z = -21): the cornice and the crown. The kit's caps
/// come in mirrored pairs, "_01" closing a run's start and "_02" its end;
/// the west wall's run ends at the gate and the east wall's starts there.
/// At the mouth the walls turn the corner onto the cross street, and the
/// trims end in the corner piers
/// (`the_mouth_turns_its_corners_onto_the_cross_street`).
#[test]
fn the_trims_end_in_end_caps_over_the_end_wall() {
    let world = stdout_json(&["inspect", "--ticks", "1", "--format", "json"]);
    let caps = [
        ("west_wall", "cornice", "apartments_cornice_end_02"),
        ("west_wall", "crown", "apartments_crown_end_02"),
        ("east_wall", "cornice", "factory_cornice01_end_01"),
        ("east_wall", "crown", "factory_crown_end_01"),
    ];
    for (wall, trim, module) in caps {
        let name = format!("{wall}/gate_{trim}_end");
        let c = &named(&world, &name)["components"];
        assert_eq!(c["ScenePrefab"], module, "{name}");
        let z = c["Transform"]["position"][2].as_f64().unwrap();
        assert!((z + 21.0).abs() < 1e-4, "{name}: z = {z}");
    }
    for e in entities(&world) {
        let name = e["components"]["SceneName"].as_str().unwrap_or_default();
        assert!(
            !name.contains("/mouth_") || name.contains("/mouth_corner_"),
            "{name}"
        );
    }
}

/// At the mouth each wall turns the corner onto the cross street (alley
/// P9, P26): the kit's corner pier wraps it, one per storey from the
/// street to the roofline, with its pedestal on the dado and its caps on
/// the cornice and crown, standing on the corner (x = ±3, z = 21), and
/// the building's street side (street.toml) runs from that corner along
/// z = 21, facing the street. So from the street the alley's buildings are
/// solid corners, not shells.
#[test]
fn the_mouth_turns_its_corners_onto_the_cross_street() {
    let world = stdout_json(&["inspect", "--ticks", "1", "--format", "json"]);
    for (wall, kit, storeys, x, frontage) in [
        ("west_wall", "apartments", 3, -3.0f32, "west_frontage/"),
        ("east_wall", "factory", 4, 3.0, "east_frontage/"),
    ] {
        let cornice = if kit == "factory" {
            "cornice01"
        } else {
            "cornice"
        };
        let mut pieces = vec![
            (
                "dado".to_string(),
                format!("{kit}_dado_pier_corner_01"),
                0.0,
            ),
            (
                "cornice".to_string(),
                format!("{kit}_{cornice}_pier_corner_01"),
                3.0 * storeys as f32,
            ),
        ];
        for f in 0..storeys {
            pieces.push((
                format!("f{f}"),
                format!("{kit}_wall_pier_corner_01"),
                3.0 * f as f32,
            ));
        }
        for (piece, module, y) in pieces {
            let name = format!("{wall}/mouth_corner_{piece}");
            let c = &named(&world, &name)["components"];
            assert_eq!(c["ScenePrefab"], module.as_str(), "{name}");
            let (at, turn, _) = transform(c);
            assert!(at.distance(Vec3::new(x, y, 21.0)) < 1e-3, "{name} at {at}");
            // Unturned in the world, the kit's corner pier wraps a corner
            // whose faces look -X and +Z, the east one; the west one is
            // turned a quarter to look +X and +Z.
            let faces = turn * Vec3::NEG_X;
            let street = if x > 0.0 { Vec3::NEG_X } else { Vec3::Z };
            assert!((faces - street).length() < 1e-3, "{name} faces {faces}");
        }
        assert!(
            named(&world, &format!("{wall}/mouth_corner_crown"))["components"]["ScenePrefab"]
                .as_str()
                .unwrap()
                .starts_with(&format!("{kit}_crown_pier_corner"))
        );
        // The street side: its wall modules run along z = 21 from the
        // corner, from the same kit, and reach it.
        let boxes = module_boxes(&world, frontage);
        assert!(boxes.len() > 100, "{frontage}: {}", boxes.len());
        let mut nearest = f32::MAX;
        for (name, lo, hi) in &boxes {
            let prefab = named(&world, name)["components"]["ScenePrefab"].clone();
            assert!(
                prefab.as_str().unwrap().starts_with(kit),
                "{name}: {prefab}"
            );
            assert!(lo.z > 20.45 && hi.z < 21.5, "{name}: z {}..{}", lo.z, hi.z);
            assert!(
                lo.x * x.signum() >= x.abs() - 1e-3,
                "{name} crosses the mouth"
            );
            nearest = nearest.min((if x < 0.0 { hi.x } else { lo.x } - x).abs());
        }
        assert!(
            nearest < 1e-3,
            "{frontage} stops {nearest} m short of the corner"
        );
    }
}

/// The kit libraries under scenes/kit/ are generated by the fetch from
/// the manifest's `[asset.kit]` tables (tools/asset-fetch/polyhaven.py), so
/// they're rebuilt from the manifest alone: each kit's library exists, and
/// every prefab in it carries the kit's prefix (the two kits share module
/// names, and prefab names are one namespace, alley P36).
#[test]
fn the_kit_libraries_are_the_manifests() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let manifest: toml::Value =
        toml::from_str(&std::fs::read_to_string(root.join("assets-src/polyhaven.toml")).unwrap())
            .unwrap();
    let mut kits = 0;
    for asset in manifest["asset"].as_array().unwrap() {
        let Some(kit) = asset.get("kit") else {
            continue;
        };
        kits += 1;
        let out = root.join("assets-src").join(kit["out"].as_str().unwrap());
        let text = std::fs::read_to_string(&out)
            .unwrap_or_else(|e| panic!("{}: {e} (re-run the fetch)", out.display()));
        assert!(
            text.contains(asset["id"].as_str().unwrap()),
            "{}",
            out.display()
        );
        let library: toml::Value = toml::from_str(&text).unwrap();
        let prefix = kit["prefix"].as_str().unwrap();
        let prefabs = library["prefab"].as_table().unwrap();
        assert!(!prefabs.is_empty(), "{}", out.display());
        for name in prefabs.keys() {
            assert!(name.starts_with(prefix), "{name} in {}", out.display());
            // `exclude` leaves those nodes out of the library.
            for x in kit
                .get("exclude")
                .and_then(toml::Value::as_array)
                .into_iter()
                .flatten()
            {
                let x = x.as_str().unwrap();
                assert!(
                    !name[prefix.len()..].starts_with(x),
                    "{name} in {}",
                    out.display()
                );
            }
        }
    }
    // The two facades, the fire escape, the gutters and the poles.
    assert_eq!(kits, 5);
}

/// The kit's windows have a panelled apron down to their storey's floor.
/// On the apartments' ground floor a plain dado band behind it showed
/// through the apron's recessed panels and z-fought (found in the M0
/// play-test, alley P19), so a window column's dado is the kit's variant
/// with a gap, never the plain one.
#[test]
fn ground_floor_windows_stand_in_a_gap_in_the_dado() {
    let world = stdout_json(&["inspect", "--ticks", "1", "--format", "json"]);
    let has = |name: &str| {
        entities(&world)
            .iter()
            .any(|e| e["components"]["SceneName"] == name)
    };
    let mut windows = 0;
    for column in 0..14 {
        if has(&format!("west_wall/f0c{column:02}/window/objects")) {
            windows += 1;
            let dado = &named(&world, &format!("west_wall/f0c{column:02}/dado"))["components"];
            assert_ne!(
                dado["ScenePrefab"], "apartments_dado_standard_standard_01",
                "column {column}: a window in front of a plain dado"
            );
        }
    }
    assert!(windows >= 5, "{windows}");
}

/// The wall fixtures (aircon units, wall lamps, the floodlight) hang on
/// plain wall: no window or door piece in the column and storeys they
/// span, except a lamp on the joint between two columns. Found in the M0
/// play-test: an aircon unit in a door's surround, a lamp in the tall
/// windows' frames (alley P19).
#[test]
fn wall_fixtures_hang_on_plain_wall() {
    let world = stdout_json(&["inspect", "--ticks", "1", "--format", "json"]);
    let names: Vec<&str> = entities(&world)
        .iter()
        .filter_map(|e| e["components"]["SceneName"].as_str())
        .collect();
    // (instance, the offset of its first part's Transform from the
    // instance's in the prefab's frame (the aircon's prefab recentres its
    // scan), and the fixture's lowest and highest point above the
    // instance's y).
    let fixtures = [
        ("aircon", [0.493, 0.32, 0.216], 0.0, 0.93),
        ("aircon_2", [0.493, 0.32, 0.216], 0.0, 0.93),
        ("aircon_3", [0.493, 0.32, 0.216], 0.0, 0.93),
        ("lamp_west", [0.0; 3], -0.4, 1.28),
        ("lamp_east", [0.0; 3], -0.4, 1.28),
        ("lamp_west_2", [0.0; 3], -0.4, 1.28),
        ("lamp_east_2", [0.0; 3], -0.4, 1.28),
        ("floodlight", [0.0; 3], -0.36, 0.39),
    ];
    for (instance, offset, below, above) in fixtures {
        let part = entities(&world)
            .iter()
            .find(|e| {
                e["components"]["SceneName"]
                    .as_str()
                    .is_some_and(|n| n.starts_with(&format!("{instance}/")))
            })
            .unwrap_or_else(|| panic!("no {instance}"));
        let p = &part["components"]["Transform"]["position"];
        let at = |i: usize| p[i].as_f64().unwrap();
        // Fixtures face the alley: the west wall's turned +90 degrees about
        // Y, the east wall's -90, so the prefab's (a, b, c) is (c, b, -a)
        // or (-c, b, a) in the world.
        let (x, y, z) = if at(0) < 0.0 {
            (at(0) - offset[2], at(1) - offset[1], at(2) + offset[0])
        } else {
            (at(0) + offset[2], at(1) - offset[1], at(2) - offset[0])
        };
        let (wall, along) = if x < 0.0 {
            ("west_wall", 21.0 - z)
        } else {
            ("east_wall", z + 21.0)
        };
        if (along / 3.0 - (along / 3.0).round()).abs() < 1e-3 {
            continue; // on a column joint
        }
        let column = (along / 3.0).floor() as usize;
        let lowest = ((y + below) / 3.0).floor() as usize;
        let highest = ((y + above) / 3.0).floor() as usize;
        for storey in lowest..=highest {
            let prefix = format!("{wall}/f{storey}c{column:02}/");
            for name in names.iter().filter(|n| n.starts_with(&prefix)) {
                let role = name[prefix.len()..].split('/').next().unwrap();
                // A plain wall and its dado, and their solids; and in the
                // shutter's bay, the door behind the shutter, whose frame
                // the floodlight stands 0.5 m clear of (it was placed
                // beside the shutter, which is wider than the hole).
                let shutter_bay =
                    prefix == "east_wall/f0c04/" && ["door", "door_solid"].contains(&role);
                assert!(
                    shutter_bay
                        || ["wall", "dado", "band", "wall_solid", "dado_solid"].contains(&role),
                    "{instance} hangs over {name}"
                );
            }
        }
    }
}

/// Alley P5 and P23 (ADR-0048, ADR-0107): the kits' window glass is
/// see-through. Dark windows have darkened glass, lit rooms clear glass
/// with a lamp behind it, and one window glows instead; the aircon grilles
/// are cutouts, so the fan shows through. Fails on the M0 scene, whose
/// glass was opaque and whose grille was solid.
#[test]
fn window_glass_is_translucent_and_grilles_are_cutouts() {
    let world = stdout_json(&["inspect", "--format", "json"]);
    let materials = |pick: &dyn Fn(&str) -> bool| -> Vec<Value> {
        entities(&world)
            .iter()
            .filter(|e| pick(e["components"]["SceneName"].as_str().unwrap_or("")))
            .map(|e| e["components"]["Material"].clone())
            .collect()
    };
    let glass = materials(&|name| name.contains("_wall/") && name.ends_with("glass"));
    assert!(glass.len() > 50, "{} facade panes", glass.len());
    let (mut lit, mut clear, mut unlit) = (0, 0, 0);
    for material in &glass {
        assert_eq!(material["alpha_mode"], "blend", "{material}");
        if material["transmission"].is_number() {
            clear += 1;
        } else if material["emissive"] == json!([0.0, 0.0, 0.0]) {
            unlit += 1;
            assert!(material["color"][0].as_f64().unwrap() < 0.5, "{material}");
        } else {
            lit += 1;
        }
    }
    assert_eq!((clear, lit), (10, 1), "rooms, and the window that glows");
    assert!(unlit > 40, "{unlit} unlit");
    // Each clear pane has a lamp in the room behind it, and behind every
    // building's windows there are walls.
    let named = |end: &str| {
        let names = entities(&world).iter();
        names
            .filter(|e| {
                let name = e["components"]["SceneName"].as_str();
                name.is_some_and(|n| n.ends_with(end))
            })
            .count()
    };
    assert_eq!(named("/room/light"), clear);
    assert_eq!(named("/rooms/back"), 14);
    let grilles = materials(&|name| name.ends_with("/grille"));
    assert_eq!(grilles.len(), 3);
    for material in grilles {
        assert_eq!(material["alpha_mode"], "mask", "{material}");
    }
}

/// The chain-link fence closes the mouth (M1, alley P4): its wire is the
/// imported KHR_texture_transform (a quarter turn, 4x tiling) as a cutout,
/// every part double-sided, and its collider spans the mouth where M0's
/// invisible box was.
#[test]
fn the_mouth_is_fenced_with_a_double_sided_chain_link_cutout() {
    let world = stdout_json(&["inspect", "--format", "json"]);
    let fence: Vec<&Value> = entities(&world)
        .iter()
        .filter(|e| {
            e["components"]["SceneName"]
                .as_str()
                .is_some_and(|n| n.starts_with("fence/"))
        })
        .collect();
    let wires: Vec<_> = fence
        .iter()
        .filter(|e| {
            e["components"]["SceneName"]
                .as_str()
                .unwrap()
                .contains("/wire_")
        })
        .collect();
    assert_eq!(wires.len(), 3);
    for wire in &wires {
        let material = &wire["components"]["Material"];
        assert_eq!(material["alpha_mode"], "mask", "{material}");
        assert_eq!(material["uv_scale"], json!([4.0, 4.0]), "{material}");
        let rotation = material["uv_rotation"].as_f64().unwrap();
        assert!(
            (rotation - std::f64::consts::FRAC_PI_2).abs() < 1e-5,
            "{material}"
        );
    }
    let meshed: Vec<_> = fence
        .iter()
        .filter(|e| e["components"].get("Material").is_some())
        .collect();
    assert_eq!(meshed.len(), 10, "4 posts, 3 frames, 3 wires");
    for part in meshed {
        assert_eq!(
            part["components"]["Material"]["double_sided"], true,
            "{part}"
        );
    }
    let collider = fence
        .iter()
        .find_map(|e| e["components"].get("Collider"))
        .expect("the fence's collider");
    let half = &collider["shape"]["half_extents"];
    assert!(
        half[0].as_f64().unwrap() > 2.9 && half[1].as_f64().unwrap() >= 1.5,
        "{collider}"
    );
    assert!(
        !entities(&world)
            .iter()
            .any(|e| e["components"]["SceneName"] == "mouth"),
        "the invisible box is gone"
    );
}

/// Every kit module's bounds in its own space, from the comments the
/// import writes over each prefab in scenes/kit/*.toml ("# <prefab>:
/// bounds [x, y, z] to [x, y, z], ...").
fn kit_bounds() -> std::collections::HashMap<String, (Vec3, Vec3)> {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("scenes/kit");
    let mut bounds = std::collections::HashMap::new();
    for file in std::fs::read_dir(dir).unwrap() {
        let text = std::fs::read_to_string(file.unwrap().path()).unwrap();
        for line in text.lines() {
            let Some((name, rest)) = line
                .strip_prefix("# ")
                .and_then(|l| l.split_once(": bounds ["))
            else {
                continue;
            };
            let v: Vec<f32> = rest
                .split(['[', ']', ','])
                .filter_map(|t| {
                    t.trim()
                        .strip_suffix(" to")
                        .unwrap_or(t.trim())
                        .parse()
                        .ok()
                })
                .collect();
            bounds.insert(
                name.to_string(),
                (Vec3::new(v[0], v[1], v[2]), Vec3::new(v[3], v[4], v[5])),
            );
        }
    }
    bounds
}

fn transform(c: &Value) -> (Vec3, Quat, Vec3) {
    let f = |k: &str, i: usize| c["Transform"][k][i].as_f64().unwrap() as f32;
    (
        Vec3::new(f("position", 0), f("position", 1), f("position", 2)),
        Quat::from_xyzw(
            f("rotation", 0),
            f("rotation", 1),
            f("rotation", 2),
            f("rotation", 3),
        ),
        Vec3::new(f("scale", 0), f("scale", 1), f("scale", 2)),
    )
}

/// The world box round each kit module's entity whose name starts with
/// `prefix`, by name.
fn module_boxes(world: &Value, prefix: &str) -> Vec<(String, Vec3, Vec3)> {
    let bounds = kit_bounds();
    let mut boxes = vec![];
    for e in entities(world) {
        let c = &e["components"];
        let name = c["SceneName"].as_str().unwrap_or_default();
        let Some(&(lo, hi)) = c["ScenePrefab"].as_str().and_then(|p| bounds.get(p)) else {
            continue;
        };
        if !name.starts_with(prefix) || c.get("MeshRef").is_none() {
            continue;
        }
        let (at, turn, scale) = transform(c);
        let (mut min, mut max) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
        for i in 0..8 {
            let corner = Vec3::new(
                if i & 1 == 0 { lo.x } else { hi.x },
                if i & 2 == 0 { lo.y } else { hi.y },
                if i & 4 == 0 { lo.z } else { hi.z },
            );
            let p = at + turn * (corner * scale);
            min = min.min(p);
            max = max.max(p);
        }
        boxes.push((name.to_string(), min, max));
    }
    boxes
}

fn overlap(a: (Vec3, Vec3), b: (Vec3, Vec3), by: f32) -> bool {
    (a.0 + by).cmplt(b.1).all() && (b.0 + by).cmplt(a.1).all()
}

/// The fire escape (alley M2, P3) is the Poly Haven kit's modules placed
/// by scenes/fittings.toml on the factory's wall: two landings at the
/// second and third storeys' floors (6 and 9 m, the factory's 3 m storeys),
/// their railings, a stair between them, and the drop ladder stowed with
/// its foot out of a jump's reach (2.215 m), so the player can't climb out
/// of the alley by it; it has no colliders.
#[test]
fn the_fire_escape_is_built_from_the_kits_modules() {
    let world = stdout_json(&["inspect", "--ticks", "1", "--format", "json"]);
    let parts: Vec<&Value> = entities(&world)
        .iter()
        .map(|e| &e["components"])
        .filter(|c| {
            c["SceneName"]
                .as_str()
                .is_some_and(|n| n.starts_with("east_fittings/fire_escape/"))
        })
        .collect();
    assert_eq!(parts.len(), 7);
    for c in &parts {
        let module = c["ScenePrefab"].as_str().unwrap();
        assert!(
            module.starts_with("fire_escape_modular_fire_escape_"),
            "{c}"
        );
        assert!(
            c.get("MeshRef").is_some() && c.get("Collider").is_none(),
            "{c}"
        );
    }
    let boxes = module_boxes(&world, "east_fittings/fire_escape/");
    assert_eq!(boxes.len(), 7);
    let top = |part: &str| boxes.iter().find(|b| b.0.ends_with(part)).unwrap().2.y;
    assert!(
        (top("/landing_1") - 6.0).abs() < 0.02,
        "{}",
        top("/landing_1")
    );
    assert!(
        (top("/landing_2") - 9.0).abs() < 0.02,
        "{}",
        top("/landing_2")
    );
    let lowest = boxes.iter().map(|b| b.1.y).fold(f32::MAX, f32::min);
    assert!(
        lowest > 2.215 + 0.1,
        "the fire escape comes down to {lowest} m"
    );
    // Out from the east wall's face (x = 3), over the walkway's edge.
    for (name, min, max) in &boxes {
        assert!(
            max.x < 3.0 && min.x > 1.0,
            "{name}: x {} to {}",
            min.x,
            max.x
        );
    }
}

/// Each downpipe runs from its gutter's outlet to the street: the shoe at
/// its foot near the ground, its sections overlapping each other with no
/// gap, the top one up into the outlet. And it has a solid.
#[test]
fn the_downpipes_reach_the_ground_and_their_gutters() {
    let world = stdout_json(&["inspect", "--ticks", "1", "--format", "json"]);
    let mut pipes = 0;
    for wall in ["west_fittings", "east_fittings"] {
        let boxes = module_boxes(&world, &format!("{wall}/"));
        let joints: std::collections::BTreeSet<&str> = boxes
            .iter()
            .filter_map(|b| b.0.strip_prefix(&format!("{wall}/downpipe_")))
            .map(|rest| rest.split('/').next().unwrap())
            .collect();
        assert_eq!(joints.len(), 3, "{wall}: {joints:?}");
        for joint in joints {
            pipes += 1;
            let pipe = format!("{wall}/downpipe_{joint}/");
            let part = |p: &str| {
                boxes
                    .iter()
                    .find(|b| b.0 == format!("{pipe}{p}"))
                    .unwrap_or_else(|| panic!("no {pipe}{p}"))
            };
            assert!(part("shoe").1.y < 0.1, "{pipe}shoe at {}", part("shoe").1.y);
            let mut sections: Vec<_> = boxes
                .iter()
                .filter(|b| b.0.starts_with(&format!("{pipe}s")))
                .collect();
            sections.sort_by(|a, b| a.1.y.total_cmp(&b.1.y));
            assert!(
                sections[0].1.y < part("shoe").2.y,
                "{pipe}: the shoe and the pipe part"
            );
            for pair in sections.windows(2) {
                assert!(
                    pair[1].1.y < pair[0].2.y + 1e-3,
                    "{pipe}: a gap above {}",
                    pair[0].0
                );
            }
            let outlet = boxes
                .iter()
                .find(|b| b.0 == format!("{wall}/gutter_{joint}/outlet"))
                .unwrap_or_else(|| panic!("no outlet over {pipe}"));
            let top = sections.last().unwrap();
            assert!(
                overlap((top.1, top.2), (outlet.1, outlet.2), 0.01),
                "{pipe}: its top {:?}..{:?} isn't in the outlet {:?}..{:?}",
                top.1,
                top.2,
                outlet.1,
                outlet.2
            );
            assert!(named(&world, &format!("{pipe}solid/pipe"))["components"]
                .get("Collider")
                .is_some());
        }
    }
    assert_eq!(pipes, 6);
}

/// Nothing new runs into anything (alley M2): the downpipes keep clear of
/// the walls' windows and doors and of the lamps, the fire escape of the
/// downpipes, and the overhead line between the poles hangs from their
/// insulators' eyes, above everything but the poles. scenes/
/// assets-src/check_layout.py checks the same against the meshes.
#[test]
fn the_fittings_keep_clear_of_windows_doors_lamps_and_each_other() {
    let world = stdout_json(&["inspect", "--ticks", "1", "--format", "json"]);
    let modules: Vec<_> = module_boxes(&world, "")
        .into_iter()
        .filter(|b| b.0.contains("_wall/"))
        .collect();
    let openings: Vec<_> = modules
        .iter()
        .filter(|b| {
            let prefab = named(&world, &b.0)["components"]["ScenePrefab"]
                .as_str()
                .unwrap();
            prefab.contains("window") || prefab.contains("door")
        })
        .collect();
    assert!(
        openings.len() > 50,
        "{} window and door pieces",
        openings.len()
    );
    let lights: Vec<Vec3> = entities(&world)
        .iter()
        .map(|e| &e["components"])
        .filter(|c| {
            c.get("Light").is_some()
                && c["SceneName"]
                    .as_str()
                    .is_some_and(|n| n.ends_with("/light"))
        })
        .map(|c| transform(c).0)
        .filter(|p| p.x.abs() < 3.5 && p.z.abs() < 21.0)
        .collect();
    assert_eq!(lights.len(), 6);
    let fittings = [
        module_boxes(&world, "west_fittings/"),
        module_boxes(&world, "east_fittings/"),
    ]
    .concat();
    let pipes: Vec<_> = fittings
        .iter()
        .filter(|b| b.0.contains("/downpipe_"))
        .collect();
    assert!(pipes.len() > 60, "{} downpipe pieces", pipes.len());
    for (name, min, max) in &pipes {
        for (opening, lo, hi) in &openings {
            // A module's box is its whole 3 m bay, and the pipes stand on
            // the bays' joints, so a clip reaches a centimetre or two into
            // the next bay's box; a window's opening is well inside it.
            assert!(
                !overlap((*min, *max), (*lo, *hi), 0.03),
                "{name} runs over {opening}"
            );
        }
        for light in &lights {
            let near = light.clamp(*min, *max).distance(*light);
            assert!(near > 0.4, "{name} is {near:.2} m from the lamp at {light}");
        }
    }
    for (name, min, max) in fittings.iter().filter(|b| b.0.contains("/fire_escape/")) {
        for (pipe, lo, hi) in &pipes {
            assert!(
                !overlap((*min, *max), (*lo, *hi), 0.0),
                "{name} runs into {pipe}"
            );
        }
    }

    // The line: each wire's ends at the eyes of the insulators on the
    // poles' crossarms (0.41 m along the line from the pole, 4 cm under the
    // arm, at kit x -0.45, 0, 0.45 on the top arm and -0.2, 0.2 on the low
    // one), and every segment higher than anything but the poles.
    let eye = |pole: &str, arm: &str, x: f32| {
        let (at, turn, scale) =
            transform(&named(&world, &format!("{pole}/kit/{arm}"))["components"]);
        at + turn * (Vec3::new(x, -0.04, 0.41) * scale)
    };
    let mut wires = 0;
    for (level, arm, xs) in [
        ("top", "crossarm_top", &[-0.45f32, 0.0, 0.45][..]),
        ("low", "crossarm_low", &[-0.2, 0.2][..]),
    ] {
        for (i, &x) in xs.iter().enumerate() {
            wires += 1;
            let end = |k: &str, sign: f32| {
                let (at, turn, scale) = transform(
                    &named(&world, &format!("overhead_line/{level}_{}_s{k}", i + 1))["components"],
                );
                at + turn * Vec3::new(0.0, 0.0, sign * (scale.z - scale.x) / 2.0)
            };
            // The mouth's pole is turned round, so its eye at this x is the
            // kit's at -x.
            let (a, b) = (eye("gate_pole", arm, x), eye("mouth_pole", arm, -x));
            assert!(
                end("00", -1.0).distance(a) < 0.01,
                "{level} {i}: {} vs {a}",
                end("00", -1.0)
            );
            assert!(
                end("13", 1.0).distance(b) < 0.01,
                "{level} {i}: {} vs {b}",
                end("13", 1.0)
            );
        }
    }
    assert_eq!(wires, 5);
    let lowest = entities(&world)
        .iter()
        .map(|e| &e["components"])
        .filter(|c| {
            c["SceneName"]
                .as_str()
                .is_some_and(|n| n.starts_with("overhead_line/"))
        })
        .map(|c| transform(c).0.y)
        .fold(f32::MAX, f32::min);
    // Everything kit-built under the line, which runs 0.68 m either side
    // of x = -1.2 between the poles.
    let highest_else = module_boxes(&world, "")
        .iter()
        .filter(|b| !b.0.contains("_pole/") && b.1.x < -0.5 && b.2.x > -1.9)
        .filter(|b| b.1.z < 22.3 && b.2.z > -22.5)
        .map(|b| b.2.y)
        .fold(f32::MIN, f32::max);
    assert!(
        lowest > highest_else + 0.3,
        "the line sags to {lowest} m, over things up to {highest_else} m"
    );
}

/// Past both ends, below the horizon, there's nothing but buildings (alley
/// P9): the sky map is a "pure sky" whose lower half is a haze, and the
/// street's plane stops 50 m out, so a ray from the player's eye that
/// leaves the alley level or downward has to meet a facade. From points
/// over the reachable alley (by both walls and the middle, at each end
/// and along it), every horizontal and slightly downward ray hits the
/// world box of some facade kit module (the walls and street.toml's
/// buildings) or the street inside its plane. The fence, the gate's bars
/// and the wires are see-through and aren't counted; the fire escape and
/// the props aren't counted either.
#[test]
fn past_both_ends_the_horizon_is_buildings_not_sky() {
    let world = stdout_json(&["inspect", "--ticks", "1", "--format", "json"]);
    let facades: Vec<(Vec3, Vec3)> = module_boxes(&world, "")
        .into_iter()
        .filter(|(name, _, _)| {
            let prefab = named(&world, name)["components"]["ScenePrefab"]
                .as_str()
                .unwrap_or_default();
            prefab.starts_with("apartments_") || prefab.starts_with("factory_")
        })
        .map(|(_, lo, hi)| (lo - 0.01, hi + 0.01))
        .collect();
    assert!(facades.len() > 1_500, "{}", facades.len());
    let hits = |from: Vec3, dir: Vec3| {
        facades.iter().any(|&(lo, hi)| {
            let (mut near, mut far) = (0.0f32, f32::MAX);
            for i in 0..3 {
                if dir[i].abs() < 1e-9 {
                    if from[i] < lo[i] || from[i] > hi[i] {
                        return false;
                    }
                    continue;
                }
                let (a, b) = ((lo[i] - from[i]) / dir[i], (hi[i] - from[i]) / dir[i]);
                near = near.max(a.min(b));
                far = far.min(a.max(b));
            }
            near <= far
        })
    };
    let mut escaped = vec![];
    for x in [-2.8f32, 0.0, 2.8] {
        for z in [-20.6f32, -18.0, -10.0, 0.0, 10.0, 18.0, 20.0] {
            let eye = Vec3::new(x, 1.665, z);
            for degrees in (0..360).step_by(2) {
                let azimuth = (degrees as f32).to_radians();
                for drop in [0.0f32, 1.0, 3.0] {
                    let down = drop.to_radians();
                    let dir = Vec3::new(
                        azimuth.cos() * down.cos(),
                        -down.sin(),
                        azimuth.sin() * down.cos(),
                    );
                    if hits(eye, dir) {
                        continue;
                    }
                    // Or the street, inside its 100 m plane.
                    let on_street = dir.y < 0.0 && {
                        let ground = eye + dir * (eye.y / -dir.y);
                        ground.x.abs() < 50.0 && ground.z.abs() < 50.0
                    };
                    if !on_street {
                        escaped.push((eye, degrees, drop));
                    }
                }
            }
        }
    }
    assert!(
        escaped.is_empty(),
        "{} rays see the sky below the horizon, e.g. {:?}",
        escaped.len(),
        &escaped[..escaped.len().min(5)]
    );
}

/// The lights past the alley's ends (the cross street's lamps, the
/// yard's) cast no shadows: the alley's own take 30 of the 32 local
/// shadow views. So none may light the alley, which only walls they don't
/// shadow stand between: every point of the alley's volume (x -3..3, the
/// street to over the factory's roof, z -21..21) is out of each such
/// light's range or outside its cone. A lit room's lamp (P23) is the
/// exception: it's behind its wall, which faces away from it, and spills
/// out of its window over the alley's near side at most.
#[test]
fn unshadowed_lights_stop_short_of_the_alley() {
    let world = stdout_json(&["inspect", "--ticks", "1", "--format", "json"]);
    let mut unshadowed = 0;
    for e in entities(&world) {
        let c = &e["components"];
        let Some(light) = c.get("Light").filter(|l| l["casts_shadow"] == false) else {
            continue;
        };
        let name = c["SceneName"].as_str().unwrap();
        if name.ends_with("/room/light") {
            let (at, _, _) = transform(c);
            let range = light["range"].as_f64().unwrap() as f32;
            let behind = at.x.abs() - 3.0;
            assert!((1.0..2.0).contains(&behind), "{name} at {at}");
            assert!(range - behind < 3.0, "{name} reaches the far side");
            continue;
        }
        unshadowed += 1;
        assert_eq!(light["type"], "spot", "{name}");
        let (at, turn, _) = transform(c);
        let f = |k: &str, i: usize| light[k][i].as_f64().unwrap() as f32;
        let dir = turn * Vec3::new(f("direction", 0), f("direction", 1), f("direction", 2));
        let range = light["range"].as_f64().unwrap() as f32;
        let outer = (light["outer_cone_degrees"].as_f64().unwrap() as f32).to_radians();
        for i in 0..=24 {
            for j in 0..=26 {
                for k in 0..=168 {
                    let p = Vec3::new(
                        -3.0 + 0.25 * i as f32,
                        0.5 * j as f32,
                        -21.0 + 0.25 * k as f32,
                    );
                    let to = p - at;
                    let lit =
                        to.length() < range && to.normalize().dot(dir.normalize()) > outer.cos();
                    assert!(!lit, "{name} at {at} lights the alley at {p}");
                }
            }
        }
    }
    assert_eq!(unshadowed, 7);
}
