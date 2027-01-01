//! Ambient occlusion (ADR-0105): the environment's light is darker where
//! surfaces in view hide the sky from each other, and nothing else is: not
//! an open floor, the sky, a wall behind a thing in front of it, the sun's
//! light or a glow. Off by default, byte for byte; bad values fail; a
//! reused context follows it.

use std::path::Path;

use engine_core::Transform;
use engine_render::{
    render_scene, render_scene_with_context, AlphaMode, AmbientOcclusion, AmbientOcclusionQuality,
    Camera, EnvironmentSettings, Haze, HazeColor, Light, LightKind, Material, MeshKind, MeshRef,
    RenderContext, Tonemap,
};
use glam::{Vec2, Vec3};

const SIZE: u32 = 160;
const EYE: Vec3 = Vec3::new(0.0, 2.0, 5.0);
const TARGET: Vec3 = Vec3::new(0.0, 0.3, 0.0);

fn camera(msaa: u32) -> (Transform, Camera) {
    (
        Transform::from_position(EYE),
        Camera {
            target: TARGET,
            fov_y_degrees: 45.0,
            near: 0.1,
            far: 200.0,
            exposure: 0.0,
            // A pixel is its radiance, clamped and sRGB-encoded.
            tonemap: Tonemap::None,
            msaa,
            bloom: 0.0,
            shadow_distance: 50.0,
            view_model_fov_y_degrees: None,
        },
    )
}

/// The pixel `point` is drawn at.
fn pixel(point: Vec3) -> (u32, u32) {
    let ahead = (TARGET - EYE).normalize();
    let right = ahead.cross(Vec3::Y).normalize();
    let up = right.cross(ahead);
    let to = point - EYE;
    let scale = 1.0 / (22.5f32.to_radians().tan() * to.dot(ahead));
    let ndc = Vec2::new(to.dot(right), -to.dot(up)) * scale;
    let at = (ndc * 0.5 + 0.5) * SIZE as f32;
    (at.x as u32, at.y as u32)
}

fn at(image: &image::RgbaImage, point: Vec3) -> i32 {
    let (x, y) = pixel(point);
    i32::from(image.get_pixel(x, y).0[1])
}

fn block(position: Vec3, scale: Vec3, material: Material) -> (Transform, MeshRef, Material) {
    (
        Transform {
            position,
            scale,
            ..Transform::default()
        },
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
        material,
    )
}

fn matte(alpha_mode: AlphaMode) -> Material {
    Material {
        color: [0.8; 3],
        roughness: 1.0,
        alpha_mode,
        ..Material::default()
    }
}

fn sun(intensity: f32) -> (Transform, Light) {
    let kind = LightKind::Directional {
        direction: Vec3::new(-0.4, -1.0, -0.6),
    };
    (
        Transform::default(),
        Light {
            kind,
            color: [1.0; 3],
            intensity,
            casts_shadow: true,
        },
    )
}

/// A metre cube standing on a wide floor whose top is y = 0.
fn cube_on_a_floor(sun_intensity: f32, msaa: u32, alpha_mode: AlphaMode) -> hecs::World {
    let mut world = hecs::World::new();
    world.spawn(camera(msaa));
    world.spawn(sun(sun_intensity));
    let floor = Vec3::new(60.0, 1.0, 60.0);
    world.spawn(block(Vec3::new(0.0, -0.5, 0.0), floor, matte(alpha_mode)));
    world.spawn(block(
        Vec3::new(0.0, 0.5, 0.0),
        Vec3::ONE,
        matte(alpha_mode),
    ));
    world
}

/// An even sky, as bright below as above: every open surface is the same.
fn even_sky(intensity: f32, ambient_occlusion: AmbientOcclusion) -> EnvironmentSettings {
    EnvironmentSettings {
        sky_color: [0.5; 3],
        ground_color: [0.5; 3],
        intensity,
        ambient_occlusion,
        ..EnvironmentSettings::default()
    }
}

fn on(strength: f32) -> AmbientOcclusion {
    AmbientOcclusion {
        strength,
        ..AmbientOcclusion::OFF
    }
}

fn render(world: &hecs::World, environment: EnvironmentSettings) -> image::RgbaImage {
    render_scene(world, SIZE, SIZE, Path::new("unused"), environment).unwrap()
}

/// On the floor 4 cm from the cube's front, and on the cube's front 4 cm up.
const CREASE: [Vec3; 2] = [Vec3::new(0.1, 0.0, 0.54), Vec3::new(0.1, 0.04, 0.5)];
/// On the floor two metres from it, and in the middle of its top.
const OPEN: [Vec3; 3] = [
    Vec3::new(-1.2, 0.0, 2.0),
    Vec3::new(1.4, 0.0, 1.5),
    Vec3::new(0.0, 1.0, 0.0),
];

#[test]
fn creases_darken_and_open_surfaces_and_the_sky_dont() {
    for msaa in [1, 4] {
        for alpha_mode in [AlphaMode::Opaque, AlphaMode::Mask] {
            let world = cube_on_a_floor(0.0, msaa, alpha_mode);
            let off = render(&world, even_sky(0.8, AmbientOcclusion::OFF));
            for quality in [
                AmbientOcclusionQuality::Low,
                AmbientOcclusionQuality::Medium,
                AmbientOcclusionQuality::High,
            ] {
                let case = format!("{msaa}x {alpha_mode:?} {quality:?}");
                let ao = AmbientOcclusion { quality, ..on(1.0) };
                let ao = render(&world, even_sky(0.8, ao));
                for p in CREASE {
                    let (before, after) = (at(&off, p), at(&ao, p));
                    assert!(after < before - 12, "{case} {p}: {before} -> {after}");
                }
                for p in OPEN {
                    let (before, after) = (at(&off, p), at(&ao, p));
                    assert!(
                        (before - after).abs() <= 2,
                        "{case} {p}: {before} -> {after}"
                    );
                }
                assert_eq!(off.get_pixel(80, 2), ao.get_pixel(80, 2), "{case}: the sky");
            }
        }
    }
}

/// A see-through surface (ADR-0107) is drawn over the darkened scene: it
/// isn't darkened itself, and the crease behind it still is.
#[test]
fn a_see_through_surface_is_drawn_over_the_darkened_scene() {
    for msaa in [1, 4] {
        let blended = cube_on_a_floor(0.0, msaa, AlphaMode::Blend);
        let off = render(&blended, even_sky(0.8, AmbientOcclusion::OFF));
        assert!(off == render(&blended, even_sky(0.8, on(1.0))), "{msaa}x");

        // A black pane half covering the whole view leaves half of it.
        let mut world = cube_on_a_floor(0.0, msaa, AlphaMode::Opaque);
        let bare = render(&world, even_sky(0.8, on(1.0)));
        let pane = Material {
            color: [0.0; 3],
            alpha: 0.5,
            ior: 1.0,
            ..matte(AlphaMode::Blend)
        };
        let ahead = (TARGET - EYE).normalize();
        world.spawn(block(EYE + ahead, Vec3::new(4.0, 4.0, 0.01), pane));
        let through = render(&world, even_sky(0.8, on(1.0)));
        let linear = |v: i32| ((v as f32 / 255.0 + 0.055) / 1.055).powf(2.4);
        for p in CREASE {
            let (bare, through) = (linear(at(&bare, p)), linear(at(&through, p)));
            // Plus the little a rough surface reflects at a slant.
            assert!(
                (bare * 0.5 - 0.01..bare * 0.5 + 0.03).contains(&through),
                "{msaa}x {p}: {bare} -> {through}"
            );
        }
    }
}

/// Beside a wall as high as the radius is long a surface sees from half to
/// most of its sky; `strength`
/// is the power that share is raised to.
#[test]
fn strength_is_the_power_of_the_share_seen() {
    let world = cube_on_a_floor(0.0, 1, AlphaMode::Opaque);
    let linear = |ao| {
        let v = at(&render(&world, even_sky(0.8, ao)), CREASE[0]) as f32 / 255.0;
        ((v + 0.055) / 1.055).powf(2.4)
    };
    let open = linear(AmbientOcclusion::OFF);
    let one = linear(on(1.0)) / open;
    let two = linear(on(2.0)) / open;
    assert!((0.45..0.8).contains(&one), "{one}");
    assert!((two - one * one).abs() < 0.02, "{one} squared isn't {two}");
}

/// Lit by the sun alone, or by its own glow, a scene is exactly as it was:
/// contact shadows are the sky's.
#[test]
fn the_suns_light_and_a_glow_are_left_alone() {
    for msaa in [1, 4] {
        let mut world = cube_on_a_floor(3.0, msaa, AlphaMode::Opaque);
        let glow = Material {
            emissive: [0.4; 3],
            ..matte(AlphaMode::Opaque)
        };
        world.spawn(block(Vec3::new(1.0, 0.25, 0.3), Vec3::splat(0.5), glow));
        let off = render(&world, even_sky(0.0, AmbientOcclusion::OFF));
        let ao = render(&world, even_sky(0.0, on(4.0)));
        assert!(off == ao, "{msaa}x");
    }
}

/// A thing in front of a wall farther behind it than the radius leaves no
/// dark outline on it, nor the wall on the thing.
#[test]
fn nothing_crosses_a_silhouette() {
    let mut world = hecs::World::new();
    world.spawn(camera(1));
    world.spawn(sun(0.0));
    let wall = Vec3::new(60.0, 60.0, 0.1);
    world.spawn(block(
        Vec3::new(0.0, 0.0, -4.0),
        wall,
        matte(AlphaMode::Opaque),
    ));
    let post = Vec3::new(0.3, 3.0, 0.05);
    world.spawn(block(
        Vec3::new(0.0, 0.5, 1.0),
        post,
        matte(AlphaMode::Opaque),
    ));
    let off = render(&world, even_sky(0.8, AmbientOcclusion::OFF));
    let ao = render(&world, even_sky(0.8, on(1.0)));
    let worst = off
        .pixels()
        .zip(ao.pixels())
        .map(|(a, b)| a.0[1].abs_diff(b.0[1]))
        .max();
    assert!(worst.unwrap() <= 2, "{worst:?}");
}

/// Haze lies over the darkening, as over everything: behind a thick one
/// there is less of it.
#[test]
fn haze_covers_it() {
    let world = cube_on_a_floor(0.0, 4, AlphaMode::Opaque);
    let darkening = |density| {
        let environment = |ao| EnvironmentSettings {
            haze: Haze {
                density,
                color: HazeColor::Linear([0.3; 3]),
                ..Haze::OFF
            },
            ..even_sky(0.8, ao)
        };
        let off = render(&world, environment(AmbientOcclusion::OFF));
        at(&off, CREASE[0]) - at(&render(&world, environment(on(1.0))), CREASE[0])
    };
    let (clear, thick) = (darkening(0.0), darkening(0.4));
    assert!(
        clear > 12 && thick >= 0 && thick < clear / 2,
        "{clear} {thick}"
    );
}

#[test]
fn off_is_byte_for_byte_whatever_else_is_set_and_a_context_follows_it() {
    let world = cube_on_a_floor(2.0, 4, AlphaMode::Mask);
    let default = render(&world, even_sky(0.8, AmbientOcclusion::OFF));
    let unused = AmbientOcclusion {
        strength: 0.0,
        radius: 3.0,
        quality: AmbientOcclusionQuality::High,
    };
    assert!(render(&world, even_sky(0.8, unused)) == default);

    let mut context = RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap();
    let mut frame = |ao| {
        let assets = Path::new("unused");
        render_scene_with_context(&mut context, &world, SIZE, SIZE, assets, even_sky(0.8, ao))
            .unwrap()
    };
    assert!(frame(AmbientOcclusion::OFF) == default);
    let ao = frame(on(1.0));
    assert!(ao != default);
    assert!(frame(AmbientOcclusion::OFF) == default);
    assert!(frame(on(1.0)) == ao, "a second time isn't the first");
}

#[test]
fn a_frame_of_any_size_draws() {
    let world = cube_on_a_floor(1.0, 4, AlphaMode::Opaque);
    for (w, h) in [(1, 1), (3, 2), (17, 1), (15, 33)] {
        let image = render_scene(&world, w, h, Path::new("unused"), even_sky(0.8, on(1.0)));
        assert_eq!(image.unwrap().dimensions(), (w, h));
    }
}

#[test]
fn a_bad_value_is_a_structured_error() {
    let world = cube_on_a_floor(1.0, 4, AlphaMode::Opaque);
    for (strength, radius, field) in [
        (-1.0, 0.5, "ambient_occlusion.strength"),
        (f32::NAN, 0.5, "ambient_occlusion.strength"),
        (1.0, 0.0, "ambient_occlusion.radius"),
        (0.0, 100.0, "ambient_occlusion.radius"),
    ] {
        let ao = AmbientOcclusion {
            strength,
            radius,
            ..AmbientOcclusion::OFF
        };
        let error = render_scene(&world, 8, 8, Path::new("unused"), even_sky(0.8, ao)).unwrap_err();
        assert_eq!(error.code(), "RENDER_INVALID_ENVIRONMENT");
        assert!(error.to_string().contains(field), "{error}");
    }
}
