//! Burning gas on the GPU (ADR-0130): what moves a `Combustion`'s box of it
//! (combustion_sim.wgsl), finds its light, and draws it (combustion.wgsl).
//! A candle, a campfire, a muzzle flash and an explosion are the same
//! passes over the same fields; only their numbers differ.
//!
//! The sim keeps a fire's clock (`CombustionTrack`), and this brings its
//! gas to a tick by it. One that's asleep has no box: what was its waits
//! for the next that wakes, and nothing is run for it.

use std::collections::HashMap;
use std::sync::Arc;

use engine_core::{
    Combustion, CombustionTrack, FireSolid, FireSource, Fuel, Transform, FIRE_HISTORY,
    MAX_FIRE_SOURCES,
};
use glam::{IVec3, Quat, Vec3};

use super::extract::ExtractedScene;
use super::fire_solids::{holds, Grid, Mask};
use super::pipelines::{build_pipeline, Overrides};
use super::timing::{GpuTimer, Mark};
use super::uniforms::LIGHT_DIRECTIONAL;
use super::{GpuQueue, HDR_FORMAT};
use crate::drawables::MainPass;
use crate::error::RenderError;

/// Ticks a second.
const RATE: f64 = 60.0;
/// The most fires awake at once.
const MAX_FIRES: usize = 32;
/// Steps one submission can hold: a tick of every fire's, and one more.
const SLOTS: u64 = 1024;
/// Steps submitted by themselves to catch up.
const BATCH: usize = 24;
/// Boxes of a size kept for the next fire that wakes: one for each that's
/// asleep and a couple more, and no more than the second of these.
const SPARE: (usize, usize) = (2, 8);
/// Boxes of a size made before any fire wakes.
const READY: usize = 2;
/// The air, 1,000 K (combustion_look.wgsl's `AIR`).
const AIR: f32 = 0.3;

// --- What the shaders read ---------------------------------------------------

/// `FireLook` of combustion_look.wgsl.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
struct LookUniform {
    hides: [f32; 4],
    burns: [f32; 4],
}

/// `Source` of combustion_sim.wgsl.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, bytemuck::Pod, bytemuck::Zeroable)]
struct SourceUniform {
    from: [f32; 4],
    to: [f32; 4],
    velocity: [f32; 4],
    gas: [f32; 4],
}

/// `Sim` of combustion_sim.wgsl.
#[repr(C)]
#[derive(Debug, Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct SimUniform {
    n: [i32; 4],
    step: [f32; 4],
    shift: [i32; 4],
    look: LookUniform,
    burn: [f32; 4],
    soot: [f32; 4],
    cool: [f32; 4],
    swirl: [f32; 4],
    wind: [f32; 4],
    low: [f32; 4],
    sun: [f32; 4],
    own: [i32; 4],
    sparks: [f32; 4],
    sources: [SourceUniform; MAX_FIRE_SOURCES],
}

/// A `SimUniform`'s room: a multiple of every adapter's offset alignment.
const SLOT: u64 = (std::mem::size_of::<SimUniform>() as u64).next_multiple_of(256);

/// `FireDraw` of combustion.wgsl.
#[repr(C)]
#[derive(Debug, Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct DrawUniform {
    view_proj: [[f32; 4]; 4],
    eye: [f32; 4],
    forward: [f32; 4],
    right: [f32; 4],
    up: [f32; 4],
    low: [f32; 4],
    n: [i32; 4],
    look: LookUniform,
    more: [f32; 4],
    muzzle: [f32; 4],
}

fn look(fuel: &Fuel, brightness: f32) -> LookUniform {
    LookUniform {
        hides: [
            fuel.soot_density,
            fuel.smoke_density,
            fuel.albedo,
            brightness,
        ],
        burns: [fuel.ignition * 1e-3, fuel.premixed, fuel.blue, 0.0],
    }
}

// --- The scene's -------------------------------------------------------------------

pub(super) struct ExtractedFire {
    pub(super) entity: hecs::Entity,
    pub(super) it: Combustion,
    fuel: Fuel,
    track: CombustionTrack,
    /// The tick it woke in.
    woke: u64,
    /// Where it was in its last tick, and how it was turned.
    at: Vec3,
    turn: Quat,
    /// Which of the scene's lights is its own.
    pub(super) light: Option<usize>,
}

impl ExtractedFire {
    fn low(&self) -> Vec3 {
        self.it.low(self.at, self.turn)
    }

    /// The ball around it.
    pub(super) fn sphere(&self) -> (Vec3, f32) {
        let size = self.it.extent();
        (self.low() + size * 0.5, size.length() * 0.5)
    }

    /// Where its light is until the GPU says, and how it's cast.
    pub(super) fn light_at(&self) -> Option<(Vec3, engine_core::FireLight)> {
        let light = self.it.light?;
        Some((self.at + self.turn * Vec3::from(light.at), light))
    }
}

/// What a box is made for: its cells, and how many sparks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Shape {
    n: [u32; 3],
    sparks: u32,
}

impl Shape {
    fn of(it: &Combustion) -> Self {
        Self {
            n: it.grid(),
            sparks: it.sparks.map_or(0, |s| s.count),
        }
    }
}

/// The scene's fires, by entity.
pub(super) struct Extracted {
    pub(super) awake: Vec<ExtractedFire>,
    /// What those asleep will need, and where the ones with a light are.
    pub(super) asleep: Vec<Shape>,
    pub(super) unlit: Vec<(hecs::Entity, Vec3)>,
}

pub(super) fn extract(world: &hecs::World) -> Result<Extracted, RenderError> {
    let mut query = world.query::<(&Combustion, &Transform, Option<&CombustionTrack>)>();
    let mut found: Vec<_> = query.iter().map(|(e, (c, t, k))| (e, c, t, k)).collect();
    found.sort_by_key(|(e, ..)| e.to_bits());
    let mut out = Extracted {
        awake: Vec::new(),
        asleep: Vec::new(),
        unlit: Vec::new(),
    };
    for (entity, it, t, track) in found {
        let invalid = |reason| RenderError::InvalidCombustion {
            entity: format!("{entity:?}"),
            reason,
        };
        it.validate().map_err(invalid)?;
        if !(t.position.is_finite() && t.rotation.is_finite()) {
            return Err(invalid(format!("its Transform must be finite (got {t:?})")));
        }
        let now = track.and_then(|t| Some((t, t.woke()?, t.pose_at(u64::MAX)?)));
        let Some((track, woke, (at, turn))) = now else {
            out.asleep.push(Shape::of(it));
            out.unlit.extend(it.light.map(|_| (entity, t.position)));
            continue;
        };
        if out.awake.len() == MAX_FIRES {
            return Err(invalid(format!("at most {MAX_FIRES} burn at once")));
        }
        out.awake.push(ExtractedFire {
            entity,
            it: it.clone(),
            fuel: it.burns().map_err(invalid)?,
            track: track.clone(),
            woke,
            at,
            turn,
            light: None,
        });
    }
    Ok(out)
}

// --- The passes ------------------------------------------------------------------------

/// A box's textures, in the order of their bindings: `SAMPLED` and
/// `WRITTEN` and a number.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Field {
    VelA,
    VelB,
    VelT,
    GasA,
    GasB,
    GasT,
    Curl,
    Growth,
    Pressure,
    Coarse,
    Glow,
    Sunlit,
    Full,
}

const FIELDS: [Field; 13] = [
    Field::VelA,
    Field::VelB,
    Field::VelT,
    Field::GasA,
    Field::GasB,
    Field::GasT,
    Field::Curl,
    Field::Growth,
    Field::Pressure,
    Field::Coarse,
    Field::Glow,
    Field::Sunlit,
    Field::Full,
];
const SAMPLED: u32 = 10;
const WRITTEN: u32 = 30;
const HALVES: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
const WHOLE: wgpu::TextureFormat = wgpu::TextureFormat::R32Float;

impl Field {
    fn format(self) -> wgpu::TextureFormat {
        match self {
            Self::Growth | Self::Pressure | Self::Full => WHOLE,
            _ => HALVES,
        }
    }

    /// How many of the gas's cells one of its is, a side.
    fn coarser(self) -> u32 {
        match self {
            Self::Sunlit => 2,
            Self::Coarse | Self::Glow | Self::Full => 4,
            _ => 1,
        }
    }
}

#[derive(Clone, Copy)]
enum Step {
    Advect,
    Correct,
    Swirl,
    Burn,
    Diverge,
    RelaxRed,
    RelaxBlack,
    Project,
    Spark,
    Gather,
    Sunlight,
    Light,
    Shine,
    Rest,
}

/// A pass: its entry point, what it reads and what it writes, and whether
/// it reads the noise and what's solid, and writes the sparks or the
/// scene's lights.
struct Pass {
    entry: &'static str,
    reads: &'static [Field],
    writes: &'static [Field],
    noise: bool,
    solid: bool,
    buffer: Option<u32>,
}

const SPARKS: u32 = 50;
const LIGHTS: u32 = 51;

const fn pass(
    entry: &'static str,
    reads: &'static [Field],
    writes: &'static [Field],
    noise: bool,
    solid: bool,
    buffer: Option<u32>,
) -> Pass {
    Pass {
        entry,
        reads,
        writes,
        noise,
        solid,
        buffer,
    }
}

/// In the order of `Step`.
const PASSES: [Pass; 14] = {
    use Field::*;
    let (lights, sparks) = (Some(LIGHTS), Some(SPARKS));
    [
        pass("advect", &[VelA, GasA], &[VelT, GasT], false, true, None),
        pass(
            "correct",
            &[VelA, GasA, VelT, GasT],
            &[VelB, GasB],
            false,
            true,
            None,
        ),
        pass("swirl", &[VelB], &[Curl], false, false, None),
        pass("burn", &[VelB, GasB, Curl], &[VelT, GasA], true, true, None),
        pass("diverge", &[VelT], &[Growth], false, true, None),
        pass("relax_red", &[Growth], &[Pressure], false, true, None),
        pass("relax_black", &[Growth], &[Pressure], false, true, None),
        pass("project", &[VelT, Pressure], &[VelA], false, true, None),
        pass("spark", &[VelA], &[], false, true, sparks),
        pass("gather", &[GasA], &[Coarse, Full], false, false, None),
        pass("sunlight", &[GasA], &[Sunlit], false, false, None),
        pass("light", &[Coarse], &[Glow], false, false, None),
        pass("shine", &[Coarse, Glow], &[], false, false, lights),
        pass("rest", &[], &[Pressure], false, false, None),
    ]
};

fn volume(binding: u32, filterable: bool, stage: wgpu::ShaderStages) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: stage,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable },
            view_dimension: wgpu::TextureViewDimension::D3,
            multisampled: false,
        },
        count: None,
    }
}

fn sampler(binding: u32, stage: wgpu::ShaderStages) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: stage,
        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
        count: None,
    }
}

fn buffer(
    binding: u32,
    ty: wgpu::BufferBindingType,
    moves: bool,
    stage: wgpu::ShaderStages,
) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: stage,
        ty: wgpu::BindingType::Buffer {
            ty,
            has_dynamic_offset: moves,
            min_binding_size: None,
        },
        count: None,
    }
}

fn storage(
    binding: u32,
    format: wgpu::TextureFormat,
    access: wgpu::StorageTextureAccess,
) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::StorageTexture {
            access,
            format,
            view_dimension: wgpu::TextureViewDimension::D3,
        },
        count: None,
    }
}

fn texture(
    device: &wgpu::Device,
    label: &str,
    [x, y, z]: [u32; 3],
    format: wgpu::TextureFormat,
    usage: wgpu::TextureUsages,
) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width: x,
                height: y,
                depth_or_array_layers: z,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D3,
            format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | usage,
            view_formats: &[],
        })
        .create_view(&wgpu::TextureViewDescriptor::default())
}

/// A field a step writes, which can be copied out and back.
fn field(device: &wgpu::Device, n: [u32; 3], format: wgpu::TextureFormat) -> wgpu::TextureView {
    let usage = wgpu::TextureUsages::STORAGE_BINDING
        | wgpu::TextureUsages::COPY_SRC
        | wgpu::TextureUsages::COPY_DST;
    texture(device, "weft-combustion-field", n, format, usage)
}

/// Ranks for a square of `BLUE` pixels a side, no two near in rank near
/// each other, over and over: each goes where the ones before leave the
/// widest gap (Ulichney's void and cluster, all of it from the voids).
fn blue_noise() -> Vec<f32> {
    let side = BLUE as i32;
    let near: Vec<f32> = (0..side * side)
        .map(|i| {
            let far = |d: i32| d.min(side - d).pow(2) as f32;
            (-(far(i % side) + far(i / side)) / (2.0 * 1.9 * 1.9)).exp()
        })
        .collect();
    let count = near.len();
    // A little of each's own, so that ties don't fall in rows.
    let mut full: Vec<f32> = (0..count).map(|i| 1e-3 * random(7, i as u32)).collect();
    let mut ranks = vec![0.0; count];
    for rank in 0..count {
        let (at, _) = full
            .iter()
            .enumerate()
            .min_by(|a, b| a.1.total_cmp(b.1))
            .expect("it has pixels");
        ranks[at] = (rank as f32 + 0.5) / count as f32;
        let (x, y) = (at as i32 % side, at as i32 / side);
        for (i, v) in full.iter_mut().enumerate() {
            let dx = (i as i32 % side - x).rem_euclid(side);
            let dy = (i as i32 / side - y).rem_euclid(side);
            *v += near[(dy * side + dx) as usize];
        }
        full[at] = f32::INFINITY;
    }
    ranks
}

/// Pixels along a side of the blue noise a march is begun by.
const BLUE: usize = 64;

/// What every fire is stepped with.
struct Passes {
    steps: Vec<(wgpu::BindGroupLayout, wgpu::ComputePipeline)>,
    uniforms: wgpu::Buffer,
    clamped: wgpu::Sampler,
    wrapped: wgpu::Sampler,
    noise: wgpu::TextureView,
    blue: wgpu::Buffer,
}

impl Passes {
    fn new(device: &wgpu::Device, queue: &GpuQueue) -> Self {
        let compute = wgpu::ShaderStages::COMPUTE;
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("weft-combustion-shader"),
            source: wgpu::ShaderSource::Wgsl(
                [
                    include_str!("../combustion_look.wgsl"),
                    include_str!("../combustion_sim.wgsl"),
                ]
                .concat()
                .into(),
            ),
        });
        let build = |entry: &str, entries: &[wgpu::BindGroupLayoutEntry]| {
            let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("weft-combustion-layout"),
                entries,
            });
            let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("weft-combustion-pipeline-layout"),
                bind_group_layouts: &[Some(&layout)],
                immediate_size: 0,
            });
            let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("weft-combustion-pipeline"),
                layout: Some(&pipeline_layout),
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            });
            (layout, pipeline)
        };
        let steps = PASSES
            .iter()
            .map(|p| {
                let mut entries = vec![
                    buffer(0, wgpu::BufferBindingType::Uniform, true, compute),
                    sampler(1, compute),
                    sampler(2, compute),
                ];
                if p.noise {
                    entries.push(volume(3, true, compute));
                }
                if p.solid {
                    entries.push(volume(4, true, compute));
                }
                for &f in p.reads {
                    entries.push(volume(SAMPLED + f as u32, f.format() == HALVES, compute));
                }
                for &f in p.writes {
                    let access = match f {
                        Field::Pressure => wgpu::StorageTextureAccess::ReadWrite,
                        _ => wgpu::StorageTextureAccess::WriteOnly,
                    };
                    entries.push(storage(WRITTEN + f as u32, f.format(), access));
                }
                if let Some(binding) = p.buffer {
                    let ty = wgpu::BufferBindingType::Storage { read_only: false };
                    entries.push(buffer(binding, ty, false, compute));
                }
                build(p.entry, &entries)
            })
            .collect();
        let sampled = |mode| {
            device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("weft-combustion-sampler"),
                address_mode_u: mode,
                address_mode_v: mode,
                address_mode_w: mode,
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                ..Default::default()
            })
        };
        // The noise, once.
        let noise = field(device, [64; 3], HALVES);
        let binding = WRITTEN + 13;
        let (layout, pipeline) = build(
            "make_noise",
            &[storage(
                binding,
                HALVES,
                wgpu::StorageTextureAccess::WriteOnly,
            )],
        );
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("weft-combustion-noise"),
            layout: &layout,
            entries: &[wgpu::BindGroupEntry {
                binding,
                resource: wgpu::BindingResource::TextureView(&noise),
            }],
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(16, 16, 16);
        }
        queue.submit([encoder.finish()]);
        let ranks = blue_noise();
        let blue = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("weft-combustion-blue-noise"),
            size: (ranks.len() * 4) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&blue, 0, bytemuck::cast_slice(&ranks));
        Self {
            steps,
            uniforms: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("weft-combustion-uniforms"),
                size: SLOTS * SLOT,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            clamped: sampled(wgpu::AddressMode::ClampToEdge),
            wrapped: sampled(wgpu::AddressMode::Repeat),
            noise,
            blue,
        }
    }
}

// --- A fire ------------------------------------------------------------------------------

/// A box of gas on the GPU, anyone's.
struct Tank {
    shape: Shape,
    fields: Vec<wgpu::TextureView>,
    solid: wgpu::TextureView,
    groups: Vec<wgpu::BindGroup>,
    sparks: wgpu::Buffer,
    draws: wgpu::Buffer,
    draws_secondary: wgpu::Buffer,
}

/// What was last found solid in a box, and for what.
#[derive(Default)]
struct Solids {
    /// Its low corner, what was near, and which of that it didn't count.
    of: Option<(Grid, Arc<Vec<FireSolid>>, Vec<usize>)>,
    mask: Option<Mask>,
}

/// What a fire was before its last tick, to take that again.
struct Kept {
    fields: [wgpu::TextureView; 3],
    sparks: wgpu::Buffer,
    steps: i32,
    corner: Option<IVec3>,
}

/// A fire that's awake.
struct Burning {
    entity: hecs::Entity,
    woke: u64,
    holds: Tank,
    /// The next tick to step, and steps since it woke.
    tick: u64,
    steps: i32,
    /// Where its corner was at the last step, in cells.
    corner: Option<IVec3>,
    solids: Solids,
    kept: Option<Kept>,
    /// What its light was last found for.
    lit: Option<(u64, [f32; 4], LookUniform)>,
}

/// A number in [0, 1) for two.
fn random(seed: u32, k: u32) -> f32 {
    let mut h = seed
        .wrapping_mul(0x8da6_b343)
        .wrapping_add(k.wrapping_mul(0x9e37_79b9));
    h = (h ^ (h >> 15)).wrapping_mul(0x2c1b_3c6d);
    h = (h ^ (h >> 12)).wrapping_mul(0x297a_2d39);
    ((h ^ (h >> 15)) & 0xff_ffff) as f32 / 16_777_216.0
}

/// Where a burning bit is `t` seconds after it was thrown from `from`, and
/// how much of its life is left.
fn thrown(it: &Combustion, k: u32, from: Vec3, t: f32) -> Option<(Vec3, f32)> {
    let d = it.debris?;
    let r = |i| random(it.seed.wrapping_add(k * 16), i);
    let life = d.life * (0.45 + 0.55 * r(0));
    if t < 0.0 || t >= life {
        return None;
    }
    let (y, a) = (0.15 + 0.8 * r(1), std::f32::consts::TAU * r(2));
    let flat = (1.0 - y * y).sqrt();
    let speed = d.speed[0] + (d.speed[1] - d.speed[0]) * r(3);
    let way = Vec3::new(flat * a.cos(), y, flat * a.sin()) * speed;
    const DRAG: f32 = 0.9;
    let gone = (1.0 - (-DRAG * t).exp()) / DRAG;
    let fall = Vec3::NEG_Y * 9.81 / DRAG * (t - gone);
    Some((from + way * gone + fall, 1.0 - t / life))
}

impl Tank {
    fn new(device: &wgpu::Device, p: &Passes, lights: &wgpu::Buffer, shape: Shape) -> Self {
        let fields: Vec<_> = FIELDS
            .iter()
            .map(|f| field(device, shape.n.map(|n| n.div_ceil(f.coarser())), f.format()))
            .collect();
        let solid = texture(
            device,
            "weft-combustion-solid",
            shape.n,
            wgpu::TextureFormat::Rg8Unorm,
            wgpu::TextureUsages::COPY_DST,
        );
        let sparks = spark_buffer(device, shape);
        let groups = PASSES
            .iter()
            .zip(&p.steps)
            .map(|(pass, (layout, _))| {
                let view = wgpu::BindingResource::TextureView;
                let mut entries = vec![
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                            buffer: &p.uniforms,
                            offset: 0,
                            size: std::num::NonZeroU64::new(
                                std::mem::size_of::<SimUniform>() as u64
                            ),
                        }),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&p.clamped),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::Sampler(&p.wrapped),
                    },
                ];
                if pass.noise {
                    entries.push(wgpu::BindGroupEntry {
                        binding: 3,
                        resource: view(&p.noise),
                    });
                }
                if pass.solid {
                    entries.push(wgpu::BindGroupEntry {
                        binding: 4,
                        resource: view(&solid),
                    });
                }
                for &f in pass.reads {
                    entries.push(wgpu::BindGroupEntry {
                        binding: SAMPLED + f as u32,
                        resource: view(&fields[f as usize]),
                    });
                }
                for &f in pass.writes {
                    entries.push(wgpu::BindGroupEntry {
                        binding: WRITTEN + f as u32,
                        resource: view(&fields[f as usize]),
                    });
                }
                if let Some(binding) = pass.buffer {
                    let bound = if binding == SPARKS { &sparks } else { lights };
                    entries.push(wgpu::BindGroupEntry {
                        binding,
                        resource: bound.as_entire_binding(),
                    });
                }
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("weft-combustion-bind-group"),
                    layout,
                    entries: &entries,
                })
            })
            .collect();
        Self {
            shape,
            fields,
            solid,
            groups,
            sparks,
            draws: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("weft-combustion-draw"),
                size: std::mem::size_of::<DrawUniform>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            draws_secondary: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("weft-combustion-draw-secondary"),
                size: std::mem::size_of::<DrawUniform>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
        }
    }

    fn write_solid(&self, queue: &GpuQueue, mask: &Mask) {
        let [x, y, z] = self.shape.n;
        queue.write_texture(
            self.solid.texture().as_image_copy(),
            bytemuck::cast_slice(&mask.cells),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(2 * x),
                rows_per_image: Some(y),
            },
            wgpu::Extent3d {
                width: x,
                height: y,
                depth_or_array_layers: z,
            },
        );
    }

    fn run(&self, p: &Passes, pass: &mut wgpu::ComputePass, step: Step, slot: u64) {
        let size = self.shape.n.map(|n| n.div_ceil(4));
        let of = |k: u32| size.map(|s| s.div_ceil(k));
        let [x, y, z] = match step {
            Step::RelaxRed | Step::RelaxBlack => [size[0].div_ceil(2), size[1], size[2]],
            Step::Sunlight => of(2),
            Step::Gather | Step::Light => of(4),
            Step::Shine => [1, 1, 1],
            Step::Spark => [self.shape.sparks.div_ceil(64), 1, 1],
            _ => size,
        };
        pass.set_pipeline(&p.steps[step as usize].1);
        pass.set_bind_group(0, &self.groups[step as usize], &[(slot * SLOT) as u32]);
        pass.dispatch_workgroups(x, y, z);
    }

    fn step(&self, p: &Passes, pass: &mut wgpu::ComputePass, iterations: u32, slot: u64) {
        for step in [
            Step::Advect,
            Step::Correct,
            Step::Swirl,
            Step::Burn,
            Step::Diverge,
        ] {
            self.run(p, pass, step, slot);
        }
        for _ in 0..iterations {
            self.run(p, pass, Step::RelaxRed, slot);
            self.run(p, pass, Step::RelaxBlack, slot);
        }
        self.run(p, pass, Step::Project, slot);
        if self.shape.sparks > 0 {
            self.run(p, pass, Step::Spark, slot);
        }
    }
}

fn spark_buffer(device: &wgpu::Device, shape: Shape) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("weft-combustion-sparks"),
        size: u64::from(shape.sparks.max(1)) * 32,
        usage: wgpu::BufferUsages::STORAGE
            | wgpu::BufferUsages::COPY_SRC
            | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

/// A fire's place in a tick.
struct Place {
    at: Vec3,
    turn: Quat,
    corner: IVec3,
    grid: Grid,
}

impl ExtractedFire {
    fn place(&self, tick: u64) -> Place {
        let (at, turn) = self.track.pose_at(tick).unwrap_or((self.at, self.turn));
        Place {
            at,
            turn,
            corner: self.it.corner(at, turn),
            grid: Grid {
                low: self.it.low(at, turn),
                cell: self.it.cell(),
                n: self.it.grid(),
                floor: self.it.floor,
            },
        }
    }

    /// Seconds of its own a step.
    fn dt(&self) -> f64 {
        f64::from(self.it.rate) / RATE / f64::from(self.it.substeps)
    }

    /// The solids near it that its sources are in, which aren't solid to
    /// it: a fire pit's collider, a wall a muzzle is poked into.
    fn around(&self, place: &Place) -> Vec<usize> {
        let sources: Vec<Vec3> = self
            .it
            .sources
            .iter()
            .map(|s| place.at + place.turn * Vec3::from(s.at))
            .collect();
        let solids = self.track.solids().iter().enumerate();
        solids
            .filter(|(_, solid)| sources.iter().any(|p| holds(solid, *p)))
            .map(|(i, _)| i)
            .collect()
    }
}

impl Solids {
    fn fits(&self, fire: &ExtractedFire, place: &Place) -> bool {
        self.of.as_ref().is_some_and(|(grid, near, around)| {
            *grid == place.grid
                && Arc::ptr_eq(near, fire.track.solids())
                && *around == fire.around(place)
        })
    }

    /// Finds what's solid at `place`, unless it's as it was.
    fn update(&mut self, queue: &GpuQueue, holds: &Tank, fire: &ExtractedFire, place: &Place) {
        if self.fits(fire, place) {
            return;
        }
        let (near, around) = (fire.track.solids(), fire.around(place));
        self.mask = Mask::of(near, |i| !around.contains(&i), &place.grid);
        if let Some(mask) = &self.mask {
            holds.write_solid(queue, mask);
        }
        self.of = Some((place.grid, near.clone(), around));
    }

    fn is_solid(&self, p: Vec3, cell: f32) -> bool {
        self.mask.as_ref().is_some_and(|m| m.is_solid(p, cell))
    }

    /// Where a burning bit thrown from `from` is at two times, `t` and `dt`
    /// sooner, and how much of its life is left: what it hits stops it.
    fn thrown(
        &self,
        it: &Combustion,
        (k, from): (u32, Vec3),
        (t, dt): (f32, f32),
    ) -> Option<(Vec3, Vec3, f32)> {
        let (now, left) = thrown(it, k, from, t)?;
        let (before, _) = thrown(it, k, from, (t - dt).max(0.0))?;
        if self.mask.is_some() {
            let mut last = from;
            for i in 1..=32 {
                let (p, _) = thrown(it, k, from, t * i as f32 / 32.0)?;
                if self.is_solid(p, it.cell()) {
                    return Some((last, last, left));
                }
                last = p;
            }
        }
        Some((now, before, left))
    }
}

impl Burning {
    fn new(entity: hecs::Entity, woke: u64, tick: u64, holds: Tank) -> Self {
        Self {
            entity,
            woke,
            holds,
            tick,
            steps: 0,
            corner: None,
            solids: Solids::default(),
            kept: None,
            lit: None,
        }
    }

    /// The next tick's steps, into `out`.
    fn tick(
        &mut self,
        queue: &GpuQueue,
        fire: &ExtractedFire,
        sun: [f32; 4],
        out: &mut Vec<SimUniform>,
    ) {
        let place = fire.place(self.tick);
        let dt = fire.dt();
        if dt > 0.0 {
            self.solids.update(queue, &self.holds, fire, &place);
            let start = fire.track.time_at(self.tick);
            for i in 0..fire.it.substeps {
                let t = start + f64::from(i) * dt;
                out.push(self.uniform(fire, &place, sun, (t, dt as f32)));
                self.corner = Some(place.corner);
                self.steps += 1;
            }
        }
        self.tick += 1;
    }

    /// What a step from `t` of its own seconds, `dt` of them long, reads.
    fn uniform(
        &self,
        fire: &ExtractedFire,
        place: &Place,
        sun: [f32; 4],
        (t, dt): (f64, f32),
    ) -> SimUniform {
        let (it, fuel, track) = (&fire.it, &fire.fuel, &fire.track);
        let (cell, low) = (place.grid.cell, place.grid.low);
        let shift = place.corner - self.corner.unwrap_or(place.corner);
        // Metres from the `Transform` to metres from the low corner.
        let local = |p: [f32; 3]| place.at + place.turn * Vec3::from(p) - low;
        let mut sources = [SourceUniform::default(); MAX_FIRE_SOURCES];
        let mut count = 0;
        let mut add = |s: SourceUniform| {
            if count < MAX_FIRE_SOURCES {
                sources[count] = s;
                count += 1;
            }
        };
        let uniform_of = |s: &FireSource| SourceUniform {
            from: local(s.at).extend(s.radius).to_array(),
            to: local(s.to.unwrap_or(s.at)).extend(s.flat).to_array(),
            velocity: (place.turn * Vec3::from(s.velocity))
                .extend(s.blast)
                .to_array(),
            gas: [
                (s.temperature * 1e-3 - AIR).max(0.0),
                s.fuel,
                s.smoke,
                s.uneven,
            ],
        };
        // Sparks set off from the first that's in.
        for s in track.active(it, t, dt) {
            add(uniform_of(s));
        }
        let first = &it.sources[0];
        let since = track.since(it, t, dt, first.start);
        if let (Some(d), Some(since)) = (it.debris, since) {
            for k in 0..d.count {
                let from = (k, local(first.at));
                let thrown = self.solids.thrown(it, from, (since - first.start, dt));
                let Some((a, b, left)) = thrown.filter(|(a, ..)| a.y >= 0.0) else {
                    continue;
                };
                add(SourceUniform {
                    from: a.extend(d.radius * (0.6 + 0.4 * left)).to_array(),
                    to: b.extend(1.0).to_array(),
                    velocity: ((a - b) / dt * 0.25).extend(0.0).to_array(),
                    gas: [1.5 * left + 0.2, 0.5 * left, 0.35 * left, 0.3],
                });
            }
        }
        // A burst is set off as the first source comes in.
        let clock = first.duration.map_or(Some(t as f32), |_| since);
        let sets_off = clock.is_some_and(|c| first.active(c, dt) && !first.active(c - dt, dt));
        // Gusts: three waves that never quite come round together.
        let wave = |f: f64, p: f64| (std::f64::consts::TAU * (t * f + p)).sin();
        let gust = |p: f64| {
            (0.5 * wave(0.41, p) + 0.32 * wave(1.07, 2.3 * p) + 0.18 * wave(2.63, 3.1 * p)) as f32
        };
        let wind = Vec3::new(it.wind[0], 0.0, it.wind[1]);
        let side = Vec3::new(-wind.z, 0.0, wind.x);
        let wind = wind * (1.0 - it.gusts + it.gusts * (1.0 + gust(0.0)))
            + side * (0.7 * it.gusts * gust(0.37));
        let n = place.grid.n;
        let longest = n.into_iter().max().unwrap_or(1) as f32;
        // The best over-relaxation were it run to the end; less, since it
        // isn't.
        let most = 2.0 / (1.0 + (std::f32::consts::PI / longest).sin());
        let sparks = it.sparks.unwrap_or(engine_core::Sparks {
            count: 0,
            speed: 1.0,
            life: 1.0,
            size: 0.0,
            burst: false,
        });
        let flags = i32::from(self.solids.mask.is_some())
            + 2 * i32::from(self.steps == 0)
            + 4 * i32::from(sets_off);
        SimUniform {
            n: [n[0] as i32, n[1] as i32, n[2] as i32, count as i32],
            step: [cell, dt, t as f32, f32::from(u8::from(it.floor))],
            shift: [shift.x, shift.y, shift.z, self.steps],
            look: look(fuel, it.brightness),
            burn: [fuel.burn, fuel.heat * 1e-3, fuel.expansion, fuel.soot],
            soot: [fuel.burnout, fuel.smoke, fuel.clearing, it.sharpness],
            cool: [fuel.radiates, fuel.mixes, fuel.buoyancy, fuel.weight],
            swirl: [
                fuel.swirl,
                fuel.turbulence,
                sparks.size,
                f32::from(u8::from(sparks.burst)),
            ],
            wind: wind.extend(1.0 + 0.7 * (most - 1.0)).to_array(),
            low: low.extend(it.light.map_or(0.0, |l| l.gain)).to_array(),
            sun,
            own: [
                fire.light.unwrap_or(0) as i32,
                sparks.count as i32,
                i32::from(it.light.is_some_and(|l| l.shadows)),
                flags,
            ],
            sparks: [sparks.speed, sparks.life, track.keeps(it, t, dt), 0.0],
            sources,
        }
    }

    /// Records `steps`, whose uniforms are from slot `first` on.
    fn encode(
        &self,
        p: &Passes,
        pass: &mut wgpu::ComputePass,
        iterations: u32,
        steps: &[SimUniform],
        first: u64,
    ) {
        for (slot, step) in (first..).zip(steps) {
            if step.shift[3] == 0 {
                self.holds.run(p, pass, Step::Rest, slot);
            }
            self.holds.step(p, pass, iterations, slot);
        }
    }

    /// Copies what it was before a tick out, or that back in.
    fn keep(&mut self, device: &wgpu::Device, encoder: &mut wgpu::CommandEncoder, back: bool) {
        const KEPT: [Field; 3] = [Field::VelA, Field::GasA, Field::Pressure];
        let (shape, corner, steps) = (self.holds.shape, self.corner, self.steps);
        let kept = self.kept.get_or_insert_with(|| Kept {
            fields: KEPT.map(|f| field(device, shape.n, f.format())),
            sparks: spark_buffer(device, shape),
            steps,
            corner,
        });
        for (f, kept) in KEPT.into_iter().zip(&kept.fields) {
            let of = &self.holds.fields[f as usize];
            let (from, to) = if back { (kept, of) } else { (of, kept) };
            encoder.copy_texture_to_texture(
                from.texture().as_image_copy(),
                to.texture().as_image_copy(),
                from.texture().size(),
            );
        }
        let (from, to) = match back {
            true => (&kept.sparks, &self.holds.sparks),
            false => (&self.holds.sparks, &kept.sparks),
        };
        encoder.copy_buffer_to_buffer(from, 0, to, 0, from.size());
        match back {
            true => (self.steps, self.corner) = (kept.steps, kept.corner),
            false => (kept.steps, kept.corner) = (self.steps, self.corner),
        }
    }
}

/// The scene's fires on the GPU, and what draws them.
#[derive(Default)]
pub(super) struct Fires {
    passes: Option<Passes>,
    /// One for each of the scene's that's awake, in its order.
    burning: Vec<Burning>,
    /// Boxes no fire is in.
    spare: Vec<Tank>,
    renderer: Option<Renderer>,
    /// Take the last tick again, for timing it (`RenderContext::forget_views`).
    pub(super) again: bool,
}

/// What a frame records of one fire.
struct Turn {
    steps: Vec<SimUniform>,
    /// The slot of the first of them.
    first: u64,
    /// The slot its light reads, and whether that has to be found again.
    light: Option<(u64, bool)>,
}

impl Fires {
    /// Gives each fire that's awake its box, and takes it from the others.
    fn house(
        &mut self,
        device: &wgpu::Device,
        lights: &wgpu::Buffer,
        scene: &ExtractedScene,
        to: u64,
    ) {
        let p = self.passes.as_ref().expect("made before");
        let mut before = std::mem::take(&mut self.burning);
        let kept: Vec<Option<Burning>> = scene
            .fires
            .iter()
            .map(|fire| {
                let shape = Shape::of(&fire.it);
                let at = before.iter().position(|b| {
                    (b.entity, b.woke, b.holds.shape) == (fire.entity, fire.woke, shape)
                        && b.tick <= to
                })?;
                Some(before.swap_remove(at))
            })
            .collect();
        self.spare.extend(before.into_iter().map(|b| b.holds));
        for (fire, kept) in scene.fires.iter().zip(kept) {
            let burning = kept.unwrap_or_else(|| {
                let shape = Shape::of(&fire.it);
                let spare = self.spare.iter().position(|t| t.shape == shape);
                let holds = match spare {
                    Some(at) => self.spare.swap_remove(at),
                    None => Tank::new(device, p, lights, shape),
                };
                let begins = fire.woke.max(to.saturating_sub(FIRE_HISTORY)).min(to);
                Burning::new(fire.entity, fire.woke, begins, holds)
            });
            self.burning.push(burning);
        }
        let asleep = |shape: Shape| scene.asleep_fires.iter().filter(|s| **s == shape).count();
        let mut seen: Vec<(Shape, usize)> = Vec::new();
        self.spare.retain(|t| {
            let at = seen.iter().position(|(s, _)| *s == t.shape);
            let at = at.unwrap_or_else(|| {
                seen.push((t.shape, 0));
                seen.len() - 1
            });
            seen[at].1 += 1;
            seen[at].1 <= (asleep(t.shape) + SPARE.0).min(SPARE.1)
        });
        for (i, shape) in scene.asleep_fires.iter().enumerate() {
            let sooner = scene.asleep_fires[..i].iter().filter(|s| *s == shape);
            let have = self.spare.iter().filter(|t| t.shape == *shape).count();
            if sooner.count() < READY && have < READY.min(asleep(*shape)) {
                self.spare.push(Tank::new(device, p, lights, *shape));
            }
        }
    }

    /// Brings every fire to `time`, its last tick and its light recorded
    /// into `encoder`, and those the scene is lit by into `lights`.
    pub(super) fn advance(
        &mut self,
        (device, queue): (&wgpu::Device, &GpuQueue),
        encoder: &mut wgpu::CommandEncoder,
        scene: &ExtractedScene,
        time: f64,
        lights: &wgpu::Buffer,
        timer: &GpuTimer,
    ) {
        let again = std::mem::take(&mut self.again);
        if scene.fires.is_empty() && scene.asleep_fires.is_empty() {
            // One is despawned and the next spawned: what it was in will do.
            let holds = self.burning.drain(..).map(|b| b.holds);
            self.spare.extend(holds);
            self.spare.truncate(SPARE.0);
            return;
        }
        self.passes
            .get_or_insert_with(|| Passes::new(device, queue));
        let to = (time * RATE).round().max(0.0) as u64;
        self.house(device, lights, scene, to);
        if scene.fires.is_empty() {
            return;
        }
        let p = self.passes.as_ref().expect("just made");
        let sun = scene.lights.uniforms.shadow_caster_index;
        let sun = match scene.lights.list.get(sun.max(0) as usize) {
            Some(l) if sun >= 0 && l.pos_or_dir[3] == LIGHT_DIRECTIONAL => {
                (-Vec3::from_slice(&l.pos_or_dir[..3]))
                    .normalize_or_zero()
                    .extend(1.0)
                    .to_array()
            }
            _ => [0.0; 4],
        };

        // All but the last tick by themselves, a few steps at a time: until
        // what's solid in the box is different.
        for (b, fire) in self.burning.iter_mut().zip(&scene.fires) {
            while b.tick + 1 < to {
                let mut steps = Vec::new();
                while b.tick + 1 < to && steps.len() < BATCH {
                    if !(steps.is_empty() || b.solids.fits(fire, &fire.place(b.tick))) {
                        break;
                    }
                    b.tick(queue, fire, sun, &mut steps);
                }
                if steps.is_empty() {
                    continue;
                }
                let mut alone = device.create_command_encoder(&Default::default());
                write(queue, p, &steps, 0);
                let mut pass = alone.begin_compute_pass(&Default::default());
                b.encode(p, &mut pass, fire.it.iterations, &steps, 0);
                drop(pass);
                queue.submit([alone.finish()]);
            }
        }

        let mut slot = 0;
        let mut turns = Vec::new();
        for (b, fire) in self.burning.iter_mut().zip(&scene.fires) {
            if !again {
                b.kept = None;
            } else if b.tick < to {
                b.keep(device, encoder, false);
            } else if b.kept.is_some() {
                b.keep(device, encoder, true);
                b.tick = to - 1;
            }
            let mut turn = Turn {
                steps: Vec::new(),
                first: slot,
                light: None,
            };
            if b.tick < to {
                b.tick(queue, fire, sun, &mut turn.steps);
            }
            write(queue, p, &turn.steps, slot);
            slot += turn.steps.len() as u64;
            let lit = Some((to, sun, look(&fire.fuel, fire.it.brightness)));
            let due = !turn.steps.is_empty() || b.lit != lit;
            b.lit = lit;
            // Until its first step what it's in is another's.
            if b.steps == 0 {
                turns.push(turn);
                continue;
            }
            if due || fire.light.is_some() {
                // What the last step read, or would.
                if turn.steps.is_empty() {
                    let place = fire.place(to.saturating_sub(1));
                    let uniform = b.uniform(fire, &place, sun, (fire.track.time_at(to), 1e-4));
                    write(queue, p, &[uniform], slot);
                    slot += 1;
                }
                turn.light = Some((slot - 1, due));
            }
            turns.push(turn);
        }
        if turns.iter().any(|t| !t.steps.is_empty()) {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("weft-combustion-pass"),
                timestamp_writes: timer.compute_pass(Mark::CombustionSim),
            });
            for ((b, fire), turn) in self.burning.iter().zip(&scene.fires).zip(&turns) {
                b.encode(p, &mut pass, fire.it.iterations, &turn.steps, turn.first);
            }
        }
        if turns.iter().any(|t| t.light.is_some()) {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("weft-combustion-light-pass"),
                timestamp_writes: timer.compute_pass(Mark::CombustionLight),
            });
            for ((b, fire), turn) in self.burning.iter().zip(&scene.fires).zip(&turns) {
                let Some((slot, due)) = turn.light else {
                    continue;
                };
                if due {
                    for step in [Step::Gather, Step::Sunlight, Step::Light] {
                        b.holds.run(p, &mut pass, step, slot);
                    }
                }
                if fire.light.is_some() {
                    b.holds.run(p, &mut pass, Step::Shine, slot);
                }
            }
        }
    }
}

fn write(queue: &GpuQueue, p: &Passes, uniforms: &[SimUniform], first: u64) {
    let mut bytes = vec![0; uniforms.len() * SLOT as usize];
    for (to, from) in bytes.chunks_mut(SLOT as usize).zip(uniforms) {
        let from = bytemuck::bytes_of(from);
        to[..from.len()].copy_from_slice(from);
    }
    if !bytes.is_empty() {
        queue.write_buffer(&p.uniforms, first * SLOT, &bytes);
    }
}

// --- Drawing ------------------------------------------------------------------------------

struct Renderer {
    layout: wgpu::BindGroupLayout,
    pipeline_layout: wgpu::PipelineLayout,
    shader: wgpu::ShaderModule,
    /// The gas's and the sparks', by sample count, haze and whether they go
    /// over the view models.
    pipelines: HashMap<(u32, bool, bool), [wgpu::RenderPipeline; 2]>,
}

/// A fire ready to draw.
pub(super) struct FireDraw {
    group: wgpu::BindGroup,
    pipelines: [wgpu::RenderPipeline; 2],
    sparks: u32,
}

impl Renderer {
    fn new(device: &wgpu::Device, lights: &wgpu::BindGroupLayout) -> Self {
        let both = wgpu::ShaderStages::VERTEX_FRAGMENT;
        let mut entries = vec![
            buffer(40, wgpu::BufferBindingType::Uniform, false, both),
            sampler(41, both),
            sampler(42, both),
            buffer(
                49,
                wgpu::BufferBindingType::Storage { read_only: true },
                false,
                wgpu::ShaderStages::VERTEX,
            ),
        ];
        entries.push(buffer(
            50,
            wgpu::BufferBindingType::Storage { read_only: true },
            false,
            wgpu::ShaderStages::FRAGMENT,
        ));
        entries.extend((43..49).map(|b| volume(b, b != 47, both)));
        entries.push(wgpu::BindGroupLayoutEntry {
            binding: 51,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: false },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("weft-combustion-draw-layout"),
            entries: &entries,
        });
        let source = [
            include_str!("../draw_bindings.wgsl"),
            include_str!("../shader.wgsl"),
            include_str!("../pbr_fragment.wgsl"),
            &include_str!("../see_through.wgsl").replace("@group(LIGHTS_GROUP)", "@group(2)"),
            include_str!("../combustion_look.wgsl"),
            include_str!("../combustion.wgsl"),
        ]
        .concat();
        Self {
            pipeline_layout: device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("weft-combustion-draw-pipeline-layout"),
                bind_group_layouts: &[Some(&layout), None, Some(lights)],
                immediate_size: 0,
            }),
            layout,
            shader: device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("weft-combustion-draw-shader"),
                source: wgpu::ShaderSource::Wgsl(source.into()),
            }),
            pipelines: HashMap::new(),
        }
    }

    fn pipelines(
        &mut self,
        device: &wgpu::Device,
        pass: MainPass,
        over: bool,
    ) -> [wgpu::RenderPipeline; 2] {
        // Over the view models there's only the resolved picture, and no
        // depth but what the shader reads.
        let samples = if over { 1 } else { pass.samples };
        let (layout, shader) = (&self.pipeline_layout, &self.shader);
        self.pipelines
            .entry((samples, pass.haze, over))
            .or_insert_with(|| {
                [
                    (
                        "vs_fire",
                        "fs_fire",
                        Some(wgpu::Face::Front),
                        wgpu::CompareFunction::Always,
                    ),
                    ("vs_spark", "fs_spark", None, wgpu::CompareFunction::Less),
                ]
                .map(|(vertex, fragment, cull, compare)| {
                    build_pipeline(
                        device,
                        "weft-combustion-draw-pipeline",
                        layout,
                        shader,
                        vertex,
                        fragment,
                        &[],
                        HDR_FORMAT,
                        Some(super::see_through::OVER),
                        cull,
                        (!over).then_some((false, compare)),
                        samples,
                        Overrides {
                            haze: pass.haze,
                            ..Overrides::default()
                        },
                    )
                })
            })
            .clone()
    }
}

impl Fires {
    /// Makes what the first fire to wake will be drawn with, while the
    /// scene's are asleep.
    pub(super) fn warm(
        &mut self,
        device: &wgpu::Device,
        lights: &wgpu::BindGroupLayout,
        pass: MainPass,
        over: bool,
    ) {
        self.renderer
            .get_or_insert_with(|| Renderer::new(device, lights))
            .pipelines(device, pass, over);
    }

    /// Readies the scene's `index`th fire, which `advance` has stepped, for
    /// a frame `height` pixels high whose depth is `behind`, to go `over`
    /// the view models or not.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn prepare(
        &mut self,
        (device, queue): (&wgpu::Device, &GpuQueue),
        lights: &wgpu::BindGroupLayout,
        scene: &ExtractedScene,
        index: usize,
        pass: MainPass,
        (height, behind, over): (u32, &wgpu::TextureView, bool),
        secondary: bool,
    ) -> Option<FireDraw> {
        let (fire, b) = (
            &scene.fires[index],
            self.burning.get(index).filter(|b| b.steps > 0)?,
        );
        let p = self.passes.as_ref()?;
        let renderer = self
            .renderer
            .get_or_insert_with(|| Renderer::new(device, lights));
        let pipelines = renderer.pipelines(device, pass, over);
        let n = b.holds.shape.n.map(|n| n as i32);
        let camera = &scene.cluster_view;
        let row = |i: usize| camera.view.row(i).truncate();
        let [half_width, half_height] = camera.tan_half;
        let sparks = fire.it.sparks;
        let mut drawn = look(&fire.fuel, fire.it.brightness);
        drawn.burns[3] = f32::from(u8::from(fire.it.floor));
        let uniform = DrawUniform {
            view_proj: scene.view_proj.to_cols_array_2d(),
            eye: camera
                .eye
                .extend(2.0 * half_height / height as f32)
                .to_array(),
            forward: (-row(2)).extend(f32::from(u8::from(over))).to_array(),
            right: row(0).extend(half_width).to_array(),
            up: row(1).extend(half_height).to_array(),
            low: fire.low().extend(fire.it.cell()).to_array(),
            n: [n[0], n[1], n[2], (b.tick % 4096) as i32],
            look: drawn,
            more: [
                fire.it.detail,
                fire.track.time_at(b.tick) as f32,
                sparks.map_or(0.0, |s| s.size),
                fire.it.rate / RATE as f32 * 0.5,
            ],
            muzzle: fire
                .at
                .extend(0.5 * fire.it.size.into_iter().fold(0.0, f32::max))
                .to_array(),
        };
        let draws_buf = if secondary {
            &b.holds.draws_secondary
        } else {
            &b.holds.draws
        };
        queue.write_buffer(draws_buf, 0, bytemuck::bytes_of(&uniform));
        let view = |binding, view| wgpu::BindGroupEntry {
            binding,
            resource: wgpu::BindingResource::TextureView(view),
        };
        let field = |f: Field| &b.holds.fields[f as usize];
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("weft-combustion-draw-bind-group"),
            layout: &renderer.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 40,
                    resource: draws_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 41,
                    resource: wgpu::BindingResource::Sampler(&p.clamped),
                },
                wgpu::BindGroupEntry {
                    binding: 42,
                    resource: wgpu::BindingResource::Sampler(&p.wrapped),
                },
                view(43, field(Field::GasA)),
                view(44, field(Field::VelA)),
                view(45, field(Field::Sunlit)),
                view(46, field(Field::Glow)),
                view(47, field(Field::Full)),
                view(48, &p.noise),
                wgpu::BindGroupEntry {
                    binding: 49,
                    resource: b.holds.sparks.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 50,
                    resource: p.blue.as_entire_binding(),
                },
                view(51, behind),
            ],
        });
        Some(FireDraw {
            group,
            pipelines,
            sparks: sparks.map_or(0, |s| s.count),
        })
    }
}

impl FireDraw {
    pub(super) fn encode(
        &self,
        pass: &mut wgpu::RenderPass,
        lights: &wgpu::BindGroup,
        timer: Option<&GpuTimer>,
    ) {
        pass.set_bind_group(0, &self.group, &[]);
        pass.set_bind_group(2, lights, &[]);
        let draw = |pass: &mut wgpu::RenderPass| {
            pass.set_pipeline(&self.pipelines[0]);
            pass.draw(0..36, 0..1);
            if self.sparks > 0 {
                pass.set_pipeline(&self.pipelines[1]);
                pass.draw(0..6, 0..self.sparks);
            }
        };
        // A pass of their own is timed as one.
        match timer {
            Some(timer) => timer.span(pass, Mark::CombustionDraw, draw),
            None => draw(pass),
        }
    }
}

// --- Measuring ------------------------------------------------------------------------------

/// What a fire holds ([`super::RenderContext::measure_fires`]).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct FireStats {
    /// Kelvin at its hottest.
    pub hottest: f32,
    /// m³ of each, were it undiluted.
    pub fuel: f32,
    pub smoke: f32,
    pub soot: f32,
    /// m³ of it over 1,000 K.
    pub burning: f32,
    /// Metres over its bottom of the middle of its heat, and of the
    /// highest of it over 1,000 K.
    pub middle: f32,
    pub top: f32,
    /// m/s at its fastest, and the most a second it still swells by where
    /// nothing heats it: what its pressure left over, on the whole.
    pub fastest: f32,
    pub leaks: f32,
    /// Steps it has taken since it woke.
    pub steps: u32,
    /// Cells something solid fills, and m³ of fuel, smoke and soot in them.
    pub solid: u32,
    pub within: f32,
}

impl Burning {
    fn read(
        &self,
        device: &wgpu::Device,
        queue: &GpuQueue,
        field: Field,
    ) -> Result<Vec<[f32; 4]>, RenderError> {
        let [x, y, z] = self.holds.shape.n;
        let row = (x * 8).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let to = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("weft-combustion-readback"),
            size: u64::from(row * y * z),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        let texture = self.holds.fields[field as usize].texture();
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &to,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: Some(y),
                },
            },
            texture.size(),
        );
        queue.submit([encoder.finish()]);
        let bytes = super::resources::map_readback(device, &to)?;
        Ok(bytes
            .chunks(row as usize)
            .flat_map(|r| r[..x as usize * 8].chunks(8))
            .map(|t| [0, 2, 4, 6].map(|i| half::f16::from_le_bytes([t[i], t[i + 1]]).to_f32()))
            .collect())
    }

    fn measure(
        &self,
        device: &wgpu::Device,
        queue: &GpuQueue,
        seen: Option<[Vec3; 2]>,
    ) -> Result<FireStats, RenderError> {
        let gas = self.read(device, queue, Field::GasA)?;
        let vel = self.read(device, queue, Field::VelA)?;
        let n = self.holds.shape.n.map(|n| n as usize);
        let Some((grid, ..)) = &self.solids.of else {
            return Ok(FireStats::default());
        };
        let cell = grid.cell;
        let each = cell.powi(3);
        let at = |x: usize, y: usize, z: usize| x + n[0] * (y + n[1] * z);
        let mut out = FireStats {
            steps: self.steps as u32,
            ..FireStats::default()
        };
        let (mut heat, mut held) = (0.0, 0.0);
        for z in 0..n[2] {
            for y in 0..n[1] {
                for x in 0..n[0] {
                    let (g, v) = (gas[at(x, y, z)], vel[at(x, y, z)]);
                    let middle = Vec3::new(x as f32, y as f32, z as f32) + 0.5;
                    let p = grid.low + middle * cell;
                    if seen.is_some_and(|[a, b]| !(p.cmpge(a).all() && p.cmple(b).all())) {
                        continue;
                    }
                    if self.solids.is_solid(middle * cell, cell) {
                        out.solid += 1;
                        out.within += (g[1] + g[2] + g[3]) * each;
                    }
                    let high = middle.y * cell;
                    out.hottest = out.hottest.max((g[0] + AIR) * 1e3);
                    out.fuel += g[1] * each;
                    out.smoke += g[2] * each;
                    out.soot += g[3] * each;
                    out.middle += g[0] * high;
                    heat += g[0];
                    if g[0] + AIR > 1.0 {
                        out.burning += each;
                        out.top = out.top.max(high);
                    }
                    out.fastest = out.fastest.max(Vec3::new(v[0], v[1], v[2]).length());
                    let inner = [x, y, z].iter().zip(n).all(|(c, n)| *c > 0 && c + 1 < n);
                    if inner && g[0] < 0.01 {
                        let grows = vel[at(x + 1, y, z)][0] - v[0] + vel[at(x, y + 1, z)][1] - v[1]
                            + vel[at(x, y, z + 1)][2]
                            - v[2];
                        out.leaks += grows.abs() / cell;
                        held += 1.0;
                    }
                }
            }
        }
        out.middle /= f32::max(heat, 1e-9);
        out.leaks /= f32::max(held, 1.0);
        Ok(out)
    }
}

impl Fires {
    pub(super) fn measure(
        &self,
        device: &wgpu::Device,
        queue: &GpuQueue,
        seen: Option<[Vec3; 2]>,
    ) -> Result<Vec<FireStats>, RenderError> {
        self.burning
            .iter()
            .map(|b| b.measure(device, queue, seen))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shaders_have_the_same_numbers() {
        let source = include_str!("../combustion_sim.wgsl");
        assert!(source.contains(&format!("const MAX_SOURCES: i32 = {MAX_FIRE_SOURCES};")));
        let look = include_str!("../combustion_look.wgsl");
        assert!(look.contains(&format!("const AIR: f32 = {AIR};")));
        for (pass, step) in PASSES.iter().zip(0..) {
            assert!(source.contains(&format!("fn {}(", pass.entry)), "{step}");
        }
        for field in FIELDS {
            assert_eq!(FIELDS[field as usize] as u32, field as u32);
        }
    }

    #[test]
    fn what_moves_a_box_moves_it_by_whole_cells() {
        let it: Combustion = serde_json::from_value(serde_json::json!({
            "size": [1.0, 2.0, 1.0], "cells": 64, "sources": [{}]
        }))
        .unwrap();
        let low = |x: f32| it.low(Vec3::new(x, 0.3, 0.0), Quat::IDENTITY);
        let cell = it.cell();
        assert_eq!(low(0.0), Vec3::new(-0.5, 0.3, -0.5));
        for x in [0.01, 0.1, 0.777] {
            let moved = (low(x).x - low(0.0).x) / cell;
            assert!((moved - moved.round()).abs() < 1e-3, "{moved}");
            assert!((low(x).x + 0.5 - x).abs() <= 0.51 * cell);
        }
    }

    #[test]
    fn debris_is_thrown_out_and_burns_out() {
        let it: Combustion = serde_json::from_value(serde_json::json!({
            "sources": [{}],
            "debris": { "count": 8, "speed": [5, 9], "radius": 0.1, "life": 1.0 }
        }))
        .unwrap();
        for k in 0..8 {
            let (at, left) = thrown(&it, k, Vec3::Y, 0.0).unwrap();
            assert_eq!((at, left), (Vec3::Y, 1.0));
            assert!((thrown(&it, k, Vec3::Y, 0.2).unwrap().0 - at).length() > 0.5);
            assert!(thrown(&it, k, Vec3::Y, 1.0).is_none());
        }
    }
}
