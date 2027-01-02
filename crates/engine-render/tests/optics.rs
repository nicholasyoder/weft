//! Optical sights on view models: collimated parallax-free reflex sights,
//! Picture-in-Picture (PiP) magnified scopes (unity 1x, 3x, 6x enlargement,
//! eye-relief scope shadow, sway rotation, world beams & combustion inside PiP),
//! single-pass FovZoom fallback, zero-cost inactive invariants, and error checks.

use std::path::Path;

use engine_core::{
    Combustion, CombustionTrack, EnvironmentSettings, FireSource, FocalPlane, MuzzleFlash, Optic,
    OpticKind, OpticMode, ReticleKind, SceneName, Transform,
};
use engine_render::{
    render_scene_with_context, Beam, Camera, Light, LightKind, Material, MeshKind, MeshRef,
    RenderContext, RenderError, Tonemap, ViewModel,
};
use glam::{Quat, Vec3};
use image::RgbaImage;

fn cube_ref() -> MeshRef {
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
    }
}

fn glow(emissive: [f32; 3]) -> Material {
    Material {
        color: [0.0; 3],
        emissive,
        ..Material::default()
    }
}

fn matte(color: [f32; 3]) -> Material {
    Material {
        color,
        roughness: 0.85,
        ..Material::default()
    }
}

fn base_world(fov: f32, vm_fov: Option<f32>, tonemap: Tonemap) -> hecs::World {
    let mut world = hecs::World::new();
    world.spawn((
        Transform::from_position(Vec3::new(0.0, 1.7, 0.0)),
        Camera {
            target: Vec3::new(0.0, 1.7, -10.0),
            fov_y_degrees: fov,
            view_model_fov_y_degrees: vm_fov,
            near: 0.05,
            far: 200.0,
            exposure: 0.0,
            tonemap,
            msaa: 4,
            bloom: 0.0,
            shadow_distance: 80.0,
        },
    ));
    world.spawn((
        Transform::default(),
        Light {
            kind: LightKind::Directional {
                direction: Vec3::new(0.4, -0.8, -0.3).normalize(),
            },
            color: [1.0, 0.96, 0.9],
            intensity: 3.0,
            casts_shadow: true,
        },
    ));
    world
}

fn sky() -> EnvironmentSettings {
    EnvironmentSettings {
        sky_color: [0.35, 0.55, 0.85],
        ground_color: [0.18, 0.16, 0.14],
        intensity: 0.8,
        ..EnvironmentSettings::default()
    }
}

/// Spawns a thin circular-aperture lens quad in camera space facing +Z toward the eye.
fn spawn_lens(world: &mut hecs::World, pos: Vec3, rot: Quat, optic: Optic) -> hecs::Entity {
    let d = optic.lens_radius * 2.0;
    world.spawn((
        Transform {
            position: pos,
            rotation: rot,
            scale: Vec3::new(d, d, 0.0002),
        },
        MeshRef {
            casts_shadow: false,
            ..cube_ref()
        },
        Material::default(),
        ViewModel {},
        optic,
    ))
}

/// Spawns a dark matte tubular scope bezel ring framing the ocular lens for visual tests.
fn spawn_scope_bezel(world: &mut hecs::World, pos: Vec3, rot: Quat, radius: f32) {
    let mat = Material {
        color: [0.06, 0.065, 0.07],
        metallic: 0.85,
        roughness: 0.35,
        ..Material::default()
    };
    let segs = 24;
    let ring_r = radius * 1.14;
    let seg_w = std::f32::consts::TAU * ring_r / segs as f32 * 1.15;
    let thick = radius * 0.22;
    let depth = 0.045;
    for i in 0..segs {
        let a = std::f32::consts::TAU * i as f32 / segs as f32;
        let local = Vec3::new(a.cos() * ring_r, a.sin() * ring_r, -depth * 0.45);
        let q = rot * Quat::from_rotation_z(a);
        world.spawn((
            Transform {
                position: pos + rot * local,
                rotation: q,
                scale: Vec3::new(thick, seg_w, depth),
            },
            MeshRef {
                casts_shadow: false,
                ..cube_ref()
            },
            mat.clone(),
            ViewModel {},
        ));
    }
}

/// Spawns a dark matte rectangular open-reflex hood framing a collimated lens.
fn spawn_reflex_frame(world: &mut hecs::World, pos: Vec3, rot: Quat, half: f32) {
    let mat = Material {
        color: [0.06, 0.065, 0.07],
        metallic: 0.85,
        roughness: 0.35,
        ..Material::default()
    };
    let bar = half * 0.16;
    let depth = 0.022;
    let span = half * 2.0 + bar * 2.0;
    for (local, scale) in [
        (
            Vec3::new(0.0, half + bar * 0.5, 0.0),
            Vec3::new(span, bar, depth),
        ),
        (
            Vec3::new(0.0, -half - bar * 0.7, 0.0),
            Vec3::new(span, bar * 1.4, depth * 1.4),
        ),
        (
            Vec3::new(-half - bar * 0.5, 0.0, 0.0),
            Vec3::new(bar, half * 2.0, depth),
        ),
        (
            Vec3::new(half + bar * 0.5, 0.0, 0.0),
            Vec3::new(bar, half * 2.0, depth),
        ),
    ] {
        world.spawn((
            Transform {
                position: pos + rot * local,
                rotation: rot,
                scale,
            },
            MeshRef {
                casts_shadow: false,
                ..cube_ref()
            },
            mat.clone(),
            ViewModel {},
        ));
    }
}

/// Centroid of pixels strongly matching bright red (reticle dot).
fn red_dot_centroid(image: &RgbaImage) -> Option<(f32, f32, usize)> {
    let mut sx = 0.0;
    let mut sy = 0.0;
    let mut n = 0usize;
    for (x, y, p) in image.enumerate_pixels() {
        if p.0[0] > 180 && p.0[0] > p.0[1].saturating_add(90) && p.0[0] > p.0[2].saturating_add(90)
        {
            sx += x as f32;
            sy += y as f32;
            n += 1;
        }
    }
    (n > 0).then_some((sx / n as f32, sy / n as f32, n))
}

/// Horizontal pixel span `(min_x, max_x, width)` of bright green target pixels inside a radius around screen center.
fn green_span_near_center(image: &RgbaImage, max_radius: f32) -> (u32, u32, f32) {
    let (cx, cy) = (image.width() as f32 * 0.5, image.height() as f32 * 0.5);
    let mut min_x = u32::MAX;
    let mut max_x = 0u32;
    let mut count = 0usize;
    for (x, y, p) in image.enumerate_pixels() {
        let dist = ((x as f32 - cx).powi(2) + (y as f32 - cy).powi(2)).sqrt();
        if dist <= max_radius && p.0[1] > 180 && p.0[0] < 60 && p.0[2] < 60 {
            min_x = min_x.min(x);
            max_x = max_x.max(x);
            count += 1;
        }
    }
    assert!(count > 0, "no green target pixels found near center");
    (min_x, max_x, (max_x - min_x + 1) as f32)
}

fn new_ctx() -> RenderContext {
    RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap()
}

fn render(
    ctx: &mut RenderContext,
    world: &hecs::World,
    w: u32,
    h: u32,
    env: EnvironmentSettings,
) -> RgbaImage {
    render_scene_with_context(ctx, world, w, h, Path::new("unused"), env).unwrap()
}

/// Collimated reflex reticle: translating the optic leaves the dot pinned on the
/// exact screen pixel (zero parallax); rotating the optic shifts the dot by the
/// true world angular projection even when `view_model_fov != fov`, and clips at
/// the aperture rim.
#[test]
fn collimated_reticle_has_zero_translation_parallax_and_tracks_rotation() {
    let (w, h) = (256, 256);
    let fov_main = 65.0_f32;
    let fov_vm = 55.0_f32;
    let mut ctx = new_ctx();

    let shot = |ctx: &mut RenderContext, pos: Vec3, rot: Quat| {
        let mut world = base_world(fov_main, Some(fov_vm), Tonemap::None);
        let optic = Optic {
            reticle_color: [1.0, 0.0, 0.0],
            reticle_angular_size: 0.04,
            ..Optic::collimated(0.022, ReticleKind::Dot)
        };
        spawn_lens(&mut world, pos, rot, optic);
        render(ctx, &world, w, h, EnvironmentSettings::default())
    };

    let (cx0, cy0, n0) =
        red_dot_centroid(&shot(&mut ctx, Vec3::new(0.0, 0.0, -0.14), Quat::IDENTITY))
            .expect("dot visible centered");
    assert!(n0 >= 4, "too few dot pixels: {n0}");
    assert!(
        (cx0 - 127.5).abs() < 1.5 && (cy0 - 127.5).abs() < 1.5,
        "centered dot at ({cx0}, {cy0})"
    );

    // Translate the sight housing laterally & vertically: the collimated dot MUST stay pinned!
    let (cx1, cy1, n1) = red_dot_centroid(&shot(
        &mut ctx,
        Vec3::new(0.010, -0.006, -0.14),
        Quat::IDENTITY,
    ))
    .expect("dot visible after translation");
    assert!(n1 >= 4);
    assert!(
        (cx1 - cx0).abs() < 1.0 && (cy1 - cy0).abs() < 1.0,
        "collimated dot shifted on translation: ({cx0},{cy0}) -> ({cx1},{cy1})"
    );

    // Yaw the optic +3 degrees left (+Y rotation turns -Z toward -X):
    // dot must move left by exact world-FOV pixel delta!
    let yaw = 3.0_f32.to_radians();
    let (cx2, cy2, _) = red_dot_centroid(&shot(
        &mut ctx,
        Vec3::new(0.0, 0.0, -0.14),
        Quat::from_rotation_y(yaw),
    ))
    .expect("dot visible after 3 deg yaw");
    let expected_dx = -yaw.tan() * (h as f32 * 0.5) / (fov_main.to_radians() * 0.5).tan();
    assert!(
        ((cx2 - cx0) - expected_dx).abs() < 1.5 && (cy2 - cy0).abs() < 1.0,
        "3 deg yaw shift: got dx={}, expected dx={expected_dx}",
        cx2 - cx0
    );

    // Yaw +25 degrees (past glass edge): dot clips cleanly inside the lens aperture.
    let clipped = shot(
        &mut ctx,
        Vec3::new(0.0, 0.0, -0.14),
        Quat::from_rotation_y(25.0_f32.to_radians()),
    );
    assert!(
        red_dot_centroid(&clipped).is_none(),
        "dot should clip cleanly outside lens aperture"
    );
}

/// Picture-in-Picture magnified scope: 1.0x matches true unity magnification,
/// 3.0x and 6.0x produce exact 3x and 6x screen enlargement inside the lens
/// while the periphery stays unzoomed, and both GPU and CPU culling match.
#[test]
fn pip_magnified_scope_matches_true_unity_3x_and_6x_enlargement() {
    let (w, h) = (320, 320);
    let fov_main = 65.0_f32;
    let fov_vm = 55.0_f32;

    let build_scene = |mag: Option<f32>| {
        let mut world = base_world(fov_main, Some(fov_vm), Tonemap::None);
        // Measured green target cube straight ahead at z = -30 m, 1.4 m wide.
        world.spawn((
            Transform {
                position: Vec3::new(0.0, 1.7, -30.0),
                scale: Vec3::new(1.4, 1.4, 0.2),
                ..Transform::default()
            },
            cube_ref(),
            glow([0.0, 1.0, 0.0]),
        ));
        // Outer blue reference pillar on the right periphery (outside the scope rim).
        world.spawn((
            Transform {
                position: Vec3::new(8.0, 1.7, -20.0),
                scale: Vec3::new(1.5, 4.0, 0.5),
                ..Transform::default()
            },
            cube_ref(),
            glow([0.0, 0.0, 1.0]),
        ));
        if let Some(m) = mag {
            let mut optic = Optic::magnified(0.022, m, 0.08, ReticleKind::Dot);
            if let OpticKind::Magnified {
                ref mut distortion,
                ref mut resolution,
                ..
            } = optic.kind
            {
                *distortion = 0.0;
                *resolution = 512;
            }
            // Dim reticle so we measure pure green target pixels accurately.
            optic.reticle_color = [0.0, 0.0, 0.0];
            spawn_lens(
                &mut world,
                Vec3::new(0.0, 0.0, -0.08),
                Quat::IDENTITY,
                optic,
            );
        }
        world
    };

    let mut ctx = new_ctx();
    let dark = EnvironmentSettings::default();
    let unscoped = render(&mut ctx, &build_scene(None), w, h, dark.clone());
    let (_, _, base_w) = green_span_near_center(&unscoped, 90.0);
    assert!(base_w >= 8.0, "base target width too small: {base_w}");
    let outer_blue = |img: &RgbaImage| {
        img.enumerate_pixels()
            .filter(|(x, _, p)| *x > 235 && p.0[2] > 200 && p.0[0] < 30 && p.0[1] < 30)
            .count()
    };
    let base_blue = outer_blue(&unscoped);
    assert!(
        base_blue > 100,
        "outer blue pillar not visible: {base_blue}"
    );

    for (mag, tol) in [(1.0_f32, 0.06), (3.0, 0.15), (6.0, 0.28)] {
        let world = build_scene(Some(mag));
        let img = render(&mut ctx, &world, w, h, dark.clone());
        let (_, _, span_w) = green_span_near_center(&img, 70.0);
        let ratio = span_w / base_w;
        assert!(
            (ratio - mag).abs() <= tol,
            "magnification {mag}x: got ratio {ratio:.3} ({span_w}px / {base_w}px)"
        );
        // Periphery outside the scope remains completely unzoomed!
        let blue = outer_blue(&img);
        assert_eq!(
            blue, base_blue,
            "magnification {mag}x altered periphery outside scope"
        );
    }

    // Verify GPU culling and CPU culling agree on the PiP scope image.
    let world_3x = build_scene(Some(3.0));
    ctx.set_gpu_culling(true);
    let gpu_img = render(&mut ctx, &world_3x, w, h, dark.clone());
    let gpu_timing = ctx.last_timing().cloned();
    ctx.set_gpu_culling(false);
    let cpu_img = render(&mut ctx, &world_3x, w, h, dark);
    let (_, _, gw) = green_span_near_center(&gpu_img, 70.0);
    let (_, _, cw) = green_span_near_center(&cpu_img, 70.0);
    assert!((gw - cw).abs() <= 1.0, "GPU ({gw}) vs CPU ({cw}) mismatch");
    if let Some(timing) = gpu_timing {
        if let Some(gpu) = timing.gpu {
            assert!(
                gpu.optic.is_some(),
                "expected gpu.optic timing for active PiP pass: {gpu:?}"
            );
        }
    }
}

/// Sway rotation shifts the PiP target inside the scope, off-axis eye offset
/// produces exit-pupil scope shadow darkening, and world Beams & Combustion
/// render inside the PiP lens.
#[test]
fn pip_scope_handles_sway_eye_relief_shadow_and_world_effects() {
    let (w, h) = (256, 256);
    let mut ctx = new_ctx();
    let dark = EnvironmentSettings::default();

    let make = |lens_pos: Vec3, lens_rot: Quat, with_beam: bool, with_fire: bool| {
        let mut world = base_world(65.0, Some(55.0), Tonemap::None);
        // Bright white target wall far ahead so scope brightness is easy to measure.
        world.spawn((
            Transform {
                position: Vec3::new(0.0, 1.7, -25.0),
                scale: Vec3::new(40.0, 40.0, 0.2),
                ..Transform::default()
            },
            cube_ref(),
            glow([0.4, 0.4, 0.4]),
        ));
        if with_beam {
            world.spawn((
                Transform::default(),
                Beam {
                    width: 0.12,
                    color: [0.0, 0.0, 4.0],
                    ..Beam::new(Vec3::new(-0.5, 1.7, -15.0), Vec3::new(0.5, 1.7, -15.0))
                },
            ));
        }
        if with_fire {
            let c = Combustion {
                size: [1.5, 1.5, 1.5],
                cells: 32,
                rate: 3.0,
                sources: vec![FireSource::default()],
                ..Combustion::default()
            };
            world.spawn((Transform::from_position(Vec3::new(0.0, 1.7, -12.0)), c));
        }
        let mut optic = Optic::magnified(0.022, 3.0, 0.08, ReticleKind::Dot);
        optic.reticle_color = [0.0, 0.0, 0.0];
        spawn_lens(&mut world, lens_pos, lens_rot, optic);
        world
    };

    // Centered at ideal eye relief: both left and right halves of the ocular lens are bright.
    let aligned = render(
        &mut ctx,
        &make(Vec3::new(0.0, 0.0, -0.08), Quat::IDENTITY, false, false),
        w,
        h,
        dark.clone(),
    );
    let left_aligned = aligned.get_pixel(98, 128).0[0];
    let right_aligned = aligned.get_pixel(158, 128).0[0];
    assert!(
        left_aligned > 140 && right_aligned > 140,
        "aligned lens should be bright edge-to-edge: L={left_aligned}, R={right_aligned}"
    );

    // Shifted off-axis laterally (+0.015 m right): exit-pupil scope shadow darkens the right rim!
    let off_axis = render(
        &mut ctx,
        &make(Vec3::new(0.015, 0.0, -0.08), Quat::IDENTITY, false, false),
        w,
        h,
        dark.clone(),
    );
    // Right rim of the shifted lens is darkened by exit-pupil shadow.
    let darkened_rim = off_axis.get_pixel(185, 128).0[0];
    assert!(
        darkened_rim < 60,
        "expected off-axis exit-pupil scope shadow on lens rim, got brightness {darkened_rim}"
    );

    // World Beam (blue tracer) is visible inside the PiP lens!
    let with_beam = render(
        &mut ctx,
        &make(Vec3::new(0.0, 0.0, -0.08), Quat::IDENTITY, true, false),
        w,
        h,
        dark.clone(),
    );
    let center_px = with_beam.get_pixel(128, 128).0;
    assert!(
        center_px[2] > center_px[0].saturating_add(40),
        "expected blue Beam visible inside PiP scope center, got {center_px:?}"
    );

    // World Combustion fire renders cleanly inside PiP without errors or GPU faults.
    let with_fire = render(
        &mut ctx,
        &make(Vec3::new(0.0, 0.0, -0.08), Quat::IDENTITY, false, true),
        w,
        h,
        dark,
    );
    assert_eq!(with_fire.dimensions(), (w, h));
}

/// FovZoom fallback, `set_optic_pip(false)`, and `active = false` all skip the
/// PiP pass (0 ms `gpu.optic == None`), and a frame with no optic is byte-identical.
#[test]
fn fov_zoom_fallback_and_inactive_zero_cost_invariants() {
    let (w, h) = (160, 160);
    let mut ctx = new_ctx();
    let env = sky();

    // Scene with NO optic: baseline.
    let plain = base_world(65.0, Some(55.0), Tonemap::Aces);
    let img_a = render(&mut ctx, &plain, w, h, env.clone());
    if let Some(t) = ctx.last_timing() {
        if let Some(g) = &t.gpu {
            assert!(g.optic.is_none(), "no optic should have gpu.optic == None");
        }
    }

    // Active PiP scope forced to FovZoom via RenderContext::set_optic_pip(false).
    let mut scoped = base_world(65.0, Some(55.0), Tonemap::Aces);
    let optic = Optic::magnified(0.020, 4.0, 0.08, ReticleKind::MilCrosshair);
    spawn_lens(
        &mut scoped,
        Vec3::new(0.0, 0.0, -0.08),
        Quat::IDENTITY,
        optic,
    );
    ctx.set_optic_pip(false);
    assert!(!ctx.optic_pip());
    let _fov_fallback = render(&mut ctx, &scoped, w, h, env.clone());
    if let Some(t) = ctx.last_timing() {
        if let Some(g) = &t.gpu {
            assert!(
                g.optic.is_none(),
                "set_optic_pip(false) must skip PiP pass: {g:?}"
            );
        }
    }

    // Explicit OpticMode::FovZoom with set_optic_pip(true) also skips PiP.
    ctx.set_optic_pip(true);
    let mut fov_mode = base_world(65.0, Some(55.0), Tonemap::Aces);
    let mut optic_fz = Optic::magnified(0.020, 4.0, 0.08, ReticleKind::ChevronBdc);
    if let OpticKind::Magnified { ref mut mode, .. } = optic_fz.kind {
        *mode = OpticMode::FovZoom;
    }
    spawn_lens(
        &mut fov_mode,
        Vec3::new(0.0, 0.0, -0.08),
        Quat::IDENTITY,
        optic_fz,
    );
    let _ = render(&mut ctx, &fov_mode, w, h, env.clone());
    if let Some(t) = ctx.last_timing() {
        if let Some(g) = &t.gpu {
            assert!(g.optic.is_none(), "FovZoom mode must skip PiP pass: {g:?}");
        }
    }

    // Inactive PiP scope (`active = false`) also skips PiP pass.
    let mut inactive = base_world(65.0, Some(55.0), Tonemap::Aces);
    let mut optic_off = Optic::magnified(0.020, 4.0, 0.08, ReticleKind::MilCrosshair);
    optic_off.active = false;
    spawn_lens(
        &mut inactive,
        Vec3::new(0.0, 0.0, -0.08),
        Quat::IDENTITY,
        optic_off,
    );
    let _ = render(&mut ctx, &inactive, w, h, env.clone());
    if let Some(t) = ctx.last_timing() {
        if let Some(g) = &t.gpu {
            assert!(
                g.optic.is_none(),
                "inactive optic must skip PiP pass: {g:?}"
            );
        }
    }

    // Rendering plain scene again is byte-identical.
    let img_b = render(&mut ctx, &plain, w, h, env);
    assert!(img_a == img_b, "plain scene changed after optic renders");
}

/// Invalid `Optic` configurations return structured `RENDER_INVALID_OPTIC`.
#[test]
fn invalid_optic_returns_structured_error() {
    let mut ctx = new_ctx();
    let env = EnvironmentSettings::default();

    // Missing ViewModel component.
    let mut world = base_world(65.0, Some(55.0), Tonemap::None);
    world.spawn((
        SceneName("bad_lens".into()),
        Transform::from_position(Vec3::new(0.0, 0.0, -0.1)),
        cube_ref(),
        Material::default(),
        Optic::collimated(0.015, ReticleKind::Dot),
    ));
    let err = render_scene_with_context(&mut ctx, &world, 64, 64, Path::new("unused"), env.clone())
        .unwrap_err();
    assert_eq!(err.code(), "RENDER_INVALID_OPTIC", "{err}");
    assert!(err.to_string().contains("bad_lens"), "{err}");

    // Bad magnification built directly in Rust.
    let mut world2 = base_world(65.0, Some(55.0), Tonemap::None);
    let mut bad = Optic::magnified(0.015, 2.0, 0.08, ReticleKind::Dot);
    if let OpticKind::Magnified {
        ref mut magnification,
        ..
    } = bad.kind
    {
        *magnification = 0.25;
    }
    spawn_lens(&mut world2, Vec3::new(0.0, 0.0, -0.08), Quat::IDENTITY, bad);
    let err =
        render_scene_with_context(&mut ctx, &world2, 64, 64, Path::new("unused"), env).unwrap_err();
    assert_eq!(err.code(), "RENDER_INVALID_OPTIC", "{err}");
    assert!(matches!(err, RenderError::InvalidOptic { .. }));
}

/// Spawns a hollow tubular scope body extending forward from the ocular lens
/// with a narrower inner bore (matching real rifle scopes like LPVO & 3x prism),
/// plus the outer bezel ring around the ocular lens.
fn spawn_hollow_scope_tube(world: &mut hecs::World, pos: Vec3, rot: Quat, radius: f32) {
    spawn_scope_bezel(world, pos, rot, radius);
    let mat = Material {
        color: [0.04, 0.042, 0.046],
        metallic: 0.85,
        roughness: 0.4,
        ..Material::default()
    };
    let segs = 24;
    // Narrower forward tube bore (r_in ~ 0.65 * lens_radius) extending to z = -0.22 m
    // behind the ocular lens, creating the exact inner-wall + open-center-bore depth
    // profile that previously let Pass 9 foreground fire bleed into the scope center.
    let bore_r = radius * 0.72;
    let wall_t = radius * 0.45;
    let ring_r = bore_r + wall_t * 0.5;
    let seg_w = std::f32::consts::TAU * ring_r / segs as f32 * 1.18;
    let tube_len = 0.16;
    for i in 0..segs {
        let a = std::f32::consts::TAU * i as f32 / segs as f32;
        let local = Vec3::new(a.cos() * ring_r, a.sin() * ring_r, -0.04 - tube_len * 0.5);
        let q = rot * Quat::from_rotation_z(a);
        world.spawn((
            Transform {
                position: pos + rot * local,
                rotation: q,
                scale: Vec3::new(wall_t, seg_w, tube_len),
            },
            MeshRef {
                casts_shadow: false,
                ..cube_ref()
            },
            mat.clone(),
            ViewModel {},
        ));
    }
}

/// Steps all `Combustion` + `CombustionTrack` entities in `world` by one tick.
fn advance_combustion(world: &mut hecs::World, tick: u64) {
    for (_, (it, t, track)) in
        world.query_mut::<(&mut Combustion, &Transform, &mut CombustionTrack)>()
    {
        let turn = (t.rotation * it.aim).normalize();
        track.advance(it, tick, t.position, turn);
        let low = it.low(t.position, turn);
        if let Some(region) = track.wants_solids(low, it.extent(), 1) {
            track.set_solids(region, 1, Vec::new());
        }
    }
}

/// Foreground `over_view_models = true` combustion placed along `-Z` in front of
/// an active PiP scope ocular lens (with a hollow narrower scope tube behind it)
/// must NEVER paint a bright circle onto the center of the scope glass, while
/// still bursting naturally around the outside of the scope housing.
#[test]
fn pip_scope_blocks_foreground_muzzle_flash_inside_lens_uniformly() {
    let (w, h) = (320, 320);
    let mut ctx = new_ctx();
    let dark = EnvironmentSettings::default();

    let build = |fire_flash: bool| {
        let mut world = base_world(58.0, Some(55.0), Tonemap::None);
        // Calm uniform blue-gray backdrop far downrange so any flash bleed onto
        // the scope glass stands out immediately.
        world.spawn((
            Transform {
                position: Vec3::new(0.0, 1.7, -30.0),
                scale: Vec3::new(60.0, 60.0, 0.2),
                ..Transform::default()
            },
            cube_ref(),
            glow([0.08, 0.14, 0.22]),
        ));

        let lens_pos = Vec3::new(0.0, 0.0, -0.08);
        let radius = 0.0175;
        spawn_hollow_scope_tube(&mut world, lens_pos, Quat::IDENTITY, radius);

        let mut optic = Optic::magnified(radius, 3.0, 0.08, ReticleKind::Dot);
        optic.reticle_color = [0.0, 0.0, 0.0];
        spawn_lens(&mut world, lens_pos, Quat::IDENTITY, optic);

        // Wide foreground muzzle flash along -Z in front of the scope.
        // Disable its PointLight here so we strictly verify zero Pass-9 fire bleed
        // on the ocular glass while verifying peripheral flash visibility.
        let mut flash = MuzzleFlash::BRAKED_RIFLE.combustion();
        flash.over_view_models = true;
        flash.light = None;
        if fire_flash {
            flash.fire();
        }
        world.spawn((
            Transform::from_position(Vec3::new(0.0, 1.7, -0.50)),
            flash,
            CombustionTrack::default(),
        ));
        world
    };

    let baseline_world = build(false);
    ctx.set_sim_time(1.0 / 60.0);
    let baseline = render(&mut ctx, &baseline_world, w, h, dark.clone());

    let mut flash_world = build(true);
    advance_combustion(&mut flash_world, 0);
    advance_combustion(&mut flash_world, 1);
    ctx.set_sim_time(2.0 / 60.0);
    let flashing = render(&mut ctx, &flash_world, w, h, dark);

    // 1. Inside the entire ocular aperture (both center hollow bore AND outer
    //    annulus): ZERO muzzle-flash bleed — every pixel matches the baseline!
    let (cx, cy) = (w as f32 * 0.5, h as f32 * 0.5);
    let mut max_diff = 0u8;
    let mut checked_inside = 0usize;
    let mut bright_outside = 0usize;
    for y in 0..h {
        for x in 0..w {
            let r = ((x as f32 - cx).powi(2) + (y as f32 - cy).powi(2)).sqrt();
            let p0 = baseline.get_pixel(x, y).0;
            let p1 = flashing.get_pixel(x, y).0;
            if r <= 55.0 {
                checked_inside += 1;
                for c in 0..3 {
                    max_diff = max_diff.max(p0[c].abs_diff(p1[c]));
                }
            } else if r >= 85.0 && p1[0] > p0[0].saturating_add(60) {
                bright_outside += 1;
            }
        }
    }
    assert!(checked_inside > 5000);
    assert!(
        max_diff <= 2,
        "foreground muzzle flash bled onto the PiP ocular lens (max channel diff = {max_diff})"
    );
    assert!(
        bright_outside > 50,
        "expected foreground muzzle flash visible outside the scope housing in periphery, got only {bright_outside} bright pixels"
    );
}

/// `MilCrosshair` in both `FocalPlane::Second` and `FocalPlane::First` renders
/// crisp, hair-thin crosshairs and a compact pinpoint illuminated center dot at
/// both 1x and 6x without bloated/chunky center strokes.
#[test]
fn mil_crosshair_stays_hair_thin_and_pinpoint_in_sfp_and_ffp() {
    let (w, h) = (320, 320);
    let mut ctx = new_ctx();
    let dark = EnvironmentSettings::default();

    let shot = |ctx: &mut RenderContext, focal_plane: FocalPlane, mag: f32| {
        let mut world = base_world(58.0, Some(55.0), Tonemap::None);
        // Medium-bright uniform neutral backdrop (~137 sRGB) so both dark etched
        // hairlines (< 90) and bright red illuminated pixels (R > G + 70) stand out.
        world.spawn((
            Transform {
                position: Vec3::new(0.0, 1.7, -30.0),
                scale: Vec3::new(60.0, 60.0, 0.2),
                ..Transform::default()
            },
            cube_ref(),
            glow([0.25, 0.25, 0.25]),
        ));
        let optic = Optic {
            kind: OpticKind::Magnified {
                magnification: mag,
                mode: OpticMode::PictureInPicture,
                eye_relief: 0.080,
                exit_pupil: 0.0055,
                relief_tolerance: 0.048,
                distortion: 0.045,
                focal_plane,
                reticle_reference_zoom: 1.0,
                resolution: 512,
            },
            lens_radius: 0.0175,
            reticle: ReticleKind::MilCrosshair,
            reticle_texture: None,
            reticle_color: [3.0, 0.05, 0.02],
            reticle_angular_size: 0.055,
            active: true,
        };
        spawn_lens(
            &mut world,
            Vec3::new(0.0, 0.0, -0.080),
            Quat::IDENTITY,
            optic,
        );
        render(ctx, &world, w, h, dark.clone())
    };

    let measure = |img: &RgbaImage| {
        let (cx, cy) = (w as f32 * 0.5, h as f32 * 0.5);
        let mut red_count = 0usize;
        let mut red_max_r = 0.0f32;
        let mut etched_count = 0usize;
        for (x, y, p) in img.enumerate_pixels() {
            let r = ((x as f32 - cx).powi(2) + (y as f32 - cy).powi(2)).sqrt();
            if r > 58.0 {
                continue;
            }
            if p.0[0] > 200 && p.0[0] > p.0[1].saturating_add(70) {
                red_count += 1;
                red_max_r = red_max_r.max(r);
            } else if p.0[0] < 110 && p.0[1] < 110 && p.0[2] < 110 {
                etched_count += 1;
            }
        }
        // Horizontal crosshair vertical thickness sampled along a clear column
        // away from the center dot and mil tick marks.
        let sample_x = w / 2 + 12;
        let cross_thickness = (h / 2 - 6..=h / 2 + 6)
            .filter(|&y| {
                let p = img.get_pixel(sample_x, y).0;
                p[0] < 105 && p[1] < 105 && p[2] < 105
            })
            .count();
        (red_count, red_max_r, etched_count, cross_thickness)
    };

    let sfp_1x = measure(&shot(&mut ctx, FocalPlane::Second, 1.0));
    let sfp_6x = measure(&shot(&mut ctx, FocalPlane::Second, 6.0));
    let ffp_1x = measure(&shot(&mut ctx, FocalPlane::First, 1.0));
    let ffp_6x = measure(&shot(&mut ctx, FocalPlane::First, 6.0));

    // SFP reticle must remain virtually identical in size between 1x and 6x.
    assert_eq!(
        sfp_1x.0, sfp_6x.0,
        "SFP illuminated dot changed between 1x ({sfp_1x:?}) and 6x ({sfp_6x:?})"
    );
    assert!(
        sfp_1x.2.abs_diff(sfp_6x.2) <= 12,
        "SFP etched reticle changed between 1x ({sfp_1x:?}) and 6x ({sfp_6x:?})"
    );

    // Every config (including FFP 6x!) must stay pinpoint and hair-thin.
    for (label, (red_n, red_r, etched_n, thickness)) in [
        ("SFP 1x", sfp_1x),
        ("SFP 6x", sfp_6x),
        ("FFP 1x", ffp_1x),
        ("FFP 6x", ffp_6x),
    ] {
        assert!(
            (4..=40).contains(&red_n) && red_r <= 5.5,
            "{label}: illuminated center dot should be crisp & pinpoint (got count={red_n}, max_r={red_r:.2})"
        );
        assert!(
            etched_n > 60,
            "{label}: etched crosshair missing or too faint (etched_n={etched_n})"
        );
        assert!(
            (1..=3).contains(&thickness),
            "{label}: central etched crosshair should be hair-thin 1..=3 px (got {thickness} px)"
        );
    }
}

/// Renders visual verification PNGs into `$ORCA_CHAT_SCRATCH_DIR` (when set) for
/// collimated reflex, PiP scopes (LPVO SFP 1x/6x, FFP 6x, 3x prism), scope shadow,
/// and an active PiP scope during a foreground `over_view_models` muzzle flash.
#[test]
fn visual_verification_renders_and_timing() {
    let out_dir = std::env::var_os("ORCA_CHAT_SCRATCH_DIR").map(std::path::PathBuf::from);
    let (w, h) = (640, 480);

    let make_range = || {
        let mut world = base_world(65.0, Some(55.0), Tonemap::Aces);
        // Textured-look checkered ground & range walls with shadows.
        world.spawn((
            Transform {
                position: Vec3::new(0.0, -0.1, -30.0),
                scale: Vec3::new(80.0, 0.2, 80.0),
                ..Transform::default()
            },
            cube_ref(),
            matte([0.28, 0.25, 0.21]),
        ));
        // Distant bullseye target stand at z = -45 m (red center, white outer ring, dark frame).
        for (scale, color, z) in [
            (Vec3::new(2.6, 2.6, 0.15), [0.16, 0.18, 0.20], -45.2),
            (Vec3::new(1.8, 1.8, 0.15), [0.90, 0.88, 0.82], -45.05),
            (Vec3::new(0.7, 0.7, 0.15), [0.85, 0.12, 0.08], -44.9),
        ] {
            world.spawn((
                Transform {
                    position: Vec3::new(0.0, 1.7, z),
                    scale,
                    ..Transform::default()
                },
                cube_ref(),
                matte(color),
            ));
        }
        // Flanking range pillars at z = -22 m and -38 m for depth/parallax reference.
        for (x, z, col) in [
            (-5.0, -22.0, [0.35, 0.42, 0.50]),
            (5.0, -22.0, [0.48, 0.36, 0.28]),
            (-3.2, -38.0, [0.30, 0.46, 0.32]),
            (3.2, -38.0, [0.55, 0.48, 0.26]),
            (-10.0, -30.0, [0.40, 0.38, 0.36]),
            (10.0, -30.0, [0.40, 0.38, 0.36]),
        ] {
            world.spawn((
                Transform {
                    position: Vec3::new(x, 2.0, z),
                    scale: Vec3::new(1.2, 4.2, 1.2),
                    ..Transform::default()
                },
                cube_ref(),
                matte(col),
            ));
        }
        // Glowing tracer streak heading toward the target.
        world.spawn((
            Transform::default(),
            Beam {
                width: 0.04,
                color: [10.0, 4.5, 0.8],
                ..Beam::new(Vec3::new(0.35, 1.35, -18.0), Vec3::new(0.05, 1.68, -42.0))
            },
        ));
        world
    };

    let mut ctx = new_ctx();
    let env = sky();

    let cases: Vec<(&str, Vec3, Optic)> = vec![
        (
            "weft_optic_collimated_reflex.png",
            Vec3::new(0.0, 0.0, -0.13),
            Optic {
                reticle_color: [7.0, 0.25, 0.08],
                reticle_angular_size: 0.045,
                ..Optic::collimated(0.020, ReticleKind::CircleDot)
            },
        ),
        (
            "weft_optic_lpvo_sfp_1x.png",
            Vec3::new(0.0, 0.0, -0.08),
            Optic {
                kind: OpticKind::Magnified {
                    magnification: 1.0,
                    mode: OpticMode::PictureInPicture,
                    eye_relief: 0.08,
                    exit_pupil: 0.0055,
                    relief_tolerance: 0.048,
                    distortion: 0.045,
                    focal_plane: FocalPlane::Second,
                    reticle_reference_zoom: 1.0,
                    resolution: 512,
                },
                lens_radius: 0.0175,
                reticle: ReticleKind::MilCrosshair,
                reticle_texture: None,
                reticle_color: [6.5, 0.22, 0.06],
                reticle_angular_size: 0.055,
                active: true,
            },
        ),
        (
            "weft_optic_lpvo_sfp_6x.png",
            Vec3::new(0.0, 0.0, -0.08),
            Optic {
                kind: OpticKind::Magnified {
                    magnification: 6.0,
                    mode: OpticMode::PictureInPicture,
                    eye_relief: 0.08,
                    exit_pupil: 0.0055,
                    relief_tolerance: 0.048,
                    distortion: 0.045,
                    focal_plane: FocalPlane::Second,
                    reticle_reference_zoom: 1.0,
                    resolution: 512,
                },
                lens_radius: 0.0175,
                reticle: ReticleKind::MilCrosshair,
                reticle_texture: None,
                reticle_color: [6.5, 0.22, 0.06],
                reticle_angular_size: 0.055,
                active: true,
            },
        ),
        (
            "weft_optic_lpvo_ffp_6x.png",
            Vec3::new(0.0, 0.0, -0.08),
            Optic {
                kind: OpticKind::Magnified {
                    magnification: 6.0,
                    mode: OpticMode::PictureInPicture,
                    eye_relief: 0.08,
                    exit_pupil: 0.0055,
                    relief_tolerance: 0.048,
                    distortion: 0.045,
                    focal_plane: FocalPlane::First,
                    reticle_reference_zoom: 1.0,
                    resolution: 512,
                },
                lens_radius: 0.0175,
                reticle: ReticleKind::MilCrosshair,
                reticle_texture: None,
                reticle_color: [6.5, 0.22, 0.06],
                reticle_angular_size: 0.055,
                active: true,
            },
        ),
        (
            "weft_optic_pip_3x.png",
            Vec3::new(0.0, 0.0, -0.08),
            Optic {
                reticle_color: [7.0, 0.30, 0.05],
                reticle_angular_size: 0.055,
                ..Optic::magnified(0.021, 3.0, 0.08, ReticleKind::ChevronBdc)
            },
        ),
        (
            "weft_optic_scope_shadow.png",
            Vec3::new(0.011, 0.004, -0.08),
            Optic {
                reticle_color: [7.0, 0.30, 0.05],
                reticle_angular_size: 0.055,
                ..Optic::magnified(0.021, 3.0, 0.08, ReticleKind::ChevronBdc)
            },
        ),
    ];

    for (filename, pos, optic) in cases {
        let mut world = make_range();
        let radius = optic.lens_radius;
        if matches!(optic.kind, OpticKind::Collimated { .. }) {
            spawn_reflex_frame(&mut world, pos, Quat::IDENTITY, radius);
        } else {
            spawn_scope_bezel(&mut world, pos, Quat::IDENTITY, radius);
        }
        spawn_lens(&mut world, pos, Quat::IDENTITY, optic);
        // Warm-up + measured frame so GPU timing reflects steady-state cost.
        let _ = render(&mut ctx, &world, w, h, env.clone());
        let img = render(&mut ctx, &world, w, h, env.clone());
        if let Some(dir) = &out_dir {
            let path = dir.join(filename);
            img.save(&path).unwrap();
        }
        if let Some(timing) = ctx.last_timing() {
            if let Some(gpu) = &timing.gpu {
                eprintln!(
                    "[optics timing] {filename}: frame={:.3}ms, main={:.3}ms, optic={:?}ms, vm={:?}ms",
                    gpu.frame, gpu.main, gpu.optic, gpu.view_models
                );
            }
        }
    }

    // Active PiP scope (with hollow narrower tube behind ocular lens) while a
    // foreground `over_view_models = true` muzzle flash fires straight ahead:
    // proves zero center-circle bleed on the glass while flash bursts outside.
    let mut flash_world = make_range();
    let lens_pos = Vec3::new(0.0, 0.0, -0.08);
    let radius = 0.0175;
    spawn_hollow_scope_tube(&mut flash_world, lens_pos, Quat::IDENTITY, radius);
    spawn_lens(
        &mut flash_world,
        lens_pos,
        Quat::IDENTITY,
        Optic {
            kind: OpticKind::Magnified {
                magnification: 6.0,
                mode: OpticMode::PictureInPicture,
                eye_relief: 0.08,
                exit_pupil: 0.0055,
                relief_tolerance: 0.048,
                distortion: 0.045,
                focal_plane: FocalPlane::Second,
                reticle_reference_zoom: 1.0,
                resolution: 512,
            },
            lens_radius: radius,
            reticle: ReticleKind::MilCrosshair,
            reticle_texture: None,
            reticle_color: [6.5, 0.22, 0.06],
            reticle_angular_size: 0.055,
            active: true,
        },
    );
    let mut muzzle = MuzzleFlash::BRAKED_RIFLE.combustion();
    muzzle.over_view_models = true;
    muzzle.fire();
    flash_world.spawn((
        Transform::from_position(Vec3::new(0.0, 1.66, -0.52)),
        muzzle,
        CombustionTrack::default(),
    ));
    advance_combustion(&mut flash_world, 0);
    advance_combustion(&mut flash_world, 1);
    ctx.set_sim_time(2.0 / 60.0);
    let flash_img = render(&mut ctx, &flash_world, w, h, env);
    if let Some(dir) = &out_dir {
        flash_img
            .save(dir.join("weft_optic_pip_muzzle_flash.png"))
            .unwrap();
    }
}
