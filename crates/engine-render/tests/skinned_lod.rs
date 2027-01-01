//! Levels of detail on skinned meshes (ADR-0102): a posed character draws
//! the level its screen size chooses, posed by the same joints, in the
//! camera's view, the shadow views and a light probe's capture; its parts
//! crossfade together, dithered, leaving no holes; and the GPU's culling
//! and the CPU's draw and count the same.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use engine_assets::{
    import_gltf_with, skeleton, AssetStore, GltfImportOptions, ImportedAsset, ImportedPart,
};
use engine_core::{JointPalette, Transform};
use engine_render::{
    render_scene_with_context, AlphaMode, Camera, EnvironmentSettings, Light, LightKind, LodLevel,
    Material, MeshKind, MeshLod, MeshRef, RenderContext, RenderStats,
};
use glam::{Mat4, Vec3};

const SIZE: u32 = 128;
/// `1 / tan(fov / 2)` for the camera's 20 degrees.
const COT: f32 = 5.671_282;
/// The figure's levels in these tests take over below these screen sizes,
/// far larger than the importer's, so each is seen up close.
const BELOW: [f32; 2] = [0.8, 0.4];

/// `figure.glb`, imported with levels into a scratch store.
struct Figure {
    dir: PathBuf,
    imported: ImportedAsset,
    /// Each joint's matrix at rest, and its inverse.
    binds: Vec<Mat4>,
}

impl Figure {
    fn import() -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "engine-render-skinned-lod-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let store = AssetStore::new(&dir);
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../engine-assets/tests/fixtures/figure.glb");
        let options = GltfImportOptions {
            lod: true,
            ..Default::default()
        };
        let imported = import_gltf_with(&path, &store, options).unwrap();
        let hash = imported.skeleton_hash.as_ref().unwrap();
        let skeleton = skeleton::decode(&store.get(hash).unwrap()).unwrap();
        let binds = skeleton
            .joints
            .iter()
            .map(|j| Mat4::from_cols_array_2d(&j.inverse_bind_matrix).inverse())
            .collect();
        Self {
            dir,
            imported,
            binds,
        }
    }

    /// The chest, and the skull on it, turned `bend` radians about Z.
    fn palette(&self, bend: f32) -> JointPalette {
        let chest = self.binds[1];
        let turned = chest * Mat4::from_rotation_z(bend) * chest.inverse();
        JointPalette {
            matrices: [Mat4::IDENTITY, turned, turned]
                .map(|m| m.to_cols_array_2d())
                .to_vec(),
        }
    }

    fn sphere(&self) -> (Vec3, f32) {
        let sphere = self.imported.parts[0].lod_sphere.unwrap();
        (Vec3::from(sphere.center), sphere.radius)
    }

    /// The camera distance at which the figure's screen size is `size`.
    fn distance(&self, size: f32) -> f32 {
        self.sphere().1 * COT / size
    }

    fn mesh_ref(&self, part: &ImportedPart, draw: Draw) -> MeshRef {
        let whole = MeshRef {
            mesh: MeshKind::Asset(part.mesh_hash.clone()),
            skin: part.skin_hash.clone(),
            tangent: None,
            casts_shadow: true,
            two_sided_shadow: false,
            in_light_probes: true,
            receives_decals: true,
            visible: true,
            lod: None,
        };
        match draw {
            Draw::Level(0) => whole,
            // A part with no such level is drawn at its last.
            Draw::Level(k) => match part.lods.get(k - 1).or(part.lods.last()) {
                Some(level) => MeshRef {
                    mesh: MeshKind::Asset(level.mesh_hash.clone()),
                    skin: level.skin_hash.clone(),
                    ..whole
                },
                None => whole,
            },
            Draw::Levels => {
                let (center, radius) = self.sphere();
                let levels: Vec<LodLevel> = part
                    .lods
                    .iter()
                    .zip(BELOW)
                    .map(|(l, below)| LodLevel {
                        below,
                        mesh: Some(l.mesh_hash.clone()),
                        tangent: None,
                        skin: l.skin_hash.clone(),
                        impostor: None,
                    })
                    .collect();
                MeshRef {
                    lod: (!levels.is_empty()).then(|| MeshLod {
                        center: center.to_array(),
                        radius,
                        levels,
                    }),
                    ..whole
                }
            }
        }
    }
}

impl Drop for Figure {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.dir).ok();
    }
}

/// What the figure is drawn with: one level's meshes, or all of them
/// chosen by screen size.
#[derive(Clone, Copy)]
enum Draw {
    Level(usize),
    Levels,
}

fn eye(figure: &Figure, d: f32) -> Vec3 {
    figure.sphere().0 + Vec3::new(0.0, 0.0, d)
}

/// The figure at the origin, bent, seen from `d` metres in front of it,
/// with a ground and a sun that casts shadows.
fn scene(figure: &Figure, d: f32, bend: f32, draw: Draw) -> hecs::World {
    let mut world = hecs::World::new();
    world.spawn((
        Transform::from_position(eye(figure, d)),
        Camera {
            target: figure.sphere().0,
            fov_y_degrees: 20.0,
            near: 0.1,
            far: 200.0,
            exposure: 0.0,
            tonemap: Default::default(),
            msaa: 4,
            bloom: 0.0,
            shadow_distance: 60.0,
            view_model_fov_y_degrees: None,
        },
    ));
    world.spawn((
        Transform::default(),
        Light {
            kind: LightKind::Directional {
                direction: Vec3::new(-0.5, -1.0, -0.6),
            },
            color: [1.0; 3],
            intensity: 3.0,
            casts_shadow: true,
        },
    ));
    world.spawn((
        Transform {
            scale: Vec3::new(20.0, 1.0, 20.0),
            ..Transform::default()
        },
        MeshRef {
            mesh: MeshKind::Plane,
            skin: None,
            tangent: None,
            casts_shadow: true,
            two_sided_shadow: false,
            in_light_probes: true,
            receives_decals: true,
            visible: true,
            lod: None,
        },
        Material::default(),
    ));
    spawn(&mut world, figure, Vec3::ZERO, bend, draw);
    world
}

fn spawn(world: &mut hecs::World, figure: &Figure, at: Vec3, bend: f32, draw: Draw) {
    for part in &figure.imported.parts {
        world.spawn((
            Transform::from_position(at),
            figure.mesh_ref(part, draw),
            Material {
                texture: part.texture_hash.clone(),
                alpha_mode: match part.alpha_mode {
                    engine_assets::AlphaMode::Opaque => AlphaMode::Opaque,
                    engine_assets::AlphaMode::Mask => AlphaMode::Mask,
                    engine_assets::AlphaMode::Blend => AlphaMode::Blend,
                },
                double_sided: part.double_sided,
                ..Material::default()
            },
            figure.palette(bend),
        ));
    }
}

fn context(gpu_culling: bool) -> RenderContext {
    let mut ctx = RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap();
    ctx.set_gpu_culling(gpu_culling);
    ctx
}

fn render(
    ctx: &mut RenderContext,
    figure: &Figure,
    world: &hecs::World,
    environment: EnvironmentSettings,
) -> (image::RgbaImage, RenderStats) {
    let image =
        render_scene_with_context(ctx, world, SIZE, SIZE, &figure.dir, environment).unwrap();
    (image, ctx.last_stats())
}

fn draw(figure: &Figure, world: &hecs::World) -> (image::RgbaImage, RenderStats) {
    render(
        &mut context(true),
        figure,
        world,
        EnvironmentSettings::default(),
    )
}

fn without_shadows(world: hecs::World) -> hecs::World {
    for (_, light) in world.query::<&mut Light>().iter() {
        light.casts_shadow = false;
    }
    world
}

#[test]
fn a_posed_figure_draws_the_level_its_size_chooses() {
    let figure = Figure::import();
    for (size, level) in [(1.1, 0), (0.55, 1), (0.3, 2)] {
        let d = figure.distance(size);
        // A cascade may cast a coarser level than the camera draws
        // (ADR-0076), so compare without shadows.
        let of = |draw| without_shadows(scene(&figure, d, 0.9, draw));
        let (image, stats) = draw(&figure, &of(Draw::Levels));
        let (alone, _) = draw(&figure, &of(Draw::Level(level)));
        assert!(image == alone, "screen size {size}: not level {level}");
        // The body and the head at the level; the ground and the hair,
        // which has no levels, at 0.
        let mut levels = [2, 0, 0, 0, 0];
        levels[level] += 2;
        assert_eq!(stats.main.levels, levels, "screen size {size}");
        assert_eq!((stats.main.faded, stats.drawables), (0, 4));
    }
}

#[test]
fn a_posed_level_looks_like_the_mesh() {
    let figure = Figure::import();
    // At the sizes the importer gives its levels, where they're a few
    // dozen pixels of a 1,080-pixel view; here a few times that.
    for (level, size) in [(1, 0.35), (2, 0.18)] {
        for bend in [0.0, 0.7, 1.4] {
            let at = |draw_| {
                let d = figure.distance(size);
                draw(&figure, &without_shadows(scene(&figure, d, bend, draw_))).0
            };
            let (full, coarse) = (at(Draw::Level(0)), at(Draw::Level(level)));
            let empty = {
                let mut world = without_shadows(scene(&figure, 1.0, 0.0, Draw::Level(0)));
                let figures: Vec<hecs::Entity> = world
                    .query::<&JointPalette>()
                    .iter()
                    .map(|(e, _)| e)
                    .collect();
                figures.into_iter().for_each(|e| world.despawn(e).unwrap());
                for (_, (t, _)) in world.query::<(&mut Transform, &Camera)>().iter() {
                    t.position = eye(&figure, figure.distance(size));
                }
                draw(&figure, &world).0
            };
            let differs = |a: &image::RgbaImage, b: &image::RgbaImage| {
                a.pixels()
                    .zip(b.pixels())
                    .filter(|(a, b)| a.0.iter().zip(b.0).any(|(x, y)| x.abs_diff(y) > 40))
                    .count()
            };
            let covered = differs(&full, &empty);
            let off = differs(&full, &coarse);
            assert!(covered > 40, "the figure covers {covered} pixels");
            assert!(
                off * 6 <= covered,
                "level {level} bent {bend}: {off} of {covered} pixels differ"
            );
        }
    }
}

/// Every pixel both levels cover wholly stays covered while they
/// crossfade: the figure gives off one flat color and nothing else is
/// lit, so any sample neither level keeps would let the black behind it
/// into its pixel.
#[test]
fn a_crossfade_leaves_no_holes() {
    let figure = Figure::import();
    let dark = EnvironmentSettings {
        intensity: 0.0,
        ..EnvironmentSettings::default()
    };
    for (i, below) in BELOW.into_iter().enumerate() {
        for share in [0.93, 0.97, 1.0, 1.03, 1.07] {
            let d = figure.distance(below * share);
            let glowing = |draw| {
                let mut world = without_shadows(scene(&figure, d, 0.9, draw));
                for (_, light) in world.query::<&mut Light>().iter() {
                    light.intensity = 0.0;
                }
                for (_, (m, _)) in world.query::<(&mut Material, &JointPalette)>().iter() {
                    m.texture = None;
                    m.color = [0.0; 3];
                    m.emissive = [0.5; 3];
                }
                let hair: Vec<hecs::Entity> = world
                    .query::<(&Material, &JointPalette)>()
                    .iter()
                    .filter(|(_, (m, _))| m.alpha_mode == AlphaMode::Mask)
                    .map(|(e, _)| e)
                    .collect();
                hair.into_iter().for_each(|e| world.despawn(e).unwrap());
                world
            };
            for gpu in [true, false] {
                let mut ctx = context(gpu);
                let (faded, stats) =
                    render(&mut ctx, &figure, &glowing(Draw::Levels), dark.clone());
                // Both parts, each at both levels.
                assert_eq!(stats.main.faded, 4, "{share} of {below}");
                let (a, _) = render(&mut ctx, &figure, &glowing(Draw::Level(i)), dark.clone());
                let (b, _) = render(
                    &mut ctx,
                    &figure,
                    &glowing(Draw::Level(i + 1)),
                    dark.clone(),
                );
                let whole = *a.pixels().max_by_key(|p| p.0[0]).unwrap();
                let mut both = 0;
                for ((a, b), f) in a.pixels().zip(b.pixels()).zip(faded.pixels()) {
                    if *a == whole && *b == whole {
                        both += 1;
                        assert_eq!(*f, whole, "a hole at {share} of {below}");
                    }
                }
                assert!(both > 200, "only {both} pixels covered by both levels");
            }
        }
    }
}

/// One context on each culling path follows a crowd as the camera backs
/// off through every level and switch while everyone moves: each frame and
/// its counts are a fresh context's.
#[test]
fn both_culling_paths_draw_and_count_a_moving_crowd_the_same() {
    let figure = Figure::import();
    let mut world = scene(&figure, 1.0, 0.0, Draw::Levels);
    for (k, x) in [-1.5f32, 1.5, 40.0].into_iter().enumerate() {
        // Behind each other too, so several levels are drawn at once;
        // the last out of view.
        let at = Vec3::new(x, 0.0, -6.0 * (k as f32 + 1.0));
        spawn(&mut world, &figure, at, 0.0, Draw::Levels);
    }
    let (mut gpu, mut cpu) = (context(true), context(false));
    let (mut faded, mut coarse) = (0, 0);
    let sizes = [1.1, 0.86, 0.8, 0.75, 0.55, 0.42, 0.37, 0.2, 0.42, 0.8, 1.1];
    for (i, size) in sizes.into_iter().enumerate() {
        for (_, (t, _)) in world.query::<(&mut Transform, &Camera)>().iter() {
            t.position = eye(&figure, figure.distance(size));
        }
        for (_, palette) in world.query::<&mut JointPalette>().iter() {
            *palette = figure.palette(0.12 * i as f32);
        }
        let fresh = draw(&figure, &world);
        let settings = EnvironmentSettings::default();
        let on_gpu = render(&mut gpu, &figure, &world, settings.clone());
        let on_cpu = render(&mut cpu, &figure, &world, settings);
        assert!(on_gpu.0 == fresh.0, "frame {i}: a reused context differs");
        assert!(on_cpu.0 == fresh.0, "frame {i}: the CPU's culling differs");
        assert_eq!(on_gpu.1, fresh.1, "frame {i}");
        assert_eq!(on_cpu.1, fresh.1, "frame {i}");
        faded += fresh.1.main.faded;
        coarse += fresh.1.main.levels[2];
        // Each of the three out-of-view parts is culled from the camera.
        assert!(fresh.1.main.culled >= 3, "{:?}", fresh.1.main);
        assert_eq!(fresh.1.shadow.faded, 0, "shadow views switch outright");
    }
    assert!(faded > 0 && coarse > 0);
}

#[test]
fn a_figures_shadow_is_cast_by_its_level() {
    let figure = Figure::import();
    let d = figure.distance(0.3);
    let (_, stats) = draw(&figure, &scene(&figure, d, 0.9, Draw::Levels));
    let cast = stats.shadow.levels;
    assert_eq!(cast[1], 0, "{cast:?}");
    assert!(cast[2] >= 2, "{cast:?}");
    // The ground and the hair cast at 0, and no part of the figure that
    // has levels: the same without its body and head.
    let world = scene(&figure, d, 0.9, Draw::Levels);
    for (_, m) in world.query::<&mut MeshRef>().iter() {
        m.casts_shadow &= m.lod.is_none();
    }
    let (_, rest) = draw(&figure, &world);
    assert_eq!(cast[0], rest.shadow.levels[0]);
}

#[test]
fn a_light_probe_captures_a_skinned_level() {
    let figure = Figure::import();
    let (center, radius) = figure.sphere();
    // A capture face is 90 degrees: a screen size is radius / distance.
    for (size, level) in [(1.0, 0), (0.55, 1)] {
        let mut world = scene(&figure, figure.distance(1.1), 0.9, Draw::Levels);
        world.spawn((
            Transform::from_position(center + Vec3::new(0.0, 0.0, radius / size)),
            engine_render::LightProbe {
                size: Vec3::splat(6.0),
                blend_distance: Vec3::ZERO,
                box_projection: true,
            },
        ));
        let (_, stats) = draw(&figure, &world);
        assert!(stats.probes.views > 0 && stats.probes.faded == 0);
        let coarse = stats.probes.levels[1];
        assert_eq!(coarse > 0, level == 1, "{:?}", stats.probes);
    }
}

#[test]
fn skinned_levels_that_cant_be_drawn_are_errors() {
    let figure = Figure::import();
    let mut ctx = context(true);
    let mut check = |what: &str, says: &str, change: &dyn Fn(&mut MeshRef)| {
        let world = scene(&figure, 5.0, 0.0, Draw::Levels);
        for (_, m) in world.query::<&mut MeshRef>().iter() {
            if m.lod.is_some() {
                change(m);
            }
        }
        let err = render_scene_with_context(
            &mut ctx,
            &world,
            SIZE,
            SIZE,
            &figure.dir,
            EnvironmentSettings::default(),
        )
        .expect_err(what);
        assert_eq!(err.code(), "RENDER_INVALID_MESH_LOD", "{what}: {err}");
        assert!(err.to_string().contains(says), "{what}: {err}");
    };
    fn lod(m: &mut MeshRef) -> &mut MeshLod {
        m.lod.as_mut().unwrap()
    }
    check("a level without a skin", "levels[1] has no skin", &|m| {
        lod(m).levels[1].skin = None;
    });
    check("a skin on a static mesh's level", "isn't skinned", &|m| {
        m.skin = None;
    });
    check("a skin without a mesh", "a skin but no mesh", &|m| {
        lod(m).levels[1].mesh = None;
    });
    check("an impostor", "baked in one pose", &|m| {
        lod(m).levels[1] = LodLevel {
            below: BELOW[1],
            mesh: None,
            tangent: None,
            skin: None,
            impostor: Some(engine_render::Impostor {
                color: String::new(),
                normal: String::new(),
                views: 8,
            }),
        };
    });
}
