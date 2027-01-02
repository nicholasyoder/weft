use crate::gpu::GpuQueue;
use glam::Vec3;

use super::clusters::{ClusterView, Clusters};
use super::probes::ProbeResources;
use super::resources::{upload_brdf_lut, write_square_mips};
use super::shadows::ShadowResources;
use super::timing::GpuTimer;
use super::uniforms::{
    GpuDecal, GpuLight, GpuProbe, GpuShadowView, LightingUniforms, GROUND_LOBE_VEC4S,
    HAZE_AZIMUTHS, HAZE_SKY_VEC4S,
};
use crate::components::{Light, LightKind};
use crate::error::RenderError;
use crate::ibl;
use engine_core::{EnvironmentSettings, Haze, HazeColor, Transform};

/// Largest angular diameter `sun_disc_size` may set, in degrees (ADR-0042).
/// Far past any sun worth drawing; it only rules out a "disc" that's most
/// of the sky.
const MAX_SUN_DISC_SIZE: f32 = 90.0;

/// The fallback directional light synthesized when a scene has zero `Light`
/// entities — matches the pre-Phase-4 hardcoded look exactly (see
/// `extract_scene`), so no existing scene file needs updating.
pub(super) const LIGHT_DIR: Vec3 = Vec3::new(-0.4, -1.0, -0.3);

/// Up to this many `Light` entities may exist in one scene (ADR-0030). The
/// light list is a storage buffer allocated once at this capacity: 1024 ×
/// 64 bytes = 64 KiB (48 bytes a light until spot lights, ADR-0050), far inside even downlevel adapters' 128 MiB
/// `max_storage_buffer_binding_size`. The cap is about shading cost, not
/// GPU limits: a fragment pays for the lights that reach its cluster
/// (ADR-0109), and a light probe's capture for every one. Exceeding it is `RenderError::TooManyLights`, never truncation.
pub(crate) const MAX_LIGHTS: usize = 1024;

/// One frame's lights: the fixed-size uniform plus the variable-length
/// list that goes in the storage buffer (ADR-0030).
#[derive(Debug, Clone)]
pub(super) struct Lights {
    pub(super) uniforms: LightingUniforms,
    /// Every light, in entity-id order. Never longer than `MAX_LIGHTS`.
    pub(super) list: Vec<GpuLight>,
    /// Every local light's shadow views (ADR-0051), in light order, each
    /// light's faces in mask order. Never longer than
    /// `MAX_LOCAL_SHADOW_VIEWS`.
    pub(super) shadow_views: Vec<GpuShadowView>,
    /// Each shadow view's spot cone, for culling (`None` for a point
    /// light's faces): parallel to `shadow_views`.
    pub(super) shadow_cones: Vec<Option<SpotCone>>,
    /// The ground standing in below the horizon (ADR-0045), when
    /// `ground_albedo` is set.
    pub(super) ground: Option<GroundLighting>,
    /// What the haze scatters toward the eye (ADR-0071), when there's
    /// haze. The sky's color depends on the prefiltered maps, so `draw()`
    /// builds the table.
    pub(super) haze: Option<HazeColor>,
}

/// What a frame's ground radiance is made of (ADR-0045). The sky's share
/// depends on the prefiltered maps, which `extract_scene` doesn't load, so
/// `draw()` finishes it: radiance = `albedo × (direct + sky)`.
#[derive(Debug, Clone, Copy)]
pub(super) struct GroundLighting {
    /// `[environment] ground_albedo`.
    pub(super) albedo: [f32; 3],
    /// Irradiance over π that every directional light gives an open,
    /// upward-facing plane: `Σ color × intensity × max(−direction.y, 0) / π`.
    pub(super) direct: [f32; 3],
}

/// Which environment the IBL resources were built from. When a frame's key
/// matches the cached one, nothing is recomputed or re-uploaded.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum IblSource {
    /// An imported map (by content hash), its `map_lighting_clamp`, and
    /// whether its lower half is zeroed for a ground (ADR-0045).
    Map {
        hash: String,
        clamp: f32,
        ground: bool,
    },
    /// The hemisphere sky/ground fallback.
    Gradient { sky: [f32; 3], ground: [f32; 3] },
}

/// The lighting bind group and the buffers only it holds. Built once, not
/// per frame (Phase 6): the buffers are rewritten each frame
/// (`queue.write_buffer`), so the bind group's shape changes only when a
/// texture it binds is replaced — the local shadow maps growing
/// (ADR-0051) or the light probes' cubes (ADR-0054). The subsystem that
/// replaces one marks it stale (`mark_stale`), and it's rebuilt around
/// the current resources before its next use (`bind_group`).
///
/// The lighting group is fragment-only (no vertex-stage light math) and
/// shared by every mesh pipeline. Since Phase 5 it also carries the shadow
/// maps: the skinned pipeline lands at exactly 4 bind groups with it,
/// wgpu's default `max_bind_groups`, so new lighting resources go in here
/// as more bindings rather than as a 5th group (ADR-0030):
///   0  `LightingUniforms` (cascades, light count, ambient)
///   1  the sun's cascades (depth array, ADR-0052)
///   2  shadow comparison sampler
///   3  light list (read-only storage, `array<GpuLight>`)
///   4  prefiltered specular cube   5  BRDF LUT
///   6  IBL filtering sampler (ADR-0031; irradiance is SH in 0)
///   7  `map_b`'s specular cube (ADR-0040)
///   8  local shadow maps (depth array)   9  their views (ADR-0051)
///  10  light probes (storage)  11  their cubes (cube array, ADR-0054)
///  14  clusters   15  decals (storage, ADR-0109); 12 and 13 are the
///      see-through pass's own (ADR-0107)
pub(super) struct LightingBindings {
    pub(super) layout: wgpu::BindGroupLayout,
    /// The `LightingUniforms` (binding 0).
    lights_buffer: wgpu::Buffer,
    /// The light list (binding 3, ADR-0030), allocated once at
    /// `MAX_LIGHTS` (64 KiB) so it never has to grow.
    /// A fire's own light is written by the GPU (ADR-0130).
    pub(super) light_list_buffer: wgpu::Buffer,
    /// Lights and decals by cluster, and the decals (bindings 14 and 15,
    /// ADR-0109).
    clusters: Clusters,
    bind_group: wgpu::BindGroup,
    /// Whether a resource `bind_group` binds was replaced since it was
    /// built.
    stale: bool,
}

impl LightingBindings {
    pub(super) fn new(
        device: &wgpu::Device,
        shadows: &ShadowResources,
        ibl: &IblResources,
        probes: &ProbeResources,
    ) -> Self {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("weft-lights-layout"),
            entries: &layout_entries(wgpu::ShaderStages::FRAGMENT),
        });
        // Sized for the `LightingUniforms` struct up front and filled via
        // `queue.write_buffer` every frame from here on.
        let lights_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("weft-lights-uniforms"),
            size: std::mem::size_of::<LightingUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let light_list_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("weft-light-list"),
            size: (MAX_LIGHTS * std::mem::size_of::<GpuLight>()) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let clusters = Clusters::new(device);
        let bind_group = build_bind_group(
            device,
            &layout,
            &lights_buffer,
            &light_list_buffer,
            &clusters,
            shadows,
            ibl,
            probes,
            &[],
        );
        Self {
            layout,
            lights_buffer,
            light_list_buffer,
            clusters,
            bind_group,
            stale: false,
        }
    }

    /// Notes that a resource the bind group binds was replaced.
    pub(super) fn mark_stale(&mut self) {
        self.stale = true;
    }

    /// The lighting bind group, rebuilt around the current resources first
    /// if one was replaced since it was built.
    pub(super) fn bind_group(
        &mut self,
        device: &wgpu::Device,
        shadows: &ShadowResources,
        ibl: &IblResources,
        probes: &ProbeResources,
    ) -> &wgpu::BindGroup {
        if self.stale {
            self.bind_group = build_bind_group(
                device,
                &self.layout,
                &self.lights_buffer,
                &self.light_list_buffer,
                &self.clusters,
                shadows,
                ibl,
                probes,
                &[],
            );
            self.stale = false;
        }
        &self.bind_group
    }

    /// The same resources bound to another `layout` that starts with this
    /// group's entries, and `extra` after them (the see-through pass's,
    /// ADR-0107).
    pub(super) fn bind_group_with(
        &self,
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        (shadows, ibl, probes): (&ShadowResources, &IblResources, &ProbeResources),
        extra: &[wgpu::BindGroupEntry],
    ) -> wgpu::BindGroup {
        build_bind_group(
            device,
            layout,
            &self.lights_buffer,
            &self.light_list_buffer,
            &self.clusters,
            shadows,
            ibl,
            probes,
            extra,
        )
    }

    /// Writes a frame's decals, and its clusters' layout when it's drawn
    /// `by_cluster`, which `encode_clusters` then fills (ADR-0109). Call
    /// before `write`, which uploads what this sets in `uniforms`.
    pub(super) fn write_clusters(
        &mut self,
        gpu: (&wgpu::Device, &GpuQueue),
        view: &ClusterView,
        size: (u32, u32),
        reach: (&[GpuLight], &[GpuDecal]),
        by_cluster: bool,
        uniforms: &mut LightingUniforms,
    ) {
        self.stale |= self
            .clusters
            .write(gpu, view, size, reach, by_cluster, uniforms);
    }

    /// Fills the clusters `write_clusters` laid out.
    pub(super) fn encode_clusters(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        timer: &GpuTimer,
    ) {
        self.clusters
            .encode(device, encoder, &self.light_list_buffer, timer);
    }

    /// Writes the lighting uniforms and the live prefix of the light list
    /// (entries past `uniforms.count` are never read).
    pub(super) fn write(&self, queue: &GpuQueue, uniforms: &LightingUniforms, list: &[GpuLight]) {
        queue.write_buffer(&self.lights_buffer, 0, bytemuck::bytes_of(uniforms));
        queue.write_buffer(&self.light_list_buffer, 0, bytemuck::cast_slice(list));
    }
}

/// The lighting group's layout entries (`LightingBindings`), read in
/// `visibility`.
pub(super) fn layout_entries(visibility: wgpu::ShaderStages) -> [wgpu::BindGroupLayoutEntry; 14] {
    [
        wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        },
        wgpu::BindGroupLayoutEntry {
            binding: 1,
            visibility,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Depth,
                view_dimension: wgpu::TextureViewDimension::D2Array,
                multisampled: false,
            },
            count: None,
        },
        wgpu::BindGroupLayoutEntry {
            binding: 2,
            visibility,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
            count: None,
        },
        wgpu::BindGroupLayoutEntry {
            binding: 3,
            visibility,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only: true },
                has_dynamic_offset: false,
                min_binding_size: wgpu::BufferSize::new(std::mem::size_of::<GpuLight>() as u64),
            },
            count: None,
        },
        wgpu::BindGroupLayoutEntry {
            binding: 4,
            visibility,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::Cube,
                multisampled: false,
            },
            count: None,
        },
        wgpu::BindGroupLayoutEntry {
            binding: 5,
            visibility,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        },
        wgpu::BindGroupLayoutEntry {
            binding: 6,
            visibility,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        },
        wgpu::BindGroupLayoutEntry {
            binding: 7,
            visibility,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::Cube,
                multisampled: false,
            },
            count: None,
        },
        wgpu::BindGroupLayoutEntry {
            binding: 8,
            visibility,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Depth,
                view_dimension: wgpu::TextureViewDimension::D2Array,
                multisampled: false,
            },
            count: None,
        },
        wgpu::BindGroupLayoutEntry {
            binding: 9,
            visibility,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only: true },
                has_dynamic_offset: false,
                min_binding_size: wgpu::BufferSize::new(std::mem::size_of::<GpuShadowView>() as u64),
            },
            count: None,
        },
        wgpu::BindGroupLayoutEntry {
            binding: 10,
            visibility,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only: true },
                has_dynamic_offset: false,
                min_binding_size: wgpu::BufferSize::new(std::mem::size_of::<GpuProbe>() as u64),
            },
            count: None,
        },
        wgpu::BindGroupLayoutEntry {
            binding: 11,
            visibility,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::CubeArray,
                multisampled: false,
            },
            count: None,
        },
        fragment_storage(14, 4),
        fragment_storage(15, std::mem::size_of::<GpuDecal>() as u64),
    ]
}

/// A storage buffer only fragments read: the see-through pass's particles
/// are lit in the vertex stage, from the light list itself.
fn fragment_storage(binding: u32, least: u64) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only: true },
            has_dynamic_offset: false,
            min_binding_size: wgpu::BufferSize::new(least),
        },
        count: None,
    }
}

/// The lighting bind group around the given resources (`LightingBindings`).
#[allow(clippy::too_many_arguments)]
fn build_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    lights_buffer: &wgpu::Buffer,
    light_list_buffer: &wgpu::Buffer,
    clusters: &Clusters,
    shadows: &ShadowResources,
    ibl: &IblResources,
    probes: &ProbeResources,
    extra: &[wgpu::BindGroupEntry],
) -> wgpu::BindGroup {
    let cube_view = |texture: &wgpu::Texture| {
        texture.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::Cube),
            ..Default::default()
        })
    };
    let specular = cube_view(&ibl.a.specular);
    let specular_b = cube_view(&ibl.b.specular);
    let probe_cubes = probes.cubes.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(wgpu::TextureViewDimension::CubeArray),
        ..Default::default()
    });
    let mut entries = vec![
        wgpu::BindGroupEntry {
            binding: 0,
            resource: lights_buffer.as_entire_binding(),
        },
        wgpu::BindGroupEntry {
            binding: 1,
            resource: wgpu::BindingResource::TextureView(&shadows.map_view),
        },
        wgpu::BindGroupEntry {
            binding: 2,
            resource: wgpu::BindingResource::Sampler(&shadows.sampler),
        },
        wgpu::BindGroupEntry {
            binding: 3,
            resource: light_list_buffer.as_entire_binding(),
        },
        wgpu::BindGroupEntry {
            binding: 4,
            resource: wgpu::BindingResource::TextureView(&specular),
        },
        wgpu::BindGroupEntry {
            binding: 5,
            resource: wgpu::BindingResource::TextureView(&ibl.brdf_lut_view),
        },
        wgpu::BindGroupEntry {
            binding: 6,
            resource: wgpu::BindingResource::Sampler(&ibl.sampler),
        },
        wgpu::BindGroupEntry {
            binding: 7,
            resource: wgpu::BindingResource::TextureView(&specular_b),
        },
        wgpu::BindGroupEntry {
            binding: 8,
            resource: wgpu::BindingResource::TextureView(&shadows.local_array_view),
        },
        wgpu::BindGroupEntry {
            binding: 9,
            resource: shadows.views_buffer.as_entire_binding(),
        },
        wgpu::BindGroupEntry {
            binding: 10,
            resource: probes.buffer.as_entire_binding(),
        },
        wgpu::BindGroupEntry {
            binding: 11,
            resource: wgpu::BindingResource::TextureView(&probe_cubes),
        },
        wgpu::BindGroupEntry {
            binding: 14,
            resource: clusters.clusters.buffer.as_entire_binding(),
        },
        wgpu::BindGroupEntry {
            binding: 15,
            resource: clusters.decals.buffer.as_entire_binding(),
        },
    ];
    entries.extend_from_slice(extra);
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("weft-lights-bind-group"),
        layout,
        entries: &entries,
    })
}

/// Image-based lighting (ADR-0031): the prefiltered specular cubes, the
/// BRDF LUT and their sampler, all bound in the lighting group (bindings
/// 4-7), plus what the CPU keeps of each environment for the lighting
/// uniforms. The cubes are allocated once at a fixed size; a new
/// environment only rewrites their texels, so the bind group never changes
/// shape for one.
pub(super) struct IblResources {
    /// The scene's environment (`[environment] map`, or the gradient).
    pub(super) a: IblSlot,
    /// The crossfade's second environment (ADR-0040), `map_b`: always
    /// allocated, so the bind group keeps one shape, and left black until a
    /// scene sets it. Each slot is rebuilt only when its own source
    /// changes, so ramping `map_blend` never prefilters anything.
    pub(super) b: IblSlot,
    pub(super) brdf_lut_view: wgpu::TextureView,
    pub(super) sampler: wgpu::Sampler,
}

/// One environment's image-based lighting.
pub(super) struct IblSlot {
    pub(super) specular: wgpu::Texture,
    /// What `specular` and the rest were built from; `None` until a frame
    /// sets it.
    source: Option<IblSource>,
    pub(super) irradiance_sh: [[f32; 4]; 9],
    /// The sky's irradiance on an upward plane (`ibl::Ibl::sky_up`), for
    /// the ground's radiance (ADR-0045).
    pub(super) sky_up: [f32; 3],
    /// The sky's color for haze, in the map's frame (`ibl::Ibl::haze_sky`,
    /// ADR-0071).
    pub(super) haze_sky: Vec<[f32; 3]>,
}

impl IblResources {
    /// The specular cubes start empty (black) and are filled by a frame
    /// for whatever environment the scene has; the BRDF LUT never changes.
    /// Clamp-to-edge so the LUT's n·v = 1 and roughness = 1 edges don't
    /// wrap; cube sampling is seamless anyway.
    pub(super) fn new(device: &wgpu::Device, queue: &GpuQueue) -> Self {
        let slot = |label| IblSlot {
            specular: device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: ibl::SPECULAR_SIZE,
                    height: ibl::SPECULAR_SIZE,
                    depth_or_array_layers: 6,
                },
                mip_level_count: ibl::SPECULAR_LEVELS,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgb9e5Ufloat,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            }),
            source: None,
            irradiance_sh: [[0.0; 4]; 9],
            sky_up: [0.0; 3],
            haze_sky: Vec::new(),
        };
        let a = slot("weft-ibl-specular");
        let b = slot("weft-ibl-specular-b");
        let brdf_lut_view = upload_brdf_lut(device, queue);
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("weft-ibl-sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        Self {
            a,
            b,
            brdf_lut_view,
            sampler,
        }
    }

    /// Makes the IBL resources match `source`: on a change, computes the
    /// irradiance SH and prefiltered specular cube on the CPU (`ibl.rs`)
    /// and rewrites the cube's texels in place. A no-op when the scene's
    /// environment is the one already loaded.
    ///
    /// `slot_b` picks the crossfade's second environment (ADR-0040), which
    /// has its own cube, SH and cached source.
    pub(super) fn ensure(
        &mut self,
        queue: &GpuQueue,
        source: &IblSource,
        slot_b: bool,
        store: &engine_assets::AssetStore,
    ) -> Result<(), RenderError> {
        let slot = if slot_b { &mut self.b } else { &mut self.a };
        if slot.source.as_ref() == Some(source) {
            return Ok(());
        }
        let ibl = match source {
            IblSource::Map {
                hash,
                clamp,
                ground,
            } => {
                let map = engine_assets::environment_map::decode(&store.get(hash)?)?;
                ibl::from_map(&map, *clamp, *ground)
            }
            IblSource::Gradient { sky, ground } => ibl::from_gradient(*sky, *ground),
        };
        write_square_mips(
            queue,
            &slot.specular,
            ibl::SPECULAR_SIZE,
            4,
            0,
            6,
            ibl.specular
                .iter()
                .map(|texels| bytemuck::cast_slice(texels)),
        );
        slot.irradiance_sh = ibl.irradiance_sh;
        slot.sky_up = ibl.sky_up;
        slot.haze_sky = ibl.haze_sky;
        slot.source = Some(source.clone());
        Ok(())
    }

    /// The frame's lighting uniforms: `lights`' with this environment's
    /// irradiance, the ground's radiance (ADR-0045), the light probes'
    /// count and bounce scale (`probes` of them, ADR-0054) and the haze's
    /// sky table (ADR-0071). Call after `ensure` for the frame's sources.
    pub(super) fn lighting_uniforms(&self, lights: &Lights, probes: usize) -> LightingUniforms {
        let (ground, ground_lobe) = match &lights.ground {
            None => ([0.0; 4], [[0.0; 4]; GROUND_LOBE_VEC4S]),
            Some(ground) => {
                let radiance =
                    ground_radiance(ground, &lights.uniforms, self.a.sky_up, self.b.sky_up);
                (
                    [radiance[0], radiance[1], radiance[2], 1.0],
                    *ground_lobe_vec4s(),
                )
            }
        };
        // The probes' bounce layer is lit by a unit sky (ADR-0054); this
        // frame's sky scales it.
        let (probe_count, probe_bounce) = match probes {
            0 => ([0.0; 4], [0.0; 4]),
            n => {
                let [r, g, b] = sky_irradiance(&lights.uniforms, self.a.sky_up, self.b.sky_up);
                ([n as f32, 0.0, 0.0, 0.0], [r, g, b, 0.0])
            }
        };
        let haze_sky = match &lights.haze {
            None => [[0.0; 4]; HAZE_SKY_VEC4S],
            Some(color) => {
                haze_sky_table(color, &lights.uniforms, &self.a.haze_sky, &self.b.haze_sky)
            }
        };
        LightingUniforms {
            irradiance_sh: self.a.irradiance_sh,
            irradiance_sh_b: self.b.irradiance_sh,
            ground,
            ground_lobe,
            probe_count,
            probe_bounce,
            haze_sky,
            ..lights.uniforms
        }
    }
}

/// What image-based lighting is built from this frame (ADR-0031), plus
/// the crossfade's second environment (ADR-0040).
pub(super) struct EnvironmentLighting {
    pub(super) source: IblSource,
    /// The shader's `LightingUniforms::ibl` vector.
    pub(super) params: [f32; 4],
    /// `map_b`'s source, when there is one.
    pub(super) source_b: Option<IblSource>,
    /// The shader's `LightingUniforms::ibl_b` vector; `w` is the blend.
    pub(super) params_b: [f32; 4],
    /// `ground_albedo`, validated (ADR-0045).
    pub(super) ground_albedo: Option<[f32; 3]>,
    /// The haze, validated, when its density is above 0 (ADR-0071).
    pub(super) haze: Option<Haze>,
}

/// `ibl::ground_lobe()` packed four to a vec4 for the lighting uniform,
/// built on first use (only scenes with a ground pay for it).
pub(super) fn ground_lobe_vec4s() -> &'static [[f32; 4]; GROUND_LOBE_VEC4S] {
    static PACKED: std::sync::OnceLock<[[f32; 4]; GROUND_LOBE_VEC4S]> = std::sync::OnceLock::new();
    PACKED.get_or_init(|| {
        let lobe = ibl::ground_lobe();
        std::array::from_fn(|i| std::array::from_fn(|j| lobe[4 * i + j]))
    })
}

/// The ground's radiance this frame (ADR-0045): its albedo times the
/// irradiance over π an open horizontal plane gets, from the directional
/// lights and from the environment above the horizon, weighted exactly as
/// the shader weights the two maps' lighting (each map's intensity, and
/// `map_blend` when it's above 0).
pub(super) fn ground_radiance(
    ground: &GroundLighting,
    uniforms: &LightingUniforms,
    sky_up: [f32; 3],
    sky_up_b: [f32; 3],
) -> [f32; 3] {
    let sky = sky_irradiance(uniforms, sky_up, sky_up_b);
    std::array::from_fn(|i| ground.albedo[i] * (ground.direct[i] + sky[i]))
}

/// Validates one environment map's settings (`map` or `map_b`, named by
/// `prefix`) and returns its IBL source and its `[intensity, cos, sin]`.
fn map_lighting(
    prefix: &str,
    hash: &str,
    intensity: f32,
    rotation: f32,
    clamp: f32,
    ground: bool,
) -> Result<(IblSource, [f32; 3]), RenderError> {
    let invalid = |reason: String| Err(RenderError::InvalidEnvironment(reason));
    if !(intensity.is_finite() && intensity >= 0.0) {
        return invalid(format!(
            "{prefix}_intensity must be a finite, non-negative number (got {intensity})"
        ));
    }
    if !rotation.is_finite() {
        return invalid(format!(
            "{prefix}_rotation must be a finite number of degrees (got {rotation})"
        ));
    }
    if !(clamp.is_finite() && clamp > 0.0) {
        return invalid(format!(
            "{prefix}_lighting_clamp must be a finite, positive radiance (got {clamp})"
        ));
    }
    let rotation = rotation.to_radians();
    Ok((
        IblSource::Map {
            hash: hash.to_string(),
            clamp,
            ground,
        },
        [intensity, rotation.cos(), rotation.sin()],
    ))
}

/// Validates `[environment]` and picks what image-based lighting is built
/// from (ADR-0031): the map when there is one, otherwise the hemisphere
/// sky/ground gradient scaled by `intensity`. A `map_b` adds a second map
/// that `map_blend` fades toward (ADR-0040).
pub(super) fn environment_lighting(
    environment: &EnvironmentSettings,
) -> Result<EnvironmentLighting, RenderError> {
    let invalid = |reason: String| Err(RenderError::InvalidEnvironment(reason));
    let non_negative = |value: f32| value.is_finite() && value >= 0.0;
    let max_lod = (ibl::SPECULAR_LEVELS - 1) as f32;
    let haze = validate_haze(&environment.haze)?;
    let size = environment.sun_disc_size;
    if !(size.is_finite() && (0.0..=MAX_SUN_DISC_SIZE).contains(&size)) {
        return invalid(format!(
            "sun_disc_size must be a finite angular diameter from 0 (no disc) to \
             {MAX_SUN_DISC_SIZE} degrees (got {size})"
        ));
    }
    if !non_negative(environment.sun_disc_intensity) {
        return invalid(format!(
            "sun_disc_intensity must be a finite, non-negative number (got {})",
            environment.sun_disc_intensity
        ));
    }
    if let Some(albedo) = environment.ground_albedo {
        if environment.map.is_none() {
            return invalid(
                "ground_albedo is set without a `map`: the fallback environment already has \
                 its own `ground_color`"
                    .to_string(),
            );
        }
        if !albedo
            .iter()
            .all(|&c| c.is_finite() && (0.0..=1.0).contains(&c))
        {
            return invalid(format!(
                "ground_albedo must be three finite reflectances from 0 to 1 (got {albedo:?})"
            ));
        }
    }
    let ground = environment.ground_albedo.is_some();
    let blend = environment.map_blend;
    if !(blend.is_finite() && (0.0..=1.0).contains(&blend)) {
        return invalid(format!(
            "map_blend must be a finite number from 0 (only `map`) to 1 (only `map_b`) \
             (got {blend})"
        ));
    }
    let (source_b, params_b) = match (&environment.map, &environment.map_b) {
        (None, Some(_)) => {
            return invalid("map_b is set without a `map` to crossfade from".to_string())
        }
        (_, None) if blend > 0.0 => {
            return invalid(format!(
                "map_blend is {blend}, but there's no `map_b` to crossfade toward"
            ))
        }
        (_, None) => (None, [1.0, 1.0, 0.0, 0.0]),
        (Some(_), Some(map_b)) => {
            let (source, [intensity, cos, sin]) = map_lighting(
                "map_b",
                map_b,
                environment.map_b_intensity,
                environment.map_b_rotation,
                environment.map_b_lighting_clamp,
                ground,
            )?;
            (Some(source), [intensity, cos, sin, blend])
        }
    };
    match &environment.map {
        Some(map) => {
            let (source, [intensity, cos, sin]) = map_lighting(
                "map",
                map,
                environment.map_intensity,
                environment.map_rotation,
                environment.map_lighting_clamp,
                ground,
            )?;
            Ok(EnvironmentLighting {
                source,
                params: [intensity, cos, sin, max_lod],
                source_b,
                params_b,
                ground_albedo: environment.ground_albedo,
                haze,
            })
        }
        None => {
            if !non_negative(environment.intensity) {
                return invalid(format!(
                    "intensity must be a finite, non-negative number (got {})",
                    environment.intensity
                ));
            }
            for (name, color) in [
                ("sky_color", environment.sky_color),
                ("ground_color", environment.ground_color),
            ] {
                if !color.iter().all(|&c| non_negative(c)) {
                    return invalid(format!(
                        "{name} must be three finite, non-negative numbers (got {color:?})"
                    ));
                }
            }
            Ok(EnvironmentLighting {
                source: IblSource::Gradient {
                    sky: environment.sky_color,
                    ground: environment.ground_color,
                },
                params: [environment.intensity, 1.0, 0.0, max_lod],
                source_b,
                params_b,
                ground_albedo: None,
                haze,
            })
        }
    }
}

/// Validates `[environment.haze]` (ADR-0071), and returns it when it's on.
fn validate_haze(haze: &Haze) -> Result<Option<Haze>, RenderError> {
    let invalid = |reason: String| Err(RenderError::InvalidEnvironment(reason));
    let non_negative = |value: f32| value.is_finite() && value >= 0.0;
    for (name, value) in [
        ("density", haze.density),
        ("height_falloff", haze.height_falloff),
        ("start_distance", haze.start_distance),
        ("sun_scatter", haze.sun_scatter),
    ] {
        if !non_negative(value) {
            return invalid(format!(
                "haze.{name} must be a finite, non-negative number (got {value})"
            ));
        }
    }
    if !haze.base_height.is_finite() {
        return invalid(format!(
            "haze.base_height must be a finite height in metres (got {})",
            haze.base_height
        ));
    }
    let g = haze.sun_anisotropy;
    if !(g.is_finite() && g > -1.0 && g < 1.0) {
        return invalid(format!(
            "haze.sun_anisotropy must be a finite number strictly between -1 and 1 (got {g})"
        ));
    }
    if let HazeColor::Linear(color) = haze.color {
        if !color.iter().all(|&c| non_negative(c)) {
            return invalid(format!(
                "haze.color must be \"sky\" or three finite, non-negative radiances \
                 (got {color:?})"
            ));
        }
    }
    Ok((haze.density > 0.0).then(|| haze.clone()))
}

/// The haze's part of the lighting uniform (ADR-0071), all but the sky's
/// table: the extinction at the camera's height (the exponent clamped, so
/// a camera far below `base_height` can't overflow it), and the sun's
/// scattered light from the shadow-casting directional light, if any.
pub(super) fn haze_uniforms(
    haze: &Haze,
    camera: Vec3,
    sun: Option<(Vec3, [f32; 3])>,
) -> ([f32; 4], [f32; 4], [f32; 4], [f32; 4]) {
    let exponent = (-haze.height_falloff * (camera.y - haze.base_height)).clamp(-80.0, 80.0);
    let at_camera = haze.density * exponent.exp();
    let (sun_light, toward) = match sun {
        Some((direction, irradiance)) if direction.length_squared() > 0.0 => (
            irradiance.map(|e| e * haze.sun_scatter),
            -direction.normalize(),
        ),
        _ => ([0.0; 3], Vec3::ZERO),
    };
    (
        [at_camera, haze.height_falloff, haze.start_distance, 1.0],
        camera.extend(0.0).to_array(),
        [
            sun_light[0],
            sun_light[1],
            sun_light[2],
            haze.sun_anisotropy,
        ],
        toward.extend(0.0).to_array(),
    )
}

/// The haze's inscattered color by world direction this frame (ADR-0071):
/// a fixed color everywhere, or the sky's, each map's own table turned by
/// its rotation and weighted exactly as the shader weights the two maps'
/// lighting (`sky_irradiance`'s weights).
pub(super) fn haze_sky_table(
    color: &HazeColor,
    uniforms: &LightingUniforms,
    sky: &[[f32; 3]],
    sky_b: &[[f32; 3]],
) -> [[f32; 4]; HAZE_SKY_VEC4S] {
    if let HazeColor::Linear([r, g, b]) = *color {
        return [[r, g, b, 0.0]; HAZE_SKY_VEC4S];
    }
    let blend = uniforms.ibl_b[3];
    let (weight, weight_b) = if blend > 0.0 {
        (uniforms.ibl[0] * (1.0 - blend), uniforms.ibl_b[0] * blend)
    } else {
        (uniforms.ibl[0], 0.0)
    };
    // `environment_dir` in pbr_fragment.wgsl: the world direction in a
    // map's own frame.
    let turn = |d: [f32; 3], c: f32, s: f32| [c * d[0] - s * d[2], d[1], s * d[0] + c * d[2]];
    let mut table = [[0.0; 4]; HAZE_SKY_VEC4S];
    for (row, &elevation) in ibl::HAZE_ELEVATIONS.iter().enumerate() {
        for k in 0..HAZE_AZIMUTHS {
            let dir = ibl::haze_direction(ibl::haze_azimuth(k, HAZE_AZIMUTHS), elevation);
            let a = ibl::haze_lookup(
                sky,
                ibl::HAZE_MAP_AZIMUTHS,
                row,
                turn(dir, uniforms.ibl[1], uniforms.ibl[2]),
            );
            let mut rgb = a.map(|c| c * weight);
            if weight_b > 0.0 {
                let b = ibl::haze_lookup(
                    sky_b,
                    ibl::HAZE_MAP_AZIMUTHS,
                    row,
                    turn(dir, uniforms.ibl_b[1], uniforms.ibl_b[2]),
                );
                for (c, v) in rgb.iter_mut().zip(b) {
                    *c += v * weight_b;
                }
            }
            table[row * HAZE_AZIMUTHS + k] = [rgb[0], rgb[1], rgb[2], 0.0];
        }
    }
    table
}

/// Irradiance over π that the directional lights give an open, upward-
/// facing plane (ADR-0045): `Σ color × intensity × max(−d.y, 0) / π`, with
/// `d` each light's normalized direction of travel. Unshadowed, since the
/// ground a surface sees is mostly open ground; point lights are local and
/// left out. A zero direction contributes nothing.
pub(super) fn ground_direct_irradiance(lights: &[GpuLight]) -> [f32; 3] {
    let mut sum = [0.0f32; 3];
    for light in lights.iter().filter(|l| l.pos_or_dir[3] == 0.0) {
        let direction = Vec3::from_slice(&light.pos_or_dir[..3]).normalize_or_zero();
        let cosine = (-direction.y).max(0.0);
        for (s, c) in sum.iter_mut().zip(&light.color_intensity[..3]) {
            *s += c * light.color_intensity[3] * cosine;
        }
    }
    sum.map(|s| s / std::f32::consts::PI)
}

/// A directional or spot light's `direction` in world space (ADR-0050):
/// the authored vector, which is in the entity's own frame, turned by its
/// `Transform.rotation`. A hand-placed light's rotation is the identity,
/// and then the vector is used exactly as written (no rotation is applied
/// at all, so it isn't even rounded); a light that's a prefab part turns
/// with its instance.
pub(super) fn light_direction(transform: &Transform, direction: Vec3) -> Vec3 {
    if transform.rotation == glam::Quat::IDENTITY {
        direction
    } else {
        transform.rotation * direction
    }
}

/// A spot light's cone (ADR-0050) as `KHR_lights_punctual`'s reference
/// implementation precomputes it: `[scale, offset]` with
/// `scale = 1 / max(0.001, cos inner - cos outer)` and
/// `offset = -cos outer * scale`. The shader's
/// `clamp(cos θ * scale + offset, 0, 1)²` is then 0 at the outer cone, 1
/// at the inner, and a smooth ramp between; equal angles give a hard edge
/// a thousandth of a cosine wide. Cosines are taken in `f64` and rounded
/// once, so every platform's libm agrees to that rounding.
pub(super) fn spot_cone(inner_degrees: f32, outer_degrees: f32) -> [f32; 2] {
    let cos_inner = f64::from(inner_degrees).to_radians().cos();
    let cos_outer = f64::from(outer_degrees).to_radians().cos();
    let scale = 1.0 / (cos_inner - cos_outer).max(0.001);
    [scale as f32, (-cos_outer * scale) as f32]
}

/// Checks a `Light`'s values (ADR-0050): color and intensity finite and
/// non-negative, a point or spot range finite and positive, a directional
/// or spot direction finite and non-zero, and a spot's cone with
/// `0 <= inner <= outer` and `0 < outer <= 90` degrees. Every kind is
/// checked, so a NaN written by a script fails loudly instead of
/// blackening the frame.
pub(super) fn validate_light(entity: hecs::Entity, light: &Light) -> Result<(), RenderError> {
    let invalid = |reason: String| RenderError::InvalidLight {
        entity: format!("{entity:?}"),
        reason,
    };
    if !light.color.iter().all(|c| c.is_finite() && *c >= 0.0) {
        return Err(invalid(format!(
            "color must be three finite, non-negative numbers (got {:?})",
            light.color
        )));
    }
    if !(light.intensity.is_finite() && light.intensity >= 0.0) {
        return Err(invalid(format!(
            "intensity must be a finite, non-negative number (got {:?})",
            light.intensity
        )));
    }
    let check_direction = |direction: Vec3| {
        if direction.is_finite() && direction != Vec3::ZERO {
            Ok(())
        } else {
            Err(invalid(format!(
                "direction must be three finite numbers, not all zero (got {:?})",
                direction.to_array()
            )))
        }
    };
    let check_range = |range: f32| {
        if range.is_finite() && range > 0.0 {
            Ok(())
        } else {
            Err(invalid(format!(
                "range must be a finite, positive distance (got {range:?})"
            )))
        }
    };
    match light.kind {
        LightKind::Directional { direction } => check_direction(direction),
        LightKind::Point { range } => check_range(range),
        LightKind::Spot {
            direction,
            range,
            inner_cone_degrees: inner,
            outer_cone_degrees: outer,
        } => {
            check_direction(direction)?;
            check_range(range)?;
            if !(outer.is_finite() && outer > 0.0 && outer <= 90.0) {
                return Err(invalid(format!(
                    "outer_cone_degrees must be a finite angle above 0 and at most 90 \
                     (got {outer:?})"
                )));
            }
            if !(inner.is_finite() && inner >= 0.0 && inner <= outer) {
                return Err(invalid(format!(
                    "inner_cone_degrees must be a finite angle from 0 to \
                     outer_cone_degrees ({outer:?}) (got {inner:?})"
                )));
            }
            Ok(())
        }
    }
}

/// The sky's sun disc (ADR-0042), as `sky_shader.wgsl`'s `sun` and
/// `sun_radiance`: the unit direction toward the shadow caster (where its
/// light comes from) with the disc's angular radius in radians, and the
/// disc's mean radiance. That's the light's `color × intensity` over the
/// disc's solid angle, so the disc delivers the light's own irradiance,
/// times `sun_disc_intensity`. A radius of 0 (no caster, a zero
/// direction, or `sun_disc_size = 0`) draws no disc.
pub(super) fn sun_disc(
    environment: &EnvironmentSettings,
    light: Option<(Vec3, [f32; 3])>,
) -> ([f32; 4], [f32; 4]) {
    let none = ([0.0; 4], [0.0; 4]);
    let Some((direction, irradiance)) = light else {
        return none;
    };
    let toward = -direction.normalize_or_zero();
    let radius = (environment.sun_disc_size * 0.5).to_radians();
    if toward == Vec3::ZERO || radius <= 0.0 {
        return none;
    }
    // 2π(1 − cos r), written so a half-degree disc keeps its precision.
    let solid_angle = 4.0 * std::f32::consts::PI * (radius * 0.5).sin().powi(2);
    let scale = environment.sun_disc_intensity / solid_angle;
    let [r, g, b] = irradiance.map(|e| e * scale);
    ([toward.x, toward.y, toward.z, radius], [r, g, b, 0.0])
}

/// A spot's cone as the shadow views cull with it (ADR-0051): a draw whose
/// bounds lie wholly outside it can't shadow anything the spot lights.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct SpotCone {
    pub(super) apex: Vec3,
    /// Unit direction the light travels.
    pub(super) axis: Vec3,
    /// The outer half-angle, in radians.
    pub(super) outer: f32,
}

impl SpotCone {
    /// Its apex, axis and half-angle, for a key (`ViewKey`).
    pub(super) fn words(&self) -> [f32; 7] {
        let [x, y, z] = self.apex.to_array();
        let [u, v, w] = self.axis.to_array();
        [x, y, z, u, v, w, self.outer]
    }

    /// Whether a sphere is at least partly inside the cone (conservative:
    /// the sphere's angular radius as seen from the apex is added to the
    /// cone's).
    pub(super) fn reaches(&self, (center, radius): (Vec3, f32)) -> bool {
        let to = center - self.apex;
        let distance = to.length();
        if distance <= radius {
            return true;
        }
        let angle = (to.dot(self.axis) / distance).clamp(-1.0, 1.0).acos();
        angle - (radius / distance).asin() <= self.outer
    }
}

/// The sky's irradiance over π on an upward-facing plane this frame
/// (ADR-0045, ADR-0054): each map's (or the gradient's) `sky_up`, weighted
/// exactly as the shader weights the two maps' lighting (each map's
/// intensity, and `map_blend` when it's above 0).
pub(super) fn sky_irradiance(
    uniforms: &LightingUniforms,
    sky_up: [f32; 3],
    sky_up_b: [f32; 3],
) -> [f32; 3] {
    let blend = uniforms.ibl_b[3];
    std::array::from_fn(|i| {
        if blend > 0.0 {
            sky_up[i] * uniforms.ibl[0] * (1.0 - blend) + sky_up_b[i] * uniforms.ibl_b[0] * blend
        } else {
            sky_up[i] * uniforms.ibl[0]
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::{Mat4, Vec3};

    use crate::batch::{frustum_planes, sphere_in_frustum, world_sphere, Aabb};
    use crate::components::{Light, LightKind};
    use crate::error::RenderError;
    use crate::gpu::test_support::{camera_at, extract_scene, point_light, spot};
    use crate::gpu::uniforms::{GpuLight, LightingUniforms, HAZE_AZIMUTHS};
    use crate::ibl;
    use engine_core::{EnvironmentSettings, HazeColor, Transform};

    /// The frame's haze table (ADR-0071): a fixed color fills it; the sky
    /// is each map's table turned by its rotation and weighted by its
    /// intensity, and the crossfade mixes the two by `map_blend`.
    #[test]
    fn the_haze_table_turns_and_weights_each_maps_sky() {
        // A map's table that is 1 at azimuth 0 in its own frame, 0
        // elsewhere, and another that is 2 everywhere.
        let n = ibl::HAZE_MAP_AZIMUTHS;
        let rows = ibl::HAZE_ELEVATIONS.len();
        let spike: Vec<[f32; 3]> = (0..rows * n)
            .map(|i| if i % n == n / 2 { [1.0; 3] } else { [0.0; 3] })
            .collect();
        let flat = vec![[2.0; 3]; rows * n];
        let mut uniforms: LightingUniforms = bytemuck::Zeroable::zeroed();
        let fixed = haze_sky_table(&HazeColor::Linear([0.1, 0.2, 0.3]), &uniforms, &[], &[]);
        assert!(fixed.iter().all(|e| *e == [0.1, 0.2, 0.3, 0.0]));

        // Turned 90° (counter-clockwise from above): the map's +X is
        // the world's −Z, azimuth −90°, entry 6 of 24.
        let turn = 90f32.to_radians();
        uniforms.ibl = [0.5, turn.cos(), turn.sin(), 5.0];
        let table = haze_sky_table(&HazeColor::Sky, &uniforms, &spike, &flat);
        let lit: Vec<usize> = (0..HAZE_AZIMUTHS).filter(|&k| table[k][0] > 0.25).collect();
        assert_eq!(lit, vec![6], "{:?}", &table[..HAZE_AZIMUTHS]);
        assert!((table[6][0] - 0.5).abs() < 1e-5);

        // Halfway to the flat map at intensity 1.5.
        uniforms.ibl_b = [1.5, 1.0, 0.0, 0.5];
        let table = haze_sky_table(&HazeColor::Sky, &uniforms, &spike, &flat);
        assert!((table[6][0] - (0.25 + 1.5)).abs() < 1e-5);
        assert!((table[0][0] - 1.5).abs() < 1e-5);
    }

    /// The disc (ADR-0042) points back along the light, is `sun_disc_size`
    /// across, and spreads the light's `color × intensity` over its solid
    /// angle, so it delivers the light's own irradiance. No caster, a zero
    /// direction or a zero size draws none.
    /// The ground's direct share (ADR-0045) is what the directional lights
    /// give an upward-facing plane: `color × intensity × cos / π`, the
    /// direction normalized first. A light from below and a point light
    /// give nothing.
    #[test]
    fn the_ground_is_lit_by_the_directional_lights() {
        let light = |pos_or_dir: [f32; 4], color: [f32; 3], intensity: f32| GpuLight {
            pos_or_dir,
            color_intensity: [color[0], color[1], color[2], intensity],
            range: [0.0; 4],
            spot_dir: [0.0; 4],
        };
        let pi = std::f32::consts::PI;
        let straight_down = light([0.0, -2.0, 0.0, 0.0], [1.0, 0.5, 0.25], pi);
        assert_eq!(ground_direct_irradiance(&[straight_down]), [1.0, 0.5, 0.25]);
        let lights = [
            light([0.0, -1.0, 1.0, 0.0], [1.0; 3], pi),
            light([0.0, 1.0, 0.0, 0.0], [1.0; 3], 100.0),
            light([0.0, 5.0, 0.0, 1.0], [1.0; 3], 100.0),
            light([0.0; 4], [1.0; 3], 100.0),
        ];
        let [r, ..] = ground_direct_irradiance(&lights);
        assert!((r - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-6, "{r}");
    }

    /// The ground's radiance is its albedo times direct plus sky light,
    /// the sky's share weighted like the shader weights the two maps.
    #[test]
    fn the_ground_follows_the_crossfade() {
        let ground = GroundLighting {
            albedo: [0.5, 0.25, 1.0],
            direct: [1.0, 1.0, 0.0],
        };
        let mut uniforms: LightingUniforms = bytemuck::Zeroable::zeroed();
        uniforms.ibl = [2.0, 1.0, 0.0, 5.0];
        uniforms.ibl_b = [4.0, 1.0, 0.0, 0.0];
        let (sky, sky_b) = ([1.0; 3], [0.5; 3]);
        // Blend 0: map only, at its intensity (2).
        assert_eq!(
            ground_radiance(&ground, &uniforms, sky, sky_b),
            [1.5, 0.75, 2.0]
        );
        // Blend 0.5: 0.5 × 2 × 1 + 0.5 × 4 × 0.5 = 2.
        uniforms.ibl_b[3] = 0.5;
        assert_eq!(
            ground_radiance(&ground, &uniforms, sky, sky_b),
            [1.5, 0.75, 2.0]
        );
        // Blend 1, map_b at intensity 0: only the direct light is left.
        uniforms.ibl_b = [0.0, 1.0, 0.0, 1.0];
        assert_eq!(
            ground_radiance(&ground, &uniforms, sky, sky_b),
            [0.5, 0.25, 0.0]
        );
    }

    #[test]
    fn the_sun_disc_carries_the_lights_irradiance() {
        let environment = EnvironmentSettings {
            sun_disc_size: 2.0,
            sun_disc_intensity: 0.5,
            ..EnvironmentSettings::default()
        };
        let light = Some((Vec3::new(0.0, -2.0, 0.0), [3.0, 1.5, 0.3]));
        let (sun, radiance) = sun_disc(&environment, light);
        assert_eq!(&sun[..3], &[0.0, 1.0, 0.0]);
        assert!((sun[3] - 1f32.to_radians()).abs() < 1e-7);
        let solid_angle = 2.0 * std::f64::consts::PI * (1.0 - 1f64.to_radians().cos());
        for (c, e) in radiance[..3].iter().zip([3.0, 1.5, 0.3]) {
            let expected = 0.5 * e / solid_angle;
            assert!(
                (f64::from(*c) - expected).abs() / expected < 1e-4,
                "{c} vs {expected}"
            );
        }
        let none = ([0.0; 4], [0.0; 4]);
        assert_eq!(sun_disc(&environment, None), none);
        assert_eq!(sun_disc(&environment, Some((Vec3::ZERO, [1.0; 3]))), none);
        let off = EnvironmentSettings {
            sun_disc_size: 0.0,
            ..environment
        };
        assert_eq!(sun_disc(&off, light), none);
    }

    #[test]
    fn a_non_finite_map_rotation_is_invalid() {
        let mut world = hecs::World::new();
        world.spawn(camera_at(Vec3::new(0.0, 0.0, 5.0)));
        let environment = EnvironmentSettings {
            map: Some("hash".to_string()),
            map_rotation: f32::NAN,
            ..EnvironmentSettings::default()
        };
        assert!(matches!(
            extract_scene(&world, 16, 16, environment),
            Err(RenderError::InvalidEnvironment(_))
        ));
    }

    /// The cone is 1 on the inner cone and 0 on the outer, as the shader
    /// evaluates `clamp(cos θ · scale + offset, 0, 1)`; equal angles stay
    /// finite.
    #[test]
    fn the_spot_cone_ramps_from_the_outer_to_the_inner_angle() {
        let ramp = |inner: f32, outer: f32, angle: f32| {
            let [scale, offset] = spot_cone(inner, outer);
            (angle.to_radians().cos() * scale + offset).clamp(0.0, 1.0)
        };
        assert!((ramp(20.0, 30.0, 20.0) - 1.0).abs() < 1e-4);
        assert!(ramp(20.0, 30.0, 30.0).abs() < 1e-4);
        assert!(ramp(20.0, 30.0, 35.0) == 0.0);
        assert!(ramp(20.0, 30.0, 0.0) == 1.0);
        let middle = ramp(20.0, 30.0, 25.0);
        assert!(middle > 0.3 && middle < 0.7, "{middle}");
        let [scale, offset] = spot_cone(30.0, 30.0);
        assert!(scale.is_finite() && offset.is_finite());
        assert_eq!(ramp(30.0, 30.0, 29.0), 1.0);
        assert_eq!(ramp(30.0, 30.0, 31.0), 0.0);
    }

    /// A light's direction is in its entity's frame (ADR-0050): a rotated
    /// spot or directional light is turned, an unrotated one is untouched.
    #[test]
    fn light_directions_turn_with_the_entitys_rotation() {
        let quarter_turn_about_x = Transform {
            rotation: glam::Quat::from_rotation_x(std::f32::consts::FRAC_PI_2),
            ..Transform::default()
        };
        let mut world = hecs::World::new();
        world.spawn(camera_at(Vec3::new(0.0, 0.0, 5.0)));
        world.spawn((
            quarter_turn_about_x,
            spot(Vec3::new(0.0, 0.0, 1.0), 0.0, 45.0),
        ));
        world.spawn((
            quarter_turn_about_x,
            Light {
                kind: LightKind::Directional {
                    direction: Vec3::new(0.0, 0.0, 1.0),
                },
                ..point_light(1.0, false)
            },
        ));
        world.spawn((
            Transform::default(),
            spot(Vec3::new(0.3, -0.7, 0.2), 0.0, 45.0),
        ));
        let lights = extract_scene(&world, 16, 16, EnvironmentSettings::default())
            .unwrap()
            .lights;
        let close = |a: &[f32], b: [f32; 3]| a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-6);
        assert!(close(&lights.list[0].spot_dir[..3], [0.0, -1.0, 0.0]));
        assert!(close(&lights.list[1].pos_or_dir[..3], [0.0, -1.0, 0.0]));
        let unrotated = Vec3::new(0.3, -0.7, 0.2).normalize();
        assert_eq!(lights.list[2].spot_dir[..3], unrotated.to_array());
    }

    /// Bad light values are `RENDER_INVALID_LIGHT`, naming the entity and
    /// the field.
    #[test]
    fn invalid_light_values_are_structured_errors() {
        let down = Vec3::NEG_Y;
        let cases: Vec<(Light, &str)> = vec![
            (spot(down, 0.0, 0.0), "outer_cone_degrees"),
            (spot(down, 0.0, 91.0), "outer_cone_degrees"),
            (spot(down, 0.0, f32::NAN), "outer_cone_degrees"),
            (spot(down, 31.0, 30.0), "inner_cone_degrees"),
            (spot(down, -1.0, 30.0), "inner_cone_degrees"),
            (spot(Vec3::ZERO, 0.0, 30.0), "direction"),
            (
                spot(Vec3::new(0.0, f32::INFINITY, 0.0), 0.0, 30.0),
                "direction",
            ),
            (
                Light {
                    kind: LightKind::Spot {
                        direction: down,
                        range: 0.0,
                        inner_cone_degrees: 0.0,
                        outer_cone_degrees: 30.0,
                    },
                    ..spot(down, 0.0, 30.0)
                },
                "range",
            ),
            (
                Light {
                    intensity: -1.0,
                    ..spot(down, 0.0, 30.0)
                },
                "intensity",
            ),
            (
                Light {
                    color: [1.0, f32::NAN, 1.0],
                    ..point_light(1.0, false)
                },
                "color",
            ),
            (
                Light {
                    kind: LightKind::Point { range: -2.0 },
                    ..point_light(1.0, false)
                },
                "range",
            ),
            (
                Light {
                    kind: LightKind::Directional {
                        direction: Vec3::ZERO,
                    },
                    ..point_light(1.0, false)
                },
                "direction",
            ),
        ];
        for (light, field) in cases {
            let mut world = hecs::World::new();
            world.spawn(camera_at(Vec3::new(0.0, 0.0, 5.0)));
            world.spawn((Transform::default(), light));
            let err = match extract_scene(&world, 16, 16, EnvironmentSettings::default()) {
                Err(e) => e,
                Ok(_) => panic!("{light:?} should be invalid"),
            };
            assert_eq!(err.code(), "RENDER_INVALID_LIGHT", "{light:?}");
            assert!(err.to_string().contains(field), "{light:?}: {err}");
        }
        // The edges of the valid range are fine: a hard-edged spot, and a
        // full hemisphere.
        for light in [spot(down, 30.0, 30.0), spot(down, 0.0, 90.0)] {
            let mut world = hecs::World::new();
            world.spawn(camera_at(Vec3::new(0.0, 0.0, 5.0)));
            world.spawn((Transform::default(), light));
            assert!(extract_scene(&world, 16, 16, EnvironmentSettings::default()).is_ok());
        }
    }

    /// The light list's fixed allocation must fit the storage-binding limit
    /// of the weakest adapters wgpu supports, not just the default limits.
    #[test]
    fn light_list_capacity_fits_downlevel_storage_binding_limit() {
        let bytes = (MAX_LIGHTS * std::mem::size_of::<GpuLight>()) as u64;
        assert_eq!(std::mem::size_of::<GpuLight>(), 64);
        assert!(bytes <= wgpu::Limits::downlevel_defaults().max_storage_buffer_binding_size);
    }

    /// Culling (ADR-0051): a sphere inside, straddling, or just past a
    /// frustum's edge, against the planes of a perspective view.
    #[test]
    fn spheres_are_culled_only_when_wholly_outside_a_frustum() {
        let proj = glam::camera::rh::proj::directx::perspective(90f32.to_radians(), 1.0, 0.1, 10.0);
        let view = glam::camera::rh::view::look_at_mat4(Vec3::ZERO, Vec3::NEG_Z, Vec3::Y);
        let planes = frustum_planes(proj * view);
        let inside = |c: Vec3, r: f32| sphere_in_frustum(&planes, (c, r));
        assert!(inside(Vec3::new(0.0, 0.0, -5.0), 0.1));
        assert!(inside(Vec3::new(5.5, 0.0, -5.0), 1.0)); // straddles x = -z
        assert!(!inside(Vec3::new(7.0, 0.0, -5.0), 1.0));
        assert!(!inside(Vec3::new(0.0, 0.0, 1.0), 0.5)); // behind
        assert!(!inside(Vec3::new(0.0, 0.0, -11.0), 0.5)); // past far
        assert!(inside(Vec3::new(0.0, 0.0, -10.3), 0.5));
        // A mesh's sphere follows its model matrix, scaled by its largest axis.
        let sphere = Aabb::around([Vec3::splat(-0.5), Vec3::splat(0.5)].into_iter())
            .unwrap()
            .sphere();
        assert_eq!(sphere, (Vec3::ZERO, 0.75f32.sqrt()));
        let model = Mat4::from_scale_rotation_translation(
            Vec3::new(1.0, 4.0, 1.0),
            glam::Quat::IDENTITY,
            Vec3::new(2.0, 0.0, 0.0),
        );
        assert_eq!(
            world_sphere(model, sphere),
            (Vec3::new(2.0, 0.0, 0.0), 0.75f32.sqrt() * 4.0)
        );

        // A spot's cone (straight down, 30 degrees): inside, straddling its
        // edge, wholly outside it, and around its apex.
        let cone = SpotCone {
            apex: Vec3::new(0.0, 3.0, 0.0),
            axis: Vec3::NEG_Y,
            outer: 30f32.to_radians(),
        };
        assert!(cone.reaches((Vec3::ZERO, 0.1)));
        assert!(cone.reaches((Vec3::new(1.9, 0.0, 0.0), 0.3))); // edge at x = 1.73
        assert!(!cone.reaches((Vec3::new(2.5, 0.0, 0.0), 0.3)));
        assert!(!cone.reaches((Vec3::new(0.0, 4.0, 0.0), 0.5))); // behind
        assert!(cone.reaches((Vec3::new(0.3, 3.2, 0.0), 0.5))); // holds the apex
    }
}
