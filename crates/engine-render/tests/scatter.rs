//! Instanced scatter (ADR-0078): an entity's mesh drawn at each of a
//! `Scatter`'s placements, culled by cell. Whatever the cells, it draws
//! exactly what an entity at each placement would: the same pixels, each
//! placement at the same level of detail and crossfade, shadows included.
//! A reused context draws what a fresh one does as the camera moves and
//! the placements change.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use engine_assets::mesh::MeshData;
use engine_assets::AssetStore;
use engine_core::{Scatter, ScatterPlacement, Transform};
use engine_render::{
    render_scene_with_context, Camera, EnvironmentSettings, Light, LightKind, LodLevel, Material,
    MeshKind, MeshLod, MeshRef, RenderContext, RenderError, RenderStats,
};
use glam::{Quat, Vec3};

const SIZE: u32 = 96;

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

fn store() -> Store {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "engine-render-scatter-{}-{}",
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
        full: put(cuboid([-0.5, 0.0, -0.5], [0.5, 1.0, 0.5])),
        half: put(cuboid([-0.5, 0.0, -0.5], [0.5, 0.5, 0.5])),
        dir,
    }
}

/// The box, its lower half below a screen size of 0.16, nothing below
/// 0.08.
fn box_mesh(store: &Store) -> MeshRef {
    MeshRef {
        mesh: MeshKind::Asset(store.full.clone()),
        skin: None,
        tangent: None,
        casts_shadow: true,
        two_sided_shadow: false,
        in_light_probes: true,
        receives_decals: true,
        visible: true,
        lod: Some(MeshLod {
            center: [0.0, 0.5, 0.0],
            radius: 0.87,
            levels: vec![
                LodLevel {
                    below: 0.16,
                    mesh: Some(store.half.clone()),
                    tangent: None,
                    skin: None,
                    impostor: None,
                },
                LodLevel {
                    below: 0.08,
                    mesh: None,
                    tangent: None,
                    skin: None,
                    impostor: None,
                },
            ],
        }),
    }
}

fn box_material() -> Material {
    Material {
        color: [0.8, 0.3, 0.2],
        roughness: 0.6,
        ..Material::default()
    }
}

/// Fifty placements on a 5 m grid from z = 5 to z = -40, turned and
/// scaled 2 to 4 times, so from the camera they span every level: whole,
/// crossfading, the half box, and nothing.
fn placements() -> Vec<ScatterPlacement> {
    let mut out = Vec::new();
    for zi in 0..10 {
        for xi in 0..5 {
            let k = (zi * 5 + xi) as f32;
            out.push(ScatterPlacement {
                position: Vec3::new(xi as f32 * 5.0 - 10.0, 0.0, 5.0 - zi as f32 * 5.0),
                rotation: Quat::from_rotation_y(k * 0.7),
                scale: 2.0 + (k * 0.37).fract() * 2.0,
            });
        }
    }
    out
}

fn camera(eye: Vec3) -> (Transform, Camera) {
    (
        Transform::from_position(eye),
        Camera {
            target: Vec3::new(0.0, 0.0, -12.0),
            fov_y_degrees: 50.0,
            near: 0.1,
            far: 200.0,
            exposure: 0.0,
            tonemap: Default::default(),
            msaa: 4,
            bloom: 0.0,
            shadow_distance: 100.0,
            view_model_fov_y_degrees: None,
        },
    )
}

const EYE: Vec3 = Vec3::new(0.0, 25.0, 30.0);

/// A ground, a sun casting shadows, and the camera at `eye`.
fn stage(eye: Vec3) -> hecs::World {
    let mut world = hecs::World::new();
    world.spawn(camera(eye));
    world.spawn((
        Transform {
            position: Vec3::new(0.0, 0.0, -15.0),
            scale: Vec3::new(60.0, 1.0, 60.0),
            ..Transform::default()
        },
        MeshRef {
            mesh: MeshKind::Plane,
            lod: None,
            ..box_mesh(&store_stub())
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
    world
}

/// For the ground's `MeshRef`, which takes no hashes.
fn store_stub() -> Store {
    Store {
        dir: PathBuf::new(),
        full: String::new(),
        half: String::new(),
    }
}

/// The boxes as one scatter, its cells `cell` metres on a side.
fn scattered(store: &Store, eye: Vec3, cell: f32) -> hecs::World {
    let mut world = stage(eye);
    world.spawn((
        Transform::default(),
        box_mesh(store),
        box_material(),
        Scatter {
            placements: placements().into(),
            cell,
        },
    ));
    world
}

/// The boxes as an entity each.
fn entities(store: &Store, eye: Vec3) -> hecs::World {
    let mut world = stage(eye);
    for p in placements() {
        world.spawn((p.transform(), box_mesh(store), box_material()));
    }
    world
}

fn render_with(
    ctx: &mut RenderContext,
    store: &Store,
    world: &hecs::World,
) -> Result<(image::RgbaImage, RenderStats), RenderError> {
    let image = render_scene_with_context(
        ctx,
        world,
        SIZE,
        SIZE,
        Path::new(&store.dir),
        EnvironmentSettings::default(),
    )?;
    Ok((image, ctx.last_stats()))
}

fn render(store: &Store, world: &hecs::World) -> (image::RgbaImage, RenderStats) {
    let mut ctx = RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap();
    render_with(&mut ctx, store, world).unwrap()
}

#[test]
fn a_scatter_draws_what_an_entity_at_each_placement_draws() {
    let store = store();
    let (expected, by_entity) = render(&store, &entities(&store, EYE));
    // The placements span every level from here: some whole, some
    // crossfading, some at the half box, some at nothing.
    assert!(by_entity.main.levels[0] > 1, "{:?}", by_entity.main);
    assert!(by_entity.main.levels[1] > 0, "{:?}", by_entity.main);
    assert!(by_entity.main.faded > 0, "{:?}", by_entity.main);
    assert!(by_entity.main.culled > 0, "{:?}", by_entity.main);
    // One placement per cell, a few cells, and one cell per quadrant
    // around the origin (cells are aligned to the world grid).
    for (cell, cells) in [(1.0, 50), (12.0, 10), (1000.0, 4)] {
        let (image, stats) = render(&store, &scattered(&store, EYE, cell));
        assert!(image == expected, "cells of {cell} m drew other pixels");
        assert_eq!(
            stats.main.levels, by_entity.main.levels,
            "cells of {cell} m"
        );
        assert_eq!(stats.main.faded, by_entity.main.faded, "cells of {cell} m");
        assert_eq!(
            stats.main.instances, by_entity.main.instances,
            "cells of {cell} m"
        );
        // Each placement in a cell a view sees is culled as an entity
        // there would be, in the sun's cascades too.
        assert_eq!(
            stats.shadow.instances, by_entity.shadow.instances,
            "cells of {cell} m"
        );
        // A cell counts like an entity: the ground and the cells.
        assert_eq!(stats.scatter_cells, cells);
        assert_eq!(stats.drawables, 1 + cells);
        // One draw per level a view sees, however many cells.
        assert!(stats.main.draws <= by_entity.main.draws);
    }
}

#[test]
fn a_reused_context_draws_a_scatter_as_a_fresh_one_does() {
    let store = store();
    let mut ctx = RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap();
    // Culled on the CPU instead (ADR-0085): the same frames and stats.
    let mut cpu_ctx = RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap();
    cpu_ctx.set_gpu_culling(false);
    let mut world = scattered(&store, EYE, 12.0);
    // The camera walking in, so every placement passes through the
    // switches; then standing still.
    for step in 0..5 {
        let eye = EYE + Vec3::new(step as f32, -3.0 * step as f32, -6.0 * step as f32);
        for (_, t) in world.query_mut::<hecs::With<&mut Transform, &Camera>>() {
            t.position = eye;
        }
        let kept = render_with(&mut ctx, &store, &world).unwrap();
        let fresh = render(&store, &scattered(&store, eye, 12.0));
        assert!(kept.0 == fresh.0, "step {step}");
        assert_eq!(kept.1, fresh.1, "step {step}");
        let again = render_with(&mut ctx, &store, &world).unwrap();
        assert!(again.0 == fresh.0, "step {step}, still");
        let cpu = render_with(&mut cpu_ctx, &store, &world).unwrap();
        assert!(cpu.0 == fresh.0, "step {step}, culled on the CPU");
        assert_eq!(cpu.1, fresh.1, "step {step}, culled on the CPU");
    }
    // Placements replaced: one moved, one dropped.
    let mut moved = placements();
    moved[7].position.x += 2.0;
    moved.remove(30);
    for (_, s) in world.query_mut::<&mut Scatter>() {
        s.placements = moved.clone().into();
    }
    let kept = render_with(&mut ctx, &store, &world).unwrap();
    let eye = world
        .query_mut::<hecs::With<&Transform, &Camera>>()
        .into_iter()
        .next()
        .unwrap()
        .1
        .position;
    let mut fresh_world = stage(eye);
    fresh_world.spawn((
        Transform::default(),
        box_mesh(&store),
        box_material(),
        Scatter {
            placements: moved.into(),
            cell: 12.0,
        },
    ));
    let fresh = render(&store, &fresh_world);
    assert!(kept.0 == fresh.0, "placements replaced");
    assert_eq!(kept.1, fresh.1);
}

#[test]
fn the_entitys_transform_poses_the_mesh_inside_every_placement() {
    let store = store();
    let lift = Transform {
        position: Vec3::new(0.0, 1.0, 0.0),
        rotation: Quat::from_rotation_x(0.3),
        scale: Vec3::new(1.0, 0.5, 1.0),
    };
    let mut scatter = stage(EYE);
    scatter.spawn((
        lift,
        box_mesh(&store),
        box_material(),
        Scatter {
            placements: placements().into(),
            cell: 64.0,
        },
    ));
    let mut each = stage(EYE);
    for p in placements() {
        // The level's matrix is the placement's times the entity's.
        let m = p.transform().to_matrix() * lift.to_matrix();
        let (scale, rotation, position) = m.to_scale_rotation_translation();
        let t = Transform {
            position,
            rotation,
            scale,
        };
        each.spawn((t, box_mesh(&store), box_material()));
    }
    let (a, sa) = render(&store, &scatter);
    let (b, sb) = render(&store, &each);
    // Decomposing and recomposing a matrix rounds; the levels chosen are
    // the same, and the pixels all but.
    assert_eq!(sa.main.levels, sb.main.levels);
    let differing = a
        .pixels()
        .zip(b.pixels())
        .filter(|(p, q)| p.0.iter().zip(q.0).any(|(x, y)| x.abs_diff(y) > 2))
        .count();
    assert!(differing < 20, "{differing} pixels differ");
}

#[test]
fn a_scatter_that_cant_be_drawn_is_an_error() {
    let store = store();
    let mut ctx = RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap();
    for (scatter, says) in [
        (
            Scatter {
                placements: Vec::new().into(),
                cell: 64.0,
            },
            "placements",
        ),
        (
            Scatter {
                placements: placements().into(),
                cell: 0.0,
            },
            "cell",
        ),
        (
            Scatter {
                placements: vec![ScatterPlacement {
                    position: Vec3::new(0.0, f32::NAN, 0.0),
                    rotation: Quat::IDENTITY,
                    scale: 1.0,
                }]
                .into(),
                cell: 64.0,
            },
            "placements[0]",
        ),
    ] {
        let mut world = stage(EYE);
        world.spawn((
            Transform::default(),
            box_mesh(&store),
            box_material(),
            scatter,
        ));
        let e = render_with(&mut ctx, &store, &world).unwrap_err();
        assert_eq!(e.code(), "RENDER_INVALID_SCATTER", "{e}");
        assert!(e.to_string().contains(says), "{e}");
    }
    // A skinned mesh.
    let mut world = stage(EYE);
    world.spawn((
        Transform::default(),
        MeshRef {
            skin: Some("0".repeat(64)),
            lod: None,
            ..box_mesh(&store)
        },
        box_material(),
        Scatter {
            placements: placements().into(),
            cell: 64.0,
        },
    ));
    let e = render_with(&mut ctx, &store, &world).unwrap_err();
    assert_eq!(e.code(), "RENDER_INVALID_SCATTER", "{e}");
    assert!(e.to_string().contains("skinned"), "{e}");
    // The context still draws once the scene is fixed.
    let (image, _) = render_with(&mut ctx, &store, &scattered(&store, EYE, 64.0)).unwrap();
    let (fresh, _) = render(&store, &scattered(&store, EYE, 64.0));
    assert!(image == fresh);
}

/// `side` × `side` small boxes on a half-metre grid, from z = 20 back.
fn grid(store: &Store, side: usize) -> hecs::World {
    let placements: Vec<ScatterPlacement> = (0..side * side)
        .map(|i| {
            let (xi, zi) = ((i % side) as f32, (i / side) as f32);
            ScatterPlacement {
                position: Vec3::new(xi * 0.5 - 190.0, 0.0, 20.0 - zi * 0.5),
                rotation: Quat::from_rotation_y(i as f32 * 0.7),
                scale: 0.2 + (i as f32 * 0.37).fract() * 0.2,
            }
        })
        .collect();
    let mut world = stage(Vec3::new(0.0, 3.0, 10.0));
    world.spawn((
        Transform::default(),
        box_mesh(store),
        box_material(),
        Scatter {
            placements: placements.into(),
            cell: 16.0,
        },
    ));
    world
}

/// Past a million slots the GPU's prefix sum takes three levels
/// (ADR-0085): 490,000 placements, a candidate per level each and two
/// main slots per candidate, draw what the CPU's culling draws. Past
/// what one buffer binding holds, the frame is culled on the CPU.
#[test]
fn a_scatter_past_a_million_slots_draws_what_the_cpu_culls_to() {
    let store = store();
    let mut gpu = RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap();
    let mut cpu = RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap();
    cpu.set_gpu_culling(false);
    for (side, on_gpu) in [(700, true), (775, false), (700, true)] {
        let world = grid(&store, side);
        let (a, a_stats) = render_with(&mut gpu, &store, &world).unwrap();
        assert_eq!(gpu.last_culled_on_gpu(), on_gpu, "{side}");
        let (b, b_stats) = render_with(&mut cpu, &store, &world).unwrap();
        assert!(!cpu.last_culled_on_gpu());
        assert!(
            a_stats.main.levels[1] > 0 && a_stats.main.faded > 0,
            "{a_stats:?}"
        );
        assert!(a == b, "{side}: culled on the GPU, another frame");
        assert_eq!(a_stats, b_stats, "{side}");
    }
}
