use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use engine_core::Transform;
use engine_render::{
    render_scene, Camera, EnvironmentSettings, Light, LightKind, Material, MeshKind, MeshRef, Text,
    Tonemap,
};
use glam::Vec3;

fn scratch_assets_dir() -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!(
        "engine-render-test-assets-{}-{n}",
        std::process::id()
    ))
}

fn camera_at(position: Vec3) -> (Transform, Camera) {
    (
        Transform::from_position(position),
        Camera {
            target: Vec3::ZERO,
            fov_y_degrees: 45.0,
            near: 0.1,
            far: 100.0,
            exposure: 0.0,
            tonemap: Default::default(),
        },
    )
}

fn cube_at(position: Vec3) -> (Transform, MeshRef, Material) {
    (
        Transform::from_position(position),
        MeshRef {
            mesh: MeshKind::Cube,
            skin: None,
            tangent: None,
        },
        Material {
            color: [0.8, 0.2, 0.2],
            texture: None,
            roughness: 1.0,
            metallic: 0.0,
            metallic_roughness_texture: None,
            normal_texture: None,
            normal_scale: 1.0,
            uv_scale: [1.0, 1.0],
            uv_offset: [0.0, 0.0],
        },
    )
}

#[test]
fn no_camera_is_a_structured_error_not_a_panic() {
    let mut world = hecs::World::new();
    world.spawn(cube_at(Vec3::ZERO));

    let assets_dir = scratch_assets_dir();
    let err = match render_scene(&world, 32, 32, &assets_dir, EnvironmentSettings::default()) {
        Err(e) => e,
        Ok(_) => panic!("expected an error"),
    };
    assert_eq!(err.code(), "RENDER_NO_CAMERA");
}

#[test]
fn multiple_cameras_is_a_structured_error_not_a_panic() {
    let mut world = hecs::World::new();
    world.spawn(camera_at(Vec3::new(0.0, 0.0, 5.0)));
    world.spawn(camera_at(Vec3::new(0.0, 0.0, -5.0)));

    let assets_dir = scratch_assets_dir();
    let err = match render_scene(&world, 32, 32, &assets_dir, EnvironmentSettings::default()) {
        Err(e) => e,
        Ok(_) => panic!("expected an error"),
    };
    assert_eq!(err.code(), "RENDER_MULTIPLE_CAMERAS");
}

#[test]
fn rendering_the_same_world_twice_is_byte_identical() {
    let mut world = hecs::World::new();
    world.spawn(camera_at(Vec3::new(2.0, 2.0, 4.0)));
    world.spawn(cube_at(Vec3::ZERO));
    world.spawn((Text {
        content: "hello".to_string(),
        x: 4.0,
        y: 4.0,
        size: 16.0,
        color: [1.0, 1.0, 1.0],
        font: None,
    },));

    let assets_dir = scratch_assets_dir();
    let a = render_scene(&world, 48, 48, &assets_dir, EnvironmentSettings::default()).unwrap();
    let b = render_scene(&world, 48, 48, &assets_dir, EnvironmentSettings::default()).unwrap();
    assert_eq!(a.into_raw(), b.into_raw());
}

#[test]
fn rendering_text_with_the_default_font_produces_non_blank_output() {
    let mut world = hecs::World::new();
    world.spawn(camera_at(Vec3::new(2.0, 2.0, 4.0)));
    world.spawn((Text {
        content: "Weft".to_string(),
        x: 2.0,
        y: 2.0,
        size: 24.0,
        color: [1.0, 1.0, 1.0],
        font: None,
    },));

    let assets_dir = scratch_assets_dir();
    let image = render_scene(&world, 64, 64, &assets_dir, EnvironmentSettings::default()).unwrap();
    let clear = image.get_pixel(63, 63);
    assert!(
        image.pixels().any(|p| p != clear),
        "expected the default-font text to draw something other than the clear color"
    );
}

#[test]
fn rendering_text_with_an_imported_custom_font_produces_non_blank_output() {
    let assets_dir = scratch_assets_dir();
    let store = engine_assets::AssetStore::new(&assets_dir);
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../engine-assets/tests/fixtures/sample.ttf");
    let font_hash = engine_assets::import_font(&fixture, &store).unwrap();

    let mut world = hecs::World::new();
    world.spawn(camera_at(Vec3::new(2.0, 2.0, 4.0)));
    world.spawn((Text {
        content: "Weft".to_string(),
        x: 2.0,
        y: 2.0,
        size: 24.0,
        color: [1.0, 1.0, 1.0],
        font: Some(font_hash),
    },));

    let image = render_scene(&world, 64, 64, &assets_dir, EnvironmentSettings::default()).unwrap();
    let clear = image.get_pixel(63, 63);
    assert!(
        image.pixels().any(|p| p != clear),
        "expected the custom-font text to draw something other than the clear color"
    );
    std::fs::remove_dir_all(&assets_dir).ok();
}

#[test]
fn rendering_text_with_an_unknown_font_hash_is_a_structured_error() {
    let mut world = hecs::World::new();
    world.spawn(camera_at(Vec3::new(2.0, 2.0, 4.0)));
    world.spawn((Text {
        content: "Weft".to_string(),
        x: 2.0,
        y: 2.0,
        size: 24.0,
        color: [1.0, 1.0, 1.0],
        font: Some("does-not-exist".to_string()),
    },));

    let assets_dir = scratch_assets_dir();
    let err =
        render_scene(&world, 16, 16, &assets_dir, EnvironmentSettings::default()).unwrap_err();
    assert_eq!(err.code(), "RENDER_ASSET_ERROR");
}

#[test]
fn an_empty_scene_with_only_a_camera_renders_the_clear_color() {
    let mut world = hecs::World::new();
    world.spawn(camera_at(Vec3::new(0.0, 0.0, 5.0)));

    let assets_dir = scratch_assets_dir();
    let image = render_scene(&world, 16, 16, &assets_dir, EnvironmentSettings::default()).unwrap();
    // No drawables: every pixel should be exactly the clear color.
    let first = image.get_pixel(0, 0);
    for pixel in image.pixels() {
        assert_eq!(pixel, first);
    }
}

#[test]
fn rendering_an_imported_textured_mesh_produces_non_blank_output() {
    let assets_dir = scratch_assets_dir();
    let store = engine_assets::AssetStore::new(&assets_dir);
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../engine-assets/tests/fixtures/box_textured.gltf");
    let imported = engine_assets::import_gltf(&fixture, &store).unwrap();
    let part = imported.parts.into_iter().next().unwrap();

    let mut world = hecs::World::new();
    world.spawn(camera_at(Vec3::new(2.0, 2.0, 4.0)));
    world.spawn((
        Transform::from_position(Vec3::ZERO),
        MeshRef {
            mesh: MeshKind::Asset(part.mesh_hash),
            skin: None,
            tangent: None,
        },
        Material {
            color: part.base_color,
            texture: part.texture_hash,
            roughness: 1.0,
            metallic: 0.0,
            metallic_roughness_texture: None,
            normal_texture: None,
            normal_scale: 1.0,
            uv_scale: [1.0, 1.0],
            uv_offset: [0.0, 0.0],
        },
    ));

    let image = render_scene(&world, 48, 48, &assets_dir, EnvironmentSettings::default()).unwrap();
    let clear = image.get_pixel(0, 0);
    assert!(
        image.pixels().any(|p| p != clear),
        "expected the imported mesh to draw something other than the clear color"
    );
    std::fs::remove_dir_all(&assets_dir).ok();
}

#[test]
fn rendering_a_scene_with_an_unknown_asset_hash_is_a_structured_error() {
    let assets_dir = scratch_assets_dir();
    let mut world = hecs::World::new();
    world.spawn(camera_at(Vec3::new(2.0, 2.0, 4.0)));
    world.spawn((
        Transform::from_position(Vec3::ZERO),
        MeshRef {
            mesh: MeshKind::Asset("does-not-exist".to_string()),
            skin: None,
            tangent: None,
        },
        Material {
            color: [1.0, 1.0, 1.0],
            texture: None,
            roughness: 1.0,
            metallic: 0.0,
            metallic_roughness_texture: None,
            normal_texture: None,
            normal_scale: 1.0,
            uv_scale: [1.0, 1.0],
            uv_offset: [0.0, 0.0],
        },
    ));

    let err =
        render_scene(&world, 16, 16, &assets_dir, EnvironmentSettings::default()).unwrap_err();
    assert_eq!(err.code(), "RENDER_ASSET_ERROR");
}

/// A white cube under a sun bright enough to push lit radiance well past
/// 1.0, seen through a camera with the given exposure and tone-map curve.
fn overexposed_cube_world(exposure: f32, tonemap: Tonemap) -> hecs::World {
    let mut world = hecs::World::new();
    let (transform, mut camera) = camera_at(Vec3::new(2.0, 2.0, 4.0));
    camera.exposure = exposure;
    camera.tonemap = tonemap;
    world.spawn((transform, camera));
    let (t, m, mut material) = cube_at(Vec3::ZERO);
    material.color = [0.9, 0.9, 0.9];
    world.spawn((t, m, material));
    world.spawn((
        Transform::default(),
        Light {
            kind: LightKind::Directional {
                direction: Vec3::new(-0.4, -1.0, -0.3),
            },
            color: [1.0, 1.0, 1.0],
            intensity: 6.0,
            casts_shadow: false,
        },
    ));
    world
}

fn render_rgba(world: &hecs::World) -> image::RgbaImage {
    let assets_dir = scratch_assets_dir();
    render_scene(world, 48, 48, &assets_dir, EnvironmentSettings::default()).unwrap()
}

fn mean_rgb(image: &image::RgbaImage) -> f64 {
    let sum: u64 = image
        .pixels()
        .map(|p| p.0[0] as u64 + p.0[1] as u64 + p.0[2] as u64)
        .sum();
    sum as f64 / (image.pixels().len() as f64 * 3.0)
}

/// The point of the HDR target: radiance above 1.0 must survive the main
/// pass and be compressed by the tone-map curve, not clip to flat white.
/// `Tonemap::None` is the pre-HDR clamp, so it's the control: the same
/// scene clips there, which proves the radiance really is above 1.0.
#[test]
fn highlights_above_one_roll_off_under_agx_and_aces_but_clip_with_no_curve() {
    let is_white = |p: &image::Rgba<u8>| p.0[..3].iter().all(|&c| c == 255);

    let clipped = render_rgba(&overexposed_cube_world(0.0, Tonemap::None));
    assert!(
        clipped.pixels().filter(|p| is_white(p)).count() > 20,
        "control: with no curve, the overexposed cube should clip to flat white"
    );

    for tonemap in [Tonemap::Agx, Tonemap::Aces] {
        let mapped = render_rgba(&overexposed_cube_world(0.0, tonemap));
        assert_eq!(
            mapped.pixels().filter(|p| is_white(p)).count(),
            0,
            "{tonemap:?} should compress overexposed radiance below pure white"
        );
    }
}

#[test]
fn exposure_scales_brightness_by_stops() {
    let dark = mean_rgb(&render_rgba(&overexposed_cube_world(-2.0, Tonemap::Agx)));
    let neutral = mean_rgb(&render_rgba(&overexposed_cube_world(0.0, Tonemap::Agx)));
    let bright = mean_rgb(&render_rgba(&overexposed_cube_world(2.0, Tonemap::Agx)));
    assert!(
        dark < neutral && neutral < bright,
        "expected brightness to increase with exposure: {dark} < {neutral} < {bright}"
    );
}

/// UI draws after tone mapping, so text colors land exactly as authored
/// whatever the camera's exposure — even one that blacks out the scene.
#[test]
fn text_color_is_unaffected_by_exposure_and_tone_mapping() {
    let mut world = overexposed_cube_world(-20.0, Tonemap::Agx);
    world.spawn((Text {
        content: "W".to_string(),
        x: 2.0,
        y: 2.0,
        size: 32.0,
        color: [1.0, 1.0, 1.0],
        font: None,
    },));
    let image = render_rgba(&world);
    assert!(
        image.pixels().any(|p| p.0[..3] == [255, 255, 255]),
        "expected the white text to land at exactly (255, 255, 255)"
    );
}

/// ADR-0028: a UV transform that can't tile sensibly fails loudly with a
/// stable code — zero/negative/non-finite scale, or a non-finite offset.
/// Scene files can't spell NaN (it's a load-time `SCENE_COMPONENT_ERROR`),
/// so this guards worlds built in Rust or written back by scripts.
#[test]
fn an_invalid_uv_transform_is_a_structured_error() {
    let cases: [([f32; 2], [f32; 2]); 6] = [
        ([0.0, 1.0], [0.0, 0.0]),
        ([1.0, -2.0], [0.0, 0.0]),
        ([f32::NAN, 1.0], [0.0, 0.0]),
        ([1.0, f32::INFINITY], [0.0, 0.0]),
        ([1.0, 1.0], [f32::NAN, 0.0]),
        ([1.0, 1.0], [0.0, f32::NEG_INFINITY]),
    ];
    for (uv_scale, uv_offset) in cases {
        let mut world = hecs::World::new();
        world.spawn(camera_at(Vec3::new(2.0, 2.0, 4.0)));
        let (transform, mesh, material) = cube_at(Vec3::ZERO);
        world.spawn((
            transform,
            mesh,
            Material {
                uv_scale,
                uv_offset,
                ..material
            },
        ));
        let assets_dir = scratch_assets_dir();
        let err =
            render_scene(&world, 16, 16, &assets_dir, EnvironmentSettings::default()).unwrap_err();
        assert_eq!(
            err.code(),
            "RENDER_INVALID_MATERIAL",
            "uv_scale {uv_scale:?}, uv_offset {uv_offset:?}: {err}"
        );
    }
}

#[test]
fn a_non_finite_exposure_is_a_structured_error() {
    for exposure in [f32::NAN, f32::INFINITY] {
        let world = overexposed_cube_world(exposure, Tonemap::Agx);
        let assets_dir = scratch_assets_dir();
        let err =
            render_scene(&world, 16, 16, &assets_dir, EnvironmentSettings::default()).unwrap_err();
        assert_eq!(err.code(), "RENDER_INVALID_EXPOSURE");
    }
}

/// A cube lit only by `intensities.len()` point lights on a ring above it,
/// with ambient light switched off so every lit pixel comes from a light.
fn ring_lit_cube_world(intensities: &[f32]) -> hecs::World {
    let mut world = hecs::World::new();
    world.spawn(camera_at(Vec3::new(1.5, 4.0, 2.5)));
    world.spawn(cube_at(Vec3::ZERO));
    let n = intensities.len() as f32;
    for (i, &intensity) in intensities.iter().enumerate() {
        let angle = i as f32 / n * std::f32::consts::TAU;
        world.spawn((
            Transform::from_position(Vec3::new(1.2 * angle.cos(), 1.5, 1.2 * angle.sin())),
            Light {
                kind: LightKind::Point { range: 10.0 },
                color: [1.0, 1.0, 1.0],
                intensity,
                casts_shadow: false,
            },
        ));
    }
    world
}

fn render_unlit_ambient(world: &hecs::World) -> image::RgbaImage {
    let environment = EnvironmentSettings {
        intensity: 0.0,
        ..EnvironmentSettings::default()
    };
    render_scene(world, 48, 48, &scratch_assets_dir(), environment).unwrap()
}

/// The light list is a storage buffer, not a 4-entry uniform array
/// (ADR-0030): with 8 lights, switching off any one of them — including
/// the 5th through 8th, which the old cap rejected — darkens the frame.
#[test]
fn every_light_past_the_old_four_light_cap_contributes() {
    const N: usize = 8;
    let all = mean_rgb(&render_unlit_ambient(&ring_lit_cube_world(&[1.5; N])));
    for off in 0..N {
        let mut intensities = [1.5; N];
        intensities[off] = 0.0;
        let without = mean_rgb(&render_unlit_ambient(&ring_lit_cube_world(&intensities)));
        assert!(
            without < all,
            "switching off light {off} of {N} should darken the frame: {without} vs {all}"
        );
    }
}

/// A scene with no `Light` entities still renders, lit by the built-in
/// fallback sun — exactly as if that sun were authored as a `Light`.
#[test]
fn zero_lights_renders_like_the_explicit_fallback_sun() {
    let mut implicit = hecs::World::new();
    implicit.spawn(camera_at(Vec3::new(2.0, 2.0, 4.0)));
    implicit.spawn(cube_at(Vec3::ZERO));

    let mut explicit = hecs::World::new();
    explicit.spawn(camera_at(Vec3::new(2.0, 2.0, 4.0)));
    explicit.spawn(cube_at(Vec3::ZERO));
    explicit.spawn((
        Transform::default(),
        Light {
            kind: LightKind::Directional {
                direction: Vec3::new(-0.4, -1.0, -0.3),
            },
            color: [1.0, 1.0, 1.0],
            intensity: 0.85,
            casts_shadow: false,
        },
    ));

    let implicit = render_rgba(&implicit);
    assert!(mean_rgb(&implicit) > 0.0);
    assert_eq!(implicit, render_rgba(&explicit));
}
