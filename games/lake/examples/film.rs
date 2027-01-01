//! Films a scene with the camera going from one place to another, a frame a
//! tick in one go as a window draws them, which is how to judge what live
//! water (ADR-0116) and liquids (ADR-0117) do as they're followed:
//!
//! `cargo run --release -p lake --example film -- <out dir> <first tick>
//! <frames> <save every> <x,y,z@x,y,z> <x,y,z@x,y,z> [scene]`
//!
//! It prints each frame's tick and its milliseconds on the GPU (the water's
//! steps, its surface, the frame, then liquids' steps, sorts and surface) and
//! how long it took in all; and once a second what the liquids hold.
//! `SIZE=640x360` films at another size than 1280x720, and `MEASURE=10`
//! measures every 10 ticks.

use std::path::Path;

use engine_core::{EnvironmentSettings, Fluids, Input};
use engine_render::{render_scene_with_context, RenderCamera, RenderContext};
use glam::Vec3;

fn view(text: &str) -> [Vec3; 2] {
    let points: Vec<Vec3> = text
        .split('@')
        .map(|p| {
            let v: Vec<f32> = p.split(',').map(|n| n.parse().unwrap()).collect();
            Vec3::from_slice(&v)
        })
        .collect();
    [points[0], points[1]]
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let number = |i: usize| args[i].parse::<u64>().unwrap();
    let (first, frames, every) = (number(1), number(2), number(3));
    let (from, to) = (view(&args[4]), view(&args[5]));
    let home = Path::new(env!("CARGO_MANIFEST_DIR"));
    let scene = args
        .get(6)
        .map_or(home.join("scenes/lake.toml"), Into::into);
    let assets = home.join("assets");
    std::fs::create_dir_all(&args[0]).unwrap();
    let source = engine_cli::SimSource::Scene(scene);
    let mut sim = lake::game().build_sim(source, 1, &assets).unwrap();
    let size = std::env::var("SIZE").unwrap_or_else(|_| "1280x720".into());
    let (width, height) = size.split_once('x').unwrap();
    let (width, height) = (width.parse().unwrap(), height.parse().unwrap());
    let measured = std::env::var("MEASURE").map_or(60, |n| n.parse().unwrap());
    let mut ctx = RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap();
    for tick in 0..first + frames {
        sim.resources.insert(Input::default());
        sim.step().unwrap();
        let Some(frame) = (tick + 1).checked_sub(first).filter(|f| *f < frames) else {
            continue;
        };
        let t = frame as f32 / (frames.max(2) - 1) as f32;
        ctx.set_camera(Some(RenderCamera::View {
            position: from[0].lerp(to[0], t),
            target: from[1].lerp(to[1], t),
            relative_to: None,
            fov_y_degrees: None,
        }))
        .unwrap();
        ctx.set_sim_time(sim.tick as f64 * f64::from(sim.dt));
        ctx.set_fluids(sim.resources.required::<Fluids>().clone());
        let environment = sim.resources.required::<EnvironmentSettings>().clone();
        let since = std::time::Instant::now();
        let image =
            render_scene_with_context(&mut ctx, &sim.world, width, height, &assets, environment)
                .unwrap();
        let wall = since.elapsed().as_secs_f64() * 1e3;
        let gpu = ctx.last_timing().and_then(|t| t.gpu.clone());
        let gpu = gpu.unwrap_or_default();
        println!(
            "{} {:.3} {:.3} {:.3} {:.3} {:.3} {:.3} {:.1}",
            sim.tick,
            gpu.water_sim.unwrap_or_default(),
            gpu.water_surface.unwrap_or_default(),
            gpu.frame,
            gpu.liquid_sim.unwrap_or_default(),
            gpu.liquid_sort.unwrap_or_default(),
            gpu.liquid_surface.unwrap_or_default(),
            wall,
        );
        if frame % measured == 0 {
            for l in ctx.measure_liquids().unwrap() {
                println!("  {l:?}");
            }
        }
        if frame % every == 0 {
            image
                .save(format!("{}/{:04}.png", args[0], sim.tick))
                .unwrap();
        }
    }
}
