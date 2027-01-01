//! BC7 textures on the GPU (ADR-0106): drawn from their stored blocks they
//! look like the texture they were made from, a GPU without them draws the
//! same texels decoded, a terrain's layers take them, and one in a slot it
//! wasn't compressed for fails.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use engine_assets::texture_filter::TextureKind;
use engine_assets::{import_texture_with, AssetStore, Heightmap, TextureImportOptions};
use engine_core::{Terrain, TerrainLayer, Transform};
use engine_render::{
    render_scene_with_context, Camera, EnvironmentSettings, Light, LightKind, Material, MeshKind,
    MeshRef, RenderContext, RenderError,
};
use glam::Vec3;
use image::{Rgba, RgbaImage};

const SIZE: u32 = 96;

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("render-bc7-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn import(&self, image: &RgbaImage, kind: TextureKind, compress: bool) -> String {
        let path = self.0.join("source.png");
        image.save(&path).unwrap();
        let options = TextureImportOptions {
            compress,
            kind: Some(kind),
            ..Default::default()
        };
        import_texture_with(&path, &AssetStore::new(&self.0), options)
            .unwrap()
            .hash
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

/// One wave across it, so it tiles and its small mips are smooth too: a
/// block holds few colors well, and a whole wave in one would be all loss.
fn color(side: u32) -> RgbaImage {
    RgbaImage::from_fn(side, side, |x, y| {
        let turn = std::f32::consts::TAU / side as f32;
        let wave = |v: u32| (127.5 + 100.0 * (v as f32 * turn).sin()) as u8;
        Rgba([wave(x), wave(y), wave(x + y), 255])
    })
}

fn normal(side: u32) -> RgbaImage {
    RgbaImage::from_fn(side, side, |x, y| {
        let slope = |v: u32| 0.5 * (v as f32 * 0.25).sin();
        let n = Vec3::new(slope(x), slope(y), 1.0).normalize();
        let pack = |c: f32| ((c * 0.5 + 0.5) * 255.0).round() as u8;
        Rgba([pack(n.x), pack(n.y), pack(n.z), 255])
    })
}

fn arm(side: u32) -> RgbaImage {
    RgbaImage::from_fn(side, side, |x, _| {
        Rgba([255 - (x % 64) as u8, 120 + (x % 100) as u8, 0, 255])
    })
}

fn world(eye: Vec3) -> hecs::World {
    let mut world = hecs::World::new();
    world.spawn((
        Transform::from_position(eye),
        Camera {
            target: Vec3::ZERO,
            fov_y_degrees: 45.0,
            near: 0.1,
            far: 200.0,
            exposure: 0.0,
            tonemap: Default::default(),
            msaa: 4,
            bloom: 0.0,
            shadow_distance: 100.0,
            view_model_fov_y_degrees: None,
        },
    ));
    world.spawn((
        Transform::default(),
        Light {
            kind: LightKind::Directional {
                direction: Vec3::new(-0.4, -1.0, -0.6),
            },
            color: [1.0; 3],
            intensity: 2.5,
            casts_shadow: false,
        },
    ));
    world
}

/// A cube near enough to see the largest level, and one far enough for the
/// small ones.
fn cubes(color: &str, normal: &str, arm: &str) -> hecs::World {
    let mut world = world(Vec3::new(1.5, 1.4, 2.2));
    for position in [Vec3::ZERO, Vec3::new(-6.0, -3.0, -22.0)] {
        world.spawn((
            Transform::from_position(position),
            MeshRef {
                mesh: MeshKind::Cube,
                skin: None,
                tangent: None,
                casts_shadow: true,
                two_sided_shadow: false,
                in_light_probes: true,
                receives_decals: true,
                visible: true,
                lod: None,
            },
            Material {
                color: [1.0; 3],
                texture: Some(color.to_string()),
                normal_texture: Some(normal.to_string()),
                metallic_roughness_texture: Some(arm.to_string()),
                occlusion_texture: Some(arm.to_string()),
                roughness: 1.0,
                ..Material::default()
            },
        ));
    }
    world
}

fn render(dir: &Scratch, world: &hecs::World, compression: bool) -> Result<RgbaImage, RenderError> {
    let mut ctx = RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap();
    // Lavapipe and every desktop GPU have it; without it these tests would
    // only cover the fallback.
    assert!(ctx.texture_compression());
    ctx.set_texture_compression(compression);
    assert_eq!(ctx.texture_compression(), compression);
    render_scene_with_context(
        &mut ctx,
        world,
        SIZE,
        SIZE,
        &dir.0,
        EnvironmentSettings::default(),
    )
}

/// The mean and the largest difference of a channel.
fn difference(a: &RgbaImage, b: &RgbaImage) -> (f64, u8) {
    let each = a
        .as_raw()
        .iter()
        .zip(b.as_raw())
        .map(|(a, b)| a.abs_diff(*b));
    let sum: f64 = each.clone().map(f64::from).sum();
    (sum / a.as_raw().len() as f64, each.max().unwrap())
}

#[test]
fn a_compressed_material_looks_like_its_source_on_any_gpu() {
    let dir = Scratch::new();
    let hashes = |compress| {
        [
            dir.import(&color(128), TextureKind::SrgbColor, compress),
            dir.import(&normal(128), TextureKind::Normal, compress),
            dir.import(&arm(128), TextureKind::Linear, compress),
        ]
    };
    let [c, n, a] = hashes(false);
    let source = render(&dir, &cubes(&c, &n, &a), true).unwrap();
    let [c, n, a] = hashes(true);
    let blocks = render(&dir, &cubes(&c, &n, &a), true).unwrap();
    let decoded = render(&dir, &cubes(&c, &n, &a), false).unwrap();

    let (mean, most) = difference(&source, &blocks);
    assert!(mean < 0.5 && most < 32, "source: mean {mean}, most {most}");
    assert!(source != blocks, "the blocks weren't drawn");
    // The fallback's texels are the blocks' own; filtering them may round
    // another way.
    let (mean, most) = difference(&blocks, &decoded);
    assert!(mean < 0.1 && most <= 3, "decoded: mean {mean}, most {most}");
}

#[test]
fn a_texture_in_a_slot_it_wasnt_compressed_for_is_a_structured_error() {
    let dir = Scratch::new();
    let c = dir.import(&color(16), TextureKind::SrgbColor, true);
    let n = dir.import(&normal(16), TextureKind::Normal, true);
    let a = dir.import(&arm(16), TextureKind::Linear, true);
    for (color, normal, arm, wrong) in [
        (&n, &n, &a, (&n, "normal", "color")),
        (&c, &a, &a, (&a, "data", "normal")),
        (&c, &n, &c, (&c, "color", "data")),
    ] {
        for compression in [true, false] {
            let err = render(&dir, &cubes(color, normal, arm), compression).unwrap_err();
            assert_eq!(err.code(), "RENDER_TEXTURE_USE_MISMATCH", "{err}");
            let RenderError::TextureUseMismatch { hash, stored, used } = err else {
                panic!("{err}");
            };
            assert_eq!((&hash, stored, used), wrong);
        }
    }
    // An uncompressed one still goes anywhere, as before.
    let plain = dir.import(&color(16), TextureKind::SrgbColor, false);
    render(&dir, &cubes(&plain, &plain, &plain), true).unwrap();
}

#[test]
fn a_terrains_layers_can_be_compressed() {
    let dir = Scratch::new();
    let samples = (0..33 * 33u32).map(|i| (i * 40 % 9000) as u16).collect();
    let map = Heightmap {
        width: 33,
        depth: 33,
        samples,
    };
    let heightmap = AssetStore::new(&dir.0)
        .put(&map.encode_png().unwrap())
        .unwrap();
    let mask = RgbaImage::from_fn(64, 64, |x, _| {
        let v = (x * 4) as u8;
        Rgba([v, v, v, 255])
    });
    // `second`: the size of the second layer's textures. Of another size
    // than the first's, they're brought to one, so none stay blocks.
    let terrain = |compress: bool, second: u32| {
        let layer = |side: u32, tint: [f32; 3], mask: Option<String>| TerrainLayer {
            color: tint,
            texture: Some(dir.import(&color(side), TextureKind::SrgbColor, compress)),
            normal_texture: Some(dir.import(&normal(side), TextureKind::Normal, compress)),
            arm_texture: Some(dir.import(&arm(side), TextureKind::Linear, compress)),
            height_texture: None,
            roughness: 1.0,
            normal_scale: 1.0,
            tile: 4.0,
            mask,
            height_blend: 0.5,
            surface: None,
        };
        let mut world = world(Vec3::new(4.0, 9.0, 12.0));
        world.spawn((
            Transform::default(),
            Terrain {
                heightmap: heightmap.clone(),
                size: [32.0, 32.0],
                height_range: [0.0, 4.0],
                layers: vec![
                    layer(64, [1.0; 3], None),
                    layer(
                        second,
                        [0.4, 1.0, 0.4],
                        Some(dir.import(&mask, TextureKind::Linear, compress)),
                    ),
                ],
                macro_variation: 0.0,
                casts_shadow: true,
                in_light_probes: true,
                visible: true,
            },
        ));
        world
    };
    for second in [64, 32] {
        let source = render(&dir, &terrain(false, second), true).unwrap();
        let compressed = terrain(true, second);
        let blocks = render(&dir, &compressed, true).unwrap();
        let decoded = render(&dir, &compressed, false).unwrap();
        // The loss is in the small mips, a whole wave to a block or two.
        let (mean, most) = difference(&source, &blocks);
        assert!(mean < 2.0 && most < 64, "{second}: {mean}, {most}");
        assert!(source != blocks, "{second}");
        // Decoded or not, it's the stored levels that are drawn.
        let (mean, most) = difference(&blocks, &decoded);
        assert!(mean < 0.1 && most <= 3, "{second} decoded: {mean}, {most}");
    }

    let mut wrong = terrain(true, 64);
    for (_, terrain) in wrong.query_mut::<&mut Terrain>() {
        terrain.layers[1].mask = terrain.layers[0].texture.clone();
    }
    let err = render(&dir, &wrong, true).unwrap_err();
    assert_eq!(err.code(), "RENDER_TEXTURE_USE_MISMATCH", "{err}");
}
