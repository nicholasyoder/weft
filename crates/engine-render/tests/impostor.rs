//! Impostors (ADR-0069): a `MeshRef.lod`'s last level can be an object
//! baked from many directions (`engine_assets::impostor`), drawn on one
//! card facing the camera. It looks like the mesh it stands in for, casts
//! a shadow, crossfades in like a mesh level, and a reused context draws
//! it as a fresh one does. Scattered (ADR-0078), it draws as boxes placed
//! one by one do.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use engine_assets::mesh::MeshData;
use engine_assets::AssetStore;
use engine_core::{Scatter, ScatterPlacement, Transform};
use engine_render::{
    render_scene_with_context, Camera, EnvironmentSettings, Impostor, Light, LightKind, LodLevel,
    Material, MeshKind, MeshLod, MeshRef, RenderContext, RenderStats,
};
use glam::Vec3;

const SIZE: u32 = 96;
/// `1 / tan(fov / 2)` for the camera's 50 degrees.
const COT: f32 = 2.144_507;
/// The sphere around the unit box at the origin.
const RADIUS: f32 = 0.87;
/// The impostor takes over below this screen size.
const BELOW: f32 = 0.4;
const COLOR: [f32; 3] = [0.8, 0.3, 0.2];

fn distance(size: f32) -> f32 {
    RADIUS * COT / size
}

/// The unit box at the origin, its faces outward.
fn cube() -> MeshData {
    let mut mesh = MeshData {
        positions: vec![],
        normals: vec![],
        uvs: vec![],
        indices: vec![],
    };
    for (n, u) in [
        (Vec3::X, Vec3::Z),
        (-Vec3::X, Vec3::Y),
        (Vec3::Y, Vec3::X),
        (-Vec3::Y, Vec3::Z),
        (Vec3::Z, Vec3::Y),
        (-Vec3::Z, Vec3::X),
    ] {
        let v = n.cross(u);
        let base = mesh.positions.len() as u32;
        for (a, b) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
            mesh.positions.push(((n + u * a + v * b) * 0.5).to_array());
            mesh.normals.push(n.to_array());
            mesh.uvs.push([(a + 1.0) * 0.5, (b + 1.0) * 0.5]);
        }
        mesh.indices
            .extend([base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    mesh
}

struct Store {
    dir: PathBuf,
    mesh: String,
    impostor: Impostor,
}

/// The box, and its impostor baked as the importer bakes one.
fn store() -> Store {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "engine-render-impostor-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let store = AssetStore::new(&dir);
    let mesh = cube();
    let atlas = engine_assets::impostor::bake(
        &[engine_assets::impostor::BakePart {
            mesh: &mesh,
            color: [COLOR[0], COLOR[1], COLOR[2], 1.0],
            texture: None,
            uv_transform: ([1.0; 2], 0.0, [0.0; 2]),
            cutoff: None,
        }],
        Vec3::ZERO,
        RADIUS,
    );
    let png = |image: &image::RgbaImage| {
        let mut bytes = Vec::new();
        image
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Png,
            )
            .unwrap();
        store.put(&bytes).unwrap()
    };
    Store {
        mesh: store
            .put(&engine_assets::mesh::encode(&mesh).unwrap())
            .unwrap(),
        impostor: Impostor {
            color: png(&atlas.color),
            normal: png(&atlas.normal),
            views: engine_assets::impostor::VIEWS,
        },
        dir,
    }
}

fn impostor_lod(store: &Store) -> MeshLod {
    MeshLod {
        center: [0.0; 3],
        radius: RADIUS,
        levels: vec![LodLevel {
            below: BELOW,
            mesh: None,
            tangent: None,
            skin: None,
            impostor: Some(store.impostor.clone()),
        }],
    }
}

fn eye(d: f32) -> Vec3 {
    Vec3::new(0.3, 0.4, 1.0).normalize() * d
}

/// A ground, a sun casting shadows, the camera at `eye(d)`, and the box,
/// with its impostor when `lod`.
fn scene(store: &Store, d: f32, lod: bool) -> hecs::World {
    let mut world = hecs::World::new();
    world.spawn((
        Transform::from_position(eye(d)),
        Camera {
            target: Vec3::ZERO,
            fov_y_degrees: 50.0,
            near: 0.1,
            far: 100.0,
            exposure: 0.0,
            tonemap: Default::default(),
            msaa: 4,
            bloom: 0.0,
            shadow_distance: 40.0,
            view_model_fov_y_degrees: None,
        },
    ));
    let plain = |mesh: MeshKind| MeshRef {
        mesh,
        skin: None,
        tangent: None,
        casts_shadow: true,
        two_sided_shadow: false,
        in_light_probes: true,
        receives_decals: true,
        visible: true,
        lod: None,
    };
    world.spawn((
        Transform {
            position: Vec3::new(0.0, -0.5, 0.0),
            scale: Vec3::new(30.0, 1.0, 30.0),
            ..Transform::default()
        },
        plain(MeshKind::Plane),
        Material {
            color: [0.6, 0.6, 0.6],
            roughness: 0.8,
            ..Material::default()
        },
    ));
    world.spawn((
        Transform::default(),
        Light {
            kind: LightKind::Directional {
                direction: Vec3::new(-0.5, -1.0, -0.3),
            },
            color: [1.0; 3],
            intensity: 3.0,
            casts_shadow: true,
        },
    ));
    world.spawn((
        Transform::default(),
        MeshRef {
            lod: lod.then(|| impostor_lod(store)),
            ..plain(MeshKind::Asset(store.mesh.clone()))
        },
        Material {
            color: COLOR,
            roughness: 0.6,
            ..Material::default()
        },
    ));
    world
}

fn render_with(
    ctx: &mut RenderContext,
    store: &Store,
    world: &hecs::World,
) -> (image::RgbaImage, RenderStats) {
    let image = render_scene_with_context(
        ctx,
        world,
        SIZE,
        SIZE,
        Path::new(&store.dir),
        EnvironmentSettings::default(),
    )
    .unwrap();
    (image, ctx.last_stats())
}

fn render(store: &Store, world: &hecs::World) -> (image::RgbaImage, RenderStats) {
    let mut ctx = RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap();
    render_with(&mut ctx, store, world)
}

/// Mean absolute difference per channel, 0 to 255.
fn difference(a: &image::RgbaImage, b: &image::RgbaImage) -> f64 {
    a.as_raw()
        .iter()
        .zip(b.as_raw())
        .map(|(x, y)| (*x as f64 - *y as f64).abs())
        .sum::<f64>()
        / a.as_raw().len() as f64
}

/// The share of pixels whose red stands out from green, as the box's do.
fn box_pixels(image: &image::RgbaImage) -> f64 {
    image
        .pixels()
        .filter(|p| p.0[0] as i32 - p.0[1] as i32 > 30)
        .count() as f64
        / (SIZE * SIZE) as f64
}

#[test]
fn far_away_the_impostor_stands_in_for_the_mesh_and_casts_its_shadow() {
    let store = store();
    let d = distance(0.3);
    let (impostor, stats) = render(&store, &scene(&store, d, true));
    let (mesh, _) = render(&store, &scene(&store, d, false));
    // The ground at level 0, the box's impostor at level 1, a card that
    // isn't the box's mesh.
    assert_eq!(stats.main.levels, [1, 1, 0, 0, 0], "{stats:?}");
    assert_eq!(stats.main.faded, 0);
    assert!(
        stats.shadow.levels[1] > 0,
        "the impostor casts: {:?}",
        stats.shadow
    );
    assert!(impostor != mesh, "drawn from the atlases, not the mesh");
    // As much of the box, close to its colors and the ground's shadow.
    let (a, b) = (box_pixels(&impostor), box_pixels(&mesh));
    assert!(b > 0.02 && (a - b).abs() < 0.2 * b, "box covers {a} vs {b}");
    let close = difference(&impostor, &mesh);
    let mut empty = scene(&store, d, false);
    let boxes: Vec<_> = empty
        .query::<&MeshRef>()
        .iter()
        .filter(|(_, m)| matches!(m.mesh, MeshKind::Asset(_)))
        .map(|(e, _)| e)
        .collect();
    for e in boxes {
        empty.despawn(e).unwrap();
    }
    let (nothing, _) = render(&store, &empty);
    let far = difference(&nothing, &mesh);
    assert!(close < far * 0.35, "impostor {close} vs no box {far}");
    // Without its shadow the ground is lighter.
    let world = scene(&store, d, true);
    for (_, m) in world.query::<&mut MeshRef>().iter() {
        if m.lod.is_some() {
            m.casts_shadow = false;
        }
    }
    let (unshadowed, stats) = render(&store, &world);
    assert_eq!(stats.shadow.levels[1], 0);
    assert!(unshadowed != impostor);
    // Thick grey haze (ADR-0071) hides the impostor like any surface.
    let mut ctx = RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap();
    let hazed = render_scene_with_context(
        &mut ctx,
        &scene(&store, d, true),
        SIZE,
        SIZE,
        Path::new(&store.dir),
        EnvironmentSettings {
            haze: engine_core::Haze {
                density: 1.0,
                color: engine_core::HazeColor::Linear([0.2; 3]),
                ..engine_core::Haze::OFF
            },
            ..EnvironmentSettings::default()
        },
    )
    .unwrap();
    assert_eq!(ctx.last_stats().main.levels[1], 1, "still the impostor");
    assert_eq!(box_pixels(&hazed), 0.0, "the impostor is hazed");
}

#[test]
fn the_impostor_crossfades_in_and_a_reused_context_draws_it_as_a_fresh_one_does() {
    let store = store();
    // Just above the switch both draw, dithered.
    let (faded, stats) = render(&store, &scene(&store, distance(BELOW * 1.03), true));
    assert_eq!(stats.main.faded, 2, "{stats:?}");
    assert_eq!(stats.main.levels, [2, 1, 0, 0, 0]);
    let (again, _) = render(&store, &scene(&store, distance(BELOW * 1.03), true));
    assert!(faded == again, "deterministic");
    let mut ctx = RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap();
    let world = scene(&store, distance(0.6), true);
    for size in [0.6, 0.43, 0.41, 0.38, 0.3, 0.2, 0.3, 0.43, 0.6] {
        for (_, (t, _)) in world.query::<(&mut Transform, &Camera)>().iter() {
            t.position = eye(distance(size));
        }
        let reused = render_with(&mut ctx, &store, &world);
        let fresh = render(&store, &world);
        assert!(reused.0 == fresh.0, "screen size {size}: frames differ");
        assert_eq!(reused.1, fresh.1, "screen size {size}: stats differ");
    }
}

#[test]
fn an_impostor_that_cant_be_drawn_is_an_error() {
    let store = store();
    let mut ctx = RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap();
    let world = scene(&store, distance(0.3), true);
    let mesh = store.mesh.clone();
    for (what, change) in [
        (
            "an impostor and a mesh",
            Box::new(move |l: &mut MeshLod| l.levels[0].mesh = Some(mesh.clone()))
                as Box<dyn Fn(&mut MeshLod)>,
        ),
        (
            "an impostor before the last level",
            Box::new(|l: &mut MeshLod| {
                let mut last = l.levels[0].clone();
                last.below *= 0.5;
                last.impostor = None;
                l.levels.push(last);
            }),
        ),
        (
            "one view",
            Box::new(|l: &mut MeshLod| l.levels[0].impostor.as_mut().unwrap().views = 1),
        ),
    ] {
        for (_, m) in world.query::<&mut MeshRef>().iter() {
            if let Some(lod) = &mut m.lod {
                *lod = impostor_lod(&store);
                change(lod);
            }
        }
        let err = render_scene_with_context(
            &mut ctx,
            &world,
            SIZE,
            SIZE,
            Path::new(&store.dir),
            EnvironmentSettings::default(),
        )
        .unwrap_err();
        assert_eq!(err.code(), "RENDER_INVALID_MESH_LOD", "{what}: {err:?}");
    }
}

/// Boxes from in front of the switch to well past it, placed as entities
/// or as one scatter, draw the same: meshes, crossfades and impostors,
/// shadows included.
#[test]
fn a_scattered_impostor_draws_as_entities_do() {
    let store = store();
    let d = distance(BELOW);
    let away = eye(d).normalize();
    let side = away.cross(Vec3::Y).normalize();
    let placements: Vec<ScatterPlacement> = (0..16)
        .map(|k| ScatterPlacement {
            position: -away * (k as f32 * 0.6 - 2.0) + side * ((k % 4) as f32 - 1.5) * 1.3,
            rotation: glam::Quat::from_rotation_y(k as f32 * 0.4),
            scale: 1.0,
        })
        .collect();
    let world = |scattered: bool| {
        let mut world = scene(&store, d, true);
        let the_box = world
            .query::<&MeshRef>()
            .iter()
            .find(|(_, m)| matches!(m.mesh, MeshKind::Asset(_)))
            .map(|(e, _)| e)
            .unwrap();
        let (mesh, material) = world.remove::<(MeshRef, Material)>(the_box).unwrap();
        world.despawn(the_box).unwrap();
        if scattered {
            let scatter = Scatter {
                placements: placements.clone().into(),
                cell: 2.0,
            };
            world.spawn((Transform::default(), mesh, material, scatter));
        } else {
            for p in &placements {
                world.spawn((p.transform(), mesh.clone(), material.clone()));
            }
        }
        world
    };
    let (expected, by_entity) = render(&store, &world(false));
    assert!(by_entity.main.levels[0] > 1, "{:?}", by_entity.main);
    assert!(by_entity.main.levels[1] > 0, "{:?}", by_entity.main);
    assert!(by_entity.main.faded > 0, "{:?}", by_entity.main);
    let (image, stats) = render(&store, &world(true));
    assert!(image == expected, "the scatter drew other pixels");
    assert_eq!(stats.main.levels, by_entity.main.levels);
    assert_eq!(stats.main.faded, by_entity.main.faded);
    assert_eq!(stats.main.instances, by_entity.main.instances);
    assert_eq!(stats.shadow.levels, by_entity.shadow.levels);
    assert_eq!(stats.shadow.instances, by_entity.shadow.instances);
}
