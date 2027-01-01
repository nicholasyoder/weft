//! Live water (ADR-0116), on small grids: still water stays still, what a
//! spring gives is what there is, a stream goes round a stone in it, a fall
//! comes down into the box at its foot and stays as deep as the lake, and
//! what can't be simulated says so.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use engine_assets::{AssetStore, Heightmap};
use engine_core::{
    Falls, FluidVolume, Fluids, LiveWater, Scatter, ScatterPlacement, SceneName, Spring, Stream,
    Terrain, TerrainLayer, Transform,
};
use engine_render::{
    render_scene_with_context, Camera, EnvironmentSettings, LiquidStats, LiveWaterGrid, Material,
    MeshKind, MeshRef, RenderContext, RenderError,
};
use glam::{Quat, Vec2, Vec3};

/// Metres on a side of the ground, and its samples.
const SIDE: f32 = 64.0;
const SAMPLES: u32 = 257;
const LOW: f32 = -4.0;
const HIGH: f32 = 12.0;

struct Scene {
    world: hecs::World,
    lake: hecs::Entity,
    camera: hecs::Entity,
    assets: PathBuf,
    ctx: RenderContext,
}

/// A lake whose surface is at 0, over ground as high as `height` says.
fn scene(height: impl Fn(Vec2) -> f32, lake: [f32; 2], size: [f32; 3], live: LiveWater) -> Scene {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let assets = std::env::temp_dir().join(format!(
        "engine-render-live-water-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let samples = (0..SAMPLES * SAMPLES).map(|i| {
        let at = Vec2::new((i % SAMPLES) as f32, (i / SAMPLES) as f32);
        let p = (at / (SAMPLES - 1) as f32 - 0.5) * SIDE;
        ((height(p) - LOW) / (HIGH - LOW) * 65535.0).round() as u16
    });
    let map = Heightmap {
        width: SAMPLES,
        depth: SAMPLES,
        samples: samples.collect(),
    };
    let heightmap = AssetStore::new(&assets).put(&map.encode_png().unwrap());
    let mut world = hecs::World::new();
    world.spawn((
        Transform::default(),
        Terrain {
            heightmap: heightmap.unwrap(),
            size: [SIDE; 2],
            height_range: [LOW, HIGH],
            layers: vec![TerrainLayer {
                color: [0.4; 3],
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
            casts_shadow: true,
            in_light_probes: true,
            visible: true,
        },
    ));
    let lake = world.spawn((
        SceneName("lake".into()),
        Transform::from_position(Vec3::new(lake[0], 0.0, lake[1])),
        FluidVolume::new("water", size),
        live,
    ));
    let camera = world.spawn((
        Transform::from_position(Vec3::new(0.0, 9.0, 12.0)),
        Camera {
            target: Vec3::ZERO,
            fov_y_degrees: 60.0,
            near: 0.1,
            far: 200.0,
            exposure: 0.0,
            tonemap: Default::default(),
            msaa: 1,
            bloom: 0.0,
            shadow_distance: 50.0,
            view_model_fov_y_degrees: None,
        },
    ));
    let mut ctx = RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap();
    ctx.set_fluids(Fluids::default());
    Scene {
        world,
        lake,
        camera,
        assets,
        ctx,
    }
}

impl Scene {
    fn render(&mut self, tick: u32) -> Result<image::RgbaImage, RenderError> {
        self.ctx.set_sim_time(f64::from(tick) / 60.0);
        render_scene_with_context(
            &mut self.ctx,
            &self.world,
            48,
            48,
            &self.assets,
            EnvironmentSettings::default(),
        )
    }

    /// Its water at `tick`, which is at most 8 after the last: as many as a
    /// frame catches up.
    fn water(&mut self, tick: u32) -> LiveWaterGrid {
        self.render(tick).unwrap();
        self.ctx.measure_live_water().unwrap().unwrap()
    }

    fn foot(&self) -> Option<LiquidStats> {
        self.ctx.measure_liquids().unwrap().first().copied()
    }

    fn invalid(&mut self, says: &str) {
        let error = self.render(1).unwrap_err();
        assert_eq!(error.code(), "RENDER_INVALID_LIVE_WATER", "{error}");
        let text = error.to_string();
        assert!(text.contains(says) && text.contains("lake"), "{text}");
    }
}

impl Drop for Scene {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.assets);
    }
}

fn live(cell: f32, levels: u32) -> LiveWater {
    LiveWater {
        springs: Vec::new(),
        solids: Vec::new(),
        roughness: 0.05,
        stirring: 1.0,
        cell,
        levels,
        falls: Falls::default(),
    }
}

/// A pool 2 m deep with a round shore, 12 m across.
fn pool(p: Vec2) -> f32 {
    (p.length() * 0.35 - 2.0).min(2.0)
}

#[test]
fn still_water_stays_still_whoever_walks_by() {
    let mut scene = scene(pool, [0.0; 2], [24.0, 4.0, 24.0], live(0.125, 3));
    let first = scene.water(8).volume();
    for k in 2..8 {
        // The grids' windows move with the camera.
        let eye = Vec3::new(k as f32 * 1.5, 9.0, 12.0 - k as f32);
        *scene.world.get::<&mut Transform>(scene.camera).unwrap() = Transform::from_position(eye);
        let water = scene.water(8 * k);
        let fastest = water.fastest();
        assert!(fastest < 0.02, "{fastest} m/s at tick {}", 8 * k);
        let [depth, _, _, bed] = water.at(0.3, 0.3).unwrap();
        assert!((depth + bed).abs() < 0.005, "{depth} over {bed}");
        let share = water.volume() / first;
        assert!(
            (share - 1.0).abs() < 0.01,
            "{share} of it at tick {}",
            8 * k
        );
    }
}

#[test]
fn what_a_spring_gives_is_what_there_is() {
    // A basin of its own, over a lake that has its level kept.
    let basin = Vec2::new(18.0, 0.0);
    let ground = |p: Vec2| match p.x > 8.0 {
        true => 1.0 + (p.distance(basin) * 0.3).min(3.0),
        false => pool(p + Vec2::new(8.0, 0.0)).max(p.x * 0.2),
    };
    let flow = 3.0;
    let mut it = live(0.25, 2);
    it.springs = vec![Spring {
        at: basin.to_array(),
        radius: 2.0,
        flow,
    }];
    let mut scene = scene(ground, [-8.0, 0.0], [20.0, 4.0, 20.0], it);
    scene.water(8);
    let first = scene.water(16).volume();
    let mut water = scene.water(24);
    for tick in (32..=112).step_by(8) {
        water = scene.water(tick);
    }
    let came = water.volume() - first;
    // As many cells as are in its circle, which isn't quite the circle.
    let within = (-10..10).flat_map(|x| (-10..10).map(move |z| Vec2::new(x as f32, z as f32)));
    let cells = within
        .filter(|c| ((*c + 0.5) * 0.25).length() < 2.0)
        .count();
    let share = cells as f64 * 0.25 * 0.25 / (std::f64::consts::PI * 4.0);
    let given = f64::from(flow) * 96.0 / 60.0 * share;
    assert!((came / given - 1.0).abs() < 0.01, "{came} of {given} m3");
    assert!(water.fastest() < 6.0, "{}", water.fastest());
    assert!(water.at(18.0, 0.0).unwrap()[0] > 0.1);
}

/// A bed 4 m wide down which a stream runs along +z from `from` to the
/// lake, where it's `over` high.
fn bed(p: Vec2, edge: f32, over: f32) -> f32 {
    let up = over + (edge - p.y) * 0.05;
    let bank = ((p.x.abs() - 2.0) * 0.8).clamp(0.0, 1.5);
    match p.y < edge {
        true => up + bank,
        false => -1.2 + (p.length() - 15.0).max(0.0) * 0.4,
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

fn stand(world: &mut hecs::World, name: &str, at: Vec3, across: f32) {
    world.spawn((
        SceneName(name.into()),
        Transform {
            position: at,
            scale: Vec3::splat(across),
            ..Transform::default()
        },
        plain(MeshKind::Sphere),
        Material::default(),
    ));
}

#[test]
fn a_stream_goes_round_a_stone_that_stands_in_it() {
    let mut it = live(0.125, 3);
    it.springs = vec![Spring {
        at: [0.0, -24.0],
        radius: 1.5,
        flow: 2.0,
    }];
    it.solids = vec!["stone".into()];
    let mut scene = scene(|p| bed(p, -2.0, 0.0), [0.0, 8.0], [30.0, 3.0, 20.0], it);
    scene.world.spawn((
        Transform::default(),
        Stream::new(
            "water",
            vec![
                [0.0, 1.5, -25.0, 4.0],
                [0.0, 0.9, -14.0, 4.0],
                [0.0, 0.0, 0.0, 4.0],
            ],
        ),
    ));
    let stone = Vec2::new(0.0, -12.0);
    let height = bed(stone, -2.0, 0.0);
    stand(
        &mut scene.world,
        "stone_0",
        Vec3::new(0.0, height, stone.y),
        1.6,
    );
    let mut water = scene.water(8);
    for tick in (16..=120).step_by(8) {
        water = scene.water(tick);
    }
    assert!(water.fastest() < 8.0, "{}", water.fastest());
    let depth = |x: f32, z: f32| water.at(x, z).unwrap()[0];
    assert_eq!(depth(0.0, stone.y), 0.0, "it stands out of the water");
    // It piles up before it, parts, and leaves a slack behind.
    let (before, behind) = (depth(0.0, stone.y - 1.2), depth(0.0, stone.y + 1.2));
    assert!(before > behind + 0.02, "{before} before, {behind} behind");
    let goes = |x: f32, z: f32| water.at(x, z).unwrap()[2];
    for x in [-1.3, 1.3] {
        assert!(depth(x, stone.y) > 0.05 && goes(x, stone.y) > 0.3);
    }
    assert!(goes(1.3, stone.y) > goes(0.0, stone.y + 1.2) + 0.2);
    // With no fall there's nothing in three dimensions.
    assert!(scene.foot().is_none());
}

/// A stream past stones and over a ledge 4 m high.
fn fall() -> Scene {
    let mut it = live(0.0625, 1);
    it.springs = vec![Spring {
        at: [0.0, -10.0],
        radius: 1.5,
        flow: 2.5,
    }];
    it.solids = vec!["stone".into()];
    let mut scene = scene(|p| bed(p, -6.0, 4.0), [0.0, 5.0], [36.0, 3.0, 22.0], it);
    scene.world.spawn((
        Transform::default(),
        Stream::new(
            "water",
            vec![
                [0.0, 5.1, -22.0, 3.6],
                [0.0, 4.25, -6.3, 3.6],
                [0.0, 2.2, -5.5, 3.6],
                [0.0, -0.1, -5.0, 3.8],
            ],
        ),
    ));
    // Its grid is 32 m across, and has to hold all of it.
    *scene.world.get::<&mut Transform>(scene.camera).unwrap() =
        Transform::from_position(Vec3::new(0.0, 6.0, 3.0));
    for (i, (x, z)) in [(-0.9, -8.0), (0.8, -7.4)].into_iter().enumerate() {
        let at = Vec3::new(x, bed(Vec2::new(x, z), -6.0, 4.0) + 0.1, z);
        stand(&mut scene.world, &format!("stone_{i}"), at, 0.7);
    }
    scene
}

#[test]
fn a_fall_comes_down_into_a_box_as_deep_as_the_lake() {
    let mut scene = fall();
    let mut drops = 0;
    for tick in (8..=80).step_by(8) {
        let water = scene.water(tick);
        assert!(water.fastest().is_finite());
        let foot = scene.foot().unwrap();
        assert!(foot.lips > 8 && foot.flow > 0.0, "{foot:?}");
        assert!(foot.fastest.is_finite() && foot.relief < 2.5, "{foot:?}");
        // What's thrown off the stones never takes a falling parcel's place.
        assert_eq!(foot.mixed, 0, "{foot:?}");
        drops += foot.drops;
        assert!((foot.volume / foot.lake - 1.0).abs() < 0.1, "{foot:?}");
        if tick >= 56 {
            // It's come all the way down, and goes on coming.
            assert!(foot.landing > 1000, "tick {tick}: {foot:?}");
        }
    }
    assert!(drops > 1000, "{drops} drops off the stones");
}

/// However its drops come off the stones, and in whatever order the GPU finds
/// them.
#[test]
fn a_fall_and_its_spray_are_the_same_every_run() {
    let run = || {
        let mut scene = fall();
        scene.render(8).unwrap();
        let image = scene.render(16).unwrap();
        let water = scene.ctx.measure_live_water().unwrap();
        (image, water, scene.foot().unwrap())
    };
    let (image, water, foot) = run();
    assert!(foot.drops > 1000, "{foot:?}");
    let again = run();
    assert!(water == again.1, "the water differs");
    assert_eq!(foot, again.2);
    assert!(image == again.0, "the picture differs");
}

#[test]
fn what_cant_be_simulated_says_so() {
    let mut it = scene(pool, [0.0; 2], [24.0, 4.0, 24.0], live(0.5, 1));
    it.render(1).unwrap();
    let lake = it.lake;
    let with = |it: &mut Scene, change: &dyn Fn(&mut LiveWater)| {
        let mut water = live(0.5, 1);
        change(&mut water);
        it.world.insert_one(lake, water).unwrap();
    };
    with(&mut it, &|w| w.roughness = 9.0);
    it.invalid("`roughness`");
    with(&mut it, &|w| w.levels = 2);
    it.invalid("`levels`");
    with(&mut it, &|w| w.solids = vec!["boulder".into()]);
    it.invalid("'boulder'");
    it.world.spawn((
        SceneName("boulders".into()),
        Transform::default(),
        plain(MeshKind::Cube),
        Material::default(),
        Scatter {
            placements: [ScatterPlacement {
                position: Vec3::ZERO,
                rotation: Quat::IDENTITY,
                scale: 1.0,
            }]
            .into(),
            cell: 64.0,
        },
    ));
    it.invalid("a Scatter");
    with(&mut it, &|w| {
        w.springs = vec![Spring {
            at: [0.0, 400.0],
            radius: 1.0,
            flow: 1.0,
        }];
    });
    it.invalid("the spring");
    with(&mut it, &|_| {});
    it.render(1).unwrap();
    let small = FluidVolume::new("water", [24.0, 4.0, 24.0]);
    let wide = FluidVolume::new("water", [300.0, 4.0, 24.0]);
    it.world.insert_one(lake, wide).unwrap();
    it.invalid("180 m");
    it.world.remove_one::<FluidVolume>(lake).unwrap();
    it.invalid("needs a FluidVolume");
    it.world.insert_one(lake, small.clone()).unwrap();
    let second = it.world.spawn((
        SceneName("lake_2".into()),
        Transform::from_position(Vec3::X * 90.0),
        small,
        live(0.5, 1),
    ));
    it.invalid("at most one");
    it.world.despawn(second).unwrap();
    let ground = it.world.query::<&Terrain>().iter().next().unwrap().0;
    it.world.despawn(ground).unwrap();
    it.invalid("needs a Terrain");
    // Hidden, or gone, there's none.
    it.world.remove_one::<LiveWater>(lake).unwrap();
    it.render(1).unwrap();
    assert!(it.ctx.measure_live_water().unwrap().is_none());
}
