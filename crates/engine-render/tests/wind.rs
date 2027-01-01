//! Wind sway (ADR-0082, ADR-0083): a mesh with a `Sway` bends in the
//! scene's wind, rooted at its base, and its pieces move by their
//! distance from what they hang on, by the sim's time, in every pass. With no wind, or
//! no `Sway`, a frame is what it was before wind existed, byte for byte.
//! A frame is a pure function of the world and its time: a reused context
//! draws what a fresh one does, and a scatter's placements sway as
//! entities at them would. Culling allows for the bend, and bad values
//! fail loudly.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use engine_assets::mesh::MeshData;
use engine_assets::AssetStore;
use engine_core::{Scatter, ScatterPlacement, Transform};
use engine_render::{
    render_scene_with_context, Camera, EnvironmentSettings, Impostor, Light, LightKind, LodLevel,
    Material, MeshKind, MeshLod, MeshRef, RenderContext, RenderError, RenderStats, Sway, Wind,
};
use glam::{Quat, Vec3};

const SIZE: u32 = 96;

/// An axis-aligned box from `min` to `max`, its faces outward, each face
/// cut into `n × n` quads so it bends smoothly.
fn cuboid(min: [f32; 3], max: [f32; 3], n: u32) -> MeshData {
    let mut mesh = MeshData {
        positions: vec![],
        normals: vec![],
        uvs: vec![],
        indices: vec![],
    };
    let (lo, hi) = (Vec3::from(min), Vec3::from(max));
    let centre = (lo + hi) * 0.5;
    let half = (hi - lo) * 0.5;
    for (normal, u) in [
        (Vec3::X, Vec3::Z),
        (-Vec3::X, Vec3::Y),
        (Vec3::Y, Vec3::X),
        (-Vec3::Y, Vec3::Z),
        (Vec3::Z, Vec3::Y),
        (-Vec3::Z, Vec3::X),
    ] {
        let v = normal.cross(u);
        let base = mesh.positions.len() as u32;
        for j in 0..=n {
            for i in 0..=n {
                let (a, b) = (
                    i as f32 / n as f32 * 2.0 - 1.0,
                    j as f32 / n as f32 * 2.0 - 1.0,
                );
                let p = centre + (normal + u * a + v * b) * half;
                mesh.positions.push(p.to_array());
                mesh.normals.push(normal.to_array());
                mesh.uvs.push([(a + 1.0) * 0.5, (b + 1.0) * 0.5]);
            }
        }
        for j in 0..n {
            for i in 0..n {
                let k = base + j * (n + 1) + i;
                mesh.indices
                    .extend([k, k + 1, k + n + 2, k, k + n + 2, k + n + 1]);
            }
        }
    }
    mesh
}

struct Store {
    dir: PathBuf,
    /// A post 0.4 m across and 4 m tall, standing on the origin.
    post: String,
    /// Its lower half.
    stub: String,
    /// The unit box at the origin and its impostor.
    cube: String,
    impostor: Impostor,
}

fn store() -> Store {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "engine-render-wind-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let store = AssetStore::new(&dir);
    let put = |m: &MeshData| store.put(&engine_assets::mesh::encode(m).unwrap()).unwrap();
    let cube = cuboid([-0.5; 3], [0.5; 3], 4);
    let atlas = engine_assets::impostor::bake(
        &[engine_assets::impostor::BakePart {
            mesh: &cube,
            color: [0.8, 0.3, 0.2, 1.0],
            texture: None,
            uv_transform: ([1.0; 2], 0.0, [0.0; 2]),
            cutoff: None,
        }],
        Vec3::ZERO,
        0.87,
    );
    let png = |image: &image::RgbaImage| {
        let mut bytes = Vec::new();
        image
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Png,
            )
            .unwrap();
        store.put(&bytes).unwrap()
    };
    Store {
        post: put(&cuboid([-0.2, 0.0, -0.2], [0.2, 4.0, 0.2], 8)),
        stub: put(&cuboid([-0.2, 0.0, -0.2], [0.2, 2.0, 0.2], 4)),
        cube: put(&cube),
        impostor: Impostor {
            color: png(&atlas.color),
            normal: png(&atlas.normal),
            views: engine_assets::impostor::VIEWS,
        },
        dir,
    }
}

fn plain(mesh: MeshKind) -> MeshRef {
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

/// The post, its stub below a screen size of 0.3, nothing below 0.1.
fn post(store: &Store) -> MeshRef {
    MeshRef {
        lod: Some(MeshLod {
            center: [0.0, 2.0, 0.0],
            radius: 2.1,
            levels: vec![
                LodLevel {
                    below: 0.3,
                    mesh: Some(store.stub.clone()),
                    tangent: None,
                    skin: None,
                    impostor: None,
                },
                LodLevel {
                    below: 0.1,
                    mesh: None,
                    tangent: None,
                    skin: None,
                    impostor: None,
                },
            ],
        }),
        ..plain(MeshKind::Asset(store.post.clone()))
    }
}

fn red() -> Material {
    Material {
        color: [0.8, 0.3, 0.2],
        roughness: 0.6,
        ..Material::default()
    }
}

/// Rooted at the ground, its 4 m top leaning 1.2 m in the strongest wind,
/// its pieces moving a little.
fn sway() -> Sway {
    Sway {
        detail: 0.1,
        detail_reach: 1.0,
        ..Sway::new(4.0, 1.2)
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
            tonemap: Default::default(),
            msaa: 4,
            bloom: 0.0,
            shadow_distance: 60.0,
            view_model_fov_y_degrees: None,
        },
    )
}

/// A ground, a sun casting shadows, and the camera.
fn stage(eye: Vec3, target: Vec3) -> hecs::World {
    let mut world = hecs::World::new();
    world.spawn(camera(eye, target));
    world.spawn((
        Transform {
            scale: Vec3::new(80.0, 1.0, 80.0),
            ..Transform::default()
        },
        plain(MeshKind::Plane),
        Material {
            color: [0.6, 0.6, 0.6],
            roughness: 0.8,
            ..Material::default()
        },
    ));
    world.spawn((
        Transform::default(),
        Light {
            kind: LightKind::Directional {
                direction: Vec3::new(-0.5, -1.0, -0.3),
            },
            color: [1.0; 3],
            intensity: 3.0,
            casts_shadow: true,
        },
    ));
    world
}

/// Posts on a 3 m grid, turned and scaled, near and far, so they span
/// every level of detail from the camera.
fn placements() -> Vec<ScatterPlacement> {
    (0..24)
        .map(|k| {
            let (x, z) = ((k % 4) as f32, (k / 4) as f32);
            ScatterPlacement {
                position: Vec3::new(x * 3.0 - 4.5, 0.0, 4.0 - z * 6.0),
                rotation: Quat::from_rotation_y(k as f32 * 0.7),
                scale: 0.8 + (k as f32 * 0.37).fract() * 0.6,
            }
        })
        .collect()
}

const EYE: Vec3 = Vec3::new(0.0, 6.0, 14.0);
const AT: Vec3 = Vec3::new(0.0, 1.5, -6.0);

/// The posts, an entity each, swaying when `sway`.
fn posts(store: &Store, sway: Option<Sway>) -> hecs::World {
    let mut world = stage(EYE, AT);
    for p in placements() {
        let e = world.spawn((p.transform(), post(store), red()));
        if let Some(sway) = sway {
            world.insert_one(e, sway).unwrap();
        }
    }
    world
}

/// The posts as one swaying scatter.
fn scattered_posts(store: &Store) -> hecs::World {
    let mut world = stage(EYE, AT);
    world.spawn((
        Transform::default(),
        post(store),
        red(),
        sway(),
        Scatter {
            placements: placements().into(),
            cell: 5.0,
        },
    ));
    world
}

fn wind(strength: f32) -> EnvironmentSettings {
    EnvironmentSettings {
        wind: Wind {
            strength,
            direction: [1.0, 0.3],
            ..Wind::OFF
        },
        ..EnvironmentSettings::default()
    }
}

fn render_with(
    ctx: &mut RenderContext,
    store: &Store,
    world: &hecs::World,
    environment: EnvironmentSettings,
    time: f64,
) -> Result<(image::RgbaImage, RenderStats), RenderError> {
    ctx.set_sim_time(time);
    let image =
        render_scene_with_context(ctx, world, SIZE, SIZE, Path::new(&store.dir), environment)?;
    Ok((image, ctx.last_stats()))
}

fn render(
    store: &Store,
    world: &hecs::World,
    environment: EnvironmentSettings,
    time: f64,
) -> (image::RgbaImage, RenderStats) {
    let mut ctx = RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap();
    render_with(&mut ctx, store, world, environment, time).unwrap()
}

/// How many pixels differ.
fn changed(a: &image::RgbaImage, b: &image::RgbaImage) -> usize {
    a.pixels().zip(b.pixels()).filter(|(x, y)| x != y).count()
}

#[test]
fn with_no_wind_or_no_sway_a_frame_is_what_it_was_before_wind() {
    let store = store();
    let (still, still_stats) = render(&store, &posts(&store, None), wind(0.0), 3.0);
    // A `Sway` with no wind, and wind with no `Sway`: the same pixels.
    // (A `Sway`'s bounds allow for the strongest wind whatever the wind
    // is, so a view may test one where it would have culled it.)
    let (calm, calm_stats) = render(&store, &posts(&store, Some(sway())), wind(0.0), 3.0);
    assert!(calm == still, "a Sway in still air drew other pixels");
    assert_eq!(calm_stats.main, still_stats.main);
    assert_eq!(calm_stats.drawables, still_stats.drawables);
    let (unswaying, _) = render(&store, &posts(&store, None), wind(1.0), 3.0);
    assert!(unswaying == still, "wind moved a mesh without a Sway");
    // A `Sway` whose base is above the whole mesh, without detail,
    // moves nothing.
    let rooted = Sway {
        base: 10.0,
        detail: 0.0,
        ..sway()
    };
    let (rooted, _) = render(&store, &posts(&store, Some(rooted)), wind(1.0), 3.0);
    assert!(rooted == still, "a mesh below its Sway's base moved");
}

#[test]
fn the_wind_bends_a_swaying_mesh_by_the_sims_time() {
    let store = store();
    let world = posts(&store, Some(sway()));
    let (still, stats) = render(&store, &world, wind(0.0), 3.0);
    assert!(stats.main.levels[0] > 0, "{:?}", stats.main);
    assert!(stats.main.levels[1] > 0, "{:?}", stats.main);
    assert!(stats.main.faded > 0, "{:?}", stats.main);
    let (blown, blown_stats) = render(&store, &world, wind(1.0), 3.0);
    assert!(
        changed(&still, &blown) > 50,
        "the wind moved {} pixels",
        changed(&still, &blown)
    );
    // The levels are chosen as they were: swaying doesn't move a mesh's
    // sphere.
    assert_eq!(blown_stats.main.levels, stats.main.levels);
    // A breeze bends less than a gale.
    let (breeze, _) = render(&store, &world, wind(0.3), 3.0);
    assert!(changed(&still, &breeze) < changed(&still, &blown));
    // Later, it's elsewhere; at the same time, exactly where it was.
    let (later, _) = render(&store, &world, wind(1.0), 4.5);
    assert!(changed(&blown, &later) > 20);
    let (again, again_stats) = render(&store, &world, wind(1.0), 3.0);
    assert!(again == blown, "the same time drew other pixels");
    assert_eq!(again_stats, blown_stats);
}

#[test]
fn a_swaying_mesh_out_of_view_moves_its_shadow() {
    let store = store();
    // Looking down at the ground beside the post, where its shadow falls
    // (the sun shines toward −x and −z), the post itself, blown toward +x,
    // out of the picture.
    let world = |sway: Option<Sway>| {
        let mut world = stage(Vec3::new(-5.0, 9.0, -3.0), Vec3::new(-5.0, 0.0, -3.1));
        let e = world.spawn((Transform::default(), post(&store), red()));
        if let Some(sway) = sway {
            world.insert_one(e, sway).unwrap();
        }
        world
    };
    let (still, stats) = render(&store, &world(Some(sway())), wind(0.0), 2.0);
    // The post's bounds reach into the view (they allow for the bend
    // below ground too), but none of it is drawn there.
    assert_eq!(stats.main.instances, 2, "{:?}", stats.main);
    let (blown, _) = render(&store, &world(Some(sway())), wind(1.0), 2.0);
    assert!(changed(&still, &blown) > 10, "the shadow didn't move");
    let (unswaying, _) = render(&store, &world(None), wind(1.0), 2.0);
    assert!(unswaying == still);
}

#[test]
fn a_reused_context_follows_the_wind_and_the_time_as_a_fresh_one_does() {
    let store = store();
    let mut ctx = RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap();
    // Culled on the CPU instead (ADR-0085): the same frames and stats.
    let mut cpu_ctx = RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap();
    cpu_ctx.set_gpu_culling(false);
    let mut world = posts(&store, Some(sway()));
    // The time moving on with the camera still (the kept shadow layers
    // must be redrawn), the wind rising and falling, then the camera
    // moving.
    let steps = [
        (0.0, 1.0, EYE),
        (1.0, 1.0, EYE),
        (2.0, 1.0, EYE),
        (2.0, 0.0, EYE),
        (3.0, 0.5, EYE),
        (3.5, 0.5, EYE + Vec3::new(1.0, -1.0, -3.0)),
    ];
    for (step, (time, strength, eye)) in steps.into_iter().enumerate() {
        for (_, t) in world.query_mut::<hecs::With<&mut Transform, &Camera>>() {
            t.position = eye;
        }
        let kept = render_with(&mut ctx, &store, &world, wind(strength), time).unwrap();
        let fresh = render(&store, &world, wind(strength), time);
        assert!(kept.0 == fresh.0, "step {step}");
        assert_eq!(kept.1, fresh.1, "step {step}");
        let cpu = render_with(&mut cpu_ctx, &store, &world, wind(strength), time).unwrap();
        assert!(cpu.0 == fresh.0, "step {step}, culled on the CPU");
        assert_eq!(cpu.1, fresh.1, "step {step}, culled on the CPU");
    }
}

#[test]
fn a_scatter_sways_as_entities_at_its_placements_do() {
    let store = store();
    let (expected, by_entity) = render(&store, &posts(&store, Some(sway())), wind(0.8), 7.0);
    let (image, stats) = render(&store, &scattered_posts(&store), wind(0.8), 7.0);
    assert!(image == expected, "the scatter swayed otherwise");
    assert_eq!(stats.main.levels, by_entity.main.levels);
    assert_eq!(stats.main.faded, by_entity.main.faded);
    assert_eq!(stats.shadow.instances, by_entity.shadow.instances);
    // Each placement on its own phase: not every post leans alike.
    let (still, _) = render(&store, &posts(&store, Some(sway())), wind(0.0), 7.0);
    assert!(changed(&still, &image) > 50);
}

#[test]
fn culling_allows_for_the_bend() {
    let store = store();
    // A post just past the view's right edge, the wind blowing it in: its
    // top must be drawn although the mesh at rest is out of view.
    let world = |sway: Option<Sway>| {
        let mut world = hecs::World::new();
        world.spawn(camera(Vec3::new(0.0, 3.5, 6.0), Vec3::new(0.0, 3.5, 0.0)));
        // At 6 m, 50° tall and square: the edge is 2.8 m out.
        let e = world.spawn((
            Transform::from_position(Vec3::new(-3.15, 0.0, 0.0)),
            plain(MeshKind::Asset(store.post.clone())),
            red(),
        ));
        if let Some(sway) = sway {
            world.insert_one(e, sway).unwrap();
        }
        world
    };
    let gale = || EnvironmentSettings {
        wind: Wind {
            strength: 1.0,
            direction: [1.0, 0.0],
            gust: 0.0,
            ..Wind::OFF
        },
        ..EnvironmentSettings::default()
    };
    let (still, still_stats) = render(&store, &world(None), gale(), 0.0);
    assert_eq!(still_stats.main.culled, 1, "{:?}", still_stats.main);
    let strong = Sway {
        bend: 2.0,
        detail: 0.0,
        ..sway()
    };
    let (blown, stats) = render(&store, &world(Some(strong)), gale(), 0.0);
    assert_eq!(stats.main.culled, 0, "{:?}", stats.main);
    assert!(
        changed(&still, &blown) > 20,
        "the post's top didn't come into view"
    );
}

#[test]
fn an_impostor_sways_with_its_mesh_and_scattered_as_entities_do() {
    let store = store();
    // Far enough that every box is its impostor or crossfading to it.
    let eye = Vec3::new(0.0, 4.0, 14.0);
    let lod = || MeshRef {
        lod: Some(MeshLod {
            center: [0.0; 3],
            radius: 0.87,
            levels: vec![LodLevel {
                below: 0.3,
                mesh: None,
                tangent: None,
                skin: None,
                impostor: Some(store.impostor.clone()),
            }],
        }),
        ..plain(MeshKind::Asset(store.cube.clone()))
    };
    let cube_sway = Sway {
        base: -0.5,
        frequency: 0.5,
        ..Sway::new(1.0, 0.4)
    };
    let spots: Vec<ScatterPlacement> = (0..12)
        .map(|k| ScatterPlacement {
            position: Vec3::new((k % 4) as f32 * 1.6 - 2.4, 0.5, -(k / 4) as f32 * 2.0),
            rotation: Quat::from_rotation_y(k as f32 * 0.4),
            scale: 1.0,
        })
        .collect();
    let world = |scattered: bool| {
        let mut world = stage(eye, Vec3::new(0.0, 0.5, -2.0));
        if scattered {
            world.spawn((
                Transform::default(),
                lod(),
                red(),
                cube_sway,
                Scatter {
                    placements: spots.clone().into(),
                    cell: 2.0,
                },
            ));
        } else {
            for p in &spots {
                world.spawn((p.transform(), lod(), red(), cube_sway));
            }
        }
        world
    };
    let (still, stats) = render(&store, &world(false), wind(0.0), 5.0);
    assert!(stats.main.levels[1] > 0, "{:?}", stats.main);
    let (blown, by_entity) = render(&store, &world(false), wind(1.0), 5.0);
    assert!(changed(&still, &blown) > 10, "the impostors didn't sway");
    let (image, stats) = render(&store, &world(true), wind(1.0), 5.0);
    assert!(image == blown, "the scattered impostors swayed otherwise");
    assert_eq!(stats.main.levels, by_entity.main.levels);
    assert_eq!(stats.shadow.levels, by_entity.shadow.levels);
}

#[test]
fn a_sway_or_a_wind_that_cant_be_drawn_is_an_error() {
    let store = store();
    let bad = |world: &hecs::World, environment: EnvironmentSettings| {
        let mut ctx = RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap();
        render_with(&mut ctx, &store, world, environment, 0.0).unwrap_err()
    };
    let with = |sway: Sway, skin: Option<String>| {
        let mut world = stage(EYE, AT);
        world.spawn((
            Transform::default(),
            MeshRef {
                skin,
                ..plain(MeshKind::Asset(store.post.clone()))
            },
            red(),
            sway,
        ));
        world
    };
    for (sway, what) in [
        (
            Sway {
                height: 0.0,
                ..sway()
            },
            "height",
        ),
        (
            Sway {
                bend: -1.0,
                ..sway()
            },
            "bend",
        ),
        (
            Sway {
                frequency: 9.0,
                ..sway()
            },
            "frequency",
        ),
    ] {
        let err = bad(&with(sway, None), wind(0.5));
        assert_eq!(err.code(), "RENDER_INVALID_SWAY", "{what}: {err}");
        assert!(err.to_string().contains(what), "{err}");
    }
    // A skinned mesh's joints pose it: it can't sway too.
    let err = bad(&with(sway(), Some("0".repeat(64))), wind(0.5));
    assert_eq!(err.code(), "RENDER_INVALID_SWAY", "{err}");
    assert!(err.to_string().contains("skinned"), "{err}");
    // A wind out of range, with or without anything swaying.
    for (wind, what) in [
        (
            Wind {
                strength: 1.5,
                ..Wind::OFF
            },
            "wind.strength",
        ),
        (
            Wind {
                strength: 0.5,
                direction: [0.0, 0.0],
                ..Wind::OFF
            },
            "wind.direction",
        ),
        (
            Wind {
                gust_size: f32::NAN,
                ..Wind::OFF
            },
            "wind.gust_size",
        ),
    ] {
        let environment = EnvironmentSettings {
            wind,
            ..EnvironmentSettings::default()
        };
        let err = bad(&posts(&store, None), environment);
        assert_eq!(err.code(), "RENDER_INVALID_ENVIRONMENT", "{what}: {err}");
        assert!(err.to_string().contains(what), "{err}");
    }
}

/// `parts` joined into one mesh: each stays a piece of its own.
fn joined(parts: &[MeshData]) -> MeshData {
    let mut mesh = cuboid([0.0; 3], [0.0; 3], 1);
    mesh.positions.clear();
    mesh.normals.clear();
    mesh.uvs.clear();
    mesh.indices.clear();
    for part in parts {
        let base = mesh.positions.len() as u32;
        mesh.positions.extend(&part.positions);
        mesh.normals.extend(&part.normals);
        mesh.uvs.extend(&part.uvs);
        mesh.indices.extend(part.indices.iter().map(|i| i + base));
    }
    mesh
}

/// How many pixels differ inside columns `x` and rows `y`.
fn changed_in(
    a: &image::RgbaImage,
    b: &image::RgbaImage,
    x: std::ops::Range<u32>,
    y: std::ops::Range<u32>,
) -> usize {
    y.flat_map(|j| x.clone().map(move |i| (i, j)))
        .filter(|&(i, j)| a.get_pixel(i, j) != b.get_pixel(i, j))
        .count()
}

/// One swaying entity of `mesh`, seen side on from `eye` (the wind
/// blowing across the view), at two times. It casts no shadow, so only
/// the mesh itself can differ.
fn side_on(store: &Store, mesh: &str, sway: Sway, eye: Vec3) -> [image::RgbaImage; 2] {
    let mut world = stage(eye, Vec3::new(0.0, eye.y, 0.0));
    world.spawn((
        Transform::default(),
        MeshRef {
            casts_shadow: false,
            ..plain(MeshKind::Asset(mesh.to_string()))
        },
        red(),
        sway,
    ));
    let gale = EnvironmentSettings {
        wind: Wind {
            strength: 1.0,
            direction: [1.0, 0.0],
            gust: 0.0,
            ..Wind::OFF
        },
        ..EnvironmentSettings::default()
    };
    [0.0, 1.3].map(|t| render(store, &world, gale.clone(), t).0)
}

/// ADR-0083: a piece moves by its distance from what it hangs on, on one
/// phase of its own. Branches out from a stem swing at their tips while
/// the stem (with no bend) stays put; blades bend about their roots.
#[test]
fn a_pieces_tip_moves_and_what_it_hangs_on_doesnt() {
    let store = store();
    let put = |m: &MeshData| {
        AssetStore::new(&store.dir)
            .put(&engine_assets::mesh::encode(m).unwrap())
            .unwrap()
    };
    // A stem 4 m tall with three branches out to 1.5 m either side.
    let mut parts = vec![cuboid([-0.1, 0.0, -0.1], [0.1, 4.0, 0.1], 8)];
    for y in [1.5, 2.5, 3.5] {
        parts.push(cuboid([0.1, y, -0.04], [1.5, y + 0.08, 0.04], 6));
        parts.push(cuboid([-1.5, y, -0.04], [-0.1, y + 0.08, 0.04], 6));
    }
    let tree = put(&joined(&parts));
    let sway = Sway {
        bend: 0.0,
        detail: 0.4,
        detail_reach: 1.5,
        ..Sway::new(4.0, 0.0)
    };
    let [a, b] = side_on(&store, &tree, sway, Vec3::new(0.0, 2.5, 8.0));
    // ~13 pixels a metre: the stem's columns between the branches, and
    // beyond a metre out.
    let stem = changed_in(&a, &b, 46..51, 38..45) + changed_in(&a, &b, 46..51, 51..58);
    assert!(stem <= 2, "the stem moved: {stem} pixels");
    assert!(
        changed_in(&a, &b, 0..36, 0..SIZE) + changed_in(&a, &b, 61..SIZE, 0..SIZE) > 10,
        "the branches' tips didn't move"
    );
    // Blades a metre tall: their roots stay, their tips move.
    let blades: Vec<MeshData> = (0..7)
        .map(|k| {
            let x = k as f32 * 0.3 - 0.9;
            cuboid([x - 0.03, 0.0, -0.03], [x + 0.03, 1.0, 0.03], 6)
        })
        .collect();
    let grass = put(&joined(&blades));
    let sway = Sway {
        detail: 0.3,
        detail_reach: 1.0,
        pivot: engine_core::SwayPivot::Base,
        ..Sway::new(1.0, 0.0)
    };
    let [a, b] = side_on(&store, &grass, sway, Vec3::new(0.0, 0.5, 5.0));
    // 20 pixels a metre: the roots' rows, and the tips'.
    let roots = changed_in(&a, &b, 0..SIZE, 57..59);
    assert!(roots <= 2, "the roots moved: {roots} pixels");
    assert!(
        changed_in(&a, &b, 0..SIZE, 37..44) > 10,
        "the tips didn't move"
    );
}

/// ADR-0083: heights are the placement's. A post in two parts, its upper
/// half placed 2 m up and carrying that as its `Sway.frame`, bends as the
/// whole post does; without the frame, the upper half would bend from its
/// own foot.
#[test]
fn a_part_placed_up_its_placement_bends_as_the_whole_does() {
    let store = store();
    let sway = Sway {
        detail: 0.0,
        ..sway()
    };
    let eye = Vec3::new(0.0, 2.0, 9.0);
    let draw = |halves: Option<Option<Transform>>| {
        let mut world = stage(eye, Vec3::new(0.0, 2.0, 0.0));
        match halves {
            None => {
                world.spawn((
                    Transform::default(),
                    plain(MeshKind::Asset(store.post.clone())),
                    red(),
                    sway,
                ));
            }
            Some(frame) => {
                let up = Transform::from_position(Vec3::new(0.0, 2.0, 0.0));
                for (t, frame) in [(Transform::default(), None), (up, frame)] {
                    world.spawn((
                        t,
                        plain(MeshKind::Asset(store.stub.clone())),
                        red(),
                        Sway {
                            frame: frame.unwrap_or_default(),
                            ..sway
                        },
                    ));
                }
            }
        }
        let gale = EnvironmentSettings {
            wind: Wind {
                strength: 1.0,
                direction: [1.0, 0.0],
                gust: 0.0,
                ..Wind::OFF
            },
            ..EnvironmentSettings::default()
        };
        render(&store, &world, gale, 0.7).0
    };
    let whole = draw(None);
    let framed = draw(Some(Some(Transform::from_position(Vec3::new(
        0.0, 2.0, 0.0,
    )))));
    let unframed = draw(Some(None));
    let near = changed(&whole, &framed);
    let far = changed(&whole, &unframed);
    assert!(near * 4 < far, "framed {near} vs unframed {far} pixels off");
}
