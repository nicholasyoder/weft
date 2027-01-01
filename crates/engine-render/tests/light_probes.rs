//! Light probes (ADR-0054) through a reused `RenderContext`: whatever the
//! context captured before, a frame renders exactly as a fresh context
//! renders it, whether the environment, a light, a probe or a mesh the
//! probes don't see changed in between; and the environment relights the
//! probes with no recapture.

use std::path::Path;

use engine_core::Transform;
use engine_render::{
    render_scene, render_scene_with_context, Camera, EnvironmentSettings, Light, LightKind,
    LightProbe, Material, MeshKind, MeshRef, RenderContext,
};
use glam::{Quat, Vec3};

const SIZE: u32 = 96;

fn mesh(
    kind: MeshKind,
    position: Vec3,
    scale: Vec3,
    color: [f32; 3],
    in_light_probes: bool,
) -> (Transform, MeshRef, Material) {
    (
        Transform {
            position,
            rotation: Quat::IDENTITY,
            scale,
        },
        MeshRef {
            mesh: kind,
            skin: None,
            tangent: None,
            casts_shadow: true,
            two_sided_shadow: false,
            in_light_probes,
            receives_decals: true,
            visible: true,
            lod: None,
        },
        Material {
            color,
            ..Material::default()
        },
    )
}

/// What changes between frames.
#[derive(Clone, Copy)]
struct Setup {
    sun: f32,
    probe: Option<Vec3>,
    unseen: Vec3,
    environment: f32,
}

const BASE: Setup = Setup {
    sun: 3.0,
    probe: Some(Vec3::new(6.4, 3.4, 6.4)),
    unseen: Vec3::new(1.0, 0.5, -1.0),
    environment: 1.0,
};

/// A 6 m room with a window in its left wall, seen through its open front
/// (its front wall a one-sided plane facing in), lit by a sun through the
/// window, a hemisphere sky, and a probe filling the room; and a cube in
/// it that the probe doesn't see.
fn room(setup: Setup) -> (hecs::World, EnvironmentSettings) {
    let mut world = hecs::World::new();
    world.spawn((
        Transform::from_position(Vec3::new(0.6, 1.9, 6.2)),
        Camera {
            target: Vec3::new(-0.2, 1.0, 0.0),
            fov_y_degrees: 60.0,
            near: 0.1,
            far: 100.0,
            exposure: 0.0,
            tonemap: Default::default(),
            msaa: 4,
            bloom: 0.0,
            shadow_distance: engine_render::DEFAULT_SHADOW_DISTANCE,
            view_model_fov_y_degrees: None,
        },
    ));
    world.spawn((
        Transform::default(),
        Light {
            kind: LightKind::Directional {
                direction: Vec3::new(0.75, -0.6, -0.3),
            },
            color: [1.0, 0.95, 0.85],
            intensity: setup.sun,
            casts_shadow: true,
        },
    ));
    let wall = [0.75, 0.72, 0.68];
    world.spawn(mesh(
        MeshKind::Plane,
        Vec3::ZERO,
        Vec3::new(5.0, 1.0, 5.0),
        [0.6; 3],
        true,
    ));
    for (position, scale) in [
        ([0.0, 1.5, -3.1], [6.4, 3.0, 0.2]),
        ([3.1, 1.5, 0.0], [0.2, 3.0, 6.4]),
        ([-3.1, 0.4, 0.0], [0.2, 0.8, 6.4]),
        ([-3.1, 2.7, 0.0], [0.2, 0.6, 6.4]),
        ([-3.1, 1.6, -2.6], [0.2, 1.6, 1.2]),
        ([-3.1, 1.6, 2.1], [0.2, 1.6, 2.2]),
        ([0.0, 3.1, 0.0], [6.4, 0.2, 6.4]),
    ] {
        world.spawn(mesh(
            MeshKind::Cube,
            Vec3::from_array(position),
            Vec3::from_array(scale),
            wall,
            true,
        ));
    }
    let (mut transform, mut mesh_ref, material) = mesh(
        MeshKind::Plane,
        Vec3::new(0.0, 1.5, 3.0),
        Vec3::new(1.6, 1.0, 0.8),
        wall,
        true,
    );
    transform.rotation = Quat::from_rotation_x(-std::f32::consts::FRAC_PI_2);
    mesh_ref.two_sided_shadow = true;
    world.spawn((transform, mesh_ref, material));
    world.spawn(mesh(
        MeshKind::Cube,
        setup.unseen,
        Vec3::ONE,
        [0.9, 0.2, 0.1],
        false,
    ));
    if let Some(size) = setup.probe {
        world.spawn((
            Transform::from_position(Vec3::new(0.0, 1.5, 0.0)),
            LightProbe {
                size,
                blend_distance: Vec3::splat(0.2),
                box_projection: true,
            },
        ));
    }
    let environment = EnvironmentSettings {
        sky_color: [0.55, 0.7, 1.0],
        ground_color: [0.3, 0.25, 0.2],
        intensity: setup.environment,
        ..EnvironmentSettings::default()
    };
    (world, environment)
}

fn fresh(setup: Setup) -> image::RgbaImage {
    let (world, environment) = room(setup);
    render_scene(&world, SIZE, SIZE, Path::new("."), environment).unwrap()
}

/// Every change, through one context, renders as a fresh context does:
/// the probes are recaptured when what they see changes (a light, the
/// probe itself, the probes coming back), and only then; the environment
/// and a mesh they don't see aren't part of a capture at all.
#[test]
fn a_reused_context_renders_what_a_fresh_one_does() {
    let mut ctx = RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap();
    let frames = [
        ("base", BASE),
        (
            "brighter sky",
            Setup {
                environment: 3.0,
                ..BASE
            },
        ),
        ("dimmer sun", Setup { sun: 1.0, ..BASE }),
        (
            "unseen cube moved",
            Setup {
                sun: 1.0,
                unseen: Vec3::new(-1.0, 0.5, 0.5),
                ..BASE
            },
        ),
        (
            "smaller probe",
            Setup {
                probe: Some(Vec3::new(4.0, 3.4, 6.4)),
                ..BASE
            },
        ),
        (
            "no probe",
            Setup {
                probe: None,
                ..BASE
            },
        ),
        ("base again", BASE),
    ];
    for (name, setup) in frames {
        let (world, environment) = room(setup);
        let reused =
            render_scene_with_context(&mut ctx, &world, SIZE, SIZE, Path::new("."), environment)
                .unwrap();
        assert!(reused == fresh(setup), "{name}: the reused context differs");
    }
}

/// The environment's intensity relights the room through the probe's sky
/// visibility and bounce, with no recapture: inside the room a brighter
/// sky is brighter, and with no sun the light inside scales with it.
#[test]
fn the_environment_relights_a_probe_without_a_recapture() {
    let dark = Setup {
        sun: 0.0,
        environment: 1.0,
        ..BASE
    };
    let bright = Setup {
        environment: 2.0,
        ..dark
    };
    let (dark, bright) = (fresh(dark), fresh(bright));
    // The back wall, inside the room.
    let mean = |image: &image::RgbaImage| {
        let mut sum = 0.0;
        for y in 30..38 {
            for x in 48..56 {
                sum += f64::from(image.get_pixel(x, y).0[1]);
            }
        }
        sum / 64.0
    };
    let (dark, bright) = (mean(&dark), mean(&bright));
    assert!(bright > 1.2 * dark && dark > 2.0, "{dark} → {bright}");
}

/// Hiding a mesh (ADR-0060) the probes don't see doesn't recapture them;
/// hiding one they see does, and the probes then see the room without
/// it. Either way the frame is a fresh context's.
#[test]
fn hiding_a_mesh_recaptures_only_when_the_probes_see_it() {
    let mut ctx = RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap();
    let (world, environment) = room(BASE);
    let mut render = |world: &hecs::World| {
        let reused = render_scene_with_context(
            &mut ctx,
            world,
            SIZE,
            SIZE,
            Path::new("."),
            environment.clone(),
        )
        .unwrap();
        let fresh = render_scene(world, SIZE, SIZE, Path::new("."), environment.clone()).unwrap();
        assert!(reused == fresh, "the reused context differs");
        (reused, ctx.last_stats().probes.views > 0)
    };
    let (_, captured) = render(&world);
    assert!(captured, "the first frame captures");
    let find = |world: &hecs::World, seen: bool| {
        world
            .query::<&MeshRef>()
            .iter()
            .find(|(_, m)| m.in_light_probes == seen && m.mesh == MeshKind::Cube)
            .map(|(e, _)| e)
            .unwrap()
    };
    let unseen = find(&world, false);
    world.get::<&mut MeshRef>(unseen).unwrap().visible = false;
    let (_, captured) = render(&world);
    assert!(
        !captured,
        "hiding a mesh the probes don't see recaptured them"
    );
    world.get::<&mut MeshRef>(unseen).unwrap().visible = true;
    let (_, captured) = render(&world);
    assert!(
        !captured,
        "showing a mesh the probes don't see recaptured them"
    );

    // A wall the probes see: hidden, the room is lit as if it weren't
    // there (the probes recaptured), which is what despawning it draws.
    let wall = find(&world, true);
    world.get::<&mut MeshRef>(wall).unwrap().visible = false;
    let (hidden, captured) = render(&world);
    assert!(
        captured,
        "hiding a mesh the probes see didn't recapture them"
    );
    let (_, captured) = render(&world);
    assert!(!captured, "a still hidden mesh recaptured them again");
    let (mut without, _) = room(BASE);
    without.despawn(wall).unwrap();
    let despawned =
        render_scene(&without, SIZE, SIZE, Path::new("."), environment.clone()).unwrap();
    assert!(hidden == despawned, "a hidden mesh is still in the probes");
    world.get::<&mut MeshRef>(wall).unwrap().visible = true;
    let (shown, captured) = render(&world);
    assert!(captured, "showing it didn't recapture them");
    assert!(shown != hidden);
}

/// A skinned mesh posed by its `JointPalette` (the alley's rat, ADR-0061):
/// out of the probes (`in_light_probes = false`, ADR-0059), a new pose
/// every frame recaptures nothing; in them, it recaptures. Either way the
/// frame is a fresh context's.
#[test]
fn an_animated_skinned_mesh_out_of_the_probes_never_recaptures_them() {
    use engine_core::JointPalette;

    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../engine-assets/tests/fixtures/skinned.gltf");
    let store_dir = std::env::temp_dir().join(format!(
        "engine-render-skinned-probes-{}",
        std::process::id()
    ));
    let imported =
        engine_assets::import_gltf(&fixture, &engine_assets::AssetStore::new(&store_dir)).unwrap();
    let part = &imported.parts[0];
    // The two-joint arm's forearm bent by `angle` about Z.
    let palette = |angle: f32| JointPalette {
        matrices: vec![
            glam::Mat4::IDENTITY.to_cols_array_2d(),
            (glam::Mat4::from_translation(Vec3::Y)
                * glam::Mat4::from_rotation_z(angle)
                * glam::Mat4::from_translation(-Vec3::Y))
            .to_cols_array_2d(),
        ],
    };

    for in_light_probes in [false, true] {
        let mut ctx = RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap();
        let (mut world, environment) = room(BASE);
        let arm = world.spawn((
            Transform::from_position(Vec3::new(1.0, 0.0, 0.5)),
            MeshRef {
                mesh: MeshKind::Asset(part.mesh_hash.clone()),
                skin: part.skin_hash.clone(),
                tangent: None,
                casts_shadow: true,
                two_sided_shadow: false,
                in_light_probes,
                receives_decals: true,
                visible: true,
                lod: None,
            },
            Material {
                color: [0.2, 0.8, 0.3],
                ..Material::default()
            },
            palette(0.0),
        ));
        let mut render = |world: &hecs::World| {
            let reused = render_scene_with_context(
                &mut ctx,
                world,
                SIZE,
                SIZE,
                &store_dir,
                environment.clone(),
            )
            .unwrap();
            let fresh = render_scene(world, SIZE, SIZE, &store_dir, environment.clone()).unwrap();
            assert!(reused == fresh, "the reused context differs");
            (reused, ctx.last_stats().probes.views > 0)
        };
        let (first, captured) = render(&world);
        assert!(captured, "the first frame captures");
        for (i, angle) in [0.4, 0.8, 1.2].into_iter().enumerate() {
            *world.get::<&mut JointPalette>(arm).unwrap() = palette(angle);
            let (frame, captured) = render(&world);
            assert!(frame != first, "pose {i} drew nothing new");
            assert_eq!(
                captured, in_light_probes,
                "pose {i}, in_light_probes = {in_light_probes}"
            );
        }
    }
    std::fs::remove_dir_all(&store_dir).ok();
}
