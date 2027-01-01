//! A reused context keeps its drawables, their batches and its shadow maps
//! across frames (ADR-0058). Whatever changes between frames, the frame it
//! draws must be the one a fresh context draws.

use std::path::Path;

use engine_core::Transform;
use engine_render::{
    render_scene, render_scene_with_context, AlphaMode, Camera, EnvironmentSettings, Light,
    LightKind, Material, MeshKind, MeshRef, RenderContext,
};
use glam::{Quat, Vec3};

const SIZE: u32 = 96;

fn camera() -> (Transform, Camera) {
    (
        Transform::from_position(Vec3::new(4.0, 5.0, 9.0)),
        Camera {
            target: Vec3::new(0.0, 0.5, 0.0),
            fov_y_degrees: 50.0,
            near: 0.1,
            far: 100.0,
            exposure: 0.0,
            tonemap: Default::default(),
            msaa: 4,
            bloom: 0.0,
            shadow_distance: 30.0,
            view_model_fov_y_degrees: None,
        },
    )
}

fn mesh(mesh: MeshKind) -> MeshRef {
    MeshRef {
        mesh,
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

fn material(color: [f32; 3]) -> Material {
    Material {
        color,
        roughness: 0.8,
        ..Material::default()
    }
}

/// A ground, a row of cubes sharing one material (one instanced batch), a
/// red one, a sun casting cascades and a spot light casting its own view.
fn scene() -> (hecs::World, Vec<hecs::Entity>) {
    let mut world = hecs::World::new();
    world.spawn(camera());
    world.spawn((
        Transform {
            scale: Vec3::new(4.0, 1.0, 4.0),
            ..Transform::default()
        },
        mesh(MeshKind::Plane),
        material([0.6, 0.6, 0.6]),
    ));
    let mut cubes: Vec<_> = (0..6)
        .map(|i| {
            world.spawn((
                Transform::from_position(Vec3::new(i as f32 * 1.3 - 3.0, 0.5, -1.0)),
                mesh(MeshKind::Cube),
                material([0.3, 0.5, 0.8]),
            ))
        })
        .collect();
    cubes.push(world.spawn((
        Transform::from_position(Vec3::new(1.0, 0.5, 2.0)),
        mesh(MeshKind::Cube),
        material([0.8, 0.2, 0.2]),
    )));
    world.spawn((
        Transform::default(),
        Light {
            kind: LightKind::Directional {
                direction: Vec3::new(-0.4, -1.0, -0.3),
            },
            color: [1.0; 3],
            intensity: 3.0,
            casts_shadow: true,
        },
    ));
    world.spawn((
        Transform::from_position(Vec3::new(-2.0, 4.0, 2.0)),
        Light {
            kind: LightKind::Spot {
                direction: Vec3::new(0.3, -1.0, -0.4),
                range: 20.0,
                inner_cone_degrees: 20.0,
                outer_cone_degrees: 35.0,
            },
            color: [1.0, 0.8, 0.6],
            intensity: 40.0,
            casts_shadow: true,
        },
    ));
    (world, cubes)
}

/// A marker a game might add to a drawable, which moves the entity to
/// another archetype and so changes the order the ECS query yields it in.
struct Tagged;

#[test]
fn a_reused_context_draws_every_changed_frame_as_a_fresh_one_does() {
    let (mut world, cubes) = scene();
    let environment = EnvironmentSettings::default();
    let mut ctx = RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap();
    // The same frames culled on the CPU (ADR-0085): the same pixels and
    // the same stats, whichever culls.
    assert!(ctx.gpu_culling(), "lavapipe culls on the GPU");
    let mut cpu_ctx = RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap();
    cpu_ctx.set_gpu_culling(false);
    type Step = (&'static str, Box<dyn Fn(&mut hecs::World)>);
    let cube: [hecs::Entity; 7] = cubes.try_into().unwrap();
    let cube = move |i: usize| cube[i];
    let steps: Vec<Step> = vec![
        ("first frame", Box::new(|_| {})),
        ("nothing changed", Box::new(|_| {})),
        (
            "a cube moved",
            Box::new(move |w| {
                w.get::<&mut Transform>(cube(2)).unwrap().position.y += 0.7;
            }),
        ),
        (
            "a cube turned",
            Box::new(move |w| {
                w.get::<&mut Transform>(cube(3)).unwrap().rotation = Quat::from_rotation_y(0.6);
            }),
        ),
        (
            "a cube's color, splitting it off its batch",
            Box::new(move |w| {
                w.get::<&mut Material>(cube(1)).unwrap().color = [0.1, 0.9, 0.1];
            }),
        ),
        (
            "its color back, merging it again",
            Box::new(move |w| {
                w.get::<&mut Material>(cube(1)).unwrap().color = [0.3, 0.5, 0.8];
            }),
        ),
        (
            "a cube's mesh",
            Box::new(move |w| {
                w.get::<&mut MeshRef>(cube(4)).unwrap().mesh = MeshKind::Sphere;
            }),
        ),
        (
            "a cube stops casting",
            Box::new(move |w| {
                w.get::<&mut MeshRef>(cube(6)).unwrap().casts_shadow = false;
            }),
        ),
        (
            "a cube hidden (ADR-0060), and its shadow with it",
            Box::new(move |w| {
                w.get::<&mut MeshRef>(cube(2)).unwrap().visible = false;
            }),
        ),
        (
            "the hidden cube moved",
            Box::new(move |w| {
                w.get::<&mut Transform>(cube(2)).unwrap().position.x += 0.4;
            }),
        ),
        (
            "and shown again where it is now",
            Box::new(move |w| {
                w.get::<&mut MeshRef>(cube(2)).unwrap().visible = true;
            }),
        ),
        (
            "a component added elsewhere reorders the query",
            Box::new(move |w| {
                w.insert_one(cube(0), Tagged).unwrap();
            }),
        ),
        (
            "a cube despawned",
            Box::new(move |w| {
                w.despawn(cube(5)).unwrap();
            }),
        ),
        (
            "a cube spawned",
            Box::new(|w| {
                w.spawn((
                    Transform::from_position(Vec3::new(-1.5, 0.5, 2.5)),
                    mesh(MeshKind::Cube),
                    material([0.3, 0.5, 0.8]),
                ));
            }),
        ),
        (
            "-0.0 for 0.0, the same value but not the same bits",
            Box::new(move |w| {
                w.get::<&mut Transform>(cube(0)).unwrap().position.z = -0.0;
            }),
        ),
        (
            "the camera moved",
            Box::new(|w| {
                let mut q = w.query::<(&mut Transform, &Camera)>();
                let (_, (t, _)) = q.iter().next().unwrap();
                t.position.x -= 1.5;
            }),
        ),
        (
            "the spot light moved",
            Box::new(|w| {
                let mut q = w.query::<(&mut Transform, &Light)>();
                for (_, (t, light)) in q.iter() {
                    if matches!(light.kind, LightKind::Spot { .. }) {
                        t.position.x += 1.0;
                    }
                }
            }),
        ),
        (
            "the spot light switched off",
            Box::new(|w| {
                let mut q = w.query::<&mut Light>();
                for (_, light) in q.iter() {
                    if matches!(light.kind, LightKind::Spot { .. }) {
                        light.casts_shadow = false;
                    }
                }
            }),
        ),
        (
            "and on again",
            Box::new(|w| {
                let mut q = w.query::<&mut Light>();
                for (_, light) in q.iter() {
                    if matches!(light.kind, LightKind::Spot { .. }) {
                        light.casts_shadow = true;
                    }
                }
            }),
        ),
        // Every way of writing a component replaces its column's change
        // stamp (ADR-0077), so each is seen.
        (
            "every transform handed out, none written",
            Box::new(|w| w.query_mut::<&mut Transform>().into_iter().for_each(|_| ())),
        ),
        (
            "a cube moved through a query",
            Box::new(move |w| {
                for (e, t) in w.query_mut::<&mut Transform>() {
                    if e == cube(3) {
                        t.position.z += 0.5;
                    }
                }
            }),
        ),
        (
            "a cube moved through its entity",
            Box::new(move |w| {
                let e = w.entity(cube(4)).unwrap();
                e.get::<&mut Transform>().unwrap().position.x -= 0.3;
            }),
        ),
        (
            "a cube's material replaced whole",
            Box::new(move |w| {
                w.insert_one(cube(1), material([0.9, 0.2, 0.2])).unwrap();
            }),
        ),
        (
            "every mesh in an archetype changed through its column",
            Box::new(move |w| {
                for archetype in w.archetypes() {
                    if let Some(mut meshes) = archetype.get::<&mut MeshRef>() {
                        meshes.iter_mut().for_each(|m| m.casts_shadow = true);
                    }
                }
            }),
        ),
        ("nothing changed again", Box::new(|_| {})),
    ];
    for (what, step) in steps {
        step(&mut world);
        let reused = render_scene_with_context(
            &mut ctx,
            &world,
            SIZE,
            SIZE,
            Path::new("."),
            environment.clone(),
        )
        .unwrap();
        let stats = ctx.last_stats();
        let fresh = render_scene(&world, SIZE, SIZE, Path::new("."), environment.clone()).unwrap();
        assert!(
            reused == fresh,
            "{what}: the reused context drew a different frame"
        );
        // A fresh context's stats, for the same frame.
        let mut fresh_ctx = RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap();
        render_scene_with_context(
            &mut fresh_ctx,
            &world,
            SIZE,
            SIZE,
            Path::new("."),
            environment.clone(),
        )
        .unwrap();
        assert_eq!(stats, fresh_ctx.last_stats(), "{what}: stats differ");
        let cpu = render_scene_with_context(
            &mut cpu_ctx,
            &world,
            SIZE,
            SIZE,
            Path::new("."),
            environment.clone(),
        )
        .unwrap();
        assert!(cpu == reused, "{what}: culled on the CPU, another frame");
        assert_eq!(cpu_ctx.last_stats(), stats, "{what}: culled on the CPU");
    }
}

/// A drawable that fails validation is an error every frame it's there,
/// not only the first (the cache keeps nothing from a failed frame), and
/// the frame after it's fixed draws as a fresh context does.
#[test]
fn an_invalid_drawable_fails_every_frame_until_fixed() {
    let (world, cubes) = scene();
    let environment = EnvironmentSettings::default();
    let mut ctx = RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap();
    let render = |ctx: &mut RenderContext, world: &hecs::World| {
        render_scene_with_context(ctx, world, SIZE, SIZE, Path::new("."), environment.clone())
    };
    render(&mut ctx, &world).unwrap();
    world.get::<&mut Material>(cubes[1]).unwrap().alpha = 2.0;
    for _ in 0..2 {
        let err = render(&mut ctx, &world).unwrap_err();
        assert_eq!(err.code(), "RENDER_INVALID_MATERIAL", "{err:?}");
    }
    world.get::<&mut Material>(cubes[1]).unwrap().alpha = 1.0;
    let reused = render(&mut ctx, &world).unwrap();
    let fresh = render_scene(&world, SIZE, SIZE, Path::new("."), environment.clone()).unwrap();
    assert!(reused == fresh);
}

/// A hidden mesh (`MeshRef.visible = false`, ADR-0060) is drawn by no
/// pass: the frame is the one drawn with it despawned, its shadow gone
/// too, and it isn't a candidate for the camera's culling.
#[test]
fn a_hidden_mesh_draws_what_the_scene_without_it_draws() {
    let environment = EnvironmentSettings::default();
    let render = |world: &hecs::World| {
        let mut ctx = RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap();
        let image = render_scene_with_context(
            &mut ctx,
            world,
            SIZE,
            SIZE,
            Path::new("."),
            environment.clone(),
        )
        .unwrap();
        (image, ctx.last_stats())
    };
    let (world, cubes) = scene();
    let (shown, shown_stats) = render(&world);
    // The red cube, in front: hidden, then despawned.
    world.get::<&mut MeshRef>(cubes[6]).unwrap().visible = false;
    let (hidden, hidden_stats) = render(&world);
    let (mut without, _) = scene();
    without.despawn(cubes[6]).unwrap();
    let (despawned, despawned_stats) = render(&without);
    assert!(hidden != shown, "hiding the red cube changed nothing");
    assert!(hidden == despawned, "a hidden mesh still draws something");
    assert_eq!(hidden_stats.drawables, shown_stats.drawables);
    assert_eq!(hidden_stats.main, despawned_stats.main);
    assert_eq!(hidden_stats.shadow, despawned_stats.shadow);
}

/// A pane that casts no shadow is in no class, seen or hidden, so only the
/// list of see-through things changes when it's shown.
#[test]
fn a_see_through_mesh_is_drawn_once_its_shown() {
    let (mut world, _) = scene();
    let pane = world.spawn((
        Transform::from_position(Vec3::new(1.0, 1.5, 4.0)),
        MeshRef {
            casts_shadow: false,
            visible: false,
            ..mesh(MeshKind::Cube)
        },
        Material {
            alpha_mode: AlphaMode::Blend,
            alpha: 0.5,
            ..material([0.1, 0.8, 0.1])
        },
    ));
    let mut ctx = RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap();
    for visible in [false, true, false] {
        world.get::<&mut MeshRef>(pane).unwrap().visible = visible;
        let environment = EnvironmentSettings::default();
        let dir = Path::new("unused");
        let kept =
            render_scene_with_context(&mut ctx, &world, SIZE, SIZE, dir, environment.clone());
        let fresh = render_scene(&world, SIZE, SIZE, dir, environment);
        assert!(kept.unwrap() == fresh.unwrap(), "visible: {visible}");
    }
}
