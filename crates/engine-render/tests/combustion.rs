//! A `Combustion` (ADR-0130): a candle and a blast are the same thing, and
//! each burns, rises, goes out and lights the scene as it should; a run
//! gives the same as another; and one that can't be made says so.

use std::path::Path;

use engine_core::{Combustion, CombustionTrack, FireSolid, FireSource, MuzzleFlash, Transform};
use engine_render::{
    render_scene_with_context, Camera, EnvironmentSettings, FireStats, Light, Material, MeshRef,
    RenderContext, RenderError, ViewModel,
};
use glam::{Quat, Vec3};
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
        "fuel": "explosive", "size": [12.0, 12.0, 12.0], "cells": 32, "substeps": 2,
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
    world.spawn((Transform::default(), it.clone(), CombustionTrack::default()));
    world
}

/// Takes the clocks of `world`'s fires through `tick`, as the `combustion`
/// system does, with `solids` near them.
fn clock(world: &mut hecs::World, tick: u64, solids: &[FireSolid]) {
    for (_, (it, t, track)) in
        world.query_mut::<(&mut Combustion, &Transform, &mut CombustionTrack)>()
    {
        let turn = (t.rotation * it.aim).normalize();
        track.advance(it, tick, t.position, turn);
        let low = it.low(t.position, turn);
        if let Some(region) = track.wants_solids(low, it.extent(), 1) {
            track.set_solids(region, 1, solids.to_vec());
        }
    }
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
    let mut world = world(it);
    let mut done = 0;
    ticks
        .iter()
        .map(|t| {
            for tick in done..*t {
                clock(&mut world, u64::from(tick), &[]);
            }
            done = *t;
            let image = render(&mut ctx, &world, *t).unwrap();
            let fires = ctx.measure_fires().unwrap();
            (fires.first().copied().unwrap_or_default(), image)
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

/// A gun's flash, coarser and sooner gone than a game's.
fn flash() -> Combustion {
    Combustion {
        light: None,
        cells: 32,
        substeps: 3,
        linger: Some(0.4),
        ..MuzzleFlash::CARBINE.combustion()
    }
}

/// Runs `world` from `ticks.start` to its end, firing at the ticks `shots`
/// says, and draws each.
fn shoot(
    ctx: &mut RenderContext,
    world: &mut hecs::World,
    ticks: std::ops::Range<u32>,
    shots: impl Fn(u32) -> bool,
) -> image::RgbaImage {
    let mut image = None;
    for t in ticks {
        if shots(t) {
            for (_, it) in world.query_mut::<&mut Combustion>() {
                it.fire();
            }
        }
        clock(world, u64::from(t), &[]);
        image = Some(render(ctx, world, t + 1).unwrap());
    }
    image.unwrap()
}

#[test]
fn each_shot_goes_into_the_smoke_of_those_before() {
    let mut ctx = context();
    let mut once = world(&flash());
    shoot(&mut ctx, &mut once, 0..36, |t| t == 0);
    let one = ctx.measure_fires().unwrap()[0];
    let mut ctx = context();
    let mut often = world(&flash());
    shoot(&mut ctx, &mut often, 0..30, |t| t % 6 == 0);
    let before = ctx.measure_fires().unwrap()[0];
    // The shot is as hot as the first, and what was there is there still.
    shoot(&mut ctx, &mut often, 30..31, |_| true);
    let fired = ctx.measure_fires().unwrap()[0];
    assert!(
        fired.hottest > before.hottest + 500.0,
        "{before:?} {fired:?}"
    );
    assert!(fired.smoke > 0.8 * before.smoke, "{before:?} {fired:?}");
    assert_eq!(fired.steps, before.steps + 3);
    shoot(&mut ctx, &mut often, 31..36, |_| false);
    let many = ctx.measure_fires().unwrap()[0];
    assert!(many.smoke > 1.8 * one.smoke, "{one:?} {many:?}");
}

#[test]
fn a_flash_goes_the_way_its_aimed() {
    let about = |aim: Quat| {
        let it = Combustion { aim, ..flash() };
        let mut ctx = context();
        let mut world = world(&it);
        shoot(&mut ctx, &mut world, 0..1, |_| true);
        // What burns in each of six boxes half a metre off the muzzle.
        [
            Vec3::X,
            Vec3::NEG_X,
            Vec3::Y,
            Vec3::NEG_Y,
            Vec3::Z,
            Vec3::NEG_Z,
        ]
        .map(|way| {
            let (middle, half) = (way * 0.32, Vec3::splat(0.2));
            let seen = ctx.measure_fires_in(middle - half, middle + half);
            seen.unwrap()[0].burning
        })
    };
    for (aim, most) in [
        (Quat::IDENTITY, 5),
        (Quat::from_rotation_y(-std::f32::consts::FRAC_PI_2), 0),
        (Quat::from_rotation_x(std::f32::consts::FRAC_PI_2), 2),
    ] {
        let found = about(aim);
        for (i, burns) in found.iter().enumerate() {
            assert!(i == most || *burns < 0.5 * found[most], "{aim}: {found:?}");
        }
        assert!(found[most] > 0.0, "{aim}: {found:?}");
    }
}

#[test]
fn smoke_stays_where_it_was_when_the_gun_goes_on() {
    let mut ctx = context();
    let mut world = world(&flash());
    shoot(&mut ctx, &mut world, 0..12, |t| t == 0);
    let here = (Vec3::new(-0.3, -0.3, -0.8), Vec3::new(0.3, 0.3, 0.1));
    let before = ctx.measure_fires_in(here.0, here.1).unwrap()[0].smoke;
    for (_, (t, _)) in world.query_mut::<(&mut Transform, &Combustion)>() {
        t.position.x += 0.1;
        t.rotation = Quat::from_rotation_y(0.2);
    }
    shoot(&mut ctx, &mut world, 12..13, |_| false);
    let after = ctx.measure_fires_in(here.0, here.1).unwrap()[0].smoke;
    assert!((after / before - 1.0).abs() < 0.15, "{before} {after}");
}

#[test]
fn one_thats_burnt_out_costs_nothing_until_its_fired() {
    let mut ctx = context();
    let mut world = world(&flash());
    let times = |ctx: &RenderContext| ctx.last_timing().and_then(|t| t.gpu.clone());
    ctx.set_gpu_timing(true);
    // Not yet fired.
    let dark = shoot(&mut ctx, &mut world, 0..2, |_| false);
    assert!(ctx.measure_fires().unwrap().is_empty());
    shoot(&mut ctx, &mut world, 2..3, |_| true);
    assert_eq!(ctx.measure_fires().unwrap()[0].steps, 3);
    let asleep = shoot(&mut ctx, &mut world, 3..70, |_| false);
    assert!(ctx.measure_fires().unwrap().is_empty());
    assert!(asleep == dark, "something of it is left");
    if let Some(gpu) = times(&ctx) {
        assert_eq!(gpu.combustion_sim, None);
        assert_eq!(gpu.combustion_light, None);
        assert_eq!(gpu.combustion_draw, None);
    }
    // In the box the last one left: none of that is in this.
    shoot(&mut ctx, &mut world, 70..71, |_| true);
    let again = ctx.measure_fires().unwrap()[0];
    let mut ctx = context();
    let mut new = self::world(&flash());
    shoot(&mut ctx, &mut new, 0..71, |t| t == 70);
    assert_eq!(again, ctx.measure_fires().unwrap()[0]);
}

#[test]
fn what_it_was_when_drawn_is_what_it_is_stepped_to() {
    // Fired while it was fading, moved, and only drawn at the end.
    let run = |every: u64| {
        let mut ctx = context();
        let mut world = world(&flash());
        let mut image = None;
        for t in 0..62 {
            for (_, (at, it)) in world.query_mut::<(&mut Transform, &mut Combustion)>() {
                at.position.x = 0.004 * t as f32;
                it.fire = [3, 9, 56].contains(&t);
            }
            clock(&mut world, t, &[]);
            if (t + 1) % every == 0 {
                image = Some(render(&mut ctx, &world, t as u32 + 1).unwrap());
            }
        }
        (ctx.measure_fires().unwrap()[0], image.unwrap())
    };
    let (each, once) = (run(1), run(62));
    assert_eq!(each.0, once.0);
    assert!(each.1 == once.1);
}

/// A blast beside a wall at x = 1, from the ground up past its box.
fn beside_a_wall(ticks: u32, solids: &[FireSolid]) -> [FireStats; 2] {
    let it = Combustion {
        sparks: None,
        light: None,
        sources: vec![FireSource {
            at: [0.0, 2.0, 0.0],
            ..blast().sources[0].clone()
        }],
        ..blast()
    };
    let mut ctx = context();
    let mut world = world(&it);
    for t in 0..ticks {
        clock(&mut world, u64::from(t), solids);
    }
    render(&mut ctx, &world, ticks).unwrap();
    let far = Vec3::splat(50.0);
    let before = ctx.measure_fires_in(-far, far.with_x(2.6)).unwrap()[0];
    [
        before,
        ctx.measure_fires_in(far.with_x(2.6) * Vec3::new(1.0, -1.0, -1.0), far)
            .unwrap()[0],
    ]
}

#[test]
fn a_wall_keeps_fire_and_smoke_on_its_own_side() {
    let wall = |half: f32| FireSolid::Box {
        center: Vec3::new(2.3, 5.0, 0.0),
        half: Vec3::new(half, 20.0, 20.0),
        turn: Quat::IDENTITY,
    };
    let [_, open] = beside_a_wall(60, &[]);
    assert!(open.smoke + open.soot > 0.05, "{open:?}");
    // Thinner than a cell too, and as a surface.
    let corner = |y: f32, z: f32| Vec3::new(2.3, y, z);
    let surface = [
        FireSolid::Triangle([
            corner(-40.0, -40.0),
            corner(40.0, -40.0),
            corner(40.0, 40.0),
        ]),
        FireSolid::Triangle([
            corner(-40.0, -40.0),
            corner(40.0, 40.0),
            corner(-40.0, 40.0),
        ]),
    ];
    for solids in [&[wall(0.25)][..], &[wall(0.01)], &surface] {
        let [near, behind] = beside_a_wall(60, solids);
        assert!(near.solid > 0);
        assert_eq!(behind.fuel + behind.smoke + behind.soot, 0.0, "{behind:?}");
        assert_eq!(behind.within + near.within, 0.0);
        assert!(near.smoke + near.soot > open.smoke, "{near:?}");
        // What can't go on goes up and along it, no faster than it came.
        assert!(near.fastest < 60.0, "{near:?}");
    }
}

#[test]
fn what_a_source_is_in_doesnt_put_it_out() {
    let pit = FireSolid::Box {
        center: Vec3::new(0.0, 2.0, 0.0),
        half: Vec3::splat(1.0),
        turn: Quat::IDENTITY,
    };
    let [fire, _] = beside_a_wall(20, &[pit]);
    assert!(fire.solid == 0 && fire.burning > 1.0, "{fire:?}");
}

/// A gun held up to the camera, a wall 0.3 m before it that the muzzle is
/// poked through, and its flash.
fn held(over: bool, fired: bool) -> image::RgbaImage {
    let mut world = hecs::World::new();
    let camera: Camera = component(json!({
        "target": [0.0, 0.0, -1.0], "fov_y_degrees": 75.0, "view_model_fov_y_degrees": 55.0,
        "tonemap": "none"
    }));
    let muzzle = Vec3::new(0.0, -0.06, -0.6);
    world.spawn((Transform::default(), camera));
    world.spawn((
        Transform::default(),
        component::<Light>(json!({
            "type": "directional", "direction": [0.0, -1.0, 0.0], "color": [1.0, 1.0, 1.0],
            "intensity": 0.0
        })),
    ));
    let black = || component::<Material>(json!({ "color": [0.0, 0.0, 0.0], "roughness": 1.0 }));
    let cube = || component::<MeshRef>(json!({ "mesh": "cube" }));
    world.spawn((
        Transform {
            position: Vec3::new(0.0, 0.0, -0.6),
            scale: Vec3::new(4.0, 4.0, 0.2),
            ..Transform::default()
        },
        cube(),
        black(),
    ));
    // The gun, from its muzzle to the camera.
    world.spawn((
        Transform {
            position: muzzle + Vec3::new(0.0, 0.0, 0.2),
            scale: Vec3::new(0.05, 0.05, 0.4),
            ..Transform::default()
        },
        cube(),
        black(),
        component::<ViewModel>(json!({})),
    ));
    let it = Combustion {
        over_view_models: over,
        ..flash()
    };
    world.spawn((
        Transform::from_position(camera.view_model_point(Vec3::ZERO, muzzle)),
        it,
        CombustionTrack::default(),
    ));
    shoot(&mut context(), &mut world, 0..1, |_| fired)
}

#[test]
fn a_held_guns_flash_is_over_the_gun_and_no_wall_hides_it() {
    let bright = |image: &image::RgbaImage, [x0, x1, y0, y1]: [u32; 4]| {
        let all = (y0..y1).flat_map(|y| (x0..x1).map(move |x| (x, y)));
        let sum: u32 = all
            .map(|(x, y)| u32::from(image.get_pixel(x, y).0[0]))
            .sum();
        sum / ((x1 - x0) * (y1 - y0))
    };
    let over = held(true, true);
    // Round the muzzle, which is a little under the middle; and the near
    // end of the gun, which hides what's ahead of it.
    let (muzzle, stock) = ([36, 60, 38, 56], [44, 52, 72, 90]);
    assert!(bright(&over, muzzle) > 60, "{}", bright(&over, muzzle));
    assert_eq!(bright(&over, stock), 0);
    assert_eq!(bright(&held(true, false), muzzle), 0);
    // Like any other fire it would be behind the wall.
    assert!(bright(&held(false, true), muzzle) < 10);
}

#[test]
fn without_a_clock_nothing_burns() {
    let mut ctx = context();
    let mut world = world(&blast());
    let tracked: Vec<_> = world
        .query::<&CombustionTrack>()
        .iter()
        .map(|(e, _)| e)
        .collect();
    for e in tracked {
        world.remove_one::<CombustionTrack>(e).unwrap();
    }
    render(&mut ctx, &world, 20).unwrap();
    assert!(ctx.measure_fires().unwrap().is_empty());
}
