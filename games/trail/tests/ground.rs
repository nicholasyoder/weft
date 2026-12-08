//! Things sit on the ground (trail P8, ADR-0074): every tree, rock, log,
//! stump, sapling, fern and ground-cover patch in the wood is `Grounded`, settled on the
//! terrain when the scene loads, so none floats and none is buried deeper
//! than it asks. The ferns and the ground cover are instanced scatters
//! (ADR-0078), each of their placements settled on its own. Headless, like `walk.rs`: the heightmap comes from the
//! committed `assets-src/hillside-height.png`, imported into a store of
//! the test's own.
//!
//! Each placement's feet are the underside of its mesh (the generator
//! reads them from the glTFs into `scenes/hillside.toml`), so this checks
//! the settled scene against the same terrain the collider and the
//! finest level of the drawn ground are: every foot at or below the
//! ground, the one that would float most `sink` below it.

use std::collections::BTreeMap;
use std::path::Path;

use engine_core::{Scatter, SceneName, Terrain, Transform};
use glam::{Quat, Vec3};

/// The scene, loaded and settled as the CLI does.
fn settled() -> engine_core::sim::Sim {
    let dir = std::env::temp_dir().join(format!("trail-ground-store-{}", std::process::id()));
    let store = engine_assets::AssetStore::new(&dir);
    let png = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets-src/hillside-height.png");
    engine_assets::import_heightmap(&png, &store).unwrap();
    let (components, systems) = trail::registry();
    let scene = Path::new(env!("CARGO_MANIFEST_DIR")).join("scenes/trail.toml");
    let mut sim = engine_scene::load(&scene, 1, &components, &systems)
        .unwrap_or_else(|e| panic!("{e:?}"))
        .0;
    sim.resources.insert(engine_core::AssetsDir(dir));
    engine_scene::settle_on_ground(&mut sim, &scene).unwrap_or_else(|e| panic!("{e:?}"));
    sim
}

/// One placement's `Grounded`, as the scene writes it: its prefab's, with
/// its own fields over them.
#[derive(Debug, Clone)]
struct Feet {
    feet: Vec<Vec3>,
    sink: f32,
    align: f32,
}

/// Every woodland placement's `Grounded`, by `<group>/<placement>`, read
/// from the generated library.
fn placements() -> BTreeMap<String, Feet> {
    let text =
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("scenes/hillside.toml"))
            .unwrap();
    let library: toml::Table = toml::from_str(&text).unwrap();
    let prefabs = library["prefab"].as_table().unwrap();
    let grounded = |table: Option<&toml::Value>| {
        table
            .and_then(|c| c.get("components"))
            .and_then(|c| c.get("Grounded"))
            .and_then(|g| g.as_table())
            .cloned()
            .unwrap_or_default()
    };
    let mut out = BTreeMap::new();
    for group in [
        "firs",
        "understorey",
        "ferns",
        "rocks",
        "deadwood",
        "groundcover",
    ] {
        for part in prefabs[group]["part"].as_array().unwrap() {
            let name = part["name"].as_str().unwrap();
            let prefab = part["prefab"].as_str().unwrap();
            // The group's own (a scatter's placements), the module's, the
            // part's.
            let mut fields = grounded(prefabs.get(group));
            fields.extend(grounded(prefabs.get(prefab)));
            fields.extend(grounded(Some(part)));
            assert!(!fields.is_empty(), "{group}/{name} isn't Grounded");
            let num = |v: &toml::Value| v.as_float().unwrap() as f32;
            let feet = fields
                .get("feet")
                .map(|f| {
                    f.as_array()
                        .unwrap()
                        .iter()
                        .map(|p| {
                            let p = p.as_array().unwrap();
                            Vec3::new(num(&p[0]), num(&p[1]), num(&p[2]))
                        })
                        .collect()
                })
                .unwrap_or_else(|| vec![Vec3::ZERO]);
            out.insert(
                format!("{group}/{name}"),
                Feet {
                    feet,
                    sink: fields.get("sink").map_or(0.0, num),
                    align: fields.get("align").map_or(0.0, num),
                },
            );
        }
    }
    out
}

#[test]
fn every_placement_in_the_wood_sits_on_the_ground() {
    let sim = settled();
    let (terrain, at) = sim
        .world
        .query::<(&Terrain, &Transform)>()
        .iter()
        .map(|(_, (t, at))| (t.clone(), *at))
        .next()
        .unwrap();
    let png = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets-src/hillside-height.png");
    let map = engine_assets::Heightmap::decode(&std::fs::read(png).unwrap(), "hillside").unwrap();
    let grid = engine_assets::TerrainGrid::new(&map, terrain.size, terrain.height_range);
    assert_eq!(at.rotation, Quat::IDENTITY);
    let ground = |p: Vec3| at.position.y + grid.height_at(p.x - at.position.x, p.z - at.position.z);

    // A mesh entity's Transform is its placement's: the kits' parts have
    // none of their own.
    let mut placed = BTreeMap::new();
    for (_, (name, t, _)) in sim
        .world
        .query::<(&SceneName, &Transform, &engine_render::MeshRef)>()
        .iter()
    {
        let mut path = name.0.split('/');
        let (Some(group), Some(placement)) = (path.next(), path.next()) else {
            continue;
        };
        placed.entry(format!("{group}/{placement}")).or_insert(*t);
    }
    // A scatter's placements are its, each a placement of the same feet,
    // by `<group>/<placement>` (a multi-part module's scatter reaches each
    // entity it spawns, all with the same placements).
    let mut scattered = BTreeMap::new();
    for (_, (name, scatter)) in sim.world.query::<(&SceneName, &Scatter)>().iter() {
        let key: Vec<&str> = name.0.splitn(3, '/').take(2).collect();
        scattered.insert(key.join("/"), scatter.clone());
    }
    let placements = placements();
    let mut checked = BTreeMap::<&str, usize>::new();
    let mut each = Vec::new();
    for (name, feet) in &placements {
        if let Some(scatter) = scattered.get(name) {
            for p in scatter.placements.iter() {
                each.push((name, feet, p.transform()));
            }
        } else {
            let t = placed
                .get(name)
                .unwrap_or_else(|| panic!("no mesh placed for {name}"));
            each.push((name, feet, *t));
        }
    }
    for (name, feet, t) in each {
        let t = &t;
        // Only what's laid on the slope is turned off upright.
        if feet.align == 0.0 {
            assert!((t.rotation * Vec3::Y - Vec3::Y).length() < 1e-4, "{name}");
        }
        let gaps: Vec<f32> = feet
            .feet
            .iter()
            .map(|f| {
                let w = t.position + t.rotation * (t.scale * *f);
                w.y - ground(w)
            })
            .collect();
        let highest = gaps.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        assert!(
            (highest + feet.sink).abs() < 0.01,
            "{name}: its highest foot is {highest} m from the ground, not -{} m",
            feet.sink
        );
        *checked.entry(name.split('/').next().unwrap()).or_default() += 1;
    }
    // The whole wood: every fir (on its root plate, many feet), and the
    // rest.
    assert!(checked["firs"] > 1000, "{checked:?}");
    assert!(placements
        .iter()
        .filter(|(n, _)| n.starts_with("firs/"))
        .all(|(_, f)| f.feet.len() >= 12));
    assert!(checked["understorey"] > 1000 && checked["rocks"] > 300 && checked["deadwood"] > 200);
    // Every fern, through the four scatters, and the ground cover's
    // grass, moss and branches, a scatter per variant.
    let groups = |prefix: &str| scattered.keys().filter(|k| k.starts_with(prefix)).count();
    assert_eq!(groups("ferns/"), 4, "{:?}", scattered.keys());
    assert_eq!(groups("groundcover/"), 13, "{:?}", scattered.keys());
    assert!(checked["ferns"] > 3000, "{checked:?}");
    assert!(checked["groundcover"] > 10000, "{checked:?}");
}
