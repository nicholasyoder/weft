//! See-through surfaces (ADR-0107) and blended, soft and lit particles
//! (ADR-0108): drawn back to front over the finished opaque scene, bent and
//! tinted by what they're made of, and nothing at all to a frame without
//! them. Most scenes here are lit by nothing and made of things that glow,
//! so a pixel is the arithmetic of what's in front of it.

use std::path::Path;

use engine_core::Transform;
use engine_render::{
    render_scene, render_scene_with_context, AlphaMode, Camera, EnvironmentSettings, Light,
    LightKind, Material, MeshKind, MeshRef, ParticleBlend, ParticleEmitter, RenderContext,
    RenderError, Tonemap,
};
use glam::{Quat, Vec3};

const SIZE: u32 = 96;
/// The view is a right angle across: at `d` metres it's `2d` wide.
const FOV: f32 = 90.0;

/// A camera at the origin looking along -Z, whose pixels are radiance,
/// clamped and sRGB-encoded.
fn world(msaa: u32) -> hecs::World {
    let mut world = hecs::World::new();
    world.spawn((
        Transform::default(),
        Camera {
            target: Vec3::NEG_Z,
            fov_y_degrees: FOV,
            near: 0.1,
            far: 100.0,
            exposure: 0.0,
            tonemap: Tonemap::None,
            msaa,
            bloom: 0.0,
            shadow_distance: 50.0,
            view_model_fov_y_degrees: None,
        },
    ));
    // A scene without a light gets one of the engine's own.
    world.spawn((
        Transform::default(),
        Light {
            kind: LightKind::Directional {
                direction: Vec3::NEG_Y,
            },
            color: [1.0; 3],
            intensity: 0.0,
            casts_shadow: false,
        },
    ));
    world
}

/// No light but what things give off.
fn dark() -> EnvironmentSettings {
    sky(0.0)
}

/// The same light from everywhere.
fn sky(radiance: f32) -> EnvironmentSettings {
    EnvironmentSettings {
        sky_color: [radiance; 3],
        ground_color: [radiance; 3],
        intensity: 1.0,
        ..EnvironmentSettings::default()
    }
}

/// Gives off `emissive` and reflects nothing of its own.
fn glow(emissive: [f32; 3]) -> Material {
    Material {
        color: [0.0; 3],
        roughness: 1.0,
        emissive,
        ..Material::default()
    }
}

/// `glow`, covering `alpha` of what's behind it.
fn tinted(emissive: [f32; 3], alpha: f32) -> Material {
    Material {
        alpha_mode: AlphaMode::Blend,
        alpha,
        ..glow(emissive)
    }
}

/// Lets everything through, and bends nothing (`ior` 1 reflects nothing
/// either).
fn clear() -> Material {
    Material {
        color: [1.0; 3],
        roughness: 0.0,
        alpha_mode: AlphaMode::Blend,
        transmission: 1.0,
        ior: 1.0,
        ..Material::default()
    }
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

/// A sheet across the whole view, its face `distance` metres ahead.
fn sheet(distance: f32, material: Material) -> (Transform, MeshRef, Material) {
    let width = 4.0 * distance;
    block(
        Vec3::new(0.0, 0.0, -distance - 0.005),
        Vec3::new(width, width, 0.01),
        material,
    )
}

/// One still particle `distance` metres ahead.
fn puff(distance: f32, size: f32) -> (Transform, ParticleEmitter) {
    (
        Transform::from_position(Vec3::new(0.0, 0.0, -distance)),
        ParticleEmitter {
            size_start: size,
            size_end: size,
            color_start: [1.0; 3],
            color_end: [1.0; 3],
            blend: ParticleBlend::Alpha,
            age: 1.0,
            // The second is born long after the first is drawn.
            ..ParticleEmitter::new(0.01, 90.0)
        },
    )
}

fn try_render(
    world: &hecs::World,
    environment: EnvironmentSettings,
) -> Result<image::RgbaImage, RenderError> {
    render_scene(world, SIZE, SIZE, Path::new("unused"), environment)
}

fn render(world: &hecs::World, environment: EnvironmentSettings) -> image::RgbaImage {
    try_render(world, environment).unwrap()
}

fn linear(v: u8) -> f32 {
    let v = f32::from(v) / 255.0;
    if v <= 0.04045 {
        return v / 12.92;
    }
    ((v + 0.055) / 1.055).powf(2.4)
}

fn radiance(image: &image::RgbaImage, x: u32, y: u32) -> [f32; 3] {
    let p = image.get_pixel(x, y).0;
    [p[0], p[1], p[2]].map(linear)
}

fn center(image: &image::RgbaImage) -> [f32; 3] {
    radiance(image, SIZE / 2, SIZE / 2)
}

fn assert_close(got: [f32; 3], want: [f32; 3], tolerance: f32, case: &str) {
    for (g, w) in got.iter().zip(want) {
        assert!((g - w).abs() <= tolerance, "{case}: {got:?}, want {want:?}");
    }
}

/// `front` over `back`.
fn over(front: [f32; 3], alpha: f32, back: [f32; 3]) -> [f32; 3] {
    std::array::from_fn(|i| front[i] * alpha + back[i] * (1.0 - alpha))
}

#[test]
fn surfaces_blend_back_to_front_whatever_order_they_were_spawned_in() {
    let (wall, far, near) = ([0.0, 0.0, 0.8], [0.8, 0.0, 0.0], [0.0, 0.8, 0.0]);
    let want = over(near, 0.5, over(far, 0.25, wall));
    for gpu_culling in [true, false] {
        let mut ctx = RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap();
        ctx.set_gpu_culling(gpu_culling);
        for msaa in [1, 4] {
            for order in [[0, 1, 2], [2, 1, 0], [1, 2, 0]] {
                let mut world = world(msaa);
                for i in order {
                    world.spawn(match i {
                        0 => sheet(8.0, glow(wall)),
                        1 => sheet(6.0, tinted(far, 0.25)),
                        _ => sheet(3.0, tinted(near, 0.5)),
                    });
                }
                let image = render_scene_with_context(
                    &mut ctx,
                    &world,
                    SIZE,
                    SIZE,
                    Path::new("unused"),
                    dark(),
                )
                .unwrap();
                let case = format!("gpu culling {gpu_culling}, {msaa}x, {order:?}");
                assert_close(center(&image), want, 0.01, &case);
                let stats = ctx.last_stats();
                assert_eq!(stats.main.instances, 3, "{case}");
                assert_eq!(stats.main.views, 1, "{case}");
            }
        }
    }
}

#[test]
fn particles_take_their_place_among_surfaces() {
    let (wall, pane) = ([0.0, 0.0, 0.8], [0.0, 0.8, 0.0]);
    for (at, want) in [
        // White smoke, half covering at its middle, behind a pane, then
        // in front of it.
        (6.0, over(pane, 0.5, over([1.0; 3], 0.5, wall))),
        (2.0, over([1.0; 3], 0.5, over(pane, 0.5, wall))),
    ] {
        let mut world = world(4);
        let (transform, emitter) = puff(at, at * 2.0);
        world.spawn((
            transform,
            ParticleEmitter {
                opacity_start: 0.5,
                opacity_end: 0.5,
                ..emitter
            },
        ));
        world.spawn(sheet(4.0, tinted(pane, 0.5)));
        world.spawn(sheet(9.0, glow(wall)));
        let got = center(&render(&world, dark()));
        assert_close(got, want, 0.015, &format!("smoke at {at} m"));
    }
}

/// Additive particles behind glass are seen through it, and covered by it.
#[test]
fn an_additive_particle_behind_a_pane_is_covered_by_it() {
    let glowing = |pane: bool| {
        let mut world = world(4);
        let (transform, emitter) = puff(6.0, 12.0);
        world.spawn((
            transform,
            ParticleEmitter {
                blend: ParticleBlend::Additive,
                color_start: [0.6, 0.2, 0.1],
                color_end: [0.6, 0.2, 0.1],
                ..emitter
            },
        ));
        if pane {
            world.spawn(sheet(3.0, tinted([0.0; 3], 0.75)));
        }
        center(&render(&world, dark()))
    };
    let bare = glowing(false);
    assert!(bare[0] > 0.5, "{bare:?}");
    assert_close(glowing(true), bare.map(|c| c * 0.25), 0.01, "covered");
}

/// Edges are antialiased against what's behind: partly covered pixels
/// along a pane's tilted edge take shares of both.
#[test]
fn a_panes_edges_are_antialiased_over_the_scene() {
    let shades = |msaa| {
        let mut world = world(msaa);
        world.spawn(sheet(8.0, glow([0.1; 3])));
        let (mut transform, mesh, material) = block(
            Vec3::new(0.0, 0.0, -3.0),
            Vec3::new(2.0, 2.0, 0.01),
            tinted([0.9; 3], 1.0),
        );
        transform.rotation = Quat::from_rotation_z(0.2);
        world.spawn((transform, mesh, material));
        let image = render(&world, dark());
        let between = |p: &&image::Rgba<u8>| (0.12..0.85).contains(&linear(p.0[0]));
        image.pixels().filter(between).count()
    };
    assert_eq!(shades(1), 0);
    assert!(shades(4) > 40, "{}", shades(4));
}

/// What a 45-degree slab does to the view behind it: the same direction,
/// moved sideways by `thickness * sin(in - out) / cos(out)`.
#[test]
fn a_tilted_slab_shifts_what_is_behind_it() {
    // The first column of the middle row that's white: an edge at x = 0.
    let edge = |refraction: f32, ior: f32| {
        let mut world = world(1);
        world.spawn(block(
            Vec3::new(10.0, 0.0, -4.0),
            Vec3::new(20.0, 20.0, 0.01),
            glow([1.0; 3]),
        ));
        let (mut transform, mesh, material) = block(
            Vec3::new(0.0, 0.0, -2.0),
            Vec3::new(4.0, 4.0, 0.001),
            Material {
                thickness: 0.8,
                refraction,
                ior,
                ..clear()
            },
        );
        transform.rotation = Quat::from_rotation_y(45f32.to_radians());
        world.spawn((transform, mesh, material));
        let image = render(&world, dark());
        (0..SIZE)
            .find(|&x| radiance(&image, x, SIZE / 2)[0] > 0.5)
            .unwrap() as i32
    };
    assert_eq!(edge(1.0, 1.0), SIZE as i32 / 2, "nothing bends at ior 1");
    assert_eq!(edge(0.0, 1.5), SIZE as i32 / 2, "nor with refraction off");
    let (into, out) = (45f32.to_radians(), (45f32.to_radians().sin() / 1.5).asin());
    let sideways = 0.8 * (into - out).sin() / out.cos();
    // Seen from a slab two metres off, where a metre is a quarter of the
    // view; the far side of the slab is a little further still.
    let most = sideways * SIZE as f32 / 4.0;
    let moved = (edge(1.0, 1.5) - SIZE as i32 / 2).abs() as f32;
    assert!(
        (most * 0.6..most * 1.4).contains(&moved),
        "moved {moved} px, want about {most}"
    );
}

/// A bright bar in front of the glass isn't seen in it, however far the
/// view is bent: where the bent view lands on the bar it isn't bent.
#[test]
fn nothing_in_front_of_the_glass_leaks_into_it() {
    let red = |bar: bool, ior: f32| {
        let mut world = world(1);
        world.spawn(sheet(8.0, glow([0.0, 0.3, 0.0])));
        if bar {
            world.spawn(block(
                Vec3::new(0.0, 0.0, -1.5),
                Vec3::new(0.25, 6.0, 0.01),
                glow([1.0, 0.0, 0.0]),
            ));
        }
        let (mut transform, mesh, material) = block(
            Vec3::new(0.0, 0.0, -3.0),
            Vec3::new(8.0, 8.0, 0.001),
            Material {
                thickness: 1.0,
                ior,
                ..clear()
            },
        );
        transform.rotation = Quat::from_rotation_y(0.7);
        world.spawn((transform, mesh, material));
        let image = render(&world, dark());
        image.pixels().filter(|p| p.0[0] > 20).count()
    };
    let bare = red(true, 1.0);
    assert!(bare > 300, "the bar shows: {bare}");
    assert_eq!(red(false, 1.5), 0);
    assert_eq!(red(true, 1.5), bare, "and only the bar is red");
}

/// Beer-Lambert: a body without a thickness absorbs by how far behind its
/// surface the scene is, and a pane by its thickness.
#[test]
fn what_is_seen_through_is_absorbed_by_the_distance_through_it() {
    let (color, distance) = ([0.25, 0.5, 1.0], 2.0);
    let through = |depth: f32, thickness: f32| {
        let mut world = world(4);
        world.spawn(sheet(2.0 + depth, glow([0.8; 3])));
        world.spawn(sheet(
            2.0,
            Material {
                absorption_color: color,
                absorption_distance: distance,
                thickness,
                ..clear()
            },
        ));
        center(&render(&world, dark()))
    };
    let left = |metres: f32| color.map(|c: f32| 0.8 * c.powf(metres / distance));
    for depth in [0.25, 1.0, 2.0, 4.0] {
        let case = format!("{depth} m of it");
        assert_close(through(depth, 0.0), left(depth), 0.012, &case);
    }
    for thickness in [0.5, 2.0] {
        for depth in [1.0, 4.0] {
            let case = format!("a {thickness} m pane, {depth} m in front");
            assert_close(through(depth, thickness), left(thickness), 0.012, &case);
        }
    }
}

/// Clear glass reflects its surroundings: a few hundredths face on, far
/// more at a slant; water, of a lower index, less.
#[test]
fn a_clear_surface_reflects_more_at_a_slant() {
    let reflected = |ior: f32, degrees: f32| {
        let mut world = world(4);
        let (mut transform, mesh, material) = block(
            Vec3::new(0.0, 0.0, -2.0),
            Vec3::new(6.0, 6.0, 0.001),
            // Nothing gets through it, so all there is to see is reflected.
            Material {
                ior,
                thickness: 10.0,
                absorption_color: [0.0; 3],
                ..clear()
            },
        );
        transform.rotation = Quat::from_rotation_y(degrees.to_radians());
        world.spawn((transform, mesh, material));
        center(&render(&world, sky(1.0)))[0]
    };
    let face_on = reflected(1.5, 0.0);
    assert!((0.03..0.06).contains(&face_on), "{face_on}");
    let [slanted, grazing] = [60.0, 82.0].map(|d| reflected(1.5, d));
    assert!(slanted > face_on * 1.5, "{face_on} -> {slanted}");
    assert!(grazing > 0.3 && grazing > slanted * 2.0, "{grazing}");
    let water = reflected(1.33, 0.0);
    assert!((0.012..0.03).contains(&water), "{water}");
}

/// Two panes seen through each other: the near one's view has the far one
/// in it.
#[test]
fn clear_surfaces_are_seen_through_each_other() {
    let pane = |absorption_color| Material {
        thickness: 1.0,
        absorption_color,
        ..clear()
    };
    let mut world = world(4);
    world.spawn(sheet(8.0, glow([0.8; 3])));
    world.spawn(sheet(3.0, pane([0.5, 1.0, 1.0])));
    world.spawn(sheet(5.0, pane([1.0, 0.5, 1.0])));
    let got = center(&render(&world, dark()));
    assert_close(got, [0.4, 0.4, 0.8], 0.01, "both tints");
}

/// Nothing see-through in view, and the frame is the one without it, byte
/// for byte, whatever the sample count; nor is the pass run.
#[test]
fn a_frame_without_anything_see_through_is_untouched() {
    for msaa in [1, 4] {
        let scene = |behind: Option<Material>| {
            let mut world = world(msaa);
            world.spawn(block(
                Vec3::new(0.3, 0.2, -3.0),
                Vec3::ONE,
                Material::default(),
            ));
            let (transform, emitter) = puff(4.0, 2.0);
            world.spawn((
                transform,
                ParticleEmitter {
                    blend: ParticleBlend::Additive,
                    ..emitter
                },
            ));
            if let Some(material) = behind {
                world.spawn(block(Vec3::new(0.0, 0.0, 9.0), Vec3::ONE, material));
            }
            world
        };
        let mut ctx = RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap();
        let mut draw = |world: &hecs::World| {
            render_scene_with_context(&mut ctx, world, SIZE, SIZE, Path::new("unused"), sky(0.5))
                .map(|image| {
                    let gpu = ctx.last_timing().and_then(|t| t.gpu.clone());
                    (image, gpu.and_then(|g| g.see_through))
                })
                .unwrap()
        };
        let (without, _) = draw(&scene(None));
        let (with, pass) = draw(&scene(Some(clear())));
        assert!(without == with, "{msaa}x");
        assert_eq!(pass, None);
    }
}

/// Smoke fades out over `soft_distance` metres as it nears what's behind
/// it, and is cut off without.
#[test]
fn soft_particles_fade_toward_the_surface_behind_them() {
    let cover = |gap: f32, soft_distance: f32| {
        let mut world = world(4);
        let (transform, emitter) = puff(3.0, 6.0);
        world.spawn((
            transform,
            ParticleEmitter {
                soft_distance,
                ..emitter
            },
        ));
        world.spawn(sheet(3.0 + gap, glow([0.0; 3])));
        center(&render(&world, dark()))[0]
    };
    assert!(cover(0.05, 0.0) > 0.97);
    for (gap, want) in [(0.1, 0.1), (0.25, 0.25), (0.5, 0.5), (1.0, 1.0), (3.0, 1.0)] {
        let got = cover(gap, 1.0);
        assert!((got - want).abs() < 0.03, "{gap} m: {got}, want {want}");
    }
}

/// Lit smoke takes the light there is: brighter toward the sun, dark in
/// shadow, the environment's in any case; unlit smoke is its own color.
#[test]
fn lit_particles_take_the_suns_light_its_shadow_and_the_environments() {
    let smoke = |lit: bool, sun: Option<Vec3>, shaded: bool, radiance: f32| {
        let mut world = world(4);
        let (transform, emitter) = puff(4.0, 2.0);
        world.spawn((
            transform,
            ParticleEmitter {
                lit,
                color_start: [0.5; 3],
                color_end: [0.5; 3],
                ..emitter
            },
        ));
        if let Some(direction) = sun {
            world.spawn((
                Transform::default(),
                Light {
                    kind: LightKind::Directional { direction },
                    color: [1.0; 3],
                    intensity: 2.0,
                    casts_shadow: true,
                },
            ));
        }
        if shaded {
            // Overhead, out of view.
            world.spawn(block(
                Vec3::new(0.0, 8.0, -4.0),
                Vec3::new(6.0, 0.1, 6.0),
                glow([0.0; 3]),
            ));
        }
        center(&render(&world, sky(radiance)))[0]
    };
    let down = Some(Vec3::new(0.0, -1.0, 0.0));
    let (from_behind_us, from_ahead) = (Some(Vec3::NEG_Z), Some(Vec3::Z));
    assert!((smoke(false, None, false, 0.0) - 0.5).abs() < 0.02);
    assert!(smoke(true, None, false, 0.0) < 0.001, "no light");
    let environment = smoke(true, None, false, 0.6);
    assert!((environment - 0.3).abs() < 0.03, "{environment}");
    let front = smoke(true, from_behind_us, false, 0.0);
    let side = smoke(true, down, false, 0.0);
    let back = smoke(true, from_ahead, false, 0.0);
    assert!(
        front > side * 1.5 && side > back + 0.01,
        "{front} {side} {back}"
    );
    assert!(smoke(true, down, true, 0.0) < side * 0.05, "in shadow");
    assert_eq!(
        smoke(false, down, false, 0.0),
        smoke(false, None, false, 0.0)
    );
}

/// A reused context follows what's see-through as it comes, goes and
/// changes, drawing each frame as a fresh one does.
#[test]
fn a_reused_context_draws_what_a_fresh_one_does() {
    let scene = |pane: Option<Material>, smoke: Option<f32>| {
        let mut world = world(4);
        world.spawn(sheet(8.0, glow([0.2, 0.4, 0.6])));
        world.spawn(block(
            Vec3::new(0.5, 0.0, -5.0),
            Vec3::ONE,
            glow([0.9, 0.5, 0.1]),
        ));
        if let Some(material) = pane {
            world.spawn(block(
                Vec3::new(0.0, 0.0, -3.0),
                Vec3::new(3.0, 2.0, 0.2),
                material,
            ));
        }
        if let Some(soft_distance) = smoke {
            let (transform, emitter) = puff(4.5, 3.0);
            world.spawn((
                transform,
                ParticleEmitter {
                    soft_distance,
                    ..emitter
                },
            ));
        }
        world
    };
    let glass = Material {
        thickness: 0.2,
        ior: 1.5,
        ..clear()
    };
    let steps = [
        scene(None, None),
        scene(Some(tinted([0.1; 3], 0.5)), None),
        scene(Some(glass.clone()), None),
        scene(Some(glass), Some(0.5)),
        scene(None, Some(0.5)),
        scene(None, Some(0.0)),
        scene(None, None),
    ];
    let mut ctx = RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap();
    for (i, world) in steps.iter().enumerate() {
        let size = if i % 2 == 0 { SIZE } else { SIZE / 2 };
        let unused = Path::new("unused");
        let reused =
            render_scene_with_context(&mut ctx, world, size, size, unused, sky(0.3)).unwrap();
        let fresh = render_scene(world, size, size, unused, sky(0.3)).unwrap();
        assert!(reused == fresh, "step {i}");
    }
}

#[test]
fn values_that_cant_be_drawn_are_errors_naming_the_field() {
    type Set = fn(&mut Material);
    let cases: [(&str, Set); 12] = [
        ("transmission", |m| m.transmission = 1.5),
        ("transmission", |m| m.transmission = f32::NAN),
        ("ior", |m| m.ior = 0.9),
        ("ior", |m| m.ior = f32::INFINITY),
        ("refraction", |m| m.refraction = -0.1),
        ("thickness", |m| m.thickness = -1.0),
        ("absorption_color", |m| m.absorption_color = [0.5, 1.2, 0.5]),
        ("absorption_distance", |m| m.absorption_distance = 0.0),
        // Not see-through, and asked to be.
        ("transmission", |m| m.alpha_mode = AlphaMode::Opaque),
        ("thickness", |m| {
            *m = Material {
                thickness: 0.1,
                ..Material::default()
            }
        }),
        ("absorption_color", |m| {
            *m = Material {
                alpha_mode: AlphaMode::Mask,
                absorption_color: [0.5; 3],
                ..Material::default()
            }
        }),
        ("ior", |m| {
            *m = Material {
                ior: 1.33,
                ..Material::default()
            }
        }),
    ];
    for (field, set) in cases {
        let mut world = world(1);
        let mut material = clear();
        set(&mut material);
        world.spawn(sheet(2.0, material));
        let err = try_render(&world, dark()).unwrap_err();
        assert_eq!(err.code(), "RENDER_INVALID_MATERIAL", "{err}");
        assert!(err.to_string().contains(field), "{field}: {err}");
    }
    type SetEmitter = fn(&mut ParticleEmitter);
    let emitters: [(&str, SetEmitter); 4] = [
        ("opacity_start", |e| e.opacity_start = 1.1),
        ("opacity_end", |e| e.opacity_end = f32::NAN),
        ("fade_in", |e| e.fade_in = -0.5),
        ("soft_distance", |e| e.soft_distance = -1.0),
    ];
    for (field, set) in emitters {
        let mut world = world(1);
        let (transform, mut emitter) = puff(2.0, 1.0);
        set(&mut emitter);
        world.spawn((transform, emitter));
        let err = try_render(&world, dark()).unwrap_err();
        assert_eq!(err.code(), "RENDER_INVALID_PARTICLE_EMITTER", "{err}");
        assert!(err.to_string().contains(field), "{field}: {err}");
    }
}

/// How bright the picture's column `x` gets.
fn column(image: &image::RgbaImage, x: u32) -> u8 {
    (0..SIZE).map(|y| image.get_pixel(x, y).0[0]).max().unwrap()
}

/// An emitter 5 m ahead going right at 4 m/s for a second, from 2 m left of
/// the middle to 2 m right of it.
fn flown(space: engine_render::SimulationSpace) -> image::RgbaImage {
    let mut sim = engine_core::sim::Sim::new(1, 1.0 / 60.0);
    sim.world = world(1);
    sim.scheduler_mut()
        .add_system("particles", engine_render::particles_step);
    sim.world.spawn(sheet(20.0, glow([0.0; 3])));
    let emitter = sim.world.spawn((
        Transform::from_position(Vec3::new(-2.0, 0.0, -5.0)),
        ParticleEmitter {
            space,
            color_end: [1.0; 3],
            size_start: 0.4,
            size_end: 0.4,
            ..ParticleEmitter::new(60.0, 0.75)
        },
    ));
    for _ in 0..60 {
        sim.world.get::<&mut Transform>(emitter).unwrap().position.x += 4.0 / 60.0;
        sim.step().unwrap();
    }
    render(&sim.world, dark())
}

#[test]
fn a_moving_emitter_leaves_a_trail_in_world_space_and_none_in_its_own() {
    use engine_render::SimulationSpace::{Local, World};
    // 10 m across at 5 m: column 48 is x = 0, 67 where it is now, 29 where it
    // began, which it left longer ago than a particle lives.
    let (trail, carried) = (flown(World), flown(Local));
    for x in [42, 48, 54, 60] {
        assert!(column(&trail, x) > 100, "column {x} is on its way");
        assert_eq!(column(&carried, x), 0, "column {x}");
    }
    for image in [&trail, &carried] {
        assert!(column(image, 67) > 100, "it's here now");
        assert_eq!(column(image, 29), 0);
        assert_eq!(column(image, 75), 0, "nothing goes ahead of it");
    }
}

/// Where `image` is lit: the least and most x, and the least and most y.
fn lit(image: &image::RgbaImage) -> Option<(u32, u32, u32, u32)> {
    let on = image.enumerate_pixels().filter(|(.., p)| p.0[0] > 40);
    on.fold(None, |found, (x, y, _)| {
        let (a, b, c, d) = found.unwrap_or((x, x, y, y));
        Some((a.min(x), b.max(x), c.min(y), d.max(y)))
    })
}

fn beamed(beam: engine_render::Beam) -> image::RgbaImage {
    let mut world = world(4);
    world.spawn(sheet(20.0, glow([0.0; 3])));
    world.spawn((beam,));
    render(&world, dark())
}

#[test]
fn a_beam_is_drawn_from_one_point_to_the_other() {
    use engine_render::Beam;
    // At 5 m a metre is 9.6 pixels, and the middle is 48.
    let beam = |start, end| Beam {
        width: 0.3,
        color: [4.0; 3],
        ..Beam::new(start, end)
    };
    let (low, high) = (Vec3::new(-3.0, -2.0, -5.0), Vec3::new(3.0, 2.0, -5.0));
    let slanted = beamed(beam(low, high));
    let near = |a: u32, b: u32| a.abs_diff(b) <= 2;
    let (left, right, top, bottom) = lit(&slanted).unwrap();
    assert!(near(left, 19) && near(right, 76), "{left} {right}");
    assert!(near(top, 28) && near(bottom, 67), "{top} {bottom}");
    // Along the line, and not beside it.
    for x in [-2.0_f32, -1.0, 0.0, 1.0, 2.0] {
        let (px, py) = ((48.0 + x * 9.6) as u32, (48.0 - x * 6.4) as u32);
        assert!(slanted.get_pixel(px, py).0[0] > 200, "{x}");
        assert_eq!(slanted.get_pixel(px, py - 8).0[0], 0, "{x}");
        assert_eq!(slanted.get_pixel(px, py + 8).0[0], 0, "{x}");
    }
    assert_eq!(slanted, beamed(beam(high, low)));
    // Away from the eye too, from beside it to far off: one hair-thin is
    // still there all the way.
    let thin = Beam {
        width: 0.001,
        color: [4.0; 3],
        ..Beam::new(Vec3::new(1.0, -1.0, -1.5), Vec3::new(0.0, 0.0, -19.0))
    };
    let away = beamed(thin);
    for t in [0.05_f32, 0.3, 0.6, 0.9] {
        let p = Vec3::new(1.0, -1.0, -1.5).lerp(Vec3::new(0.0, 0.0, -19.0), t);
        let (px, py) = (48.0 - 48.0 * p.x / p.z, 48.0 + 48.0 * p.y / p.z);
        let around = (0..9).map(|i| (px as u32 + i % 3 - 1, py as u32 + i / 3 - 1));
        let most = around.map(|(x, y)| away.get_pixel(x, y).0[0]).max();
        assert!(most.unwrap() > 120, "{t}: {most:?}");
    }
}

#[test]
fn a_beam_is_hidden_by_what_is_in_front_and_gone_when_its_over() {
    use engine_render::{Beam, RenderError as Error};
    let (start, end) = (Vec3::new(-3.0, 0.0, -5.0), Vec3::new(3.0, 0.0, -5.0));
    let mut world = world(1);
    world.spawn(sheet(20.0, glow([0.0; 3])));
    world.spawn(block(Vec3::new(0.0, 0.0, -3.0), Vec3::ONE, glow([0.0; 3])));
    let nothing = render(&world, dark());
    let e = world.spawn((Beam {
        width: 0.3,
        ..Beam::tracer(start, end, 1.0)
    },));
    let bright = |world: &hecs::World| {
        let image = render(world, dark());
        assert_eq!(image.get_pixel(48, 48).0[0], 0, "behind the block");
        image.get_pixel(28, 48).0[0]
    };
    let whole = bright(&world);
    world.get::<&mut Beam>(e).unwrap().age = 0.6;
    let fading = bright(&world);
    assert!(whole > fading && fading > 40, "{whole} {fading}");
    world.get::<&mut Beam>(e).unwrap().age = 1.0;
    assert_eq!(render(&world, dark()), nothing);
    // From a point to itself there's nothing, and it's no error.
    *world.get::<&mut Beam>(e).unwrap() = Beam::new(end, end);
    assert_eq!(render(&world, dark()), nothing);
    world.get::<&mut Beam>(e).unwrap().start[1] = f32::NAN;
    let error = try_render(&world, dark()).unwrap_err();
    assert!(matches!(error, Error::InvalidBeam { .. }), "{error}");
    assert_eq!(error.code(), "RENDER_INVALID_BEAM");
    assert!(error.to_string().contains("start"), "{error}");
}
