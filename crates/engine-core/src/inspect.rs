use crate::sim::Sim;
use crate::{AudioSettings, EnvironmentSettings, Fluids};

pub type ComponentDumper = fn(&hecs::EntityRef) -> Option<(&'static str, serde_json::Value)>;

/// Every entity of `world`, as [`sim_to_json`] dumps them.
pub fn entities_to_json(
    world: &hecs::World,
    dumpers: &[ComponentDumper],
) -> Vec<serde_json::Value> {
    let mut entities: Vec<_> = world.iter().collect();
    entities.sort_by_key(|e| e.entity().to_bits());

    entities
        .iter()
        .map(|e| {
            let mut components = serde_json::Map::new();
            for dumper in dumpers {
                if let Some((name, value)) = dumper(e) {
                    components.insert(name.to_string(), value);
                }
            }
            serde_json::json!({
                "entity": format!("{:?}", e.entity()),
                "components": components,
            })
        })
        .collect()
}

/// The world dump every `inspect`/`run`/`test`/`replay` (and their MCP
/// tools) prints: `tick`, `seed`, every entity with the components
/// `dumpers` know about, and the scene-wide settings resources
/// (ADR-0041) — `environment` (`EnvironmentSettings`, what
/// `[environment]` authors) and `audio` (`AudioSettings`, `[audio]`).
///
/// The settings keys are always present, with every field, defaults
/// included: `Sim::new` seeds both resources for every sim, so the shape
/// never depends on whether the scene wrote the table. A system that
/// changes them (a day cycle fading `map_blend`) shows up here, and
/// `engine test`'s determinism diff covers them. `fluids` (ADR-0110)
/// holds the profiles the scene's `[fluid.<name>]` tables define, whole,
/// and is there only when it has any.
pub fn sim_to_json(sim: &Sim, seed: u64, dumpers: &[ComponentDumper]) -> serde_json::Value {
    let dumped = entities_to_json(&sim.world, dumpers);

    let environment = sim.resources.required::<EnvironmentSettings>();
    let audio = sim.resources.required::<AudioSettings>();
    let mut dump = serde_json::json!({
        "tick": sim.tick,
        "seed": seed,
        "entities": dumped,
        "environment": serde_json::to_value(environment)
            .expect("EnvironmentSettings serializes to JSON"),
        "audio": serde_json::to_value(audio).expect("AudioSettings serializes to JSON"),
    });
    if let Some(fluids) = sim.resources.required::<Fluids>().dump() {
        dump["fluids"] = fluids;
    }
    dump
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Serialize;

    #[derive(Serialize)]
    struct Health(i32);
    #[derive(Serialize)]
    struct Name(String);

    fn dump_health(e: &hecs::EntityRef) -> Option<(&'static str, serde_json::Value)> {
        e.get::<&Health>()
            .map(|h| ("Health", serde_json::to_value(&*h).unwrap()))
    }
    fn dump_name(e: &hecs::EntityRef) -> Option<(&'static str, serde_json::Value)> {
        e.get::<&Name>()
            .map(|n| ("Name", serde_json::to_value(&*n).unwrap()))
    }

    const DUMPERS: &[ComponentDumper] = &[dump_health, dump_name];

    #[test]
    fn sim_to_json_is_sorted_and_repeat_calls_are_byte_identical() {
        let mut sim = Sim::new(42, 1.0 / 60.0);
        sim.tick = 3;
        // Spawn out of any "natural" order to prove the sort isn't accidental.
        sim.world.spawn((Health(50),));
        sim.world.spawn((Health(100), Name("hero".to_string())));
        sim.world.spawn((Name("villager".to_string()),));

        let first = sim_to_json(&sim, 42, DUMPERS);
        let second = sim_to_json(&sim, 42, DUMPERS);
        assert_eq!(
            serde_json::to_string(&first).unwrap(),
            serde_json::to_string(&second).unwrap()
        );

        let entities = first["entities"].as_array().unwrap();
        assert_eq!(entities.len(), 3);

        let ids: Vec<String> = entities
            .iter()
            .map(|e| e["entity"].as_str().unwrap().to_string())
            .collect();
        let mut sorted_ids = ids.clone();
        sorted_ids.sort();
        assert_eq!(ids, sorted_ids, "entities must be in stable sorted order");
    }

    #[test]
    fn sim_to_json_only_includes_present_components() {
        let mut sim = Sim::new(0, 1.0 / 60.0);
        sim.world.spawn((Health(50),));

        let dumped = sim_to_json(&sim, 0, DUMPERS);
        let components = &dumped["entities"][0]["components"];
        assert_eq!(components["Health"], serde_json::json!(50));
        assert!(components.get("Name").is_none());
    }

    #[test]
    fn sim_to_json_always_dumps_the_settings_resources_in_full() {
        let mut sim = Sim::new(0, 1.0 / 60.0);
        let dumped = sim_to_json(&sim, 0, DUMPERS);
        let keys: Vec<&str> = dumped
            .as_object()
            .unwrap()
            .keys()
            .map(|k| k.as_str())
            .collect();
        assert_eq!(keys, ["audio", "entities", "environment", "seed", "tick"]);
        // Every field, defaults included, named as in `[environment]`
        // (serde_json orders keys alphabetically). f32 values are widened
        // to f64 exactly as components' are.
        let environment = dumped["environment"].as_object().unwrap();
        let fields: Vec<&str> = environment.keys().map(|k| k.as_str()).collect();
        assert_eq!(
            fields,
            [
                "ambient_occlusion",
                "ground_albedo",
                "ground_color",
                "haze",
                "intensity",
                "map",
                "map_b",
                "map_b_intensity",
                "map_b_lighting_clamp",
                "map_b_rotation",
                "map_blend",
                "map_intensity",
                "map_lighting_clamp",
                "map_rotation",
                "sky_color",
                "sun_disc_intensity",
                "sun_disc_size",
                "wind",
            ]
        );
        assert_eq!(
            dumped["environment"],
            serde_json::to_value(EnvironmentSettings::default()).unwrap()
        );
        assert!(environment["map"].is_null() && environment["map_b"].is_null());
        assert_eq!(environment["map_blend"], 0.0);
        assert_eq!(environment["intensity"], f64::from(0.35f32));
        // The haze (ADR-0071) is a table of its own, off, in full.
        let haze: Vec<&str> = environment["haze"]
            .as_object()
            .unwrap()
            .keys()
            .map(|k| k.as_str())
            .collect();
        assert_eq!(
            haze,
            [
                "base_height",
                "color",
                "density",
                "height_falloff",
                "start_distance",
                "sun_anisotropy",
                "sun_scatter",
            ]
        );
        assert_eq!(environment["haze"]["density"], 0.0);
        assert_eq!(environment["haze"]["color"], "sky");
        // So is the wind (ADR-0082).
        assert_eq!(
            environment["wind"],
            serde_json::json!({
                "strength": 0.0,
                "direction": [1.0, 0.0],
                "gust": 0.5,
                "gust_size": 40.0,
                "gust_speed": 6.0,
            })
        );
        assert_eq!(
            dumped["audio"],
            serde_json::json!({ "master": 1.0, "music": 1.0, "sfx": 1.0 })
        );

        // A write to either resource is in the next dump.
        sim.resources
            .required_mut::<EnvironmentSettings>()
            .map_blend = 0.25;
        sim.resources
            .required_mut::<EnvironmentSettings>()
            .haze
            .density = 0.5;
        sim.resources.required_mut::<AudioSettings>().music = 0.5;
        let dumped = sim_to_json(&sim, 0, DUMPERS);
        assert_eq!(dumped["environment"]["map_blend"], 0.25);
        assert_eq!(dumped["environment"]["haze"]["density"], 0.5);
        assert_eq!(dumped["audio"]["music"], 0.5);
    }
}
