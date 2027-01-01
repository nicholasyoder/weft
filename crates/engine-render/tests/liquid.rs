//! A `LiquidBox` (ADR-0117): what's poured into it is all there, runs off a
//! shelf, moves as its fluid does, and shows; a run gives the same as
//! another; and one that can't be made says so.

use std::path::Path;

use engine_core::{Block, Fluids, LiquidBox, Pour, Transform};
use engine_render::{
    render_scene_with_context, Camera, EnvironmentSettings, Light, LightKind, LiquidStats,
    RenderContext, RenderError, Tonemap,
};
use glam::{Quat, Vec3};

fn poured(fluid: &str, stiff: f32) -> LiquidBox {
    LiquidBox {
        fluid: fluid.into(),
        size: [0.24, 0.24, 0.2],
        cell: 0.01,
        pour: Pour {
            at: [0.06, 0.2, 0.1],
            radius: 0.02,
            velocity: [0.3, -0.6, 0.0],
            until: 0.4,
        },
        blocks: vec![Block {
            low: [0.0, 0.0, 0.0],
            high: [0.1, 0.08, 0.2],
        }],
        stiff,
        particles: 16_384,
    }
}

/// A camera on a box, and a sun.
fn world() -> hecs::World {
    let mut world = hecs::World::new();
    world.spawn((
        Transform::from_position(Vec3::new(0.12, 0.3, 0.6)),
        Camera {
            target: Vec3::new(0.12, 0.08, 0.1),
            fov_y_degrees: 40.0,
            near: 0.05,
            far: 10.0,
            exposure: 0.0,
            tonemap: Tonemap::None,
            msaa: 1,
            bloom: 0.0,
            shadow_distance: 5.0,
            view_model_fov_y_degrees: None,
        },
    ));
    world.spawn((
        Transform::default(),
        Light {
            kind: LightKind::Directional {
                direction: Vec3::new(-0.3, -1.0, -0.4),
            },
            color: [1.0; 3],
            intensity: 3.0,
            casts_shadow: false,
        },
    ));
    world
}

fn render(
    ctx: &mut RenderContext,
    world: &hecs::World,
    ticks: u32,
) -> Result<image::RgbaImage, RenderError> {
    ctx.set_fluids(Fluids::default());
    ctx.set_sim_time(f64::from(ticks) / 60.0);
    render_scene_with_context(
        ctx,
        world,
        96,
        96,
        Path::new("/nonexistent-weft-assets"),
        EnvironmentSettings::default(),
    )
}

/// What a box of it holds after `ticks`, and how red the frame is.
fn after(it: &LiquidBox, ticks: u32) -> (LiquidStats, f32) {
    let mut ctx = RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap();
    let mut world = world();
    world.spawn((Transform::default(), it.clone()));
    let image = render(&mut ctx, &world, ticks).unwrap();
    let red = image.pixels().filter(|p| p[0] / 2 > p[1].max(p[2])).count();
    (
        ctx.measure_liquids().unwrap()[0],
        red as f32 / (96.0 * 96.0),
    )
}

#[test]
fn all_that_is_poured_into_a_box_stays_in_it_and_shows() {
    let it = poured("blood", 0.0);
    let (stats, red) = after(&it, 36);
    let speed = Vec3::from(it.pour.velocity).length();
    let flow = std::f32::consts::PI * it.pour.radius * it.pour.radius * speed;
    let all = flow * it.pour.until;
    assert!((stats.volume / all - 1.0).abs() < 0.03, "{stats:?}, {all}");
    assert!(stats.fastest < 4.0, "{stats:?}");
    assert!(red > 0.05, "{red}");
    assert_eq!((stats, red > 0.05), (after(&it, 36).0, true));
}

#[test]
fn mud_comes_to_rest_sooner_than_water() {
    let speed = |fluid, stiff| after(&poured(fluid, stiff), 54).0.fastest;
    let (water, mud) = (speed("water", 0.0), speed("mud", 0.2));
    assert!(mud < 0.8 * water, "mud {mud}, water {water}");
}

#[test]
fn what_settles_is_as_deep_as_what_was_poured() {
    let mut it = poured("water", 0.0);
    it.blocks.clear();
    it.pour.until = 2.0;
    let (stats, _) = after(&it, 240);
    let depth = stats.volume / (it.size[0] * it.size[2]);
    assert!(depth > 2.0 * it.cell, "{depth}");
    let stands = 2.0 * stats.middle;
    assert!((stands / depth - 1.0).abs() < 0.2, "{stands} for {depth}");
}

#[test]
fn water_runs_off_a_shelf_and_none_of_it_is_lost() {
    let it = poured("water", 0.0);
    let (at_first, _) = after(&it, 30);
    let (later, _) = after(&it, 300);
    assert_eq!(at_first.particles, later.particles);
    // All of it on the floor beside the shelf its middle would be this high,
    // and for each part of it still on the shelf that much higher.
    let Block { low, high } = it.blocks[0];
    let floor = it.size[0] * it.size[2] - (high[0] - low[0]) * (high[2] - low[2]);
    let on_floor = 0.5 * later.volume / floor;
    let left = (later.middle - on_floor) / high[1];
    assert!(left < 0.1, "{left} of it is on the shelf: {later:?}");
    assert!(
        later.fastest.is_finite() && later.fastest < 2.0,
        "{later:?}"
    );
}

#[test]
fn a_box_that_cant_be_made_says_so() {
    let mut ctx = RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap();
    let mut code = |it: LiquidBox, at: Transform, count: usize| {
        let mut world = world();
        for _ in 0..count {
            world.spawn((at, it.clone(), engine_core::SceneName("tray".into())));
        }
        let error = render(&mut ctx, &world, 1).unwrap_err();
        assert!(error.to_string().contains("tray"), "{error}");
        error.code()
    };
    let good = poured("water", 0.0);
    let here = Transform::default();
    let thick = LiquidBox {
        stiff: 2.0,
        ..good.clone()
    };
    let invalid = "RENDER_INVALID_LIQUID_BOX";
    assert_eq!(code(thick, here, 1), invalid);
    let turned = Transform {
        rotation: Quat::from_rotation_y(0.5),
        ..here
    };
    assert_eq!(code(good.clone(), turned, 1), invalid);
    let scaled = Transform {
        scale: Vec3::splat(2.0),
        ..here
    };
    assert_eq!(code(good.clone(), scaled, 1), invalid);
    assert_eq!(code(good.clone(), here, 17), invalid);
    let gravy = poured("gravy", 0.0);
    assert_eq!(code(gravy, here, 1), "RENDER_UNKNOWN_FLUID");
}
