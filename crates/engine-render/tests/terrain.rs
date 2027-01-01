//! Heightmap terrain (ADR-0070): a `Terrain` is drawn as chunks of its
//! grid with levels of detail, painted by layers laid on by masks. It
//! casts and receives shadows, chooses coarser levels far away, fails
//! loudly when it can't be drawn, and a reused context draws it as a fresh
//! one does.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use engine_assets::{AssetStore, Heightmap};
use engine_core::{Terrain, TerrainLayer, Transform};
use engine_render::{
    render_scene_with_context, Camera, EnvironmentSettings, Light, LightKind, RenderContext,
    RenderError, RenderStats,
};
use glam::Vec3;

const SIZE: u32 = 96;
const RED: [f32; 3] = [0.6, 0.15, 0.1];
const GREEN: [f32; 3] = [0.1, 0.5, 0.1];

struct Store {
    dir: PathBuf,
    /// 129 x 129 samples: a gentle hill in the middle.
    hill: String,
    /// 257 x 257 samples of bumps.
    bumps: String,
    /// Black on its left half (-x), white on its right.
    right_half: String,
}

fn store() -> Store {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "engine-render-terrain-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let store = AssetStore::new(&dir);
    let heightmap = |side: u32, f: &dyn Fn(f32, f32) -> f32| {
        let samples = (0..side)
            .flat_map(|r| (0..side).map(move |c| (c, r)))
            .map(|(c, r)| {
                let (x, z) = (
                    c as f32 / (side - 1) as f32 - 0.5,
                    r as f32 / (side - 1) as f32 - 0.5,
                );
                (f(x, z).clamp(0.0, 1.0) * 65535.0).round() as u16
            })
            .collect();
        let map = Heightmap {
            width: side,
            depth: side,
            samples,
        };
        store.put(&map.encode_png().unwrap()).unwrap()
    };
    let hill = heightmap(129, &|x, z| (-(x * x + z * z) * 12.0).exp());
    let bumps = heightmap(257, &|x, z| {
        0.5 + 0.25 * (x * 37.0).sin() * (z * 29.0).cos() + 0.2 * (x * 5.0 + z * 3.0).sin()
    });
    let mask =
        image::GrayImage::from_fn(64, 64, |x, _| image::Luma([if x < 32 { 0 } else { 255 }]));
    let mut bytes = Vec::new();
    mask.write_to(
        &mut std::io::Cursor::new(&mut bytes),
        image::ImageFormat::Png,
    )
    .unwrap();
    let right_half = store.put(&bytes).unwrap();
    Store {
        dir,
        hill,
        bumps,
        right_half,
    }
}

fn layer(color: [f32; 3], mask: Option<String>) -> TerrainLayer {
    TerrainLayer {
        color,
        texture: None,
        normal_texture: None,
        arm_texture: None,
        height_texture: None,
        roughness: 0.9,
        normal_scale: 1.0,
        tile: 2.0,
        mask,
        height_blend: 0.0,
        surface: None,
    }
}

/// The hill, 64 m across and 8 m high, red with green laid on its right
/// half.
fn hill(store: &Store) -> Terrain {
    Terrain {
        heightmap: store.hill.clone(),
        size: [64.0, 64.0],
        height_range: [0.0, 8.0],
        layers: vec![
            layer(RED, None),
            layer(GREEN, Some(store.right_half.clone())),
        ],
        macro_variation: 0.0,
        casts_shadow: true,
        in_light_probes: true,
        visible: true,
    }
}

fn camera(eye: Vec3, target: Vec3) -> (Transform, Camera) {
    (
        Transform::from_position(eye),
        Camera {
            target,
            fov_y_degrees: 60.0,
            near: 0.1,
            far: 1000.0,
            exposure: 0.0,
            tonemap: Default::default(),
            msaa: 4,
            bloom: 0.0,
            shadow_distance: 200.0,
            view_model_fov_y_degrees: None,
        },
    )
}

fn sun(direction: Vec3) -> (Transform, Light) {
    (
        Transform::default(),
        Light {
            kind: LightKind::Directional { direction },
            color: [1.0; 3],
            intensity: 3.0,
            casts_shadow: true,
        },
    )
}

fn scene(terrain: Terrain, eye: Vec3, target: Vec3) -> hecs::World {
    let mut world = hecs::World::new();
    world.spawn(camera(eye, target));
    world.spawn(sun(Vec3::new(-0.4, -1.0, -0.2)));
    world.spawn((Transform::default(), terrain));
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

fn render(
    store: &Store,
    world: &hecs::World,
) -> Result<(image::RgbaImage, RenderStats), RenderError> {
    let mut ctx = RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap();
    render_with(&mut ctx, store, world)
}

/// The mean color of a block of pixels.
fn mean(image: &image::RgbaImage, xs: std::ops::Range<u32>, ys: std::ops::Range<u32>) -> [f64; 3] {
    let mut sum = [0.0; 3];
    let mut n = 0.0;
    for y in ys {
        for x in xs.clone() {
            let p = image.get_pixel(x, y).0;
            for c in 0..3 {
                sum[c] += f64::from(p[c]);
            }
            n += 1.0;
        }
    }
    sum.map(|s| s / n)
}

#[test]
fn a_terrain_is_painted_by_its_layers_where_their_masks_lay_them() {
    let store = store();
    // From above, x to the right on screen.
    let world = scene(hill(&store), Vec3::new(0.0, 60.0, 0.01), Vec3::ZERO);
    let (image, stats) = render(&store, &world).unwrap();
    // 128 cells a side: 2 x 2 chunks, each one thing a view counts.
    assert_eq!((stats.drawables, stats.terrain_chunks), (4, 4), "{stats:?}");
    assert_eq!(stats.main.culled, 0, "{stats:?}");
    assert!(stats.main.levels.iter().sum::<u32>() >= 4, "{stats:?}");
    let left = mean(&image, 8..40, 30..66);
    let right = mean(&image, 56..88, 30..66);
    assert!(left[0] > left[1] + 20.0, "left is red: {left:?}");
    assert!(right[1] > right[0] + 20.0, "right is green: {right:?}");
    // The same again from a fresh context, byte for byte.
    let (again, _) = render(&store, &world).unwrap();
    assert!(image == again);
}

/// Distance haze (ADR-0071) covers the terrain like a mesh: seen from
/// 60 m up through thick blue haze the hill is blue, and with the haze
/// starting beyond it, it's drawn exactly as without.
#[test]
fn haze_fades_a_terrain_like_any_surface() {
    let store = store();
    let world = scene(hill(&store), Vec3::new(0.0, 60.0, 0.01), Vec3::ZERO);
    let mut ctx = RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap();
    let mut frame = |haze: engine_core::Haze| {
        let environment = EnvironmentSettings {
            haze,
            ..EnvironmentSettings::default()
        };
        render_scene_with_context(
            &mut ctx,
            &world,
            SIZE,
            SIZE,
            Path::new(&store.dir),
            environment,
        )
        .unwrap()
    };
    let blue = engine_core::Haze {
        density: 0.08,
        color: engine_core::HazeColor::Linear([0.0, 0.0, 1.0]),
        ..engine_core::Haze::OFF
    };
    let clear = frame(engine_core::Haze::OFF);
    let hazed = frame(blue.clone());
    let left = mean(&hazed, 8..40, 30..66);
    assert!(left[2] > left[0] + 100.0, "the hill is blue: {left:?}");
    let beyond = frame(engine_core::Haze {
        start_distance: 100.0,
        ..blue
    });
    assert!(beyond == clear);
}

#[test]
fn a_hidden_terrain_draws_nothing_and_one_that_casts_no_shadow_casts_none() {
    let store = store();
    let eye = Vec3::new(-40.0, 14.0, 0.0);
    let shown = scene(hill(&store), eye, Vec3::new(10.0, 0.0, 0.0));
    let (image, stats) = render(&store, &shown).unwrap();
    assert!(stats.shadow.draws > 0, "the hill casts: {stats:?}");
    let hidden = scene(
        Terrain {
            visible: false,
            ..hill(&store)
        },
        eye,
        Vec3::new(10.0, 0.0, 0.0),
    );
    let (sky, stats) = render(&store, &hidden).unwrap();
    assert_eq!((stats.drawables, stats.main.instances), (4, 0));
    assert_eq!(stats.shadow.draws, 0);
    assert!(image != sky);
    let unshadowed = scene(
        Terrain {
            casts_shadow: false,
            ..hill(&store)
        },
        eye,
        Vec3::new(10.0, 0.0, 0.0),
    );
    let (lit, stats) = render(&store, &unshadowed).unwrap();
    assert_eq!(stats.shadow.draws, 0);
    // The hill's far side was in its own shadow.
    assert!(lit != image);
}

/// The bumps, 512 m across, seen from low near one edge.
fn bumps(store: &Store) -> Terrain {
    Terrain {
        heightmap: store.bumps.clone(),
        size: [512.0, 512.0],
        height_range: [0.0, 30.0],
        layers: vec![layer([0.4, 0.35, 0.3], None)],
        ..hill(store)
    }
}

#[test]
fn far_chunks_draw_coarser_levels_and_a_reused_context_draws_as_a_fresh_one() {
    let store = store();
    let target = Vec3::new(0.0, 10.0, 0.0);
    let eyes = [
        Vec3::new(-250.0, 40.0, -250.0),
        Vec3::new(-180.0, 35.0, -200.0),
        Vec3::new(-60.0, 45.0, -90.0),
    ];
    let mut ctx = RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap();
    let mut levels_seen = [0u32; 5];
    for eye in eyes {
        let world = scene(bumps(&store), eye, target);
        let (reused, stats) = render_with(&mut ctx, &store, &world).unwrap();
        let (fresh, fresh_stats) = render(&store, &world).unwrap();
        assert!(
            reused == fresh,
            "a reused context draws what a fresh one does"
        );
        assert_eq!(stats, fresh_stats);
        // 256 cells a side: 4 x 4 chunks.
        assert_eq!(stats.terrain_chunks, 16);
        for (seen, n) in levels_seen.iter_mut().zip(stats.main.levels) {
            *seen += n;
        }
    }
    assert!(levels_seen[0] > 0, "near chunks are whole: {levels_seen:?}");
    assert!(
        levels_seen[1..].iter().sum::<u32>() > 0,
        "far ones are coarser: {levels_seen:?}"
    );
}

#[test]
fn a_terrain_that_cant_be_drawn_fails_naming_why() {
    let store = store();
    let eye = Vec3::new(0.0, 60.0, 0.01);
    let mut world = scene(hill(&store), eye, Vec3::ZERO);
    let terrain = world
        .query::<&Terrain>()
        .iter()
        .map(|(e, _)| e)
        .next()
        .unwrap();
    world
        .insert_one(
            terrain,
            Transform {
                scale: Vec3::splat(2.0),
                ..Transform::default()
            },
        )
        .unwrap();
    let err = render(&store, &world).unwrap_err();
    assert_eq!(err.code(), "RENDER_INVALID_TERRAIN");
    assert!(err.to_string().contains("scale"), "{err}");

    let missing = scene(
        Terrain {
            heightmap: "0".repeat(64),
            ..hill(&store)
        },
        eye,
        Vec3::ZERO,
    );
    let err = render(&store, &missing).unwrap_err();
    assert_eq!(err.code(), "RENDER_ASSET_ERROR", "{err}");

    let mut no_layers = hill(&store);
    no_layers.layers.clear();
    let err = render(&store, &scene(no_layers, eye, Vec3::ZERO)).unwrap_err();
    assert_eq!(err.code(), "RENDER_INVALID_TERRAIN");
    assert!(err.to_string().contains("layers"), "{err}");
}

/// A heightmap with more samples a side than a texture can hold (8,193,
/// 2^13 + 1): its normals are resampled to the 8,192 that fit, and it
/// draws as the same surface sampled half as finely does.
#[test]
fn a_heightmap_wider_than_a_texture_draws() {
    let store = store();
    let ridges = |width: u32| {
        let samples = (0..2)
            .flat_map(|_| 0..width)
            .map(|c| {
                let x = c as f32 / (width - 1) as f32;
                ((0.5 + 0.4 * (x * 6.0 * std::f32::consts::PI).sin()) * 65535.0).round() as u16
            })
            .collect();
        let map = Heightmap {
            width,
            depth: 2,
            samples,
        };
        let hash = AssetStore::new(&store.dir)
            .put(&map.encode_png().unwrap())
            .unwrap();
        Terrain {
            heightmap: hash,
            size: [64.0, 64.0],
            height_range: [0.0, 4.0],
            layers: vec![layer(RED, None)],
            ..hill(&store)
        }
    };
    let eye = Vec3::new(0.0, 50.0, 30.0);
    let (wide, wide_stats) = render(&store, &scene(ridges(8193), eye, Vec3::ZERO)).unwrap();
    let (half, _) = render(&store, &scene(ridges(4097), eye, Vec3::ZERO)).unwrap();
    assert!(wide_stats.terrain_chunks > 0);
    // The ridges' lit and shaded sides, alike in both.
    let mut worst = 0i16;
    let mut total = 0.0;
    for (a, b) in wide.pixels().zip(half.pixels()) {
        for c in 0..3 {
            let d = (i16::from(a.0[c]) - i16::from(b.0[c])).abs();
            worst = worst.max(d);
            total += f64::from(d);
        }
    }
    let mean = total / f64::from(SIZE * SIZE * 3);
    assert!(mean < 0.1 && worst <= 24, "mean {mean}, worst {worst}");
    // And the ridges show: the frame isn't one flat color.
    let (lo, hi) = wide
        .pixels()
        .fold((255u8, 0u8), |(lo, hi), p| (lo.min(p.0[0]), hi.max(p.0[0])));
    assert!(hi - lo > 40, "{lo}..{hi}");
}
