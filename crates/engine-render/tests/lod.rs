//! Levels of detail (ADR-0068): a `MeshRef.lod` draws a coarser mesh as its
//! screen size falls, crossfades two levels (dithered) near each switch in
//! the camera's view, switches hard in shadow views, and a level without a
//! mesh draws nothing. Every frame is the one a fresh context draws.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use engine_assets::mesh::MeshData;
use engine_assets::AssetStore;
use engine_core::Transform;
use engine_render::{
    render_scene_with_context, Camera, Detail, EnvironmentSettings, Light, LightKind, LodLevel,
    Material, MeshKind, MeshLod, MeshRef, RenderContext, RenderStats,
};
use glam::Vec3;

const SIZE: u32 = 96;
/// `1 / tan(fov / 2)` for the camera's 50 degrees.
const COT: f32 = 2.144_507;
/// The sphere around the unit box at the origin.
const RADIUS: f32 = 0.87;
/// The levels: the half box below a screen size of 0.4, nothing below 0.15.
const BELOW: [f32; 2] = [0.4, 0.15];

/// The camera distance at which the box's screen size is `size`.
fn distance(size: f32) -> f32 {
    RADIUS * COT / size
}

/// An axis-aligned box from `min` to `max`, its faces outward.
fn cuboid(min: [f32; 3], max: [f32; 3]) -> MeshData {
    let mut mesh = MeshData {
        positions: vec![],
        normals: vec![],
        uvs: vec![],
        indices: vec![],
    };
    let (lo, hi) = (Vec3::from(min), Vec3::from(max));
    let centre = (lo + hi) * 0.5;
    let half = (hi - lo) * 0.5;
    for (n, u) in [
        (Vec3::X, Vec3::Z),
        (-Vec3::X, Vec3::Y),
        (Vec3::Y, Vec3::X),
        (-Vec3::Y, Vec3::Z),
        (Vec3::Z, Vec3::Y),
        (-Vec3::Z, Vec3::X),
    ] {
        // Counter-clockwise seen from outside: u x v = n.
        let v = n.cross(u);
        let base = mesh.positions.len() as u32;
        for (a, b) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
            let p = centre + (n + u * a + v * b) * half;
            mesh.positions.push(p.to_array());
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
    full: String,
    half: String,
}

/// The unit box and its lower half, in a scratch store.
fn store() -> Store {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "engine-render-lod-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let store = AssetStore::new(&dir);
    let put = |m: MeshData| {
        store
            .put(&engine_assets::mesh::encode(&m).unwrap())
            .unwrap()
    };
    Store {
        full: put(cuboid([-0.5; 3], [0.5; 3])),
        half: put(cuboid([-0.5; 3], [0.5, 0.0, 0.5])),
        dir,
    }
}

fn mesh_ref(mesh: &str, lod: Option<MeshLod>) -> MeshRef {
    MeshRef {
        mesh: MeshKind::Asset(mesh.to_string()),
        skin: None,
        tangent: None,
        casts_shadow: true,
        two_sided_shadow: false,
        in_light_probes: true,
        receives_decals: true,
        visible: true,
        lod,
    }
}

fn levels(store: &Store) -> MeshLod {
    MeshLod {
        center: [0.0; 3],
        radius: RADIUS,
        levels: vec![
            LodLevel {
                below: BELOW[0],
                mesh: Some(store.half.clone()),
                tangent: None,
                skin: None,
                impostor: None,
            },
            LodLevel {
                below: BELOW[1],
                mesh: None,
                tangent: None,
                skin: None,
                impostor: None,
            },
        ],
    }
}

/// What stands at the origin: the box with levels, or one plain mesh, or
/// nothing.
enum Subject<'a> {
    Lod,
    Plain(&'a str),
    Nothing,
}

/// Where the camera stands `d` metres from the origin: toward +Z, a little
/// above it.
fn eye(d: f32) -> Vec3 {
    Vec3::new(0.0, 0.3, 1.0).normalize() * d
}

/// A ground, a sun casting shadows, the camera at `eye(d)`, and `subject`.
fn scene(store: &Store, d: f32, subject: Subject) -> hecs::World {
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
    world.spawn((
        Transform {
            position: Vec3::new(0.0, -0.5, 0.0),
            scale: Vec3::new(30.0, 1.0, 30.0),
            ..Transform::default()
        },
        MeshRef {
            mesh: MeshKind::Plane,
            ..mesh_ref("", None)
        },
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
    let mesh = match subject {
        Subject::Lod => Some(mesh_ref(&store.full, Some(levels(store)))),
        Subject::Plain(hash) => Some(mesh_ref(hash, None)),
        Subject::Nothing => None,
    };
    if let Some(mesh) = mesh {
        world.spawn((
            Transform::default(),
            mesh,
            Material {
                color: [0.8, 0.3, 0.2],
                roughness: 0.6,
                ..Material::default()
            },
        ));
    }
    world
}

fn render(store: &Store, world: &hecs::World) -> (image::RgbaImage, RenderStats) {
    let mut ctx = RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap();
    render_with(&mut ctx, store, world)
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

#[test]
fn each_level_draws_what_its_mesh_alone_draws() {
    let store = store();
    // Well inside each level, away from the crossfades.
    for (size, level, plain) in [
        (0.6, 0, Subject::Plain(&store.full)),
        (0.25, 1, Subject::Plain(&store.half)),
        (0.1, 2, Subject::Nothing),
    ] {
        let d = distance(size);
        // Without the sun's shadows: a cascade may cast a coarser level
        // than the camera draws (ADR-0076), which the plain mesh can't.
        let unshadowed = |subject| {
            let mut world = scene(&store, d, subject);
            for (_, light) in world.query_mut::<&mut Light>() {
                light.casts_shadow = false;
            }
            world
        };
        let (lod, stats) = render(&store, &unshadowed(Subject::Lod));
        let (expected, _) = render(&store, &unshadowed(plain));
        assert!(lod == expected, "screen size {size}: not level {level}");
        // The ground is level 0, the box its level (or nothing).
        let mut levels = [0; 5];
        levels[0] = 1;
        if level < 2 {
            levels[level] += 1;
        }
        assert_eq!(stats.main.levels, levels, "screen size {size}");
        assert_eq!(stats.main.faded, 0);
        assert_eq!(stats.drawables, 2);
    }
}

#[test]
fn near_a_switch_both_levels_draw_dithered_and_shadows_switch_hard() {
    let store = store();
    for (i, below) in BELOW.into_iter().enumerate() {
        // Just above the switch: still mostly the finer level.
        let d = distance(below * 1.03);
        let (faded, stats) = render(&store, &scene(&store, d, Subject::Lod));
        // Both levels' instances draw dithered; the last switch fades to
        // nothing, one instance.
        assert_eq!(stats.main.faded, 2 - i as u32, "the switch below {below}");
        let mut levels = [0; 5];
        levels[0] = 1;
        levels[i] += 1;
        if i + 1 < 2 {
            levels[i + 1] += 1;
        }
        assert_eq!(stats.main.levels, levels, "the switch below {below}");
        // The sun's cascades switch hard: none draws a level finer than
        // the camera's finer one, and none crossfades. Each casts that
        // level, or a coarser one where its texels resolve no finer
        // (ADR-0076).
        assert_eq!(stats.shadow.faded, 0);
        // The ground (level 0) casts in every cascade.
        let finer: u32 = stats.shadow.levels[..i].iter().sum();
        let ground = if i > 0 { stats.shadow.views } else { 0 };
        assert_eq!(finer, ground, "{:?}", stats.shadow);
        assert!(
            stats.shadow.levels[i..].iter().sum::<u32>() > 0,
            "{:?}",
            stats.shadow
        );
        let finer = [Subject::Plain(&store.full), Subject::Plain(&store.half)];
        let coarser = [Subject::Plain(&store.half), Subject::Nothing];
        let (a, _) = render(&store, &scene(&store, d, finer.into_iter().nth(i).unwrap()));
        let (b, _) = render(
            &store,
            &scene(&store, d, coarser.into_iter().nth(i).unwrap()),
        );
        assert!(faded != a && faded != b, "the switch below {below}");
        // Dithered, so a fixed pattern: the same frame every time.
        let (again, _) = render(&store, &scene(&store, d, Subject::Lod));
        assert!(faded == again);
    }
}

#[test]
fn a_reused_context_draws_each_level_and_crossfade_as_a_fresh_one_does() {
    let store = store();
    let mut ctx = RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap();
    // Culled on the CPU instead (ADR-0085): the same frames and stats.
    let mut cpu_ctx = RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap();
    cpu_ctx.set_gpu_culling(false);
    let world = scene(&store, distance(0.6), Subject::Lod);
    for size in [0.6, 0.6, 0.42, 0.39, 0.25, 0.16, 0.14, 0.1, 0.16, 0.42, 0.6] {
        let d = distance(size);
        {
            let mut q = world.query::<(&mut Transform, &Camera)>();
            let (_, (t, _)) = q.iter().next().unwrap();
            t.position = eye(d);
        }
        let reused = render_with(&mut ctx, &store, &world);
        let fresh = render(&store, &world);
        assert!(reused.0 == fresh.0, "screen size {size}: frames differ");
        assert_eq!(reused.1, fresh.1, "screen size {size}: stats differ");
        let cpu = render_with(&mut cpu_ctx, &store, &world);
        assert!(cpu.0 == fresh.0, "screen size {size}: culled on the CPU");
        assert_eq!(cpu.1, fresh.1, "screen size {size}: culled on the CPU");
    }
    // Levels changed under a kept drawable.
    let mut q = world.query::<&mut MeshRef>();
    for (_, m) in q.iter() {
        if let Some(lod) = &mut m.lod {
            lod.levels.truncate(1);
        }
    }
    drop(q);
    let reused = render_with(&mut ctx, &store, &world);
    let fresh = render(&store, &world);
    assert!(reused.0 == fresh.0);
    assert_eq!(reused.1, fresh.1);
}

/// The detail setting (ADR-XXXX) multiplies every screen size the camera
/// chooses levels by: twice the detail draws, at a screen size of 0.25,
/// the level a size of 0.5 does; half draws at 0.6 what 0.3 does; and
/// `Resolution` at 96 pixels high is 96 / 1080 of each size. A reused
/// context draws what a fresh one with the same setting does, on the GPU's
/// culling and the CPU's.
#[test]
fn the_detail_setting_scales_the_screen_sizes_levels_are_chosen_by() {
    let store = store();
    let unshadowed = |d: f32, subject| {
        let mut world = scene(&store, d, subject);
        for (_, light) in world.query_mut::<&mut Light>() {
            light.casts_shadow = false;
        }
        world
    };
    let with = |detail: Detail, world: &hecs::World, gpu: bool| {
        let mut ctx = RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap();
        ctx.set_gpu_culling(gpu);
        ctx.set_detail(detail).unwrap();
        render_with(&mut ctx, &store, world)
    };
    let mut reused = RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap();
    for (size, detail, level, plain) in [
        (0.25, Detail::Scale(2.0), 0, Subject::Plain(&store.full)),
        (0.25, Detail::Scale(1.0), 1, Subject::Plain(&store.half)),
        (0.6, Detail::Scale(0.5), 1, Subject::Plain(&store.half)),
        (0.6, Detail::Resolution, 2, Subject::Nothing),
        (0.6, Detail::Scale(1.0), 0, Subject::Plain(&store.full)),
    ] {
        let world = unshadowed(distance(size), Subject::Lod);
        let (expected, _) = render(&store, &unshadowed(distance(size), plain));
        for gpu in [true, false] {
            let (image, stats) = with(detail, &world, gpu);
            assert!(image == expected, "{detail} at {size}: not level {level}");
            let mut levels = [0; 5];
            levels[0] = 1;
            if level < 2 {
                levels[level] += 1;
            }
            assert_eq!(stats.main.levels, levels, "{detail} at {size}");
        }
        reused.set_detail(detail).unwrap();
        let (image, _) = render_with(&mut reused, &store, &world);
        assert!(image == expected, "{detail} at {size}: a reused context");
    }
    for bad in [0.0, -1.0, f32::NAN, f32::INFINITY] {
        let err = reused.set_detail(Detail::Scale(bad)).unwrap_err();
        assert_eq!(err.code(), "RENDER_INVALID_DETAIL");
    }
}

#[test]
fn levels_that_cant_be_drawn_are_errors() {
    let store = store();
    let mut ctx = RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap();
    let render = |ctx: &mut RenderContext, world: &hecs::World| {
        render_scene_with_context(
            ctx,
            world,
            SIZE,
            SIZE,
            Path::new(&store.dir),
            EnvironmentSettings::default(),
        )
    };
    // Built in Rust, past the scene loader's checks.
    let world = scene(&store, 3.0, Subject::Lod);
    for (what, change) in [
        (
            "a zero radius",
            Box::new(|l: &mut MeshLod| l.radius = 0.0) as Box<dyn Fn(&mut MeshLod)>,
        ),
        (
            "overlapping crossfades",
            Box::new(|l: &mut MeshLod| l.levels[1].below = l.levels[0].below * 0.9),
        ),
        ("no levels", Box::new(|l: &mut MeshLod| l.levels.clear())),
    ] {
        let mut q = world.query::<&mut MeshRef>();
        let original = q.iter().find_map(|(_, m)| m.lod.clone()).unwrap();
        for (_, m) in q.iter() {
            if let Some(lod) = &mut m.lod {
                change(lod);
            }
        }
        drop(q);
        let err = render(&mut ctx, &world).unwrap_err();
        assert_eq!(err.code(), "RENDER_INVALID_MESH_LOD", "{what}: {err:?}");
        let mut q = world.query::<&mut MeshRef>();
        for (_, m) in q.iter() {
            if m.lod.is_some() {
                m.lod = Some(original.clone());
            }
        }
    }
    render(&mut ctx, &world).unwrap();
    // A skinned mesh whose levels have no skin (ADR-0102).
    let mut q = world.query::<&mut MeshRef>();
    for (_, m) in q.iter() {
        if m.lod.is_some() {
            m.skin = Some(store.full.clone());
        }
    }
    drop(q);
    let err = render(&mut ctx, &world).unwrap_err();
    assert_eq!(err.code(), "RENDER_INVALID_MESH_LOD", "{err:?}");
}

/// A light probe's capture (ADR-0054) chooses levels from the probe, at a
/// capture face's 90 degrees, switching outright.
#[test]
fn a_light_probe_captures_the_level_its_distance_chooses() {
    let store = store();
    // At a 90-degree face a screen size is RADIUS / distance.
    for (size, level) in [(0.6, 0), (0.25, 1)] {
        let mut world = scene(&store, distance(0.6), Subject::Lod);
        world.spawn((
            Transform::from_position(Vec3::new(0.0, 0.0, RADIUS / size)),
            engine_render::LightProbe {
                size: Vec3::splat(4.0),
                blend_distance: Vec3::ZERO,
                box_projection: true,
            },
        ));
        let (_, stats) = render(&store, &world);
        assert!(stats.probes.views > 0, "{stats:?}");
        assert_eq!(stats.probes.faded, 0);
        // Level 0 is the ground's, and the box's when it's near.
        let half = u32::from(level == 1);
        assert_eq!(
            stats.probes.levels[1], half,
            "screen size {size}: {:?}",
            stats.probes
        );
    }
}
