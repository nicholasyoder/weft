//! Burning gas on the GPU (ADR-0130): what moves a `Combustion`'s box of it
//! (combustion_sim.wgsl), finds its light, and draws it (combustion.wgsl).
//! A candle, a campfire, a muzzle flash and an explosion are the same
//! passes over the same fields; only their numbers differ.

use std::collections::HashMap;

use engine_core::{Combustion, FireSource, Fuel, Transform, MAX_FIRE_SOURCES};
use glam::{IVec3, Vec3};

use super::extract::ExtractedScene;
use super::pipelines::{build_pipeline, Overrides};
use super::timing::{GpuTimer, Mark};
use super::uniforms::LIGHT_DIRECTIONAL;
use super::{GpuQueue, HDR_FORMAT};
use crate::drawables::MainPass;
use crate::error::RenderError;

/// Ticks a second.
const RATE: f64 = 60.0;
/// The most fires a scene has.
const MAX_FIRES: usize = 16;
/// Steps one submission can hold.
const SLOTS: u64 = 256;
/// The most ticks run to catch up: past that it begins later, unseen.
const MOST_TICKS: i64 = 3600;
/// The air, 1,000 K (combustion_look.wgsl's `AIR`).
const AIR: f32 = 0.3;

// --- What the shaders read ---------------------------------------------------

/// `FireLook` of combustion_look.wgsl.
#[repr(C)]
#[derive(Debug, Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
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
    pub(super) it: Combustion,
    fuel: Fuel,
    /// The middle of its bottom.
    at: Vec3,
    /// Which of the scene's lights is its own.
    pub(super) light: Option<usize>,
}

impl ExtractedFire {
    /// Its low corner on the grid its cells are on in the world, so what
    /// moves it moves it by whole cells.
    fn corner(&self) -> IVec3 {
        let n = Vec3::from(self.it.grid().map(|n| n as f32));
        (self.at / self.it.cell() - n * Vec3::new(0.5, 0.0, 0.5))
            .round()
            .as_ivec3()
    }

    fn low(&self) -> Vec3 {
        let mut low = self.corner().as_vec3() * self.it.cell();
        // Its floor is the ground, wherever that is.
        low.y = self.at.y;
        low
    }

    /// The ball around it.
    pub(super) fn sphere(&self) -> (Vec3, f32) {
        let size = Vec3::from(self.it.grid().map(|n| n as f32)) * self.it.cell();
        (self.low() + size * 0.5, size.length() * 0.5)
    }

    /// Where its light is until the GPU says, and how it's cast.
    pub(super) fn light_at(&self) -> Option<(Vec3, engine_core::FireLight)> {
        self.it.light.map(|l| (self.at + Vec3::from(l.at), l))
    }
}

/// The scene's fires, by entity.
pub(super) fn extract(
    world: &hecs::World,
) -> Result<Vec<(hecs::Entity, ExtractedFire)>, RenderError> {
    let mut found: Vec<_> = world
        .query::<(&Combustion, &Transform)>()
        .iter()
        .map(|(e, (c, t))| (e, c.clone(), *t))
        .collect();
    found.sort_by_key(|(e, ..)| e.to_bits());
    let invalid = |entity: hecs::Entity, reason| RenderError::InvalidCombustion {
        entity: format!("{entity:?}"),
        reason,
    };
    if let Some((entity, ..)) = found.get(MAX_FIRES) {
        return Err(invalid(*entity, format!("a scene has at most {MAX_FIRES}")));
    }
    found
        .into_iter()
        .map(|(entity, it, t)| {
            it.validate().map_err(|reason| invalid(entity, reason))?;
            if !t.position.is_finite() {
                let reason = format!("its Transform must be finite (got {t:?})");
                return Err(invalid(entity, reason));
            }
            let fire = ExtractedFire {
                fuel: it.burns().map_err(|reason| invalid(entity, reason))?,
                at: t.position,
                light: None,
                it,
            };
            Ok((entity, fire))
        })
        .collect()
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
}

/// A pass: its entry point, what it reads and what it writes, and whether
/// it reads the noise, and writes the sparks or the scene's lights.
struct Pass {
    entry: &'static str,
    reads: &'static [Field],
    writes: &'static [Field],
    noise: bool,
    buffer: Option<u32>,
}

const SPARKS: u32 = 50;
const LIGHTS: u32 = 51;

const fn pass(
    entry: &'static str,
    reads: &'static [Field],
    writes: &'static [Field],
    noise: bool,
    buffer: Option<u32>,
) -> Pass {
    Pass {
        entry,
        reads,
        writes,
        noise,
        buffer,
    }
}

/// In the order of `Step`.
const PASSES: [Pass; 13] = [
    pass(
        "advect",
        &[Field::VelA, Field::GasA],
        &[Field::VelT, Field::GasT],
        false,
        None,
    ),
    pass(
        "correct",
        &[Field::VelA, Field::GasA, Field::VelT, Field::GasT],
        &[Field::VelB, Field::GasB],
        false,
        None,
    ),
    pass("swirl", &[Field::VelB], &[Field::Curl], false, None),
    pass(
        "burn",
        &[Field::VelB, Field::GasB, Field::Curl],
        &[Field::VelT, Field::GasA],
        true,
        None,
    ),
    pass("diverge", &[Field::VelT], &[Field::Growth], false, None),
    pass(
        "relax_red",
        &[Field::Growth],
        &[Field::Pressure],
        false,
        None,
    ),
    pass(
        "relax_black",
        &[Field::Growth],
        &[Field::Pressure],
        false,
        None,
    ),
    pass(
        "project",
        &[Field::VelT, Field::Pressure],
        &[Field::VelA],
        false,
        None,
    ),
    pass("spark", &[Field::VelA], &[], false, Some(SPARKS)),
    pass(
        "gather",
        &[Field::GasA],
        &[Field::Coarse, Field::Full],
        false,
        None,
    ),
    pass("sunlight", &[Field::GasA], &[Field::Sunlit], false, None),
    pass("light", &[Field::Coarse], &[Field::Glow], false, None),
    pass(
        "shine",
        &[Field::Coarse, Field::Glow],
        &[],
        false,
        Some(LIGHTS),
    ),
];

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
            usage: wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::STORAGE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        })
        .create_view(&wgpu::TextureViewDescriptor::default())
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
        let noise = texture(device, "weft-combustion-noise", [64; 3], HALVES);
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

/// What starts a fire over when it changes: all but what it's fed by and
/// blown by from tick to tick.
fn identity(it: &Combustion) -> Combustion {
    Combustion {
        wind: [0.0; 2],
        gusts: 0.0,
        rate: 1.0,
        brightness: 1.0,
        detail: 0.0,
        light: None,
        ..it.clone()
    }
}

/// A box of gas on the GPU.
struct Burning {
    of: Combustion,
    n: [u32; 3],
    fields: Vec<wgpu::TextureView>,
    groups: Vec<wgpu::BindGroup>,
    sparks: wgpu::Buffer,
    draws: wgpu::Buffer,
    /// Ticks since it was lit, steps, and its own seconds.
    tick: i64,
    steps: i32,
    time: f64,
    /// Where its corner was at the last step, in cells.
    corner: IVec3,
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

/// Where a burning bit is `t` seconds after it was thrown from `from`.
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

impl Burning {
    fn new(device: &wgpu::Device, p: &Passes, lights: &wgpu::Buffer, fire: &ExtractedFire) -> Self {
        let n = fire.it.grid();
        let fields: Vec<_> = FIELDS
            .iter()
            .map(|f| {
                texture(
                    device,
                    "weft-combustion-field",
                    n.map(|n| n.div_ceil(f.coarser())),
                    f.format(),
                )
            })
            .collect();
        let count = fire.it.sparks.map_or(1, |s| s.count);
        let sparks = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("weft-combustion-sparks"),
            size: u64::from(count) * 32,
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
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
            of: identity(&fire.it),
            n,
            fields,
            groups,
            sparks,
            draws: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("weft-combustion-draw"),
                size: std::mem::size_of::<DrawUniform>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            tick: 0,
            steps: 0,
            time: 0.0,
            corner: fire.corner(),
        }
    }

    /// What a step from now, `dt` seconds long, reads.
    fn uniform(&mut self, fire: &ExtractedFire, sun: [f32; 4], dt: f32) -> SimUniform {
        let it = &fire.it;
        let (fuel, cell) = (&fire.fuel, it.cell());
        let low = fire.low();
        let corner = fire.corner();
        let shift = corner - self.corner;
        self.corner = corner;
        let t = self.time as f32;
        // Metres from the `Transform` to metres from the low corner.
        let local = |p: [f32; 3]| Vec3::from(p) + fire.at - low;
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
            velocity: Vec3::from(s.velocity).extend(s.blast).to_array(),
            gas: [
                (s.temperature * 1e-3 - AIR).max(0.0),
                s.fuel,
                s.smoke,
                s.uneven,
            ],
        };
        // Sparks set off from the first, whether it's burning or not.
        for s in it.sources.iter().filter(|s| s.active(t, dt)) {
            add(uniform_of(s));
        }
        if let Some(d) = it.debris {
            let first = &it.sources[0];
            for k in 0..d.count {
                let since = t - first.start;
                let from = local(first.at);
                let (Some((a, left)), Some((b, _))) = (
                    thrown(it, k, from, since),
                    thrown(it, k, from, (since - dt).max(0.0)),
                ) else {
                    continue;
                };
                if a.y < 0.0 {
                    continue;
                }
                add(SourceUniform {
                    from: a.extend(d.radius * (0.6 + 0.4 * left)).to_array(),
                    to: b.extend(1.0).to_array(),
                    velocity: ((a - b) / dt * 0.25).extend(0.0).to_array(),
                    gas: [1.5 * left + 0.2, 0.5 * left, 0.35 * left, 0.3],
                });
            }
        }
        // Gusts: three waves that never quite come round together.
        let wave = |f: f64, p: f64| (std::f64::consts::TAU * (self.time * f + p)).sin();
        let gust = |p: f64| {
            (0.5 * wave(0.41, p) + 0.32 * wave(1.07, 2.3 * p) + 0.18 * wave(2.63, 3.1 * p)) as f32
        };
        let wind = Vec3::new(it.wind[0], 0.0, it.wind[1]);
        let side = Vec3::new(-wind.z, 0.0, wind.x);
        let wind = wind * (1.0 - it.gusts + it.gusts * (1.0 + gust(0.0)))
            + side * (0.7 * it.gusts * gust(0.37));
        let longest = self.n.into_iter().max().unwrap_or(1) as f32;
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
        let steps = self.steps;
        self.steps += 1;
        self.time += f64::from(dt);
        SimUniform {
            n: [
                self.n[0] as i32,
                self.n[1] as i32,
                self.n[2] as i32,
                count as i32,
            ],
            step: [cell, dt, t, f32::from(u8::from(it.floor))],
            shift: [shift.x, shift.y, shift.z, steps],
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
                0,
            ],
            sparks: [sparks.speed, sparks.life, 0.0, 0.0],
            sources,
        }
    }

    fn run(&self, p: &Passes, pass: &mut wgpu::ComputePass, step: Step, slot: u64) {
        let size = self.n.map(|n| n.div_ceil(4));
        let of = |k: u32| size.map(|s| s.div_ceil(k));
        let [x, y, z] = match step {
            Step::RelaxRed | Step::RelaxBlack => [size[0].div_ceil(2), size[1], size[2]],
            Step::Sunlight => of(2),
            Step::Gather | Step::Light => of(4),
            Step::Shine => [1, 1, 1],
            Step::Spark => [self.of.sparks.map_or(0, |s| s.count).div_ceil(64), 1, 1],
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
        if self.of.sparks.is_some() {
            self.run(p, pass, Step::Spark, slot);
        }
    }
}

/// The scene's fires on the GPU, and what draws them.
#[derive(Default)]
pub(super) struct Fires {
    passes: Option<Passes>,
    burning: Vec<Burning>,
    renderer: Option<Renderer>,
}

impl Fires {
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
        if scene.fires.is_empty() {
            self.burning.clear();
            return;
        }
        let p = self
            .passes
            .get_or_insert_with(|| Passes::new(device, queue));
        self.burning.truncate(scene.fires.len());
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
        let mut due = Vec::new();
        for (i, fire) in scene.fires.iter().enumerate() {
            let to = ((time - f64::from(fire.it.start)) * RATE).round().max(0.0) as i64;
            let fits = |b: &Burning| b.of == identity(&fire.it) && b.tick <= to;
            if !self.burning.get(i).is_some_and(fits) {
                let mut new = Burning::new(device, p, lights, fire);
                new.tick = (to - MOST_TICKS).max(0);
                match self.burning.get_mut(i) {
                    Some(b) => *b = new,
                    None => self.burning.push(new),
                }
            }
            due.push(to);
        }

        // All but the last tick by themselves, a few steps at a time.
        for (b, (fire, &to)) in self.burning.iter_mut().zip(scene.fires.iter().zip(&due)) {
            while b.tick < to - 1 {
                let mut uniforms = Vec::new();
                while b.tick < to - 1 && uniforms.len() < 24 {
                    tick(b, fire, sun, &mut uniforms);
                }
                let mut alone = device.create_command_encoder(&Default::default());
                write(queue, p, &uniforms, 0);
                {
                    let mut pass = alone.begin_compute_pass(&Default::default());
                    for slot in 0..uniforms.len() as u64 {
                        b.step(p, &mut pass, fire.it.iterations, slot);
                    }
                }
                queue.submit([alone.finish()]);
            }
        }
        let mut first = 0;
        for (b, (fire, &to)) in self.burning.iter_mut().zip(scene.fires.iter().zip(&due)) {
            let mut uniforms = Vec::new();
            if b.tick < to {
                tick(b, fire, sun, &mut uniforms);
            }
            let stepped = uniforms.len() as u64;
            // Its light is the last step's, or what it would read.
            if uniforms.is_empty() {
                let (steps, time) = (b.steps, b.time);
                uniforms.push(b.uniform(fire, sun, 1e-4));
                (b.steps, b.time) = (steps, time);
            }
            write(queue, p, &uniforms, first);
            if stepped > 0 {
                let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("weft-combustion-pass"),
                    timestamp_writes: timer.compute_pass(Mark::CombustionSim),
                });
                for slot in 0..stepped {
                    b.step(p, &mut pass, fire.it.iterations, first + slot);
                }
            }
            let last = first + uniforms.len() as u64 - 1;
            {
                let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("weft-combustion-light-pass"),
                    timestamp_writes: timer.compute_pass(Mark::CombustionLight),
                });
                for step in [Step::Gather, Step::Sunlight, Step::Light] {
                    b.run(p, &mut pass, step, last);
                }
                if fire.light.is_some() {
                    b.run(p, &mut pass, Step::Shine, last);
                }
            }
            first = last + 1;
        }
    }
}

/// A tick's steps.
fn tick(b: &mut Burning, fire: &ExtractedFire, sun: [f32; 4], out: &mut Vec<SimUniform>) {
    let dt = f64::from(fire.it.rate) / RATE / f64::from(fire.it.substeps);
    b.tick += 1;
    if dt > 0.0 {
        for _ in 0..fire.it.substeps {
            out.push(b.uniform(fire, sun, dt as f32));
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
    /// The gas's and the sparks', by sample count and haze.
    pipelines: HashMap<(u32, bool), [wgpu::RenderPipeline; 2]>,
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

    fn pipelines(&mut self, device: &wgpu::Device, pass: MainPass) -> [wgpu::RenderPipeline; 2] {
        let (layout, shader) = (&self.pipeline_layout, &self.shader);
        self.pipelines
            .entry((pass.samples, pass.haze))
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
                        Some((false, compare)),
                        pass.samples,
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
    /// Readies the scene's `index`th fire for a frame `height` pixels high, which `advance` has stepped.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn prepare(
        &mut self,
        (device, queue): (&wgpu::Device, &GpuQueue),
        lights: &wgpu::BindGroupLayout,
        scene: &ExtractedScene,
        index: usize,
        pass: MainPass,
        height: u32,
    ) -> Option<FireDraw> {
        let (fire, b) = (&scene.fires[index], self.burning.get(index)?);
        let p = self.passes.as_ref()?;
        let renderer = self
            .renderer
            .get_or_insert_with(|| Renderer::new(device, lights));
        let pipelines = renderer.pipelines(device, pass);
        let camera = &scene.cluster_view;
        let row = |i: usize| camera.view.row(i).truncate();
        let [half_width, half_height] = camera.tan_half;
        let sparks = fire.it.sparks;
        let uniform = DrawUniform {
            view_proj: scene.view_proj.to_cols_array_2d(),
            eye: camera
                .eye
                .extend(2.0 * half_height / height as f32)
                .to_array(),
            forward: (-row(2)).extend(0.0).to_array(),
            right: row(0).extend(half_width).to_array(),
            up: row(1).extend(half_height).to_array(),
            low: fire.low().extend(fire.it.cell()).to_array(),
            n: [
                b.n[0] as i32,
                b.n[1] as i32,
                b.n[2] as i32,
                (b.tick % 4096) as i32,
            ],
            look: look(&fire.fuel, fire.it.brightness),
            more: [
                fire.it.detail,
                b.time as f32,
                sparks.map_or(0.0, |s| s.size),
                fire.it.rate / RATE as f32 * 0.5,
            ],
        };
        queue.write_buffer(&b.draws, 0, bytemuck::bytes_of(&uniform));
        let view = |binding, view| wgpu::BindGroupEntry {
            binding,
            resource: wgpu::BindingResource::TextureView(view),
        };
        let field = |f: Field| &b.fields[f as usize];
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("weft-combustion-draw-bind-group"),
            layout: &renderer.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 40,
                    resource: b.draws.as_entire_binding(),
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
                    resource: b.sparks.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 50,
                    resource: p.blue.as_entire_binding(),
                },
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
        timer: &GpuTimer,
    ) {
        pass.set_bind_group(0, &self.group, &[]);
        pass.set_bind_group(2, lights, &[]);
        timer.span(pass, Mark::CombustionDraw, |pass| {
            pass.set_pipeline(&self.pipelines[0]);
            pass.draw(0..36, 0..1);
            if self.sparks > 0 {
                pass.set_pipeline(&self.pipelines[1]);
                pass.draw(0..6, 0..self.sparks);
            }
        });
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
}

impl Burning {
    fn read(
        &self,
        device: &wgpu::Device,
        queue: &GpuQueue,
        field: Field,
    ) -> Result<Vec<[f32; 4]>, RenderError> {
        let [x, y, z] = self.n;
        let row = (x * 8).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let to = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("weft-combustion-readback"),
            size: u64::from(row * y * z),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        let texture = self.fields[field as usize].texture();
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

    fn measure(&self, device: &wgpu::Device, queue: &GpuQueue) -> Result<FireStats, RenderError> {
        let gas = self.read(device, queue, Field::GasA)?;
        let vel = self.read(device, queue, Field::VelA)?;
        let n = self.n.map(|n| n as usize);
        let cell = self.of.cell();
        let each = cell.powi(3);
        let at = |x: usize, y: usize, z: usize| x + n[0] * (y + n[1] * z);
        let mut out = FireStats::default();
        let (mut heat, mut held) = (0.0, 0.0);
        for z in 0..n[2] {
            for y in 0..n[1] {
                for x in 0..n[0] {
                    let (g, v) = (gas[at(x, y, z)], vel[at(x, y, z)]);
                    let high = (y as f32 + 0.5) * cell;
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
    ) -> Result<Vec<FireStats>, RenderError> {
        self.burning
            .iter()
            .map(|b| b.measure(device, queue))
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
        let at = |x: f32| ExtractedFire {
            fuel: it.burns().unwrap(),
            it: it.clone(),
            at: Vec3::new(x, 0.3, 0.0),
            light: None,
        };
        let cell = it.cell();
        assert_eq!(at(0.0).low(), Vec3::new(-0.5, 0.3, -0.5));
        for x in [0.01, 0.1, 0.777] {
            let moved = (at(x).low().x - at(0.0).low().x) / cell;
            assert!((moved - moved.round()).abs() < 1e-3, "{moved}");
            assert!((at(x).low().x + 0.5 - x).abs() <= 0.51 * cell);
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
