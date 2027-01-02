//! A `Combustion` (ADR-0130): a candle and a blast are the same thing, and
//! each burns, rises, goes out and lights the scene as it should; a run
//! gives the same as another; and one that can't be made says so.

use std::path::Path;

use engine_core::{Combustion, Transform};
use engine_render::{
    render_scene_with_context, Camera, EnvironmentSettings, FireStats, Light, Material, MeshRef,
    RenderContext, RenderError,
};
use glam::Vec3;
use serde_json::{json, Value};

fn component<T: serde::de::DeserializeOwned>(value: Value) -> T {
    serde_json::from_value(value).unwrap()
}

fn fire(fields: Value) -> Combustion {
    component(fields)
}

fn candle() -> Combustion {
    fire(json!({
        "fuel": "wax", "size": [0.04, 0.08, 0.04], "cells": 64, "substeps": 4, "floor": false,
        "detail": 0.0, "brightness": 6.0,
        "sources": [{ "at": [0.0, 0.008, 0.0], "radius": 0.0025, "temperature": 900.0 }],
        "light": { "at": [0.0, 0.03, 0.0], "range": 2.0 }
    }))
}

fn blast() -> Combustion {
    fire(json!({
        "fuel": "explosive", "size": [12.0, 12.0, 12.0], "cells": 48, "substeps": 2,
        "iterations": 24,
        "sources": [{ "at": [0.0, 2.0, 0.0], "radius": 1.2, "temperature": 2600.0,
                      "blast": 25.0, "uneven": 0.8, "duration": 0.05 }],
        "debris": { "count": 6, "speed": [8.0, 16.0], "radius": 0.2, "life": 1.0 },
        "sparks": { "count": 64, "speed": 20.0, "life": 2.0, "size": 0.03, "burst": true },
        "light": { "at": [0.0, 3.0, 0.0], "range": 40.0 }
    }))
}

/// A camera on `it`, and a floor under it.
fn world(it: &Combustion) -> hecs::World {
    let mut world = hecs::World::new();
    let high = it.size[1];
    world.spawn((
        Transform::from_position(Vec3::new(0.0, 0.8 * high, 2.2 * high)),
        component::<Camera>(json!({
            "target": [0.0, 0.3 * high, 0.0], "fov_y_degrees": 45.0, "near": 0.02 * high,
            "far": 20.0 * high, "msaa": 1, "tonemap": "none"
        })),
    ));
    world.spawn((
        Transform {
            scale: Vec3::splat(high),
            ..Transform::default()
        },
        component::<MeshRef>(json!({ "mesh": "plane" })),
        component::<Material>(json!({ "color": [0.5, 0.5, 0.5], "roughness": 1.0 })),
    ));
    // A scene without any light is given one; this one's is dark.
    world.spawn((
        Transform::default(),
        component::<Light>(json!({
            "type": "directional", "direction": [0.0, -1.0, 0.0], "color": [1.0, 1.0, 1.0],
            "intensity": 0.0
        })),
    ));
    world.spawn((Transform::default(), it.clone()));
    world
}

fn render(
    ctx: &mut RenderContext,
    world: &hecs::World,
    ticks: u32,
) -> Result<image::RgbaImage, RenderError> {
    ctx.set_sim_time(f64::from(ticks) / 60.0);
    let environment: EnvironmentSettings = EnvironmentSettings {
        intensity: 0.0,
        ..EnvironmentSettings::default()
    };
    let nowhere = Path::new("/nonexistent-weft-assets");
    render_scene_with_context(ctx, world, 96, 96, nowhere, environment)
}

fn context() -> RenderContext {
    RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap()
}

fn after(it: &Combustion, ticks: &[u32]) -> Vec<(FireStats, image::RgbaImage)> {
    let mut ctx = context();
    let world = world(it);
    ticks
        .iter()
        .map(|t| {
            let image = render(&mut ctx, &world, *t).unwrap();
            (ctx.measure_fires().unwrap()[0], image)
        })
        .collect()
}

fn light(image: &image::RgbaImage) -> f64 {
    let sum: u64 = image
        .pixels()
        .map(|p| p.0[..3].iter().map(|c| u64::from(*c)).sum::<u64>())
        .sum();
    sum as f64 / f64::from(image.width() * image.height() * 3)
}

#[test]
fn a_candle_settles_into_a_small_hot_flame() {
    let run = after(&candle(), &[30, 60]);
    for (s, _) in &run {
        assert!((1_500.0..2_100.0).contains(&s.hottest), "{s:?}");
        // Gas that rises by itself this far goes a metre a second or so.
        assert!((0.1..2.0).contains(&s.fastest), "{s:?}");
        assert!((0.01..0.08).contains(&s.top), "{s:?}");
    }
    let (a, b) = (&run[0].0, &run[1].0);
    assert!((a.burning / b.burning - 1.0).abs() < 0.2, "{a:?} {b:?}");
}

#[test]
fn a_blast_is_white_hot_then_rises_and_is_smoke_and_slows() {
    let run = after(&blast(), &[2, 30, 120, 240]);
    let [first, ball, cloud, last] = [0, 1, 2, 3].map(|i| &run[i].0);
    assert!(first.hottest > 2_300.0, "{first:?}");
    assert!(cloud.hottest < first.hottest - 500.0, "{cloud:?}");
    assert!(cloud.middle > ball.middle + 0.5, "{ball:?} {cloud:?}");
    assert!(cloud.smoke > 3.0 * ball.smoke, "{ball:?} {cloud:?}");
    // Nothing feeds itself: it only ever slows.
    assert!(ball.fastest < first.fastest, "{first:?} {ball:?}");
    assert!(last.fastest < 20.0, "{last:?}");
}

#[test]
fn a_fire_lights_the_scene_by_as_much_as_it_burns() {
    let none = Combustion {
        start: 100.0,
        ..blast()
    };
    let dark = light(&after(&none, &[10])[0].1);
    let run = after(&blast(), &[10, 240]);
    let (lit, out) = (light(&run[0].1), light(&run[1].1));
    assert!(lit > dark + 5.0, "{lit} {dark}");
    assert!(lit > out + 5.0, "{lit} {out}");
    // The same gas without its light: what's left is its own glow.
    let unlit = Combustion {
        light: None,
        ..blast()
    };
    let glow = light(&after(&unlit, &[10])[0].1);
    assert!(lit > glow + 1.0, "{lit} {glow}");
}

#[test]
fn a_tick_is_the_same_however_its_reached() {
    let straight = &after(&blast(), &[40])[0];
    let stepped = after(&blast(), &[7, 20, 40]);
    assert_eq!(straight.0.fastest, stepped[2].0.fastest);
    assert!(straight.1 == stepped[2].1);
}

#[test]
fn one_that_cant_be_made_says_so() {
    let bad = Combustion {
        cells: 7,
        ..blast()
    };
    let error = render(&mut context(), &world(&bad), 1).unwrap_err();
    assert!(
        matches!(error, RenderError::InvalidCombustion { .. }),
        "{error:?}"
    );
}
