use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use engine_core::Transform;
use engine_render::{
    render_scene, render_scene_with_context, AlphaMode, Anchor, Camera, EnvironmentSettings, Light,
    LightKind, Material, MeshKind, MeshRef, ParticleEmitter, RenderContext, Text, Tonemap,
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
            msaa: 4,
            bloom: 0.0,
            shadow_distance: engine_render::DEFAULT_SHADOW_DISTANCE,
            view_model_fov_y_degrees: None,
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
            casts_shadow: true,
            two_sided_shadow: false,
            in_light_probes: true,
            receives_decals: true,
            visible: true,
            lod: None,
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
            emissive: [0.0, 0.0, 0.0],
            emissive_texture: None,
            occlusion_texture: None,
            occlusion_strength: 1.0,
            ..Material::default()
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
        anchor: Anchor::TopLeft,
    },));

    let assets_dir = scratch_assets_dir();
    let a = render_scene(&world, 48, 48, &assets_dir, EnvironmentSettings::default()).unwrap();
    let b = render_scene(&world, 48, 48, &assets_dir, EnvironmentSettings::default()).unwrap();
    assert_eq!(a.into_raw(), b.into_raw());
}

/// Every adapter supports 4× MSAA for the HDR and depth formats (WebGPU
/// guarantees it), so the default `Camera.msaa` always renders (ADR-0032).
#[test]
fn the_adapter_always_supports_msaa_1_and_4() {
    let ctx = RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap();
    let supported = ctx.supported_msaa();
    assert!(
        supported.contains(&1) && supported.contains(&4),
        "{supported:?}"
    );
}

/// One context, the sample count switching between frames (a live
/// `engine play` session whose camera changes `msaa`): the pipelines and
/// targets are cached per sample count, so going back to 4 reproduces the
/// first frame exactly, and the 1-sample frame in between differs.
#[test]
fn a_reused_context_follows_the_camera_msaa_between_frames() {
    let mut ctx = RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap();
    let assets_dir = scratch_assets_dir();
    let mut frame = |msaa: u32| {
        let mut world = hecs::World::new();
        let (transform, mut camera) = camera_at(Vec3::new(2.0, 2.0, 4.0));
        camera.msaa = msaa;
        world.spawn((transform, camera));
        world.spawn(cube_at(Vec3::ZERO));
        render_scene_with_context(
            &mut ctx,
            &world,
            48,
            48,
            &assets_dir,
            EnvironmentSettings::default(),
        )
        .unwrap()
        .into_raw()
    };
    let first = frame(4);
    let hard = frame(1);
    let again = frame(4);
    assert_eq!(first, again);
    assert_ne!(first, hard);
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
        anchor: Anchor::TopLeft,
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
        anchor: Anchor::TopLeft,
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
        anchor: Anchor::TopLeft,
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
            casts_shadow: true,
            two_sided_shadow: false,
            in_light_probes: true,
            receives_decals: true,
            visible: true,
            lod: None,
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
            emissive: [0.0, 0.0, 0.0],
            emissive_texture: None,
            occlusion_texture: None,
            occlusion_strength: 1.0,
            ..Material::default()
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
            casts_shadow: true,
            two_sided_shadow: false,
            in_light_probes: true,
            receives_decals: true,
            visible: true,
            lod: None,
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
            emissive: [0.0, 0.0, 0.0],
            emissive_texture: None,
            occlusion_texture: None,
            occlusion_strength: 1.0,
            ..Material::default()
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
        anchor: Anchor::TopLeft,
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

/// ADR-0037: emission must be finite and non-negative. Scene files can't
/// spell NaN, so this guards worlds built in Rust or written back by
/// scripts; a negative component is the case a scene author hits.
#[test]
fn an_invalid_emissive_is_a_structured_error() {
    for emissive in [
        [-0.5, 0.0, 0.0],
        [0.0, 0.0, -1e-6],
        [f32::NAN, 1.0, 1.0],
        [1.0, f32::INFINITY, 1.0],
    ] {
        let mut world = hecs::World::new();
        world.spawn(camera_at(Vec3::new(2.0, 2.0, 4.0)));
        let (transform, mesh, material) = cube_at(Vec3::ZERO);
        world.spawn((
            transform,
            mesh,
            Material {
                emissive,
                ..material
            },
        ));
        let assets_dir = scratch_assets_dir();
        let err =
            render_scene(&world, 16, 16, &assets_dir, EnvironmentSettings::default()).unwrap_err();
        assert_eq!(
            err.code(),
            "RENDER_INVALID_MATERIAL",
            "emissive {emissive:?}: {err}"
        );
        assert!(err.to_string().contains("emissive"), "{err}");
    }
}

/// One context, the cube's `Material.emissive` changing between frames (a
/// system pulsing an ember in `engine play`): the factor is re-read every
/// frame into the pooled per-entity uniforms, so the glowing frame is
/// redder at the cube, and switching emission back off reproduces the
/// first frame exactly.
#[test]
fn a_reused_context_follows_material_emissive_between_frames() {
    let mut ctx = RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap();
    let assets_dir = scratch_assets_dir();
    let mut frame = |emissive: [f32; 3]| {
        let mut world = hecs::World::new();
        world.spawn(camera_at(Vec3::new(2.0, 2.0, 4.0)));
        let (transform, mesh, material) = cube_at(Vec3::ZERO);
        world.spawn((
            transform,
            mesh,
            Material {
                emissive,
                ..material
            },
        ));
        render_scene_with_context(
            &mut ctx,
            &world,
            48,
            48,
            &assets_dir,
            EnvironmentSettings::default(),
        )
        .unwrap()
    };
    let off = frame([0.0, 0.0, 0.0]);
    let glowing = frame([3.0, 0.5, 0.0]);
    let off_again = frame([0.0, 0.0, 0.0]);
    assert_eq!(off.as_raw(), off_again.as_raw());
    let center = |image: &image::RgbaImage| image.get_pixel(24, 24).0;
    let (dim, lit) = (center(&off), center(&glowing));
    assert!(
        lit[0] > dim[0].saturating_add(30) && lit[1] >= dim[1],
        "emissive [3, 0.5, 0] should brighten the cube: {dim:?} -> {lit:?}"
    );
}

/// ADR-0043: `occlusion_strength` is glTF's `[0, 1]` blend. It's checked
/// whether or not there's a texture, so a typo fails before an occlusion
/// map is ever added.
#[test]
fn an_invalid_occlusion_strength_is_a_structured_error() {
    for occlusion_strength in [-0.1, 1.5, f32::NAN, f32::INFINITY] {
        let mut world = hecs::World::new();
        world.spawn(camera_at(Vec3::new(2.0, 2.0, 4.0)));
        let (transform, mesh, material) = cube_at(Vec3::ZERO);
        world.spawn((
            transform,
            mesh,
            Material {
                occlusion_strength,
                ..material
            },
        ));
        let err = render_scene(
            &world,
            16,
            16,
            &scratch_assets_dir(),
            EnvironmentSettings::default(),
        )
        .unwrap_err();
        assert_eq!(
            err.code(),
            "RENDER_INVALID_MATERIAL",
            "occlusion_strength {occlusion_strength:?}: {err}"
        );
        assert!(err.to_string().contains("occlusion_strength"), "{err}");
    }
}

/// A 4x4 ORM texture (R occlusion, G roughness, B metallic, as Poly Haven
/// packs them): fully occluded, fully rough, dielectric.
fn store_orm_texture(assets_dir: &std::path::Path) -> String {
    let image = image::RgbaImage::from_pixel(4, 4, image::Rgba([0, 255, 0, 255]));
    let mut png = std::io::Cursor::new(Vec::new());
    image.write_to(&mut png, image::ImageFormat::Png).unwrap();
    engine_assets::AssetStore::new(assets_dir)
        .put(png.get_ref())
        .unwrap()
}

/// The cube with `orm` as its metallic-roughness map, and as its occlusion
/// map too when `occlusion_strength` is `Some`, under the default sky and
/// a directional light of `sun` intensity.
fn occluded_cube_world(orm: &str, occlusion_strength: Option<f32>, sun: f32) -> hecs::World {
    let mut world = hecs::World::new();
    world.spawn(camera_at(Vec3::new(2.0, 2.0, 4.0)));
    let (transform, mesh, material) = cube_at(Vec3::ZERO);
    world.spawn((
        transform,
        mesh,
        Material {
            color: [0.8, 0.8, 0.8],
            metallic_roughness_texture: Some(orm.to_string()),
            occlusion_texture: occlusion_strength.map(|_| orm.to_string()),
            occlusion_strength: occlusion_strength.unwrap_or(1.0),
            ..material
        },
    ));
    world.spawn((
        Transform::default(),
        Light {
            kind: LightKind::Directional {
                direction: Vec3::new(-0.3, -1.0, -0.5),
            },
            color: [1.0, 1.0, 1.0],
            intensity: sun,
            casts_shadow: false,
        },
    ));
    world
}

/// ADR-0043: an occlusion map darkens image-based lighting and nothing
/// else. Under the sky alone, full occlusion blacks the cube out and half
/// strength lands in between; under a direct light alone, occlusion
/// changes no pixel (glTF: occlusion applies to indirect light only).
/// The occlusion map here is the metallic-roughness texture itself, which
/// the renderer binds to both slots from one upload.
#[test]
fn occlusion_darkens_image_based_light_but_not_direct_light() {
    let assets_dir = scratch_assets_dir();
    let orm = store_orm_texture(&assets_dir);
    let render = |strength: Option<f32>, sun: f32, ibl: f32| {
        let environment = EnvironmentSettings {
            intensity: ibl,
            ..EnvironmentSettings::default()
        };
        render_scene(
            &occluded_cube_world(&orm, strength, sun),
            48,
            48,
            &assets_dir,
            environment,
        )
        .unwrap()
    };
    let center = |image: &image::RgbaImage| luma(image.get_pixel(24, 24));

    let sky = center(&render(None, 0.0, 1.0));
    let half = center(&render(Some(0.5), 0.0, 1.0));
    let full = center(&render(Some(1.0), 0.0, 1.0));
    assert!(sky > 60.0, "the sky-lit cube is too dark to compare: {sky}");
    assert!(
        full < 1.0 && half > full + 20.0 && half < sky - 20.0,
        "occlusion should darken the sky's light: none {sky}, half {half}, full {full}"
    );

    // Strength 0 with a map is the same image as no map at all.
    assert_eq!(
        render(None, 0.0, 1.0).as_raw(),
        render(Some(0.0), 0.0, 1.0).as_raw()
    );
    // Direct light alone: occlusion is invisible.
    assert_eq!(
        render(None, 3.0, 0.0).as_raw(),
        render(Some(1.0), 3.0, 0.0).as_raw()
    );
    std::fs::remove_dir_all(&assets_dir).ok();
}

/// `occlusion_strength` rides in the per-draw uniforms, so a system can
/// change it between frames of one context (`engine play`'s path), and
/// going back reproduces the first frame exactly.
#[test]
fn a_reused_context_follows_occlusion_strength_between_frames() {
    let mut ctx = RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap();
    let assets_dir = scratch_assets_dir();
    let orm = store_orm_texture(&assets_dir);
    let mut frame = |strength: f32| {
        render_scene_with_context(
            &mut ctx,
            &occluded_cube_world(&orm, Some(strength), 0.0),
            48,
            48,
            &assets_dir,
            EnvironmentSettings::default(),
        )
        .unwrap()
    };
    let open = frame(0.0);
    let occluded = frame(1.0);
    let open_again = frame(0.0);
    assert_eq!(open.as_raw(), open_again.as_raw());
    let center = |image: &image::RgbaImage| luma(image.get_pixel(24, 24));
    assert!(
        center(&occluded) + 40.0 < center(&open),
        "strength 1 should darken the cube: {} -> {}",
        center(&open),
        center(&occluded)
    );
    std::fs::remove_dir_all(&assets_dir).ok();
}

/// ADR-0048: `alpha` and `alpha_cutoff` are glTF's `[0, 1]` values,
/// checked in every alpha mode so a typo fails before the mode that reads
/// it is set.
#[test]
fn an_invalid_alpha_or_alpha_cutoff_is_a_structured_error() {
    for (field, value) in [
        ("alpha", -0.1),
        ("alpha", 1.5),
        ("alpha", f32::NAN),
        ("alpha_cutoff", -0.01),
        ("alpha_cutoff", 2.0),
        ("alpha_cutoff", f32::INFINITY),
    ] {
        let mut world = hecs::World::new();
        world.spawn(camera_at(Vec3::new(2.0, 2.0, 4.0)));
        let (transform, mesh, material) = cube_at(Vec3::ZERO);
        let material = match field {
            "alpha" => Material {
                alpha: value,
                ..material
            },
            _ => Material {
                alpha_cutoff: value,
                ..material
            },
        };
        world.spawn((transform, mesh, material));
        let err = render_scene(
            &world,
            16,
            16,
            &scratch_assets_dir(),
            EnvironmentSettings::default(),
        )
        .unwrap_err();
        assert_eq!(
            err.code(),
            "RENDER_INVALID_MATERIAL",
            "{field} {value}: {err}"
        );
        assert!(err.to_string().contains(field), "{err}");
    }
}

/// A shadow-casting sun over a ground plane, plus, when `cube` is `Some`,
/// a cube above the ground with that material: its alpha decides whether
/// it shows, and whether its shadow does.
fn alpha_cube_world(cube: Option<Material>) -> hecs::World {
    let mut world = hecs::World::new();
    world.spawn(camera_at(Vec3::new(2.5, 3.0, 4.5)));
    world.spawn((
        Transform::default(),
        Light {
            kind: LightKind::Directional {
                direction: Vec3::new(-0.3, -1.0, -0.4),
            },
            color: [1.0, 1.0, 1.0],
            intensity: 3.0,
            casts_shadow: true,
        },
    ));
    let (_, _, plain) = cube_at(Vec3::ZERO);
    world.spawn((
        Transform {
            position: Vec3::new(0.0, -1.0, 0.0),
            scale: Vec3::new(2.0, 1.0, 2.0),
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
        Material {
            color: [0.7, 0.7, 0.7],
            ..plain
        },
    ));
    if let Some(material) = cube {
        let (transform, mesh, _) = cube_at(Vec3::new(0.0, 0.2, 0.0));
        world.spawn((transform, mesh, material));
    }
    world
}

/// How many pixels differ between two same-sized frames.
fn differing_pixels(a: &image::RgbaImage, b: &image::RgbaImage) -> usize {
    a.pixels().zip(b.pixels()).filter(|(p, q)| p != q).count()
}

fn render_alpha_cube(cube: Option<Material>) -> image::RgbaImage {
    render_scene(
        &alpha_cube_world(cube),
        64,
        64,
        &scratch_assets_dir(),
        EnvironmentSettings::default(),
    )
    .unwrap()
}

/// ADR-0048: a cutout under its cutoff everywhere is simply absent, from
/// the frame and from the shadow map: the image is byte-for-byte the
/// scene without it. At or above the cutoff it draws like an opaque
/// surface, shadow included. Opaque ignores alpha entirely (glTF).
#[test]
fn a_cutout_below_its_cutoff_leaves_no_trace_not_even_a_shadow() {
    let (_, _, red) = cube_at(Vec3::ZERO);
    let with = |alpha_mode, alpha| {
        render_alpha_cube(Some(Material {
            alpha_mode,
            alpha,
            ..red.clone()
        }))
    };
    let without = render_alpha_cube(None);
    let opaque = with(AlphaMode::Opaque, 1.0);
    assert!(differing_pixels(&opaque, &without) > 100);
    assert_eq!(differing_pixels(&with(AlphaMode::Mask, 0.49), &without), 0);
    assert_eq!(differing_pixels(&with(AlphaMode::Mask, 0.5), &opaque), 0);
    assert_eq!(differing_pixels(&with(AlphaMode::Opaque, 0.0), &opaque), 0);
}

/// ADR-0107: a see-through surface is drawn over what's behind it. At
/// alpha 1 that's the opaque image, but for what the compositing rounds;
/// at 0 only its shadow is left; in between it's between the two.
#[test]
fn a_blend_surface_is_drawn_over_what_is_behind_it() {
    let (_, _, red) = cube_at(Vec3::ZERO);
    let blend = |alpha| {
        render_alpha_cube(Some(Material {
            alpha_mode: AlphaMode::Blend,
            alpha,
            ..red.clone()
        }))
    };
    let largest = |a: &image::RgbaImage, b: &image::RgbaImage| {
        let channels = a.as_raw().iter().zip(b.as_raw());
        channels.map(|(p, q)| p.abs_diff(*q)).max().unwrap()
    };
    let opaque = render_alpha_cube(Some(red.clone()));
    assert!(largest(&blend(1.0), &opaque) <= 1);
    let (clear, half) = (blend(0.0), blend(0.5));
    let without = render_alpha_cube(None);
    let center = |image: &image::RgbaImage| luma(image.get_pixel(32, 32));
    let (o, h, c) = (center(&opaque), center(&half), center(&clear));
    assert!(
        o + 10.0 < h && h + 10.0 < c,
        "opaque {o}, half {h}, clear {c}"
    );
    // The cube's top hides only lit ground: clear, it's as if not there.
    let (x, y) = (32, 20);
    assert!(opaque.get_pixel(x, y) != without.get_pixel(x, y));
    assert_eq!(clear.get_pixel(x, y), without.get_pixel(x, y));
    // Its shadow is an opaque surface's.
    assert!(differing_pixels(&clear, &without) > 20);
}

/// A 16x16 RGBA texture whose alpha ramps from 0 at its left edge to 255
/// at its right, on mid grey.
fn store_alpha_ramp(assets_dir: &std::path::Path) -> String {
    let image =
        image::RgbaImage::from_fn(16, 16, |x, _| image::Rgba([160, 160, 160, (x * 17) as u8]));
    let mut png = std::io::Cursor::new(Vec::new());
    image.write_to(&mut png, image::ImageFormat::Png).unwrap();
    engine_assets::AssetStore::new(assets_dir)
        .put(png.get_ref())
        .unwrap()
}

/// The alpha fields ride in the per-draw uniforms and the texture cache's
/// key (a cutout's base color has its own mips, ADR-0048), so a system can
/// change any of them between frames of one context (`engine play`'s
/// path): each frame is byte-identical to a fresh context's.
#[test]
fn a_reused_context_follows_alpha_changes_between_frames() {
    let mut ctx = RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap();
    let assets_dir = scratch_assets_dir();
    let ramp = store_alpha_ramp(&assets_dir);
    let (_, _, plain) = cube_at(Vec3::ZERO);
    let material = |alpha_mode, alpha_cutoff| Material {
        texture: Some(ramp.clone()),
        alpha_mode,
        alpha_cutoff,
        ..plain.clone()
    };
    let steps = [
        material(AlphaMode::Opaque, 0.5),
        material(AlphaMode::Mask, 0.5),
        material(AlphaMode::Mask, 0.8),
        material(AlphaMode::Blend, 0.5),
        material(AlphaMode::Opaque, 0.5),
    ];
    let mut frames = Vec::new();
    for step in &steps {
        let world = alpha_cube_world(Some(step.clone()));
        let reused = render_scene_with_context(
            &mut ctx,
            &world,
            48,
            48,
            &assets_dir,
            EnvironmentSettings::default(),
        )
        .unwrap();
        let fresh =
            render_scene(&world, 48, 48, &assets_dir, EnvironmentSettings::default()).unwrap();
        assert_eq!(
            differing_pixels(&reused, &fresh),
            0,
            "{:?}",
            step.alpha_mode
        );
        frames.push(reused);
    }
    for (i, a) in frames.iter().enumerate().take(4) {
        for b in &frames[i + 1..4] {
            assert!(differing_pixels(a, b) > 0, "every step changes the frame");
        }
    }
    assert_eq!(differing_pixels(&frames[0], &frames[4]), 0);
    std::fs::remove_dir_all(&assets_dir).ok();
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

/// A small white-hot cube in front of a camera whose `bloom` is `bloom`.
fn bloom_world(bloom: f32) -> hecs::World {
    let mut world = hecs::World::new();
    let (transform, camera) = camera_at(Vec3::new(0.0, 0.0, 4.0));
    world.spawn((transform, Camera { bloom, ..camera }));
    let (mut transform, mesh, material) = cube_at(Vec3::ZERO);
    transform.scale = Vec3::splat(0.4);
    world.spawn((
        transform,
        mesh,
        Material {
            color: [0.0, 0.0, 0.0],
            emissive: [8.0, 8.0, 8.0],
            ..material
        },
    ));
    world
}

#[test]
fn an_invalid_bloom_is_a_structured_error() {
    for bloom in [
        -0.1,
        -0.0001,
        1.0001,
        2.0,
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
    ] {
        let assets_dir = scratch_assets_dir();
        let err = render_scene(
            &bloom_world(bloom),
            16,
            16,
            &assets_dir,
            EnvironmentSettings::default(),
        )
        .unwrap_err();
        assert_eq!(err.code(), "RENDER_INVALID_BLOOM", "bloom = {bloom}");
    }
    // Both ends of the range are valid.
    for bloom in [0.0, 1.0] {
        let assets_dir = scratch_assets_dir();
        render_scene(
            &bloom_world(bloom),
            16,
            16,
            &assets_dir,
            EnvironmentSettings::default(),
        )
        .unwrap_or_else(|e| panic!("bloom = {bloom}: {e}"));
    }
}

/// One context (`engine play`'s path) follows `Camera.bloom` between
/// frames, and across frame-size changes, which rebuild the bloom chain:
/// turning it back off returns the exact original frame.
#[test]
fn a_reused_context_follows_camera_bloom_between_frames() {
    let mut ctx = RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap();
    let assets_dir = scratch_assets_dir();
    let mut frame = |bloom: f32, size: u32| {
        render_scene_with_context(
            &mut ctx,
            &bloom_world(bloom),
            size,
            size,
            &assets_dir,
            EnvironmentSettings::default(),
        )
        .unwrap()
    };
    let off = frame(0.0, 64);
    let on = frame(0.1, 64);
    // Tiny and odd sizes in between: a one-level chain, then a clamped one.
    assert_eq!(frame(0.1, 1).dimensions(), (1, 1));
    assert_eq!(frame(0.1, 7).dimensions(), (7, 7));
    let off_again = frame(0.0, 64);
    let on_again = frame(0.1, 64);
    assert_eq!(off.as_raw(), off_again.as_raw());
    assert_eq!(on.as_raw(), on_again.as_raw());
    // The cube spans roughly pixels 27..37; just outside it, on the dark
    // clear color, bloom adds a glow.
    let beside = |image: &image::RgbaImage| image.get_pixel(32, 22).0;
    let (dark, glow) = (beside(&off), beside(&on));
    assert!(
        glow[0] > dark[0].saturating_add(15),
        "bloom should glow beside the hot cube: {dark:?} -> {glow:?}"
    );
}

/// A cube behind a fountain of particles at the origin whose run is
/// `age` seconds old (`None`: no emitter at all).
fn particle_world(age: Option<f32>) -> hecs::World {
    let mut world = hecs::World::new();
    world.spawn(camera_at(Vec3::new(0.0, 0.5, 4.0)));
    world.spawn(cube_at(Vec3::new(0.0, 0.0, -1.5)));
    if let Some(age) = age {
        world.spawn((
            Transform::from_position(Vec3::ZERO),
            ParticleEmitter {
                velocity: [0.0, 0.8, 0.0],
                velocity_spread: [0.3, 0.2, 0.3],
                color_start: [3.0, 1.2, 0.3],
                size_start: 0.3,
                age,
                ..ParticleEmitter::new(40.0, 1.5)
            },
        ));
    }
    world
}

/// One context (`engine play`'s path) follows emitters between frames: as
/// the age changes, as the frame size changes, and as the emitter goes
/// away (an empty frame binds nothing). Each repeat is byte-identical to
/// its first render, so nothing stale in the grow-only instance buffer
/// leaks into a later frame.
#[test]
fn a_reused_context_follows_particle_emitters_between_frames() {
    let mut ctx = RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap();
    let assets_dir = scratch_assets_dir();
    let mut frame = |age: Option<f32>, size: u32| {
        render_scene_with_context(
            &mut ctx,
            &particle_world(age),
            size,
            size,
            &assets_dir,
            EnvironmentSettings::default(),
        )
        .unwrap()
    };
    let empty = frame(None, 48);
    let young = frame(Some(0.2), 48);
    let old = frame(Some(3.0), 48);
    assert!(young != empty && old != young);
    let tiny = frame(Some(3.0), 1);
    assert_eq!(tiny.dimensions(), (1, 1));
    assert!(frame(Some(0.2), 48) == young, "the young frame changed");
    assert!(
        frame(None, 48) == empty,
        "particles leaked into an empty frame"
    );
    assert!(frame(Some(3.0), 48) == old, "the old frame changed");
    // Age 0: the run hasn't had a birth yet, so it's the empty frame.
    assert!(frame(Some(0.0), 48) == empty);
}

#[test]
fn a_non_finite_particle_emitter_is_a_structured_error() {
    let bad = |edit: &dyn Fn(&mut ParticleEmitter)| {
        let mut world = particle_world(None);
        let mut emitter = ParticleEmitter::new(10.0, 1.0);
        edit(&mut emitter);
        world.spawn((Transform::from_position(Vec3::ZERO), emitter));
        render_scene(
            &world,
            16,
            16,
            &scratch_assets_dir(),
            EnvironmentSettings::default(),
        )
        .unwrap_err()
        .code()
    };
    for value in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let edits: [&dyn Fn(&mut ParticleEmitter); 6] = [
            &|e| e.rate = value,
            &|e| e.lifetime = value,
            &|e| e.velocity[1] = value,
            &|e| e.acceleration[0] = value,
            &|e| e.color_start[2] = value,
            &|e| e.stopped_at = Some(value),
        ];
        for edit in edits {
            assert_eq!(bad(edit), "RENDER_INVALID_PARTICLE_EMITTER", "{value}");
        }
    }
    assert_eq!(bad(&|e| e.rate = 1.0e9), "RENDER_TOO_MANY_PARTICLES");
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

/// A sphere of `material` at the origin, seen head-on from +Z, lit only by
/// the environment: the one `Light` has intensity 0, which also replaces
/// the built-in fallback sun.
fn environment_lit_sphere(
    roughness: f32,
    metallic: f32,
    color: [f32; 3],
    environment: EnvironmentSettings,
) -> image::RgbaImage {
    let mut world = hecs::World::new();
    // MSAA off: `rim_and_center_luma` measures shading at the silhouette,
    // and 4× MSAA would blend those pixels with the background (ADR-0032).
    let (transform, mut camera) = camera_at(Vec3::new(0.0, 0.0, 2.2));
    camera.msaa = 1;
    world.spawn((transform, camera));
    world.spawn((
        Transform::default(),
        MeshRef {
            mesh: MeshKind::Sphere,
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
            color,
            roughness,
            metallic,
            ..cube_at(Vec3::ZERO).2
        },
    ));
    world.spawn((
        Transform::default(),
        Light {
            kind: LightKind::Directional {
                direction: Vec3::new(0.0, -1.0, 0.0),
            },
            color: [1.0, 1.0, 1.0],
            intensity: 0.0,
            casts_shadow: false,
        },
    ));
    render_scene(&world, 64, 64, &scratch_assets_dir(), environment).unwrap()
}

fn luma(p: &image::Rgba<u8>) -> f64 {
    0.2126 * p[0] as f64 + 0.7152 * p[1] as f64 + 0.0722 * p[2] as f64
}

/// Mean luma of the sphere's silhouette pixels (covered, with an
/// uncovered 4-neighbor) and of its central 4x4 block.
fn rim_and_center_luma(image: &image::RgbaImage) -> (f64, f64) {
    let background = *image.get_pixel(0, 0);
    let covered = |x: u32, y: u32| *image.get_pixel(x, y) != background;
    let (mut rim, mut rim_count) = (0.0, 0);
    for y in 1..63 {
        for x in 1..63 {
            let edge = [(x - 1, y), (x + 1, y), (x, y - 1), (x, y + 1)]
                .iter()
                .any(|&(nx, ny)| !covered(nx, ny));
            if covered(x, y) && edge {
                rim += luma(image.get_pixel(x, y));
                rim_count += 1;
            }
        }
    }
    let mut center = 0.0;
    for y in 30..34 {
        for x in 30..34 {
            center += luma(image.get_pixel(x, y));
        }
    }
    (rim / rim_count as f64, center / 16.0)
}

/// The P1 regression (ADR-0031): under an even, bright environment a
/// smooth dielectric gets a Fresnel rim, but a rough one doesn't. The old
/// hemisphere ambient applied the full `fresnel x sky` term whatever the
/// roughness, which is what put a white sheen on every bumpy surface.
#[test]
fn only_smooth_dielectrics_get_a_bright_fresnel_rim() {
    let uniform = EnvironmentSettings {
        sky_color: [1.0, 1.0, 1.0],
        ground_color: [1.0, 1.0, 1.0],
        intensity: 1.0,
        ..EnvironmentSettings::default()
    };
    let dark = [0.1, 0.1, 0.1];
    let (rough_rim, rough_center) =
        rim_and_center_luma(&environment_lit_sphere(1.0, 0.0, dark, uniform.clone()));
    let (smooth_rim, smooth_center) =
        rim_and_center_luma(&environment_lit_sphere(0.05, 0.0, dark, uniform));
    assert!(
        rough_rim < rough_center * 1.25,
        "a rough dielectric's rim should stay near its center: {rough_rim} vs {rough_center}"
    );
    assert!(
        smooth_rim > smooth_center * 1.4,
        "a smooth dielectric should brighten toward grazing: {smooth_rim} vs {smooth_center}"
    );
}

/// With no map, the environment is the sky/ground gradient (ADR-0031), and
/// a metal reflects it: a smooth sphere's top mirrors the blue sky and its
/// bottom the orange ground, while a rough one blurs the two together.
#[test]
fn smooth_metal_mirrors_the_fallback_gradient_and_rough_metal_blurs_it() {
    let gradient = EnvironmentSettings {
        sky_color: [0.1, 0.3, 1.0],
        ground_color: [1.0, 0.4, 0.1],
        intensity: 1.0,
        ..EnvironmentSettings::default()
    };
    let white = [0.95, 0.95, 0.95];
    // Blue-minus-red, top of the sphere minus bottom.
    let spread = |image: &image::RgbaImage| {
        let tint = |y: u32| {
            let p = image.get_pixel(32, y);
            p[2] as i32 - p[0] as i32
        };
        tint(24) - tint(40)
    };
    let smooth = spread(&environment_lit_sphere(0.05, 1.0, white, gradient.clone()));
    let rough = spread(&environment_lit_sphere(1.0, 1.0, white, gradient));
    assert!(
        smooth > 0 && rough > 0,
        "sky above, ground below: {smooth}, {rough}"
    );
    assert!(
        smooth > rough,
        "roughness should blur the reflection: {smooth} vs {rough}"
    );
}

/// Environment lighting is scaled by `intensity` (no map) and can be
/// switched off: a metal sphere with no direct light then goes black.
#[test]
fn zero_environment_intensity_leaves_only_direct_light() {
    let off = EnvironmentSettings {
        intensity: 0.0,
        ..EnvironmentSettings::default()
    };
    let image = environment_lit_sphere(0.3, 1.0, [0.9, 0.9, 0.9], off);
    let (rim, center) = rim_and_center_luma(&image);
    assert_eq!((rim, center), (0.0, 0.0));
}

/// Fallback-environment values that can't be radiance fail loudly instead
/// of being clamped into something else.
#[test]
fn an_invalid_fallback_environment_is_a_structured_error() {
    let mut world = hecs::World::new();
    world.spawn(camera_at(Vec3::new(2.0, 2.0, 4.0)));
    for environment in [
        EnvironmentSettings {
            intensity: -1.0,
            ..EnvironmentSettings::default()
        },
        EnvironmentSettings {
            sky_color: [0.5, f32::NAN, 0.5],
            ..EnvironmentSettings::default()
        },
        EnvironmentSettings {
            ground_color: [-0.1, 0.0, 0.0],
            ..EnvironmentSettings::default()
        },
    ] {
        let err = render_scene(&world, 16, 16, &scratch_assets_dir(), environment.clone())
            .expect_err(&format!("{environment:?} should be rejected"));
        assert_eq!(err.code(), "RENDER_INVALID_ENVIRONMENT");
    }
}

/// The environment-map fixtures in engine-cli's asset store: the day test
/// sky (sun at +X) and the dusk one (low orange sun at +Z), from
/// `tools/asset-gen/generate_test_sky.py`.
const DAY_SKY: &str = "fb265f059bc1b2c95cf5f7232dbfedfdbd0ea884d5a92019f9b05c24316863a4";
const DUSK_SKY: &str = "f3175792e14d98c801e79c4bff041ee16541825d9557518960accddf642a0ea6";

fn environment_map_assets() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../engine-cli/tests/fixtures/assets")
}

/// `map` faded toward `map_b` by `blend` (ADR-0040).
fn crossfade(map: &str, map_b: Option<&str>, blend: f32) -> EnvironmentSettings {
    EnvironmentSettings {
        map: Some(map.to_string()),
        map_b: map_b.map(str::to_string),
        map_b_intensity: 1.5,
        map_b_rotation: 45.0,
        map_blend: blend,
        ..EnvironmentSettings::default()
    }
}

/// A smooth metal sphere and a rough cube in front of the sky, so a frame
/// shows the skybox, specular reflections and diffuse lighting at once.
fn crossfade_world() -> hecs::World {
    let mut world = hecs::World::new();
    world.spawn(camera_at(Vec3::new(-2.5, 0.4, 0.6)));
    world.spawn((
        Transform::from_position(Vec3::new(0.0, 0.0, 0.3)),
        MeshRef {
            mesh: MeshKind::Sphere,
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
            color: [0.95, 0.95, 0.95],
            roughness: 0.1,
            metallic: 1.0,
            ..cube_at(Vec3::ZERO).2
        },
    ));
    world.spawn(cube_at(Vec3::new(0.3, -0.2, -0.8)));
    world
}

/// One context (`engine play`'s path) follows the environment crossfade
/// between frames: adding a second map, ramping the blend, swapping which
/// map is which, and dropping the second map again. Every frame is
/// byte-identical to a fresh context's render of the same settings, so
/// nothing stale from an earlier pair leaks through; and a second map at
/// blend 0 is byte-identical to having none.
#[test]
fn a_reused_context_follows_the_environment_crossfade_between_frames() {
    let assets_dir = environment_map_assets();
    let world = crossfade_world();
    let fresh = |environment: EnvironmentSettings| {
        render_scene(&world, 48, 48, &assets_dir, environment).unwrap()
    };
    let steps = [
        crossfade(DAY_SKY, None, 0.0),
        crossfade(DAY_SKY, Some(DUSK_SKY), 0.0),
        crossfade(DAY_SKY, Some(DUSK_SKY), 0.5),
        crossfade(DAY_SKY, Some(DUSK_SKY), 1.0),
        crossfade(DUSK_SKY, Some(DAY_SKY), 0.5),
        crossfade(DAY_SKY, None, 0.0),
        crossfade(DAY_SKY, Some(DUSK_SKY), 0.5),
    ];
    let expected: Vec<_> = steps.iter().cloned().map(fresh).collect();
    assert_eq!(
        expected[0], expected[1],
        "a second map at blend 0 must not change the frame"
    );
    assert_ne!(expected[0], expected[2], "blend 0.5 must change the frame");
    assert_ne!(expected[2], expected[3], "blend 1 must differ from 0.5");
    assert_ne!(expected[2], expected[4], "swapping the maps must matter");

    let mut ctx = RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap();
    for (i, (environment, expected)) in steps.iter().zip(&expected).enumerate() {
        let frame =
            render_scene_with_context(&mut ctx, &world, 48, 48, &assets_dir, environment.clone())
                .unwrap();
        assert_eq!(
            frame.as_raw(),
            expected.as_raw(),
            "step {i} ({environment:?}) differs from a fresh context's render"
        );
    }
}

/// A camera looking at the day test sky's sun (+X, 25° up), with a
/// shadow-casting sun `Light` whose sun is `toward`.
fn sun_world(toward: Vec3) -> hecs::World {
    let mut world = hecs::World::new();
    let up = 25f32.to_radians();
    world.spawn(camera_at(-Vec3::new(up.cos(), up.sin(), 0.0)));
    world.spawn((
        Transform::default(),
        Light {
            kind: LightKind::Directional { direction: -toward },
            color: [1.0, 0.9, 0.8],
            intensity: 3.0,
            casts_shadow: true,
        },
    ));
    world
}

/// One context follows the sun between frames (ADR-0042): the sky
/// equirect is cached by its map *and* its clamp, so raising the clamp
/// brings the map's sun back and lowering it takes it out again, and the
/// disc follows the light and its size. Every frame is byte-identical to
/// a fresh context's.
#[test]
fn a_reused_context_follows_the_sun_between_frames() {
    let assets_dir = environment_map_assets();
    let up = 25f32.to_radians();
    let at_map_sun = Vec3::new(up.cos(), up.sin(), 0.0);
    let aside = Vec3::new(up.cos(), up.sin() + 0.1, 0.1).normalize();
    let day = |clamp: f32, size: f32| EnvironmentSettings {
        map: Some(DAY_SKY.to_string()),
        map_lighting_clamp: clamp,
        sun_disc_size: size,
        ..EnvironmentSettings::default()
    };
    let steps = [
        (sun_world(aside), day(16.0, 0.53)),
        (sun_world(aside), day(100.0, 0.53)),
        (sun_world(aside), day(16.0, 0.53)),
        (sun_world(aside), day(16.0, 0.0)),
        (sun_world(at_map_sun), day(16.0, 2.0)),
    ];
    let expected: Vec<_> = steps
        .iter()
        .map(|(world, environment)| {
            render_scene(world, 48, 48, &assets_dir, environment.clone()).unwrap()
        })
        .collect();
    assert_ne!(
        expected[0], expected[1],
        "the map's sun shows above the clamp"
    );
    assert_eq!(expected[0], expected[2]);
    assert_ne!(expected[0], expected[3], "size 0 drops the disc");
    assert_ne!(expected[3], expected[4], "the disc follows the light");

    let mut ctx = RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap();
    for (i, ((world, environment), expected)) in steps.iter().zip(&expected).enumerate() {
        let frame =
            render_scene_with_context(&mut ctx, world, 48, 48, &assets_dir, environment.clone())
                .unwrap();
        assert_eq!(
            frame.as_raw(),
            expected.as_raw(),
            "step {i} ({environment:?}) differs from a fresh context's render"
        );
    }
}

/// Sun-disc settings that can't be honored fail loudly (ADR-0042), every
/// frame, since a system can write them.
#[test]
fn an_invalid_sun_disc_is_a_structured_error() {
    let assets_dir = environment_map_assets();
    let world = sun_world(Vec3::Y);
    let day = EnvironmentSettings {
        map: Some(DAY_SKY.to_string()),
        ..EnvironmentSettings::default()
    };
    let cases = [
        (
            EnvironmentSettings {
                sun_disc_size: f32::NAN,
                ..day.clone()
            },
            "sun_disc_size",
        ),
        (
            EnvironmentSettings {
                sun_disc_size: -0.1,
                ..day.clone()
            },
            "sun_disc_size",
        ),
        (
            EnvironmentSettings {
                sun_disc_size: 90.5,
                ..day.clone()
            },
            "sun_disc_size",
        ),
        (
            EnvironmentSettings {
                sun_disc_intensity: -1.0,
                ..day.clone()
            },
            "sun_disc_intensity",
        ),
        (
            EnvironmentSettings {
                sun_disc_intensity: f32::INFINITY,
                ..day.clone()
            },
            "sun_disc_intensity",
        ),
    ];
    for (environment, key) in cases {
        let err = render_scene(&world, 16, 16, &assets_dir, environment.clone()).unwrap_err();
        assert_eq!(err.code(), "RENDER_INVALID_ENVIRONMENT", "{environment:?}");
        assert!(err.to_string().contains(key), "{err}");
    }
    for size in [0.0, 90.0] {
        let environment = EnvironmentSettings {
            sun_disc_size: size,
            ..day.clone()
        };
        render_scene(&world, 16, 16, &assets_dir, environment).unwrap();
    }
}

/// `tools/asset-gen/generate_test_sky.py --puresky`: the day test sky with
/// no ground, its gradient mirrored below the horizon.
const PURESKY: &str = "f50b1e8caba5ddf1a7eae37e7056d71cd17e4d5c4177da064e207237f787e373";

/// The ground-free sky, with a ground of `albedo` standing in below the
/// horizon (ADR-0045), crossfaded toward the dusk sky by `blend`.
fn grounded(albedo: Option<[f32; 3]>, blend: f32) -> EnvironmentSettings {
    EnvironmentSettings {
        ground_albedo: albedo,
        ..crossfade(PURESKY, (blend > 0.0).then_some(DUSK_SKY), blend)
    }
}

/// One context follows the ground between frames (ADR-0045): turning it on
/// re-prefilters each map with its lower half zeroed, changing the albedo
/// or the sun only changes a uniform, the crossfade's second map is
/// zeroed too, and turning it off restores the map's own lower half. Every
/// frame is byte-identical to a fresh context's.
#[test]
fn a_reused_context_follows_the_ground_between_frames() {
    let assets_dir = environment_map_assets();
    let brown = Some([0.3, 0.2, 0.12]);
    let mut lit = crossfade_world();
    lit.spawn((
        Transform::default(),
        Light {
            kind: LightKind::Directional {
                direction: Vec3::new(-0.9, -0.42, 0.0),
            },
            color: [1.0, 0.95, 0.9],
            intensity: 3.0,
            casts_shadow: true,
        },
    ));
    let mut dim = crossfade_world();
    dim.spawn((
        Transform::default(),
        Light {
            kind: LightKind::Directional {
                direction: Vec3::new(-0.9, -0.42, 0.0),
            },
            color: [1.0, 0.95, 0.9],
            intensity: 0.3,
            casts_shadow: true,
        },
    ));
    let steps = [
        (&lit, grounded(None, 0.0)),
        (&lit, grounded(brown, 0.0)),
        (&lit, grounded(Some([0.1, 0.1, 0.1]), 0.0)),
        (&dim, grounded(Some([0.1, 0.1, 0.1]), 0.0)),
        (&dim, grounded(Some([0.1, 0.1, 0.1]), 0.5)),
        (&lit, grounded(None, 0.5)),
        (&lit, grounded(None, 0.0)),
        (&lit, grounded(brown, 0.0)),
    ];
    let expected: Vec<_> = steps
        .iter()
        .map(|(world, environment)| {
            render_scene(world, 48, 48, &assets_dir, environment.clone()).unwrap()
        })
        .collect();
    assert_ne!(expected[0], expected[1], "a ground changes the lighting");
    assert_ne!(expected[1], expected[2], "the albedo matters");
    assert_ne!(expected[2], expected[3], "the ground follows the sun");
    assert_ne!(expected[3], expected[4], "and the crossfade");
    assert_eq!(expected[0], expected[6]);
    assert_eq!(expected[1], expected[7]);

    let mut ctx = RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap();
    for (i, ((world, environment), expected)) in steps.iter().zip(&expected).enumerate() {
        let frame =
            render_scene_with_context(&mut ctx, world, 48, 48, &assets_dir, environment.clone())
                .unwrap();
        assert_eq!(
            frame.as_raw(),
            expected.as_raw(),
            "step {i} ({environment:?}) differs from a fresh context's render"
        );
    }
}

/// A ground that can't be honored fails loudly (ADR-0045), every frame,
/// since a system can write one: an albedo outside `[0, 1]` or non-finite,
/// and a ground with no map (the fallback has its own `ground_color`).
#[test]
fn an_invalid_ground_is_a_structured_error() {
    let assets_dir = environment_map_assets();
    let world = crossfade_world();
    let cases = [
        grounded(Some([1.01, 0.2, 0.1]), 0.0),
        grounded(Some([0.3, -0.01, 0.1]), 0.0),
        grounded(Some([0.3, 0.2, f32::NAN]), 0.0),
        grounded(Some([f32::INFINITY, 0.2, 0.1]), 0.0),
        EnvironmentSettings {
            ground_albedo: Some([0.3, 0.2, 0.1]),
            ..EnvironmentSettings::default()
        },
    ];
    for environment in cases {
        let err = render_scene(&world, 16, 16, &assets_dir, environment.clone()).unwrap_err();
        assert_eq!(err.code(), "RENDER_INVALID_ENVIRONMENT", "{environment:?}");
        assert!(err.to_string().contains("ground_albedo"), "{err}");
    }
    for albedo in [[0.0; 3], [1.0; 3]] {
        render_scene(&world, 16, 16, &assets_dir, grounded(Some(albedo), 0.0)).unwrap();
    }
}

/// Crossfade settings that can't be honored fail loudly (ADR-0040): a
/// blend outside `[0, 1]` or non-finite, a blend above 0 with nothing to
/// fade toward, a second map without a first, and bad `map_b_*` values.
/// Programmatic worlds (a system writing `EnvironmentSettings`) bypass the
/// scene file's load-time checks, so the renderer checks every frame.
#[test]
fn an_invalid_environment_crossfade_is_a_structured_error() {
    let assets_dir = environment_map_assets();
    let world = crossfade_world();
    let both = |blend| crossfade(DAY_SKY, Some(DUSK_SKY), blend);
    let cases = [
        (both(f32::NAN), "map_blend"),
        (both(f32::INFINITY), "map_blend"),
        (both(-0.01), "map_blend"),
        (both(1.01), "map_blend"),
        (crossfade(DAY_SKY, None, 0.5), "map_b"),
        (
            EnvironmentSettings {
                map: None,
                ..both(0.0)
            },
            "map_b",
        ),
        (
            EnvironmentSettings {
                map_b_intensity: -1.0,
                ..both(0.5)
            },
            "map_b_intensity",
        ),
        (
            EnvironmentSettings {
                map_b_rotation: f32::NAN,
                ..both(0.5)
            },
            "map_b_rotation",
        ),
        (
            EnvironmentSettings {
                map_b_lighting_clamp: 0.0,
                ..both(0.5)
            },
            "map_b_lighting_clamp",
        ),
    ];
    for (environment, key) in cases {
        let err = render_scene(&world, 16, 16, &assets_dir, environment.clone())
            .expect_err(&format!("{environment:?} should be rejected"));
        assert_eq!(err.code(), "RENDER_INVALID_ENVIRONMENT", "{environment:?}");
        assert!(
            err.to_string().contains(key),
            "the error should name `{key}`: {err}"
        );
    }
    for blend in [0.0, 1.0] {
        render_scene(&world, 16, 16, &assets_dir, both(blend)).unwrap();
    }
}

/// ADR-0049: `uv_rotation` must be finite. Scene files can't spell NaN or
/// infinity, so this guards worlds built in Rust or written by scripts.
#[test]
fn an_invalid_uv_rotation_is_a_structured_error() {
    for uv_rotation in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let mut world = hecs::World::new();
        world.spawn(camera_at(Vec3::new(2.0, 2.0, 4.0)));
        let (transform, mesh, material) = cube_at(Vec3::ZERO);
        world.spawn((
            transform,
            mesh,
            Material {
                uv_rotation,
                ..material
            },
        ));
        let assets_dir = scratch_assets_dir();
        let err =
            render_scene(&world, 16, 16, &assets_dir, EnvironmentSettings::default()).unwrap_err();
        assert_eq!(err.code(), "RENDER_INVALID_MATERIAL", "{uv_rotation}");
        assert!(err.to_string().contains("uv_rotation"), "{err}");
    }
}

/// ADR-0049: one context (`engine play`'s path) follows `double_sided`
/// and `uv_rotation` between frames, building the unculled pipelines on
/// first use: each frame is byte-identical to a fresh context's, and
/// switching both back returns the first frame exactly. A closed cube
/// looks the same double-sided (its back faces are hidden by depth), so
/// the steps use a cutout whose holes show the cube's inside.
#[test]
fn a_reused_context_follows_double_sided_and_uv_rotation_between_frames() {
    let mut ctx = RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap();
    let assets_dir = scratch_assets_dir();
    let ramp = store_alpha_ramp(&assets_dir);
    let (_, _, plain) = cube_at(Vec3::ZERO);
    let material = |double_sided, uv_rotation| Material {
        texture: Some(ramp.clone()),
        alpha_mode: AlphaMode::Mask,
        double_sided,
        uv_rotation,
        ..plain.clone()
    };
    let steps = [
        material(false, 0.0),
        material(true, 0.0),
        material(true, 0.7),
        material(false, 0.7),
        material(false, 0.0),
    ];
    let mut frames = Vec::new();
    for step in &steps {
        let world = alpha_cube_world(Some(step.clone()));
        let reused = render_scene_with_context(
            &mut ctx,
            &world,
            48,
            48,
            &assets_dir,
            EnvironmentSettings::default(),
        )
        .unwrap();
        let fresh =
            render_scene(&world, 48, 48, &assets_dir, EnvironmentSettings::default()).unwrap();
        assert_eq!(
            differing_pixels(&reused, &fresh),
            0,
            "double_sided {}, uv_rotation {}",
            step.double_sided,
            step.uv_rotation
        );
        frames.push(reused);
    }
    for (i, a) in frames.iter().enumerate().take(4) {
        for b in &frames[i + 1..4] {
            assert!(differing_pixels(a, b) > 0, "every step changes the frame");
        }
    }
    assert_eq!(differing_pixels(&frames[0], &frames[4]), 0);
    std::fs::remove_dir_all(&assets_dir).ok();
}

/// ADR-0085: a cutout drawn depth first, then shaded where it's in front,
/// draws what it draws shaded as it's drawn, holes and all, double-sided
/// or not: a few samples at most where shading's derivatives differ
/// along a cutout edge.
#[test]
fn a_cutout_drawn_depth_first_draws_what_it_draws_without() {
    let assets_dir = scratch_assets_dir();
    let ramp = store_alpha_ramp(&assets_dir);
    let (_, _, plain) = cube_at(Vec3::ZERO);
    for double_sided in [false, true] {
        let world = alpha_cube_world(Some(Material {
            texture: Some(ramp.clone()),
            alpha_mode: AlphaMode::Mask,
            double_sided,
            ..plain.clone()
        }));
        let render = |prepass: bool| {
            let mut ctx = RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap();
            ctx.set_depth_prepass(prepass);
            render_scene_with_context(
                &mut ctx,
                &world,
                48,
                48,
                &assets_dir,
                EnvironmentSettings::default(),
            )
            .unwrap()
        };
        let (with, without) = (render(true), render(false));
        let differing = differing_pixels(&with, &without);
        assert!(
            differing <= 4,
            "double_sided {double_sided}: {differing} pixels"
        );
    }
    std::fs::remove_dir_all(&assets_dir).ok();
}

/// A cube over a floor, lit by a spot (and, with `sun`, a shadow-casting
/// sun too); `spot_shadow` switches the spot's `casts_shadow`, and
/// `point_shadow` adds a shadow-casting point light (six more views).
fn local_shadow_world(spot_shadow: bool, point_shadow: bool, sun: bool) -> hecs::World {
    let mut world = hecs::World::new();
    world.spawn(camera_at(Vec3::new(2.0, 3.0, 3.5)));
    let (_, _, plain) = cube_at(Vec3::ZERO);
    world.spawn((
        Transform {
            position: Vec3::new(0.0, -0.5, 0.0),
            scale: Vec3::new(1.5, 1.0, 1.5),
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
        Material {
            color: [0.7, 0.7, 0.7],
            ..plain
        },
    ));
    world.spawn(cube_at(Vec3::ZERO));
    world.spawn((
        Transform::from_position(Vec3::new(-0.8, 1.5, 0.6)),
        Light {
            kind: LightKind::Spot {
                direction: Vec3::new(0.8, -1.5, -0.6),
                range: 8.0,
                inner_cone_degrees: 20.0,
                outer_cone_degrees: 40.0,
            },
            color: [1.0, 0.9, 0.8],
            intensity: 6.0,
            casts_shadow: spot_shadow,
        },
    ));
    world.spawn((
        Transform::from_position(Vec3::new(1.2, 1.2, -1.0)),
        Light {
            kind: LightKind::Point { range: 6.0 },
            color: [0.6, 0.7, 1.0],
            intensity: 2.0,
            casts_shadow: point_shadow,
        },
    ));
    world.spawn((
        Transform::default(),
        Light {
            kind: LightKind::Directional {
                direction: Vec3::new(0.3, -1.0, 0.2),
            },
            color: [1.0, 1.0, 1.0],
            intensity: if sun { 0.5 } else { 0.0 },
            casts_shadow: sun,
        },
    ));
    world
}

/// ADR-0051: the local shadow maps are allocated on first use and grown
/// when a frame needs more views, which rebuilds the lighting bind group.
/// A reused context that goes from no local shadows to one spot's, to a
/// spot's and a point light's, and back, draws each frame exactly as a
/// fresh context does, and the shadows change the frame.
#[test]
fn a_reused_context_follows_local_shadow_casters_between_frames() {
    let mut ctx = RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap();
    let assets_dir = scratch_assets_dir();
    let cases = [
        (false, false, true),
        (true, false, true),
        (true, true, false),
        (false, false, true),
        (true, false, true),
    ];
    let mut frames = Vec::new();
    for (spot, point, sun) in cases {
        let world = local_shadow_world(spot, point, sun);
        let reused = render_scene_with_context(
            &mut ctx,
            &world,
            64,
            64,
            &assets_dir,
            EnvironmentSettings::default(),
        )
        .unwrap();
        let fresh =
            render_scene(&world, 64, 64, &assets_dir, EnvironmentSettings::default()).unwrap();
        assert_eq!(
            reused.as_raw(),
            fresh.as_raw(),
            "spot {spot}, point {point}, sun {sun}"
        );
        frames.push(reused);
    }
    assert!(
        differing_pixels(&frames[0], &frames[1]) > 20,
        "the spot's shadow should show"
    );
    assert!(differing_pixels(&frames[1], &frames[2]) > 20);
}

/// ADR-0052: the sun's cascades are refitted to the camera every frame. A
/// reused context that follows the camera as it walks and turns, has its
/// shadow distance pulled in, and loses and regains its shadow-casting
/// sun, draws each frame exactly as a fresh context does, and the
/// cascades' shadows change the frame.
#[test]
fn a_reused_context_follows_the_sun_cascades_between_frames() {
    let world_for = |camera: Vec3, target: Vec3, shadow_distance: f32, sun: bool| {
        let mut world = local_shadow_world(false, false, sun);
        for (_, (transform, cam)) in world.query_mut::<(&mut Transform, &mut Camera)>() {
            transform.position = camera;
            cam.target = target;
            cam.shadow_distance = shadow_distance;
        }
        world
    };
    let mut ctx = RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap();
    let assets_dir = scratch_assets_dir();
    let cases = [
        (Vec3::new(2.0, 3.0, 3.5), Vec3::ZERO, 100.0, true),
        (
            Vec3::new(2.4, 2.6, 2.9),
            Vec3::new(0.3, 0.0, -0.2),
            100.0,
            true,
        ),
        (
            Vec3::new(2.4, 2.6, 2.9),
            Vec3::new(0.3, 0.0, -0.2),
            2.0,
            true,
        ),
        (Vec3::new(2.0, 3.0, 3.5), Vec3::ZERO, 100.0, false),
        (Vec3::new(2.0, 3.0, 3.5), Vec3::ZERO, 100.0, true),
    ];
    let mut frames = Vec::new();
    for (camera, target, distance, sun) in cases {
        let world = world_for(camera, target, distance, sun);
        let reused = render_scene_with_context(
            &mut ctx,
            &world,
            64,
            64,
            &assets_dir,
            EnvironmentSettings::default(),
        )
        .unwrap();
        let fresh =
            render_scene(&world, 64, 64, &assets_dir, EnvironmentSettings::default()).unwrap();
        assert_eq!(
            reused.as_raw(),
            fresh.as_raw(),
            "camera {camera}, shadow distance {distance}, sun {sun}"
        );
        frames.push(reused);
    }
    assert_eq!(differing_pixels(&frames[0], &frames[4]), 0);
    assert!(
        differing_pixels(&frames[1], &frames[2]) > 20,
        "a 2 m shadow distance should drop the cube's shadow"
    );
    assert!(differing_pixels(&frames[3], &frames[4]) > 20);
}

/// A camera looking straight down (or up) has a view parallel to `Y`: its
/// up falls back to `X` instead of making a NaN view and a blank frame.
#[test]
fn a_top_down_camera_sees_what_is_below_it() {
    for (eye, target) in [
        (Vec3::new(0.0, 5.0, 0.0), Vec3::ZERO),
        (Vec3::new(0.0, -5.0, 0.0), Vec3::ZERO),
    ] {
        let mut world = overexposed_cube_world(0.0, Tonemap::Agx);
        for (_, camera) in world.query_mut::<&mut Camera>() {
            camera.target = target;
        }
        for (_, (t, _)) in world.query_mut::<(&mut Transform, &Camera)>() {
            t.position = eye;
        }
        let image = render_rgba(&world);
        let blank = render_rgba(&{
            let mut w = hecs::World::new();
            w.spawn((
                Transform::from_position(eye),
                Camera {
                    target,
                    ..camera_at(eye).1
                },
            ));
            w
        });
        assert!(image != blank, "the cube from {eye} isn't drawn");
    }
}

/// A camera that can't make a view is a structured error naming it.
#[test]
fn an_invalid_camera_is_a_structured_error() {
    type Change = fn(&mut Transform, &mut Camera);
    let cases: [(&str, Change); 8] = [
        ("target at position", |t, c| c.target = t.position),
        ("NaN target", |_, c| c.target.x = f32::NAN),
        ("infinite position", |t, _| t.position.y = f32::INFINITY),
        ("zero near", |_, c| c.near = 0.0),
        ("far at near", |_, c| c.far = c.near),
        ("infinite far", |_, c| c.far = f32::INFINITY),
        ("zero fov", |_, c| c.fov_y_degrees = 0.0),
        ("180 fov", |_, c| c.fov_y_degrees = 180.0),
    ];
    for (case, change) in cases {
        let mut world = hecs::World::new();
        let (mut transform, mut camera) = camera_at(Vec3::new(2.0, 2.0, 4.0));
        change(&mut transform, &mut camera);
        let entity = world.spawn((transform, camera));
        world.spawn(cube_at(Vec3::ZERO));
        let assets_dir = scratch_assets_dir();
        let err =
            render_scene(&world, 16, 16, &assets_dir, EnvironmentSettings::default()).unwrap_err();
        assert_eq!(err.code(), "RENDER_INVALID_CAMERA", "{case}: {err}");
        assert!(
            err.to_string().contains(&format!("{entity:?}")),
            "{case}: {err}"
        );
    }
}

/// A material factor that isn't finite would poison shading: a structured
/// error, not NaN pixels. No range is imposed beyond finiteness.
#[test]
fn a_non_finite_material_factor_is_a_structured_error() {
    type Change = fn(&mut Material);
    let cases: [(&str, Change); 4] = [
        ("color", |m| m.color[1] = f32::NAN),
        ("roughness", |m| m.roughness = f32::INFINITY),
        ("metallic", |m| m.metallic = f32::NAN),
        ("normal_scale", |m| m.normal_scale = f32::NEG_INFINITY),
    ];
    for (field, change) in cases {
        let mut world = hecs::World::new();
        world.spawn(camera_at(Vec3::new(2.0, 2.0, 4.0)));
        let (transform, mesh, mut material) = cube_at(Vec3::ZERO);
        change(&mut material);
        world.spawn((transform, mesh, material));
        let assets_dir = scratch_assets_dir();
        let err =
            render_scene(&world, 16, 16, &assets_dir, EnvironmentSettings::default()).unwrap_err();
        assert_eq!(err.code(), "RENDER_INVALID_MATERIAL", "{field}: {err}");
        assert!(err.to_string().contains(field), "{field}: {err}");
    }
}

/// A drawn mesh with a non-finite `Transform` has NaN bounds, which every
/// view would cull without a word: a structured error naming it instead.
#[test]
fn a_non_finite_mesh_transform_is_a_structured_error() {
    let cases: [fn(&mut Transform); 3] = [
        |t| t.position.x = f32::NAN,
        |t| t.rotation.w = f32::INFINITY,
        |t| t.scale.z = f32::NAN,
    ];
    for change in cases {
        let mut world = hecs::World::new();
        world.spawn(camera_at(Vec3::new(2.0, 2.0, 4.0)));
        let (mut transform, mesh, material) = cube_at(Vec3::ZERO);
        change(&mut transform);
        let entity = world.spawn((transform, mesh, material));
        let assets_dir = scratch_assets_dir();
        let err =
            render_scene(&world, 16, 16, &assets_dir, EnvironmentSettings::default()).unwrap_err();
        assert_eq!(
            err.code(),
            "RENDER_INVALID_TRANSFORM",
            "{transform:?}: {err}"
        );
        assert!(err.to_string().contains(&format!("{entity:?}")), "{err}");
    }
}

/// A texture wider than the device's largest texture (8,192 with the
/// default limits) is a structured asset error naming it, not a wgpu panic.
#[test]
fn a_texture_too_large_for_the_gpu_is_a_structured_error() {
    let assets_dir = scratch_assets_dir();
    let store = engine_assets::AssetStore::new(&assets_dir);
    let wide = image::RgbaImage::from_pixel(8193, 1, image::Rgba([255, 255, 255, 255]));
    let mut bytes = Vec::new();
    wide.write_to(
        &mut std::io::Cursor::new(&mut bytes),
        image::ImageFormat::Png,
    )
    .unwrap();
    let hash = store.put(&bytes).unwrap();
    let mut world = hecs::World::new();
    world.spawn(camera_at(Vec3::new(2.0, 2.0, 4.0)));
    let (transform, mesh, material) = cube_at(Vec3::ZERO);
    world.spawn((
        transform,
        mesh,
        Material {
            texture: Some(hash.clone()),
            ..material
        },
    ));
    let err =
        render_scene(&world, 16, 16, &assets_dir, EnvironmentSettings::default()).unwrap_err();
    assert_eq!(err.code(), "RENDER_ASSET_ERROR", "{err}");
    assert!(err.to_string().contains(&hash), "{err}");
    assert!(err.to_string().contains("8193x1"), "{err}");
    std::fs::remove_dir_all(&assets_dir).ok();
}
