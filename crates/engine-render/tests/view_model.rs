//! View models (ADR-0122): drawn in the camera's space over the finished
//! world. Most scenes here use emissive materials and no tone mapping, so
//! a pixel's value is known by arithmetic.

use std::path::Path;

use engine_core::{AmbientOcclusion, JointPalette, Scatter, ScatterPlacement, Transform};
use engine_render::{
    render_scene, render_scene_with_context, AlphaMode, Camera, EnvironmentSettings, Light,
    LightKind, Material, MeshKind, MeshRef, RenderCamera, RenderContext, RenderError, Tonemap,
    ViewModel,
};
use glam::{Mat4, Quat, Vec3};
use image::{Rgba, RgbaImage};

const SIZE: u32 = 96;
const GUN: [f32; 3] = [0.0, 1.0, 0.0];
const WALL: [f32; 3] = [1.0, 0.0, 0.0];
const GREEN: Rgba<u8> = Rgba([0, 255, 0, 255]);

type Mesh = (Transform, MeshRef, Material);

fn camera(position: Vec3, target: Vec3) -> (Transform, Camera) {
    (
        Transform::from_position(position),
        Camera {
            target,
            fov_y_degrees: 60.0,
            near: 0.1,
            far: 100.0,
            exposure: 0.0,
            tonemap: Tonemap::None,
            msaa: 4,
            bloom: 0.0,
            shadow_distance: 50.0,
            view_model_fov_y_degrees: None,
        },
    )
}

fn sun(intensity: f32, casts_shadow: bool) -> (Transform, Light) {
    (
        Transform::default(),
        Light {
            kind: LightKind::Directional {
                direction: Vec3::new(0.0, -1.0, -0.2),
            },
            color: [1.0; 3],
            intensity,
            casts_shadow,
        },
    )
}

/// A camera at the origin looking along -Z, and no light.
fn world() -> hecs::World {
    let mut world = hecs::World::new();
    world.spawn(camera(Vec3::ZERO, Vec3::NEG_Z));
    world.spawn(sun(0.0, false));
    world
}

fn sky(radiance: f32) -> EnvironmentSettings {
    EnvironmentSettings {
        sky_color: [radiance; 3],
        ground_color: [radiance; 3],
        intensity: 1.0,
        ..EnvironmentSettings::default()
    }
}

fn glow(emissive: [f32; 3]) -> Material {
    Material {
        color: [0.0; 3],
        emissive,
        ..Material::default()
    }
}

fn white() -> Material {
    Material {
        color: [0.8; 3],
        ..Material::default()
    }
}

fn block(position: Vec3, scale: Vec3, material: Material) -> Mesh {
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

/// A barrel low and to the right, from 0.3 to 1.5 m ahead.
fn gun(material: Material) -> Mesh {
    block(
        Vec3::new(0.15, -0.15, -0.9),
        Vec3::new(0.1, 0.1, 1.2),
        material,
    )
}

/// A wall across the view half a metre ahead, which the gun reaches
/// through.
fn wall() -> Mesh {
    block(
        Vec3::new(0.0, 0.0, -0.55),
        Vec3::new(4.0, 4.0, 0.1),
        glow(WALL),
    )
}

fn hold(world: &mut hecs::World, mesh: Mesh) -> hecs::Entity {
    let (transform, mesh, material) = mesh;
    world.spawn((transform, mesh, material, ViewModel {}))
}

fn try_render(
    world: &hecs::World,
    environment: EnvironmentSettings,
) -> Result<RgbaImage, RenderError> {
    render_scene(world, SIZE, SIZE, Path::new("unused"), environment)
}

fn render(world: &hecs::World, environment: EnvironmentSettings) -> RgbaImage {
    try_render(world, environment).unwrap()
}

fn count(image: &RgbaImage, color: Rgba<u8>) -> usize {
    image.pixels().filter(|p| **p == color).count()
}

/// Pixels of `image` that are wholly `GUN`.
fn gun_pixels(image: &RgbaImage) -> usize {
    count(image, GREEN)
}

/// The mean column and row of the pixels wholly `GUN`.
fn gun_center(image: &RgbaImage) -> (f32, f32) {
    let seen: Vec<_> = image
        .enumerate_pixels()
        .filter(|(_, _, p)| **p == GREEN)
        .map(|(x, y, _)| (x as f32, y as f32))
        .collect();
    assert!(!seen.is_empty(), "nothing of it is seen");
    let n = seen.len() as f32;
    let sum = seen.iter().fold((0.0, 0.0), |s, p| (s.0 + p.0, s.1 + p.1));
    (sum.0 / n, sum.1 / n)
}

/// The point of it: a wall the weapon reaches through cuts nothing off it,
/// where the same mesh placed in the world loses all that's past the wall.
#[test]
fn no_wall_cuts_into_a_view_model() {
    for msaa in [1, 4] {
        let scene = |walled: bool, held: bool| {
            let mut world = world();
            for (_, camera) in world.query_mut::<&mut Camera>() {
                camera.msaa = msaa;
            }
            if walled {
                world.spawn(wall());
            }
            match held {
                true => hold(&mut world, gun(glow(GUN))),
                false => world.spawn(gun(glow(GUN))),
            };
            render(&world, sky(0.0))
        };
        let open = gun_pixels(&scene(false, true));
        assert!(open > 200, "{open} pixels of the gun in the open");
        let walled = scene(true, true);
        assert_eq!(gun_pixels(&walled), open, "msaa {msaa}: cut by the wall");
        // The rest is the wall, whole.
        assert!(count(&walled, Rgba([255, 0, 0, 255])) > 4000);

        // With one field of view it's where the world would have it.
        assert_eq!(gun_pixels(&scene(false, false)), open);
        let cut = gun_pixels(&scene(true, false));
        assert!(cut < open, "the wall does cut a mesh in the world: {cut}");
    }
}

/// Its own parts still hide each other, whatever order they come in.
#[test]
fn a_view_models_parts_hide_each_other() {
    let sight = block(
        Vec3::new(0.15, -0.15, -0.25),
        Vec3::splat(0.04),
        glow([0.0, 0.0, 1.0]),
    );
    let images = [false, true].map(|sight_first| {
        let mut world = world();
        world.spawn(wall());
        let mut parts = vec![gun(glow(GUN)), sight.clone()];
        if sight_first {
            parts.reverse();
        }
        for part in parts {
            hold(&mut world, part);
        }
        render(&world, sky(0.0))
    });
    assert!(images[0] == images[1]);
    assert!(count(&images[0], Rgba([0, 0, 255, 255])) > 20);
}

/// Nothing moves it: it's in the camera's space, wherever that looks.
#[test]
fn it_goes_with_the_camera() {
    let seen = |position: Vec3, target: Vec3| {
        let mut world = hecs::World::new();
        world.spawn(camera(position, target));
        world.spawn(sun(0.0, false));
        hold(&mut world, gun(glow(GUN)));
        render(&world, sky(0.0))
    };
    let (x, y) = gun_center(&seen(Vec3::ZERO, Vec3::NEG_Z));
    assert!(
        x > 48.0 && y > 48.0,
        "to the right of the middle and under it: {x}, {y}"
    );
    for (position, target) in [
        (Vec3::new(5.0, 2.0, -3.0), Vec3::new(9.0, 7.0, 4.0)),
        (Vec3::new(-40.0, 1.0, 12.0), Vec3::new(-40.0, -9.0, 12.0)),
    ] {
        let (moved_x, moved_y) = gun_center(&seen(position, target));
        assert!(
            (moved_x - x).abs() < 0.5 && (moved_y - y).abs() < 0.5,
            "{moved_x}, {moved_y} from {position}, not {x}, {y}"
        );
    }
}

/// The player's field of view widens the world and not the weapon, and
/// `view_model_point` says where in the world its muzzle is seen.
#[test]
fn it_keeps_its_own_field_of_view() {
    let muzzle = Vec3::new(0.12, -0.1, -0.8);
    let seen = |fov: f32, in_world: bool| {
        let (transform, mut camera) = camera(Vec3::new(3.0, 1.0, 2.0), Vec3::new(8.0, 0.0, 4.0));
        camera.fov_y_degrees = fov;
        camera.view_model_fov_y_degrees = Some(50.0);
        let mut world = hecs::World::new();
        world.spawn((transform, camera));
        world.spawn(sun(0.0, false));
        let size = Vec3::splat(0.08);
        if in_world {
            let at = camera.view_model_point(transform.position, muzzle);
            world.spawn(block(at, size * 2.0, glow(GUN)));
        } else {
            hold(&mut world, block(muzzle, size, glow(GUN)));
        }
        render(&world, sky(0.0))
    };
    let narrow = seen(50.0, false);
    assert!(narrow == seen(100.0, false), "it changed with the camera's");
    let (x, y) = gun_center(&narrow);
    for fov in [50.0, 100.0] {
        let (flash_x, flash_y) = gun_center(&seen(fov, true));
        assert!(
            (flash_x - x).abs() < 1.5 && (flash_y - y).abs() < 1.5,
            "at {fov}: {flash_x}, {flash_y}, not {x}, {y}"
        );
    }
}

/// It's lit as what stands there: by the sun, out of it in a shadow, and
/// by a lamp where it is in the world.
#[test]
fn it_is_lit_by_the_scene_where_it_is() {
    let brightness = |sun_on: bool, roof: bool, lamp: bool| {
        let at = Vec3::new(20.0, 1.5, -7.0);
        let mut world = hecs::World::new();
        world.spawn(camera(at, at + Vec3::X));
        world.spawn(sun(if sun_on { 3.0 } else { 0.0 }, sun_on));
        if roof {
            world.spawn(block(
                at + Vec3::Y * 3.0,
                Vec3::new(12.0, 0.2, 12.0),
                white(),
            ));
        }
        if lamp {
            world.spawn((
                // Over the muzzle, which is ahead along +X.
                Transform::from_position(at + Vec3::new(0.9, 0.6, 0.15)),
                Light {
                    kind: LightKind::Point { range: 3.0 },
                    color: [1.0; 3],
                    intensity: 1.0,
                    casts_shadow: false,
                },
            ));
        }
        hold(&mut world, gun(white()));
        let image = render(&world, sky(0.0));
        // The barrel's top.
        let (x, y) = (58, 58);
        u32::from(image.get_pixel(x, y).0[0])
    };
    let dark = brightness(false, false, false);
    let sunlit = brightness(true, false, false);
    let shaded = brightness(true, true, false);
    let lamplit = brightness(false, false, true);
    assert!(sunlit > dark + 60, "sunlit {sunlit}, dark {dark}");
    assert!(shaded < dark + 5, "under a roof {shaded}, dark {dark}");
    assert!(lamplit > dark + 30, "by a lamp {lamplit}, dark {dark}");
}

/// The world doesn't know it's there: around it, every pixel is the one
/// drawn without it, sun shadows and ambient occlusion included.
#[test]
fn it_leaves_the_world_as_it_was() {
    let environment = || EnvironmentSettings {
        ambient_occlusion: AmbientOcclusion {
            strength: 2.0,
            ..AmbientOcclusion::default()
        },
        ..sky(0.4)
    };
    let scene = |held: Option<bool>| {
        let mut world = hecs::World::new();
        world.spawn(camera(Vec3::new(0.0, 1.0, 0.0), Vec3::new(0.0, 0.6, -1.5)));
        world.spawn(sun(2.0, true));
        world.spawn(block(
            Vec3::new(0.0, -0.05, 0.0),
            Vec3::new(20.0, 0.1, 20.0),
            white(),
        ));
        world.spawn(block(
            Vec3::new(-0.6, 0.25, -1.8),
            Vec3::splat(0.5),
            white(),
        ));
        // Something see-through, whose pass comes between.
        world.spawn(block(
            Vec3::new(-0.3, 0.6, -1.2),
            Vec3::new(0.3, 0.3, 0.02),
            Material {
                alpha_mode: AlphaMode::Blend,
                alpha: 0.5,
                ..glow([0.0, 0.0, 0.5])
            },
        ));
        match held {
            Some(true) => drop(hold(&mut world, gun(glow(GUN)))),
            Some(false) => {
                let (mut transform, mesh, material) = gun(glow(GUN));
                transform.position.y += 1.0;
                world.spawn((transform, mesh, material));
            }
            None => {}
        }
        render(&world, environment())
    };
    let without = scene(None);
    let differ = |image: &RgbaImage| {
        let (mut around, mut of_it) = (0, 0);
        for (a, b) in image.pixels().zip(without.pixels()) {
            // Its own pixels and its antialiased edges are greener.
            if a.0[1] > b.0[1] && a != b {
                of_it += 1;
            } else if a != b {
                around += 1;
            }
        }
        (around, of_it)
    };
    let (around, of_it) = differ(&scene(Some(true)));
    assert!(of_it > 200, "{of_it} pixels of it");
    assert_eq!(around, 0, "pixels around it changed");
    let (around, _) = differ(&scene(Some(false)));
    assert!(around > 20, "in the world it casts a shadow: {around}");
}

#[test]
fn another_viewpoint_doesnt_hold_it() {
    let mut world = world();
    hold(&mut world, gun(glow(GUN)));
    let camera = world
        .query::<&Camera>()
        .iter()
        .map(|(e, _)| e)
        .next()
        .unwrap();
    world
        .insert_one(camera, engine_core::SceneName("eyes".into()))
        .unwrap();
    let mut ctx = RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap();
    let mut seen = |camera: Option<&str>| {
        ctx.set_camera(camera.map(|c| c.parse::<RenderCamera>().unwrap()))
            .unwrap();
        let image =
            render_scene_with_context(&mut ctx, &world, SIZE, SIZE, Path::new("unused"), sky(0.0));
        gun_pixels(&image.unwrap())
    };
    let held = seen(None);
    assert!(held > 200);
    assert_eq!(seen(Some("eyes")), held);
    assert_eq!(seen(Some("0,0,0@0,0,-1")), 0);
}

/// A reused context follows a view model as it's hidden, shown, moved,
/// put down and picked up, and counts it, whichever culls.
#[test]
fn a_reused_context_draws_what_a_fresh_one_does() {
    let mut world = world();
    world.spawn(wall());
    let held = hold(&mut world, gun(white()));
    let quiet = world.spawn(block(Vec3::new(0.0, 0.0, -0.3), Vec3::splat(0.05), white()));
    type Step = (
        &'static str,
        u32,
        Box<dyn Fn(&mut hecs::World, hecs::Entity)>,
    );
    let show = |on: bool| {
        move |w: &mut hecs::World, e: hecs::Entity| {
            w.get::<&mut MeshRef>(e).unwrap().visible = on;
        }
    };
    let steps: Vec<Step> = vec![
        ("first", 3, Box::new(|_, _| {})),
        ("nothing changed", 3, Box::new(|_, _| {})),
        ("hidden", 2, Box::new(show(false))),
        ("shown", 3, Box::new(show(true))),
        (
            "kicked back",
            3,
            Box::new(|w, e| {
                let mut t = w.get::<&mut Transform>(e).unwrap();
                t.position.z += 0.1;
                t.rotation = Quat::from_rotation_x(0.1);
            }),
        ),
        (
            "two-sided",
            3,
            Box::new(|w, e| w.get::<&mut Material>(e).unwrap().double_sided = true),
        ),
        (
            "put down",
            3,
            Box::new(|w, e| assert!(w.remove_one::<ViewModel>(e).is_ok())),
        ),
        (
            "picked up",
            3,
            Box::new(|w, e| w.insert_one(e, ViewModel {}).unwrap()),
        ),
    ];
    let mut contexts = [true, false].map(|gpu| {
        let mut ctx = RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap();
        ctx.set_gpu_culling(gpu);
        ctx
    });
    for (what, instances, step) in steps {
        step(&mut world, held);
        let fresh = render(&world, sky(0.5));
        for ctx in &mut contexts {
            let image =
                render_scene_with_context(ctx, &world, SIZE, SIZE, Path::new("unused"), sky(0.5))
                    .unwrap();
            assert!(image == fresh, "{what}");
            let stats = ctx.last_stats();
            assert_eq!(stats.drawables, 3, "{what}");
            assert_eq!(stats.main.instances, instances, "{what}: {stats:?}");
            assert_eq!(stats.main.levels[0], instances, "{what}");
        }
    }
    assert!(world.contains(quiet));
}

#[test]
fn what_cant_be_drawn_is_an_error() {
    let refused = |extra: &dyn Fn(&mut hecs::World, hecs::Entity), says: &str| {
        let mut world = world();
        let held = hold(&mut world, gun(white()));
        world
            .insert_one(held, engine_core::SceneName("rifle".into()))
            .unwrap();
        extra(&mut world, held);
        let err = try_render(&world, sky(0.0)).unwrap_err();
        assert_eq!(err.code(), "RENDER_INVALID_VIEW_MODEL", "{err}");
        assert!(err.to_string().contains("rifle"), "{err}");
        assert!(err.to_string().contains(says), "{err}");
    };
    refused(
        &|w, e| {
            let placement = ScatterPlacement {
                position: Vec3::ZERO,
                rotation: Quat::IDENTITY,
                scale: 1.0,
            };
            let scatter = Scatter {
                placements: vec![placement].into(),
                cell: 64.0,
            };
            w.insert_one(e, scatter).unwrap();
        },
        "scattered",
    );
    refused(
        &|w, e| {
            w.insert_one(e, engine_core::Sway::new(1.0, 0.2)).unwrap();
        },
        "sway",
    );
    for fov in [0.0, 180.0, f32::NAN] {
        let mut world = world();
        for (_, camera) in world.query_mut::<&mut Camera>() {
            camera.view_model_fov_y_degrees = Some(fov);
        }
        let err = try_render(&world, sky(0.0)).unwrap_err();
        assert_eq!(err.code(), "RENDER_INVALID_CAMERA", "{err}");
        assert!(err.to_string().contains("view_model_fov_y_degrees"));
    }
}

/// See-through view models (`alpha_mode = "blend"`): blended glass renders
/// cleanly over both opaque view-model parts and the world behind them,
/// depth-tested against opaque view models and unaffected by walls.
#[test]
fn a_see_through_view_model_blends_over_opaque_parts_and_the_world() {
    for msaa in [1, 4] {
        let mut world = world();
        for (_, camera) in world.query_mut::<&mut Camera>() {
            camera.msaa = msaa;
        }
        // Red world wall directly behind.
        world.spawn(wall());
        // Opaque green receiver on the right half.
        hold(
            &mut world,
            block(
                Vec3::new(0.06, 0.0, -0.5),
                Vec3::new(0.12, 0.30, 0.04),
                glow([0.0, 1.0, 0.0]),
            ),
        );
        // Semi-transparent blue glass spanning both the green receiver and the red wall.
        let mut glass_mat = glow([0.0, 0.0, 1.0]);
        glass_mat.alpha_mode = AlphaMode::Blend;
        glass_mat.alpha = 0.5;
        hold(
            &mut world,
            block(
                Vec3::new(0.0, 0.0, -0.35),
                Vec3::new(0.28, 0.24, 0.002),
                glass_mat,
            ),
        );
        // Opaque yellow post IN FRONT of the glass at center-bottom: must occlude the glass.
        hold(
            &mut world,
            block(
                Vec3::new(0.0, -0.06, -0.25),
                Vec3::new(0.04, 0.08, 0.01),
                glow([1.0, 1.0, 0.0]),
            ),
        );
        let img = render(&world, sky(0.0));
        // Left of center (over red wall + blue glass): both red and blue present (~127, 0, 127).
        let over_wall = img.get_pixel(36, 48).0;
        assert!(
            over_wall[0] > 90 && over_wall[2] > 90 && over_wall[1] < 20,
            "msaa {msaa}: glass over red wall = {over_wall:?}"
        );
        // Right of center (over green receiver + blue glass): both green and blue present.
        let over_gun = img.get_pixel(60, 48).0;
        assert!(
            over_gun[1] > 90 && over_gun[2] > 90 && over_gun[0] < 20,
            "msaa {msaa}: glass over green gun = {over_gun:?}"
        );
        // Center-bottom (opaque yellow post in front of glass): pure yellow, blue occluded.
        let in_front = img.get_pixel(48, 66).0;
        assert!(
            in_front[0] > 220 && in_front[1] > 220 && in_front[2] < 20,
            "msaa {msaa}: opaque post in front of glass = {in_front:?}"
        );
    }
}

/// Arms: a skinned view model follows its pose, in front of the wall.
#[test]
fn a_skinned_one_is_drawn_in_its_pose() {
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../engine-assets/tests/fixtures/skinned.gltf");
    let store = std::env::temp_dir().join(format!("weft-view-model-arm-{}", std::process::id()));
    let imported =
        engine_assets::import_gltf(&fixture, &engine_assets::AssetStore::new(&store)).unwrap();
    let part = &imported.parts[0];
    // A 1 m quad standing on its root joint, its top on the other.
    let seen = |bend: f32, walled: bool| {
        let mut world = world();
        if walled {
            world.spawn(wall());
        }
        let (mut transform, mut mesh, mut material) = gun(glow(GUN));
        transform.position = Vec3::new(0.0, -0.5, -1.5);
        transform.scale = Vec3::ONE;
        mesh.mesh = MeshKind::Asset(part.mesh_hash.clone());
        mesh.skin = part.skin_hash.clone();
        material.double_sided = true;
        let held = hold(&mut world, (transform, mesh, material));
        let elbow = Mat4::from_translation(Vec3::NEG_X * bend);
        let matrices = [Mat4::IDENTITY, elbow].map(|m| m.to_cols_array_2d());
        let palette = JointPalette {
            matrices: matrices.to_vec(),
        };
        world.insert_one(held, palette).unwrap();
        render_scene(&world, SIZE, SIZE, &store, sky(0.0)).unwrap()
    };
    let [straight, bent, walled] =
        [(0.0, false), (0.6, false), (0.6, true)].map(|(b, w)| seen(b, w));
    std::fs::remove_dir_all(&store).ok();
    assert!(gun_pixels(&straight) > 200);
    assert!(
        gun_center(&straight).0 > gun_center(&bent).0 + 2.0,
        "bent to the left"
    );
    assert_eq!(gun_pixels(&walled), gun_pixels(&bent));
}
