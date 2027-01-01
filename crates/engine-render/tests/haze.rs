//! Distance haze (ADR-0071): exponential height fog, integrated along the
//! view ray, fades every surface toward the sky's color (or a fixed one),
//! leaves the sky and near surfaces alone, dims additive particles without
//! adding to them, is off by default byte for byte, fails loudly on bad
//! values, and a reused context follows it.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use engine_core::Transform;
use engine_render::{
    render_scene, render_scene_with_context, AlphaMode, Camera, EnvironmentSettings, Haze,
    HazeColor, Light, LightKind, Material, MeshKind, MeshRef, ParticleEmitter, RenderContext,
    Tonemap,
};
use glam::Vec3;

const SIZE: u32 = 48;

fn scratch_assets_dir() -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!("engine-render-haze-{}-{n}", std::process::id()))
}

/// The environment-map fixtures in engine-cli's asset store (the day test
/// sky, sun at +X).
const DAY_SKY: &str = "fb265f059bc1b2c95cf5f7232dbfedfdbd0ea884d5a92019f9b05c24316863a4";

fn environment_map_assets() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../engine-cli/tests/fixtures/assets")
}

/// A camera at `eye` looking at `target`, with no tone curve, so a pixel
/// is its radiance clamped and sRGB-encoded.
fn camera(eye: Vec3, target: Vec3) -> (Transform, Camera) {
    (
        Transform::from_position(eye),
        Camera {
            target,
            fov_y_degrees: 45.0,
            near: 0.1,
            far: 1000.0,
            exposure: 0.0,
            tonemap: Tonemap::None,
            msaa: 4,
            bloom: 0.0,
            shadow_distance: 100.0,
            view_model_fov_y_degrees: None,
        },
    )
}

fn mesh() -> MeshRef {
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

/// A black, rough cube glowing `emissive`, `scale` metres across.
fn glowing_cube(position: Vec3, scale: f32, emissive: f32) -> (Transform, MeshRef, Material) {
    (
        Transform {
            position,
            scale: Vec3::splat(scale),
            ..Transform::default()
        },
        mesh(),
        Material {
            color: [0.0; 3],
            roughness: 1.0,
            emissive: [emissive; 3],
            ..Material::default()
        },
    )
}

/// No light at all: a dark sun (so no fallback is synthesized) and a dark
/// environment, so a black emissive cube is exactly its emission.
fn dark() -> ((Transform, Light), EnvironmentSettings) {
    (
        (
            Transform::default(),
            Light {
                kind: LightKind::Directional {
                    direction: Vec3::new(0.0, -1.0, 0.0),
                },
                color: [1.0; 3],
                intensity: 0.0,
                casts_shadow: false,
            },
        ),
        EnvironmentSettings {
            intensity: 0.0,
            ..EnvironmentSettings::default()
        },
    )
}

fn haze(density: f32, color: HazeColor) -> Haze {
    Haze {
        density,
        color,
        ..Haze::OFF
    }
}

fn render(
    world: &hecs::World,
    assets: &Path,
    environment: EnvironmentSettings,
) -> image::RgbaImage {
    render_scene(world, SIZE, SIZE, assets, environment).unwrap()
}

fn center(image: &image::RgbaImage) -> [u8; 3] {
    let p = image.get_pixel(SIZE / 2, SIZE / 2).0;
    [p[0], p[1], p[2]]
}

fn srgb(linear: f32) -> f32 {
    let c = linear.clamp(0.0, 1.0);
    255.0
        * if c <= 0.003_130_8 {
            12.92 * c
        } else {
            1.055 * c.powf(1.0 / 2.4) - 0.055
        }
}

fn linear(srgb: u8) -> f32 {
    let c = f32::from(srgb) / 255.0;
    if c <= 0.040_45 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn assert_close(got: [u8; 3], want: [f32; 3], tolerance: f32, what: &str) {
    for (g, w) in got.iter().zip(want) {
        assert!(
            (f32::from(*g) - srgb(w)).abs() <= tolerance,
            "{what}: got {got:?}, want ~{:?}",
            want.map(srgb)
        );
    }
}

/// At its default, and at density 0 whatever its other fields say, haze is
/// off and the frame is byte-identical to one without it.
#[test]
fn haze_at_density_zero_changes_nothing() {
    let mut world = hecs::World::new();
    world.spawn(camera(Vec3::new(0.0, 1.0, 6.0), Vec3::ZERO));
    world.spawn(glowing_cube(Vec3::ZERO, 1.0, 0.0));
    world.spawn(glowing_cube(Vec3::new(1.0, 0.0, -40.0), 4.0, 0.0));
    let assets = scratch_assets_dir();
    let plain = render(&world, &assets, EnvironmentSettings::default());
    let off = EnvironmentSettings {
        haze: Haze {
            density: 0.0,
            height_falloff: 0.3,
            base_height: 2.0,
            start_distance: 1.0,
            color: HazeColor::Linear([1.0, 0.0, 0.0]),
            sun_scatter: 1.0,
            sun_anisotropy: 0.5,
        },
        ..EnvironmentSettings::default()
    };
    assert!(render(&world, &assets, off) == plain);
}

/// Along a level ray the surface keeps `exp(−density · (d − start))` of
/// its light: a cube glowing 1 at 30 m behind black haze of density 0.02,
/// starting at 5 m, reads `exp(−0.5)`. Within the start nothing changes.
#[test]
fn a_level_ray_keeps_exp_minus_density_times_distance_past_the_start() {
    let assets = scratch_assets_dir();
    let (sun, environment) = dark();
    let frame = |position: Vec3, haze: Haze| {
        let mut world = hecs::World::new();
        world.spawn(sun);
        // The face's center, so the center pixel's ray ends there.
        world.spawn(camera(Vec3::ZERO, position + Vec3::Z));
        world.spawn(glowing_cube(position, 2.0, 1.0));
        render(
            &world,
            &assets,
            EnvironmentSettings {
                haze,
                ..environment.clone()
            },
        )
    };
    let black = Haze {
        start_distance: 5.0,
        ..haze(0.02, HazeColor::Linear([0.0; 3]))
    };
    // The face is 30 m away.
    let far = frame(Vec3::new(0.0, 0.0, -31.0), black.clone());
    assert_close(center(&far), [(-0.02f32 * 25.0).exp(); 3], 1.5, "30 m");
    // The face is 4 m away, inside the start: exactly the clear frame.
    let near = Vec3::new(0.0, 0.0, -5.0);
    assert!(frame(near, black) == frame(near, Haze::OFF));
}

/// With a height falloff the fog is integrated exactly along a climbing
/// ray: `σ · L · (1 − e^(−k·Δy)) / (k·Δy)` from where it starts, `σ` the
/// extinction there.
#[test]
fn a_climbing_ray_integrates_the_height_falloff_exactly() {
    let assets = scratch_assets_dir();
    let (sun, environment) = dark();
    let eye = Vec3::new(0.0, 2.0, 0.0);
    let face = Vec3::new(0.0, 22.0, -40.0);
    let mut world = hecs::World::new();
    world.spawn(sun);
    world.spawn(camera(eye, face));
    // The cube's face toward the camera is centered on `face`: a big
    // cube turned to face it.
    let toward = (eye - face).normalize();
    let rotation = glam::Quat::from_rotation_arc(Vec3::Z, toward);
    world.spawn((
        Transform {
            position: face - toward * 2.0,
            rotation,
            scale: Vec3::splat(4.0),
        },
        mesh(),
        Material {
            color: [0.0; 3],
            roughness: 1.0,
            emissive: [1.0; 3],
            ..Material::default()
        },
    ));
    let haze = Haze {
        density: 0.05,
        height_falloff: 0.08,
        base_height: 6.0,
        start_distance: 3.0,
        ..haze(0.0, HazeColor::Linear([0.0; 3]))
    };
    let image = render(
        &world,
        &assets,
        EnvironmentSettings {
            haze: haze.clone(),
            ..environment
        },
    );
    let ray = face - eye;
    let v = ray.normalize();
    let travel = ray.length() - haze.start_distance;
    let sigma = haze.density
        * (-haze.height_falloff * (eye.y - haze.base_height)).exp()
        * (-haze.height_falloff * v.y * haze.start_distance).exp();
    let x = haze.height_falloff * v.y * travel;
    let want = (-sigma * travel * (1.0 - (-x).exp()) / x).exp();
    let got = linear(center(&image)[0]);
    assert!(
        (got - want).abs() < 0.01,
        "transmittance {got}, want {want}"
    );
    // Fog as thick all the way as where it starts would leave far less.
    assert!(want > (-sigma * travel).exp() + 0.15);
}

/// Far away a surface takes the haze's color, whatever its alpha mode:
/// opaque, a cutout, or see-through with something as hazed behind it.
#[test]
fn far_surfaces_of_every_alpha_mode_fade_to_the_haze_color() {
    let assets = scratch_assets_dir();
    let color = [0.2, 0.4, 0.8];
    for mode in [AlphaMode::Opaque, AlphaMode::Mask, AlphaMode::Blend] {
        let mut world = hecs::World::new();
        world.spawn(camera(Vec3::ZERO, Vec3::new(0.0, 0.0, -100.0)));
        let (transform, mesh, material) = glowing_cube(Vec3::new(0.0, 0.0, -100.0), 30.0, 0.0);
        world.spawn((
            transform,
            mesh,
            Material {
                color: [0.9, 0.1, 0.1],
                alpha_mode: mode,
                alpha: 0.6,
                ..material
            },
        ));
        world.spawn(glowing_cube(Vec3::new(0.0, 0.0, -200.0), 60.0, 1.0));
        let hazed = render(
            &world,
            &assets,
            EnvironmentSettings {
                haze: haze(0.2, HazeColor::Linear(color)),
                ..EnvironmentSettings::default()
            },
        );
        assert_close(center(&hazed), color, 1.5, &format!("{mode:?}"));
    }
}

/// `color = "sky"` is the environment's own color: under a uniform
/// fallback environment, far surfaces take exactly its radiance.
#[test]
fn sky_haze_takes_the_environments_color() {
    let assets = scratch_assets_dir();
    let sky = [0.3, 0.45, 0.7];
    let mut world = hecs::World::new();
    world.spawn(camera(Vec3::ZERO, Vec3::new(0.0, 0.0, -100.0)));
    world.spawn(glowing_cube(Vec3::new(0.0, 0.0, -100.0), 30.0, 0.0));
    let environment = EnvironmentSettings {
        sky_color: sky,
        ground_color: sky,
        intensity: 0.5,
        haze: haze(0.3, HazeColor::Sky),
        ..EnvironmentSettings::default()
    };
    let hazed = render(&world, &assets, environment);
    assert_close(center(&hazed), sky.map(|c| c * 0.5), 1.5, "sky haze");
}

/// The sky is already the view through the whole atmosphere: a frame of
/// sky alone is the same with haze as without, and a far surface in sky
/// haze takes the sky's color around it.
#[test]
fn the_sky_is_never_hazed_and_far_ground_fades_into_it() {
    let assets = environment_map_assets();
    let base = EnvironmentSettings {
        map: Some(DAY_SKY.to_string()),
        ..EnvironmentSettings::default()
    };
    let hazy = EnvironmentSettings {
        haze: haze(0.5, HazeColor::Sky),
        ..base.clone()
    };
    let eye = Vec3::new(0.0, 1.0, 0.0);
    let toward = Vec3::new(-0.3, 1.0, -100.0);
    let mut sky_only = hecs::World::new();
    sky_only.spawn(camera(eye, toward));
    let sunny = EnvironmentSettings {
        haze: Haze {
            sun_scatter: 0.5,
            ..hazy.haze.clone()
        },
        ..base.clone()
    };
    assert!(render(&sky_only, &assets, sunny) == render(&sky_only, &assets, base.clone()));

    // A wall far away, its top just below the horizon: hazed, it's within
    // a few levels of the sky just above it.
    let mut wall = hecs::World::new();
    wall.spawn(camera(eye, eye + Vec3::new(0.0, 0.0, -1.0)));
    wall.spawn((
        Transform {
            position: Vec3::new(0.0, -50.0, -200.0),
            scale: Vec3::new(1000.0, 100.0, 1.0),
            ..Transform::default()
        },
        mesh(),
        Material::default(),
    ));
    let image = render(&wall, &assets, hazy);
    let row = |y: u32| -> [f64; 3] {
        let mut sum = [0.0; 3];
        for x in 0..SIZE {
            let p = image.get_pixel(x, y).0;
            for c in 0..3 {
                sum[c] += f64::from(p[c]);
            }
        }
        sum.map(|s| s / f64::from(SIZE))
    };
    // The horizon is at the middle row (the eye is 1 m up, looking level,
    // and the wall's top is at the horizon's height 200 m out, ~0.3°).
    let (above, below) = (row(SIZE / 2 - 3), row(SIZE / 2 + 3));
    for c in 0..3 {
        assert!(
            (above[c] - below[c]).abs() < 12.0,
            "sky {above:?} vs hazed wall {below:?}"
        );
    }
}

fn emitter_at(position: Vec3) -> (Transform, ParticleEmitter) {
    (
        Transform::from_position(position),
        ParticleEmitter {
            velocity: [0.0, 0.5, 0.0],
            color_start: [3.0, 1.2, 0.3],
            size_start: 2.0,
            age: 2.0,
            ..ParticleEmitter::new(40.0, 1.5)
        },
    )
}

/// Particles add light: haze dims it with distance, and adds none of its
/// own color where only particles are.
#[test]
fn haze_dims_particles_and_adds_nothing_to_them() {
    let assets = scratch_assets_dir();
    let eye = Vec3::new(0.0, 0.0, 30.0);
    let mut world = hecs::World::new();
    world.spawn(camera(eye, Vec3::ZERO));
    world.spawn(emitter_at(Vec3::ZERO));
    let mut empty = hecs::World::new();
    empty.spawn(camera(eye, Vec3::ZERO));
    let with = |density: f32| EnvironmentSettings {
        haze: haze(density, HazeColor::Linear([5.0, 5.0, 5.0])),
        ..EnvironmentSettings::default()
    };
    let total = |image: &image::RgbaImage| -> u64 {
        image
            .pixels()
            .map(|p| u64::from(p[0]) + u64::from(p[1]))
            .sum()
    };
    let clear = render(&world, &assets, EnvironmentSettings::default());
    let dimmed = render(&world, &assets, with(0.02));
    let nothing = render(&empty, &assets, EnvironmentSettings::default());
    assert!(
        total(&dimmed) < total(&clear),
        "haze didn't dim the particles"
    );
    assert!(total(&dimmed) > total(&nothing), "the particles vanished");
    // So thick that no particle light gets through: the frame is the
    // empty one, with no haze color added.
    assert!(render(&world, &assets, with(2.0)) == nothing);
}

/// Every bad value fails the frame with `RENDER_INVALID_ENVIRONMENT`.
#[test]
fn bad_haze_values_are_structured_errors() {
    let mut world = hecs::World::new();
    world.spawn(camera(Vec3::new(0.0, 1.0, 5.0), Vec3::ZERO));
    let assets = scratch_assets_dir();
    let bad = [
        Haze {
            density: -0.1,
            ..Haze::OFF
        },
        Haze {
            density: f32::NAN,
            ..Haze::OFF
        },
        Haze {
            height_falloff: -1.0,
            ..haze(0.01, HazeColor::Sky)
        },
        Haze {
            base_height: f32::INFINITY,
            ..haze(0.01, HazeColor::Sky)
        },
        Haze {
            start_distance: -5.0,
            ..haze(0.01, HazeColor::Sky)
        },
        haze(0.01, HazeColor::Linear([0.5, -0.1, 0.5])),
        Haze {
            sun_scatter: f32::NAN,
            ..haze(0.01, HazeColor::Sky)
        },
        Haze {
            sun_anisotropy: 1.0,
            ..haze(0.01, HazeColor::Sky)
        },
    ];
    for haze in bad {
        let environment = EnvironmentSettings {
            haze: haze.clone(),
            ..EnvironmentSettings::default()
        };
        match render_scene(&world, 8, 8, &assets, environment) {
            Err(e) => assert_eq!(e.code(), "RENDER_INVALID_ENVIRONMENT", "{haze:?}"),
            Ok(_) => panic!("{haze:?} rendered"),
        }
    }
}

/// One context follows the haze from frame to frame as fresh ones draw
/// each frame: switched on, thickened, recolored, turned with the map,
/// switched off.
#[test]
fn a_reused_context_follows_the_haze_between_frames() {
    let assets = environment_map_assets();
    let mut world = hecs::World::new();
    world.spawn(camera(Vec3::new(0.0, 2.0, 0.0), Vec3::new(0.0, 0.0, -60.0)));
    world.spawn((
        Transform {
            position: Vec3::new(0.0, -1.0, -60.0),
            scale: Vec3::new(200.0, 1.0, 120.0),
            ..Transform::default()
        },
        mesh(),
        Material::default(),
    ));
    world.spawn(emitter_at(Vec3::new(0.0, 1.0, -30.0)));
    let day = EnvironmentSettings {
        map: Some(DAY_SKY.to_string()),
        ..EnvironmentSettings::default()
    };
    let frames = [
        day.clone(),
        EnvironmentSettings {
            haze: haze(0.01, HazeColor::Sky),
            ..day.clone()
        },
        EnvironmentSettings {
            haze: Haze {
                height_falloff: 0.2,
                sun_scatter: 1.0,
                ..haze(0.03, HazeColor::Sky)
            },
            ..day.clone()
        },
        EnvironmentSettings {
            map_rotation: 120.0,
            haze: haze(0.03, HazeColor::Sky),
            ..day.clone()
        },
        EnvironmentSettings {
            haze: haze(0.03, HazeColor::Linear([1.0, 0.5, 0.2])),
            ..day.clone()
        },
        day,
    ];
    let fresh: Vec<_> = frames
        .iter()
        .map(|e| render(&world, &assets, e.clone()))
        .collect();
    for i in 1..fresh.len() - 1 {
        assert!(fresh[i] != fresh[i - 1], "frame {i} didn't change");
    }
    let mut ctx = RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap();
    for (i, (environment, want)) in frames.iter().zip(&fresh).enumerate() {
        let got =
            render_scene_with_context(&mut ctx, &world, SIZE, SIZE, &assets, environment.clone())
                .unwrap();
        assert!(&got == want, "frame {i} differs from a fresh context's");
    }
}
