//! Clustered lights and decals (ADR-0109): a frame whose lights and decals
//! are sorted into clusters is the one every light and decal drawn
//! everywhere gives, on meshes, skinned meshes and terrain; decals wet
//! what they lie on and only that, never streak over a face seen edge-on,
//! shine, dry clear or to a stain, and fail loudly when they can't be
//! drawn.

use std::path::Path;

use engine_assets::{AssetStore, Heightmap};
use engine_core::{Decal, DecalShape, Fluids, JointPalette, Terrain, TerrainLayer, Transform};
use engine_render::{
    render_scene_with_context, Camera, EnvironmentSettings, Light, LightKind, Material, MeshKind,
    MeshRef, RenderContext, RenderError, Tonemap,
};
use glam::{Mat4, Quat, Vec3};

const SIZE: u32 = 96;

fn nowhere() -> &'static Path {
    Path::new("/nonexistent-weft-assets")
}

fn mesh(kind: MeshKind) -> MeshRef {
    MeshRef {
        mesh: kind,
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

fn camera(eye: Vec3, target: Vec3) -> (Transform, Camera) {
    (
        Transform::from_position(eye),
        Camera {
            target,
            fov_y_degrees: 50.0,
            near: 0.1,
            far: 200.0,
            exposure: 0.0,
            tonemap: Tonemap::None,
            msaa: 1,
            bloom: 0.0,
            shadow_distance: 50.0,
            view_model_fov_y_degrees: None,
        },
    )
}

fn sun(direction: Vec3, intensity: f32) -> (Transform, Light) {
    (
        Transform::default(),
        Light {
            kind: LightKind::Directional { direction },
            color: [1.0; 3],
            intensity,
            casts_shadow: false,
        },
    )
}

fn gray() -> Material {
    Material {
        color: [0.5; 3],
        roughness: 0.9,
        ..Material::default()
    }
}

fn floor(world: &mut hecs::World) -> hecs::Entity {
    world.spawn((
        Transform {
            position: Vec3::new(0.0, -0.5, 0.0),
            scale: Vec3::new(12.0, 1.0, 12.0),
            ..Transform::default()
        },
        mesh(MeshKind::Cube),
        gray(),
    ))
}

/// A round decal of `fluid` a metre across, sharp-edged.
fn spot(fluid: &str) -> Decal {
    Decal {
        irregularity: 0.0,
        softness: 0.05,
        ..Decal::new(fluid, [1.0, 1.0])
    }
}

/// Looking straight down at a floor under a slanting sun with `decal` at
/// the origin.
fn from_above(decal: Option<Decal>) -> hecs::World {
    let mut world = hecs::World::new();
    world.spawn(camera(Vec3::new(0.0, 3.0, 0.001), Vec3::ZERO));
    world.spawn(sun(Vec3::new(-0.8, -1.0, 0.0), 2.0));
    floor(&mut world);
    if let Some(decal) = decal {
        world.spawn((Transform::default(), decal));
    }
    world
}

fn context() -> RenderContext {
    RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap()
}

fn draw(
    ctx: &mut RenderContext,
    world: &hecs::World,
    assets: &Path,
) -> Result<image::RgbaImage, RenderError> {
    let environment = EnvironmentSettings {
        intensity: 0.2,
        ..EnvironmentSettings::default()
    };
    render_scene_with_context(ctx, world, SIZE, SIZE, assets, environment)
}

fn render(world: &hecs::World) -> image::RgbaImage {
    draw(&mut context(), world, nowhere()).unwrap()
}

fn at(image: &image::RgbaImage, x: u32, y: u32) -> [i32; 3] {
    let p = image.get_pixel(x, y).0;
    [p[0], p[1], p[2]].map(i32::from)
}

fn sum(p: [i32; 3]) -> i32 {
    p.iter().sum()
}

const MIDDLE: u32 = SIZE / 2;

fn differing(a: &image::RgbaImage, b: &image::RgbaImage) -> usize {
    a.pixels().zip(b.pixels()).filter(|(a, b)| a != b).count()
}

/// The most any channel differs by.
fn furthest(a: &image::RgbaImage, b: &image::RgbaImage) -> u8 {
    let pairs = a.as_raw().iter().zip(b.as_raw());
    pairs.map(|(a, b)| a.abs_diff(*b)).max().unwrap()
}

/// 60 point and spot lights and 50 decals over everything that takes
/// them: meshes near and far, a skinned arm and a terrain.
fn crowded(store: &AssetStore) -> hecs::World {
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../engine-assets/tests/fixtures/skinned.gltf");
    let arm = engine_assets::import_gltf(&fixture, store).unwrap();
    let side = 65;
    let samples = (0..side * side)
        .map(|i| (((i % side) as f32 * 0.4).sin() * 20_000.0 + 30_000.0) as u16)
        .collect();
    let heights = Heightmap {
        width: side,
        depth: side,
        samples,
    };
    let heightmap = store.put(&heights.encode_png().unwrap()).unwrap();

    let mut world = hecs::World::new();
    world.spawn(camera(Vec3::new(0.0, 2.5, 7.0), Vec3::new(0.0, 0.4, 0.0)));
    world.spawn(sun(Vec3::new(-0.5, -1.0, -0.3), 0.3));
    world.spawn((
        Transform::from_position(Vec3::new(0.0, -0.3, 0.0)),
        Terrain {
            heightmap,
            size: [60.0, 60.0],
            height_range: [-0.5, 0.5],
            layers: vec![TerrainLayer {
                color: [0.5, 0.45, 0.4],
                texture: None,
                normal_texture: None,
                arm_texture: None,
                height_texture: None,
                roughness: 0.9,
                normal_scale: 1.0,
                tile: 2.0,
                mask: None,
                height_blend: 0.0,
                surface: None,
            }],
            macro_variation: 0.0,
            casts_shadow: false,
            in_light_probes: true,
            visible: true,
        },
    ));
    for i in 0..9 {
        world.spawn((
            Transform::from_position(Vec3::new(
                (i % 3) as f32 * 2.0 - 2.0,
                0.5,
                -((i / 3) as f32) * 5.0,
            )),
            mesh(MeshKind::Cube),
            gray(),
        ));
    }
    let part = &arm.parts[0];
    let bent = Mat4::from_translation(Vec3::Y)
        * Mat4::from_rotation_z(0.6)
        * Mat4::from_translation(-Vec3::Y);
    world.spawn((
        Transform::from_position(Vec3::new(0.5, 0.2, 3.0)),
        MeshRef {
            skin: part.skin_hash.clone(),
            ..mesh(MeshKind::Asset(part.mesh_hash.clone()))
        },
        Material {
            double_sided: true,
            ..gray()
        },
        JointPalette {
            matrices: vec![Mat4::IDENTITY.to_cols_array_2d(), bent.to_cols_array_2d()],
        },
    ));
    for i in 0..60 {
        let k = i as f32;
        let position = Vec3::new(
            (k * 2.4).sin() * 5.0,
            0.6 + (k * 1.3).cos().abs(),
            4.0 - k * 0.3,
        );
        let range = 1.0 + (i % 5) as f32 * 0.8;
        let kind = match i % 3 {
            0 => LightKind::Spot {
                direction: Vec3::new((k * 0.7).sin(), -1.0, 0.2),
                range,
                inner_cone_degrees: 20.0,
                outer_cone_degrees: 40.0,
            },
            _ => LightKind::Point { range },
        };
        world.spawn((
            Transform::from_position(position),
            Light {
                kind,
                color: [1.0, 0.5 + 0.5 * (k * 0.9).sin(), 0.4],
                intensity: 0.8,
                casts_shadow: false,
            },
        ));
    }
    for i in 0..50 {
        let k = i as f32;
        world.spawn((
            Transform {
                position: Vec3::new((k * 1.7).sin() * 4.0, 0.0, 4.0 - k * 0.35),
                rotation: Quat::from_rotation_y(k),
                ..Transform::default()
            },
            Decal {
                size: [1.2, 0.8],
                depth: 2.5,
                seed: i,
                age: k,
                ..spot(["water", "blood", "oil", "mud"][i as usize % 4])
            },
        ));
    }
    world
}

/// The reference is every light and decal at every pixel. A light whose
/// reach ends short of a pixel adds exactly nothing there, so leaving it
/// out changes nothing but how a compiler fuses the sums.
#[test]
fn clusters_draw_what_every_light_and_decal_everywhere_does() {
    let dir = std::env::temp_dir().join(format!("engine-render-fluids-{}", std::process::id()));
    let mut world = crowded(&AssetStore::new(&dir));
    let mut ctx = context();
    let clustered = draw(&mut ctx, &world, &dir).unwrap();
    ctx.set_clustering(false);
    let reference = draw(&mut ctx, &world, &dir).unwrap();
    // The ground takes its marks too: with the meshes gone, they show.
    ctx.set_clustering(true);
    let kept: Vec<_> = world.query::<&MeshRef>().iter().map(|(e, _)| e).collect();
    kept.into_iter().for_each(|e| world.despawn(e).unwrap());
    let marked = draw(&mut ctx, &world, &dir).unwrap();
    let decals: Vec<_> = world.query::<&Decal>().iter().map(|(e, _)| e).collect();
    decals.into_iter().for_each(|e| world.despawn(e).unwrap());
    let unmarked = draw(&mut ctx, &world, &dir).unwrap();
    std::fs::remove_dir_all(&dir).ok();
    assert!(
        furthest(&clustered, &reference) <= 1,
        "{} pixels differ, by up to {}",
        differing(&clustered, &reference),
        furthest(&clustered, &reference)
    );
    assert!(
        differing(&marked, &unmarked) > 500,
        "the terrain took no marks"
    );
    let lit = clustered.pixels().filter(|p| p.0[0] > 60).count();
    assert!(lit > 2000, "the lights reach little of it: {lit}");
}

/// A skinned mesh is lit by clustered lights like any other, and takes no
/// decal.
#[test]
fn a_skinned_mesh_is_lit_by_clusters_and_takes_no_decals() {
    let dir = std::env::temp_dir().join(format!("engine-render-arm-{}", std::process::id()));
    let store = AssetStore::new(&dir);
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../engine-assets/tests/fixtures/skinned.gltf");
    let arm = engine_assets::import_gltf(&fixture, &store).unwrap();
    let image = |lamp: f32, decal: bool| {
        let mut world = hecs::World::new();
        world.spawn(camera(Vec3::new(0.0, 1.0, 3.0), Vec3::new(0.0, 1.0, 0.0)));
        world.spawn(sun(Vec3::NEG_Y, 0.0));
        world.spawn((
            Transform::from_position(Vec3::new(0.0, 1.0, 1.5)),
            Light {
                kind: LightKind::Point { range: 4.0 },
                color: [1.0; 3],
                intensity: lamp,
                casts_shadow: false,
            },
        ));
        world.spawn((
            Transform::default(),
            MeshRef {
                skin: arm.parts[0].skin_hash.clone(),
                ..mesh(MeshKind::Asset(arm.parts[0].mesh_hash.clone()))
            },
            Material {
                double_sided: true,
                ..gray()
            },
            JointPalette {
                matrices: vec![Mat4::IDENTITY.to_cols_array_2d(); 2],
            },
        ));
        if decal {
            world.spawn((
                Transform {
                    position: Vec3::new(0.0, 1.0, 0.0),
                    rotation: Quat::from_rotation_x(std::f32::consts::FRAC_PI_2),
                    ..Transform::default()
                },
                Decal {
                    size: [3.0, 3.0],
                    ..spot("blood")
                },
            ));
        }
        draw(&mut context(), &world, &dir).unwrap()
    };
    let (dark, lit, marked) = (image(0.0, false), image(1.5, false), image(1.5, true));
    std::fs::remove_dir_all(&dir).ok();
    assert!(differing(&dark, &lit) > 400, "the lamp didn't light it");
    assert!(furthest(&lit, &marked) <= 1, "a decal marked it");
}

#[test]
fn a_decal_marks_its_outline_and_nothing_outside_it() {
    let bare = render(&from_above(None));
    let marked = render(&from_above(Some(spot("blood"))));
    // 2.8 m of floor over 96 pixels: a metre is ~34.
    let radius = 0.5 * SIZE as f32 / (2.0 * 3.0 * 25f32.to_radians().tan());
    for (x, y, p) in marked.enumerate_pixels() {
        let (dx, dy) = (x as f32 - 47.5, y as f32 - 47.5);
        let r = dx.hypot(dy);
        let before = bare.get_pixel(x, y);
        if r > radius + 1.5 {
            assert!(
                p.0.iter().zip(before.0).all(|(a, b)| a.abs_diff(b) <= 1),
                "({x}, {y}) is outside and changed: {before:?} -> {p:?}"
            );
        } else if r < radius - 3.0 {
            assert!(p.0[1] + 20 < before.0[1], "({x}, {y}) isn't marked: {p:?}");
        }
    }
    // A box decal fills its corners.
    let boxed = render(&from_above(Some(Decal {
        shape: DecalShape::Box,
        ..spot("blood")
    })));
    let corner = MIDDLE + (radius * 0.85) as u32;
    assert_eq!(at(&marked, corner, corner), at(&bare, corner, corner));
    assert!(sum(at(&boxed, corner, corner)) + 60 < sum(at(&bare, corner, corner)));
}

/// A mark lying on the floor beside a wall, its box reaching into it:
/// without the fade the wall would be striped up to the box's top.
#[test]
fn a_decal_never_streaks_over_a_face_it_lies_edge_on_to() {
    let image = |decal: Option<[f32; 2]>| {
        let mut world = hecs::World::new();
        world.spawn(camera(Vec3::new(0.0, 0.5, 3.0), Vec3::new(0.0, 0.5, 0.0)));
        world.spawn(sun(Vec3::new(0.0, -1.0, -1.0), 2.0));
        world.spawn((
            Transform {
                rotation: Quat::from_rotation_x(-0.17),
                ..Transform::from_position(Vec3::new(0.0, 0.5, -0.5))
            },
            mesh(MeshKind::Cube),
            gray(),
        ));
        if let Some(angle_fade_degrees) = decal {
            world.spawn((
                Transform::default(),
                Decal {
                    size: [0.8, 0.8],
                    depth: 1.5,
                    angle_fade_degrees,
                    ..spot("blood")
                },
            ));
        }
        render(&world)
    };
    let bare = image(None);
    // The cube's face looks at the camera, leaning back 10 degrees; the
    // mark looks up.
    assert!(furthest(&image(Some([50.0, 75.0])), &bare) <= 1);
    // With the fade nearer a right angle than it leans, they're there.
    let streaked = image(Some([85.0, 90.0]));
    assert!(differing(&streaked, &bare) > 200);
}

#[test]
fn a_mesh_that_takes_no_decals_keeps_dry() {
    let bare = render(&from_above(None));
    let mut world = from_above(Some(spot("blood")));
    for (_, mesh) in world.query_mut::<&mut MeshRef>() {
        mesh.receives_decals = false;
    }
    assert!(furthest(&render(&world), &bare) <= 1);
}

/// Seen in the sun's mirror direction, a wet floor shines where a dry one
/// doesn't; seen from elsewhere, it's darker.
#[test]
fn a_wet_surface_is_darker_and_shines() {
    let image = |eye: Vec3, fluid: Option<&str>| {
        let mut world = hecs::World::new();
        world.spawn(camera(eye, Vec3::ZERO));
        world.spawn(sun(Vec3::new(0.0, -1.0, 1.0), 0.6));
        floor(&mut world);
        if let Some(fluid) = fluid {
            world.spawn((Transform::default(), spot(fluid)));
        }
        sum(at(&render(&world), MIDDLE, MIDDLE))
    };
    let mirror = Vec3::new(0.0, 2.0, 2.0);
    let (dry, wet) = (image(mirror, None), image(mirror, Some("oil")));
    assert!(wet > dry + 100, "no shine: {dry} -> {wet}");
    let away = Vec3::new(2.0, 2.0, -0.5);
    let (dry, wet) = (image(away, None), image(away, Some("water")));
    assert!(wet + 30 < dry, "no darker: {dry} -> {wet}");
}

/// Water dries clear; blood dries darker than it was wet, and doesn't
/// shine. A decal dries from its edge in.
#[test]
fn water_dries_clear_and_blood_to_a_dark_matte_stain() {
    let aged = |fluid: &str, share: f32| {
        let time = Fluids::default().get(fluid).unwrap().dry_time;
        render(&from_above(Some(Decal {
            age: time * share,
            ..spot(fluid)
        })))
    };
    let bare = render(&from_above(None));
    let middle = |image: &image::RgbaImage| at(image, MIDDLE, MIDDLE);
    let water = [0.0, 0.5, 2.0].map(|t| aged("water", t));
    assert!(sum(middle(&water[0])) + 30 < sum(middle(&bare)));
    assert_eq!(furthest(&water[2], &bare), 0, "dry water still shows");

    let blood = [0.0, 0.5, 2.0].map(|t| aged("blood", t));
    let (wet, dry) = (middle(&blood[0]), middle(&blood[2]));
    assert!(
        wet[0] > dry[0] + 10,
        "it dried no darker: {wet:?} -> {dry:?}"
    );
    assert!(sum(dry) + 100 < sum(middle(&bare)), "no stain: {dry:?}");
    // Halfway, the middle is wet and the edge dry.
    let edge = MIDDLE + 14;
    let to = |image: &image::RgbaImage, other: &image::RgbaImage, x: u32| {
        (at(image, x, MIDDLE)[0] - at(other, x, MIDDLE)[0]).abs()
    };
    assert!(to(&blood[1], &blood[0], MIDDLE) < to(&blood[1], &blood[2], MIDDLE));
    assert!(to(&blood[1], &blood[2], edge) < to(&blood[1], &blood[0], edge));
}

/// A reused context drops what the frames before drew.
#[test]
fn a_reused_context_follows_decals_coming_and_going() {
    let mut ctx = context();
    let (bare, marked) = (from_above(None), from_above(Some(spot("blood"))));
    let fresh = [render(&bare), render(&marked)];
    for (world, want) in [(&bare, 0), (&marked, 1), (&bare, 0), (&marked, 1)] {
        let image = draw(&mut ctx, world, nowhere()).unwrap();
        assert!(image == fresh[want], "frame differs from a fresh context's");
    }
}

#[test]
fn a_decal_that_cant_be_drawn_fails_naming_why() {
    let failure = |transform: Transform, decal: Decal| {
        let mut world = from_above(None);
        world.spawn((transform, decal));
        draw(&mut context(), &world, nowhere()).unwrap_err()
    };
    let unknown = failure(Transform::default(), spot("ichor"));
    assert_eq!(unknown.code(), "RENDER_UNKNOWN_FLUID");
    assert!(unknown.to_string().contains("ichor"), "{unknown}");
    for (transform, decal, named) in [
        (
            Transform {
                scale: Vec3::new(1.0, 0.0, 1.0),
                ..Transform::default()
            },
            spot("water"),
            "Transform",
        ),
        (
            Transform::default(),
            Decal {
                size: [1.0, -1.0],
                ..spot("water")
            },
            "size",
        ),
        (
            Transform::default(),
            Decal {
                softness: f32::NAN,
                ..spot("water")
            },
            "softness",
        ),
    ] {
        let error = failure(transform, decal);
        assert_eq!(error.code(), "RENDER_INVALID_DECAL");
        assert!(error.to_string().contains(named), "{error}");
    }
    let mut world = from_above(None);
    world.spawn_batch((0..4097).map(|_| (Transform::default(), spot("water"))));
    let error = draw(&mut context(), &world, nowhere()).unwrap_err();
    assert_eq!(error.code(), "RENDER_TOO_MANY_DECALS");
}
