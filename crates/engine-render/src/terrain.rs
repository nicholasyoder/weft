//! Heightmap terrain (ADR-0070): a `Terrain` drawn as chunks of its grid,
//! each with levels of detail, painted by `terrain.wgsl`.
//!
//! The heightmap is cut into chunks of [`CHUNK_CELLS`] cells a side. Each
//! chunk is a drawable per level of detail, like a mesh with `MeshRef.lod`
//! (ADR-0068): level `k` takes every `2^k`th sample, so a chunk is culled,
//! chooses its level and crossfades between levels exactly as an entity's
//! meshes do. A level is drawn while the most it moves the surface away
//! from the full grid, seen from where it's drawn, is under
//! [`PIXEL_TOLERANCE`] pixels of a 1080-pixel-high view. Where two chunks
//! at different levels meet, the coarser one's edge can leave a sliver
//! open; every interior edge hangs a skirt down past the largest such gap,
//! which fills it.
//!
//! Every level triangulates its cells the way rapier's heightfield does
//! (`TerrainGrid`), so level 0 is exactly the surface a `kind = "terrain"`
//! collider is.

use crate::gpu::{bc7_format, level_layout, rgba_format, GpuQueue};
use std::collections::HashMap;
use std::sync::Arc;

use engine_assets::TerrainGrid;
use engine_core::{Terrain, Transform};
use glam::Vec3;

use image::RgbaImage;

use crate::batch::Aabb;
use crate::components::{AlphaMode, MeshKind, LOD_MIN_RATIO, MAX_LOD_LEVELS};
use crate::drawables::{Drawable, LodBand};
use crate::error::RenderError;
use crate::mesh::{MeshData, Vertex};
use crate::mipmap;

/// Cells along a chunk's side.
pub(crate) const CHUNK_CELLS: u32 = 64;

/// Levels of detail per chunk: every sample, then every 2nd, 4th, 8th and
/// 16th.
pub(crate) const TERRAIN_LEVELS: usize = MAX_LOD_LEVELS + 1;

/// The most a level may move the surface on screen, in pixels of a view
/// [`REFERENCE_HEIGHT`] pixels high, before a finer one is drawn.
pub(crate) const PIXEL_TOLERANCE: f32 = 1.0;

/// The view height [`PIXEL_TOLERANCE`] is measured against.
pub(crate) const REFERENCE_HEIGHT: f32 = 1080.0;

/// How far past the largest gap between levels the skirts hang, metres.
const SKIRT_MARGIN: f32 = 0.1;

/// The smallest error a level is taken to have, per sample it skips, so a
/// flat chunk's levels still have bands of finite size.
const MIN_ERROR: f32 = 1e-3;

/// What a terrain's geometry is made from: its heightmap and extent, by
/// bits.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct GeometryKey {
    pub heightmap: String,
    pub extent: [u32; 4],
}

impl GeometryKey {
    pub fn of(terrain: &Terrain) -> Self {
        Self {
            heightmap: terrain.heightmap.clone(),
            extent: [
                terrain.size[0].to_bits(),
                terrain.size[1].to_bits(),
                terrain.height_range[0].to_bits(),
                terrain.height_range[1].to_bits(),
            ],
        }
    }
}

/// One chunk of a terrain's grid: the samples it spans (inclusive), which
/// sides have a neighbour, and its levels' errors and bands.
#[derive(Debug, Clone)]
pub(crate) struct Chunk {
    pub columns: [u32; 2],
    pub rows: [u32; 2],
    /// `-x`, `+x`, `-z`, `+z`.
    pub neighbours: [bool; 4],
    /// Each level's largest height difference from the full grid, metres.
    pub errors: [f32; TERRAIN_LEVELS],
    /// The sphere its levels are chosen by, in the terrain's space.
    pub center: Vec3,
    pub radius: f32,
}

/// A terrain's heights cut into chunks (ADR-0070), shared by every
/// drawable of the terrain and kept while its heightmap and extent are.
#[derive(Debug)]
pub(crate) struct TerrainGeometry {
    pub key: GeometryKey,
    pub grid: TerrainGrid,
    pub chunks: Vec<Chunk>,
    /// How far the skirts hang below a chunk's edges, metres.
    pub skirt: f32,
}

/// The sample indices a level with `stride` takes from `first` to `last`:
/// every `stride`th, and always the last.
fn level_samples(first: u32, last: u32, stride: u32) -> Vec<u32> {
    let mut samples: Vec<u32> = (first..last).step_by(stride as usize).collect();
    samples.push(last);
    samples
}

/// The height at fractional place `(fx, fz)` of the cell with these
/// corner heights (`h[z][x]`), on the two triangles every level uses.
fn cell_height(h: [[f32; 2]; 2], fx: f32, fz: f32) -> f32 {
    if fx + fz <= 1.0 {
        h[0][0] + fx * (h[0][1] - h[0][0]) + fz * (h[1][0] - h[0][0])
    } else {
        h[1][1] + (1.0 - fx) * (h[1][0] - h[1][1]) + (1.0 - fz) * (h[0][1] - h[1][1])
    }
}

impl TerrainGeometry {
    pub fn new(key: GeometryKey, grid: TerrainGrid) -> Self {
        let chunks_x = (grid.columns - 1).div_ceil(CHUNK_CELLS);
        let chunks_z = (grid.rows - 1).div_ceil(CHUNK_CELLS);
        let mut chunks = Vec::with_capacity((chunks_x * chunks_z) as usize);
        for cz in 0..chunks_z {
            for cx in 0..chunks_x {
                let columns = [
                    cx * CHUNK_CELLS,
                    ((cx + 1) * CHUNK_CELLS).min(grid.columns - 1),
                ];
                let rows = [
                    cz * CHUNK_CELLS,
                    ((cz + 1) * CHUNK_CELLS).min(grid.rows - 1),
                ];
                let mut errors = [0.0f32; TERRAIN_LEVELS];
                for (level, error) in errors.iter_mut().enumerate().skip(1) {
                    *error = level_error(&grid, columns, rows, 1 << level);
                }
                // Coarser is never better, and never exact.
                for level in 1..TERRAIN_LEVELS {
                    errors[level] = errors[level]
                        .max(errors[level - 1])
                        .max(MIN_ERROR * (1 << level) as f32);
                }
                let (mut lo, mut hi) = (f32::INFINITY, f32::NEG_INFINITY);
                for r in rows[0]..=rows[1] {
                    for c in columns[0]..=columns[1] {
                        let h = grid.height(c, r);
                        lo = lo.min(h);
                        hi = hi.max(h);
                    }
                }
                let min = grid.position(columns[0], rows[0]).with_y(lo);
                let max = grid.position(columns[1], rows[1]).with_y(hi);
                chunks.push(Chunk {
                    columns,
                    rows,
                    neighbours: [cx > 0, cx + 1 < chunks_x, cz > 0, cz + 1 < chunks_z],
                    errors,
                    center: (min + max) * 0.5,
                    radius: (max - min).length() * 0.5,
                });
            }
        }
        let skirt = chunks
            .iter()
            .map(|c| c.errors[TERRAIN_LEVELS - 1])
            .fold(0.0, f32::max)
            + SKIRT_MARGIN;
        Self {
            key,
            grid,
            chunks,
            skirt,
        }
    }

    /// The screen sizes (`LodBand`) each level of `chunk` is drawn at:
    /// level `k` from where the next level's error reaches the tolerance up
    /// to where its own does.
    pub fn bands(&self, chunk: usize) -> [LodBand; TERRAIN_LEVELS] {
        let c = &self.chunks[chunk];
        // Level k's error on screen is `e * scale * H / 2 / d`, and the
        // screen size `radius * scale / d`: under the tolerance while the
        // screen size is under `2 * radius * tolerance / (e * H)`.
        let mut below = [f32::INFINITY; TERRAIN_LEVELS];
        for k in 1..TERRAIN_LEVELS {
            let size = 2.0 * c.radius * PIXEL_TOLERANCE / (c.errors[k] * REFERENCE_HEIGHT);
            below[k] = size.min(below[k - 1] * LOD_MIN_RATIO);
        }
        std::array::from_fn(|k| LodBand {
            center: c.center,
            radius: c.radius,
            lo: below.get(k + 1).copied().unwrap_or(0.0),
            hi: below[k],
        })
    }

    /// The mesh of `chunk` at `level`: its samples, two triangles a cell,
    /// and a skirt along each side with a neighbour. UVs run 0 to 1 across
    /// the whole terrain; normals are the heightmap's smooth ones;
    /// tangents are +X.
    pub fn chunk_mesh(&self, chunk: usize, level: u8) -> MeshData {
        let c = &self.chunks[chunk];
        let grid = &self.grid;
        let stride = 1u32 << level;
        let xs = level_samples(c.columns[0], c.columns[1], stride);
        let zs = level_samples(c.rows[0], c.rows[1], stride);
        let vertex = |column: u32, row: u32, drop: f32| {
            let p = grid.position(column, row);
            Vertex {
                position: [p.x, p.y - drop, p.z],
                normal: grid.sample_normal(column, row).to_array(),
                uv: [
                    column as f32 / (grid.columns - 1) as f32,
                    row as f32 / (grid.rows - 1) as f32,
                ],
                tangent: [1.0, 0.0, 0.0, 1.0],
            }
        };
        let width = xs.len() as u32;
        let mut vertices: Vec<Vertex> = zs
            .iter()
            .flat_map(|&r| xs.iter().map(move |&col| (col, r)))
            .map(|(col, r)| vertex(col, r, 0.0))
            .collect();
        let mut indices = Vec::new();
        for j in 0..zs.len() as u32 - 1 {
            for i in 0..width - 1 {
                let a = j * width + i; // (x0, z0)
                let b = a + 1; // (x1, z0)
                let cc = a + width; // (x0, z1)
                let d = cc + 1; // (x1, z1)
                                // Split along the (x0, z1)-(x1, z0) diagonal, as rapier
                                // does; counter-clockwise seen from above.
                indices.extend_from_slice(&[a, cc, b, d, b, cc]);
            }
        }
        // Skirts: each side with a neighbour, hanging `skirt` below its
        // edge, wound both ways so it shows from either side.
        let sides: [Vec<(u32, u32)>; 4] = [
            zs.iter().map(|&r| (xs[0], r)).collect(),
            zs.iter().map(|&r| (*xs.last().unwrap(), r)).collect(),
            xs.iter().map(|&col| (col, zs[0])).collect(),
            xs.iter().map(|&col| (col, *zs.last().unwrap())).collect(),
        ];
        for (side, edge) in sides.iter().enumerate() {
            if !c.neighbours[side] {
                continue;
            }
            let base = vertices.len() as u32;
            for &(col, r) in edge {
                vertices.push(vertex(col, r, 0.0));
                vertices.push(vertex(col, r, self.skirt));
            }
            for k in 0..edge.len() as u32 - 1 {
                let (top0, low0) = (base + 2 * k, base + 2 * k + 1);
                let (top1, low1) = (top0 + 2, low0 + 2);
                indices.extend_from_slice(&[top0, top1, low1, top0, low1, low0]);
                indices.extend_from_slice(&[top0, low1, top1, top0, low0, low1]);
            }
        }
        MeshData { vertices, indices }
    }
}

/// The largest difference between the full grid and level `stride`'s
/// triangles over a chunk's samples.
fn level_error(grid: &TerrainGrid, columns: [u32; 2], rows: [u32; 2], stride: u32) -> f32 {
    let xs = level_samples(columns[0], columns[1], stride);
    let zs = level_samples(rows[0], rows[1], stride);
    let mut error = 0.0f32;
    for zw in zs.windows(2) {
        for xw in xs.windows(2) {
            let h = [
                [grid.height(xw[0], zw[0]), grid.height(xw[1], zw[0])],
                [grid.height(xw[0], zw[1]), grid.height(xw[1], zw[1])],
            ];
            for r in zw[0]..=zw[1] {
                let fz = (r - zw[0]) as f32 / (zw[1] - zw[0]) as f32;
                for c in xw[0]..=xw[1] {
                    let fx = (c - xw[0]) as f32 / (xw[1] - xw[0]) as f32;
                    error = error.max((grid.height(c, r) - cell_height(h, fx, fz)).abs());
                }
            }
        }
    }
    error
}

/// One chunk at one level, as a drawable: what draws it.
#[derive(Debug, Clone)]
pub(crate) struct TerrainChunk {
    pub geometry: Arc<TerrainGeometry>,
    /// The component, for its layers.
    pub terrain: Arc<Terrain>,
    pub chunk: u32,
}

/// The terrains' geometries by heightmap and extent, loaded on first use
/// and kept while a frame still draws them.
#[derive(Default)]
pub(crate) struct TerrainGeometries {
    loaded: HashMap<GeometryKey, Arc<TerrainGeometry>>,
}

impl TerrainGeometries {
    /// `terrain`'s geometry, loaded from `store` on first use.
    pub fn get(
        &mut self,
        terrain: &Terrain,
        store: &engine_assets::AssetStore,
    ) -> Result<Arc<TerrainGeometry>, RenderError> {
        let key = GeometryKey::of(terrain);
        if let Some(geometry) = self.loaded.get(&key) {
            return Ok(geometry.clone());
        }
        let map = engine_assets::heightmap::load_heightmap(store, &terrain.heightmap)?;
        let grid = TerrainGrid::new(&map, terrain.size, terrain.height_range);
        let geometry = Arc::new(TerrainGeometry::new(key.clone(), grid));
        self.loaded.insert(key, geometry.clone());
        Ok(geometry)
    }

    /// Forgets every geometry no drawable holds any more.
    pub fn forget_unused(&mut self) {
        self.loaded.retain(|_, g| Arc::strong_count(g) > 1);
    }

    /// Whether a geometry with `key` is loaded.
    pub fn holds(&self, key: &GeometryKey) -> bool {
        self.loaded.contains_key(key)
    }
}

/// Checks what a terrain needs to be drawn: a valid component (as a scene
/// file's loading checks it), and a `Transform` of scale 1.
pub(crate) fn validate_terrain(
    entity: hecs::Entity,
    transform: &Transform,
    terrain: &Terrain,
) -> Result<(), RenderError> {
    let invalid = |reason: String| RenderError::InvalidTerrain {
        entity: format!("{entity:?}"),
        reason,
    };
    terrain.validate().map_err(invalid)?;
    if transform.scale != Vec3::ONE {
        return Err(invalid(format!(
            "its Transform's scale is {:?}; a terrain's must be 1 (its size and height_range are its extent)",
            transform.scale.to_array()
        )));
    }
    if !(transform.position.is_finite() && transform.rotation.is_finite()) {
        return Err(invalid("its Transform must be finite".to_string()));
    }
    Ok(())
}

/// A terrain's drawables: every chunk at every level, chunk by chunk,
/// finest level first.
pub(crate) fn terrain_drawables(
    entity: hecs::Entity,
    transform: &Transform,
    terrain: &Terrain,
    geometry: Arc<TerrainGeometry>,
) -> Vec<Drawable> {
    let shared = Arc::new(terrain.clone());
    let mut out = Vec::with_capacity(geometry.chunks.len() * TERRAIN_LEVELS);
    for chunk in 0..geometry.chunks.len() {
        for (level, band) in geometry.bands(chunk).into_iter().enumerate() {
            out.push(Drawable {
                entity,
                transform: *transform,
                // Unused: a chunk's mesh is its own (`TerrainChunk`).
                mesh: MeshKind::Plane,
                color: [1.0; 3],
                roughness: 1.0,
                metallic: 0.0,
                texture: None,
                metallic_roughness_texture: None,
                normal_texture: None,
                normal_scale: 1.0,
                emissive_texture: None,
                emissive: [0.0; 3],
                occlusion_texture: None,
                occlusion_strength: 0.0,
                uv_transform: [1.0, 1.0, 0.0, 0.0],
                uv_rotation: [1.0, 0.0],
                double_sided: false,
                visible: terrain.visible,
                casts_shadow: terrain.visible && terrain.casts_shadow,
                two_sided_shadow: false,
                in_light_probes: terrain.visible && terrain.in_light_probes,
                receives_decals: true,
                alpha_mode: AlphaMode::Opaque,
                alpha: 1.0,
                alpha_cutoff: 0.5,
                see_through: [[0.0; 4]; 2],
                skin: None,
                joint_matrices: None,
                tangent: None,
                level: level as u8,
                lod: Some(band),
                impostor: None,
                terrain: Some(TerrainChunk {
                    geometry: geometry.clone(),
                    terrain: shared.clone(),
                    chunk: chunk as u32,
                }),
                cluster: None,
                sway: None,
                view_model: false,
                optic: false,
            });
        }
    }
    out
}

/// A terrain chunk's vertex and index buffers, index count and bounds in
/// the terrain's space.
pub(crate) type ChunkBuffers = (wgpu::Buffer, wgpu::Buffer, u32, Option<Aabb>);

/// The largest side a layer's textures are drawn at: larger ones are
/// scaled down when the terrain's textures are built. A ground texture
/// tiled every metre or two has more texels than a view resolves at 1024.
pub(crate) const MAX_LAYER_TEXTURE_SIDE: u32 = 1024;

/// The largest side a terrain's masks are drawn at.
pub(crate) const MAX_MASK_SIDE: u32 = 4096;

/// The terrains' GPU state (ADR-0070): the bind group layout and shader
/// their pipelines are built from, each terrain's textures and each
/// chunk's mesh, and the geometries the drawables are built from.
pub(crate) struct TerrainGpu {
    pub layout: wgpu::BindGroupLayout,
    pub pipeline_layout: wgpu::PipelineLayout,
    shader: Option<wgpu::ShaderModule>,
    clamp_sampler: wgpu::Sampler,
    /// By `material_key`: a terrain's textures and numbers.
    materials: HashMap<String, wgpu::BindGroup>,
    meshes: HashMap<(GeometryKey, u32, u8), ChunkBuffers>,
    pub geometries: TerrainGeometries,
    /// The probes' capture pipeline, built on first use.
    pub capture: Option<wgpu::RenderPipeline>,
}

fn texture_entry(
    binding: u32,
    dimension: wgpu::TextureViewDimension,
) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: dimension,
            multisampled: false,
        },
        count: None,
    }
}

fn sampler_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
        count: None,
    }
}

/// `terrain.wgsl`'s `TerrainParams`.
#[repr(C)]
#[derive(Debug, Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct TerrainUniform {
    layers: [[[f32; 4]; 2]; engine_core::MAX_TERRAIN_LAYERS],
    extent: [f32; 4],
    grid: [f32; 4],
}

/// What a terrain's textures and numbers are made from: everything but
/// its flags.
fn material_key(terrain: &Terrain) -> String {
    let key = Terrain {
        casts_shadow: true,
        in_light_probes: true,
        visible: true,
        ..terrain.clone()
    };
    serde_json::to_string(&key).expect("a terrain serializes")
}

impl TerrainGpu {
    pub fn new(
        device: &wgpu::Device,
        draw_layout: &wgpu::BindGroupLayout,
        lights_layout: &wgpu::BindGroupLayout,
    ) -> Self {
        use wgpu::TextureViewDimension::{D2Array, D2};
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("weft-terrain-layout"),
            entries: &[
                texture_entry(0, D2),
                sampler_entry(1),
                texture_entry(2, D2),
                texture_entry(3, D2),
                texture_entry(4, D2),
                texture_entry(5, D2),
                texture_entry(6, D2Array),
                texture_entry(7, D2Array),
                texture_entry(8, D2Array),
                texture_entry(9, D2Array),
                texture_entry(10, D2),
                sampler_entry(11),
                wgpu::BindGroupLayoutEntry {
                    binding: 12,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("weft-terrain-pipeline-layout"),
            bind_group_layouts: &[Some(draw_layout), Some(&layout), Some(lights_layout)],
            immediate_size: 0,
        });
        let clamp_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("weft-terrain-clamp-sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        Self {
            layout,
            pipeline_layout,
            shader: None,
            clamp_sampler,
            materials: HashMap::new(),
            meshes: HashMap::new(),
            geometries: TerrainGeometries::default(),
            capture: None,
        }
    }

    /// The terrain shader module, built on first use: most scenes have no
    /// terrain.
    pub fn shader(&mut self, device: &wgpu::Device) -> &wgpu::ShaderModule {
        self.shader.get_or_insert_with(|| {
            device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("weft-terrain-shader"),
                source: wgpu::ShaderSource::Wgsl(
                    concat!(
                        include_str!("draw_bindings.wgsl"),
                        include_str!("shader.wgsl"),
                        include_str!("pbr_fragment.wgsl"),
                        include_str!("terrain.wgsl")
                    )
                    .into(),
                ),
            })
        })
    }

    /// Forgets the geometries, meshes and textures of terrains no
    /// drawable holds: `used` is one chunk of each terrain drawn.
    pub fn forget_unused(&mut self, used: &[&TerrainChunk]) {
        let before = self.geometries.loaded.len();
        self.geometries.forget_unused();
        if self.geometries.loaded.len() != before {
            let geometries = &self.geometries;
            self.meshes.retain(|(key, _, _), _| geometries.holds(key));
        }
        if self.materials.len() > used.len() {
            let keys: std::collections::HashSet<String> =
                used.iter().map(|c| material_key(&c.terrain)).collect();
            self.materials.retain(|k, _| keys.contains(k));
        }
    }

    /// `chunk`'s mesh at `level`, built on first use.
    pub fn chunk_buffers(
        &mut self,
        chunk: &TerrainChunk,
        level: u8,
        queue: &GpuQueue,
    ) -> ChunkBuffers {
        let key = (chunk.geometry.key.clone(), chunk.chunk, level);
        self.meshes
            .entry(key)
            .or_insert_with(|| {
                let data = chunk.geometry.chunk_mesh(chunk.chunk as usize, level);
                let vertex = queue.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("weft-terrain-vertices"),
                    contents: bytemuck::cast_slice(&data.vertices),
                    usage: wgpu::BufferUsages::VERTEX,
                });
                let index = queue.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("weft-terrain-indices"),
                    contents: bytemuck::cast_slice(&data.indices),
                    usage: wgpu::BufferUsages::INDEX,
                });
                let bounds = Aabb::around(data.vertices.iter().map(|v| Vec3::from(v.position)));
                (vertex, index, data.indices.len() as u32, bounds)
            })
            .clone()
    }

    /// `chunk`'s terrain's bind group (group 1), built on first use: its
    /// layers' textures as arrays, its masks, its heightmap's normals and
    /// its numbers.
    #[allow(clippy::too_many_arguments)]
    pub fn material(
        &mut self,
        chunk: &TerrainChunk,
        device: &wgpu::Device,
        queue: &GpuQueue,
        store: &engine_assets::AssetStore,
        sampler: &wgpu::Sampler,
        white_view: &wgpu::TextureView,
        flat_normal_view: &wgpu::TextureView,
    ) -> Result<wgpu::BindGroup, RenderError> {
        let key = material_key(&chunk.terrain);
        if let Some(bind_group) = self.materials.get(&key) {
            return Ok(bind_group.clone());
        }
        let terrain = &chunk.terrain;
        let textures = LayerTextures::load(terrain, store)?;
        let color = upload_array(
            device,
            queue,
            "weft-terrain-colors",
            &textures.color,
            mipmap::TextureKind::SrgbColor,
        );
        let normal = upload_array(
            device,
            queue,
            "weft-terrain-normals",
            &textures.normal,
            mipmap::TextureKind::Normal,
        );
        let arm = upload_array(
            device,
            queue,
            "weft-terrain-arm",
            &textures.arm,
            mipmap::TextureKind::Linear,
        );
        let masks = upload_array(
            device,
            queue,
            "weft-terrain-masks",
            &textures.masks,
            mipmap::TextureKind::Linear,
        );
        // One normal texel per heightmap sample, or, past the device's
        // texture limit (an 8,193-sample side), as many as fit.
        let (grid_normals, normals_size) = upload_grid_normals(device, queue, &chunk.geometry.grid);
        let mut uniform = TerrainUniform {
            layers: [[[0.0; 4]; 2]; engine_core::MAX_TERRAIN_LAYERS],
            extent: [
                terrain.size[0],
                terrain.size[1],
                terrain.layers.len() as f32,
                terrain.macro_variation,
            ],
            grid: [normals_size.0 as f32, normals_size.1 as f32, 0.0, 0.0],
        };
        for (slot, layer) in uniform.layers.iter_mut().zip(&terrain.layers) {
            *slot = [
                [layer.color[0], layer.color[1], layer.color[2], layer.tile],
                [layer.roughness, layer.normal_scale, layer.height_blend, 0.0],
            ];
        }
        let params = queue.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("weft-terrain-params"),
            contents: bytemuck::bytes_of(&uniform),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let view = wgpu::BindingResource::TextureView;
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("weft-terrain-bind-group"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: view(white_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: view(white_view),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: view(flat_normal_view),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: view(white_view),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: view(white_view),
                },
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: view(&color),
                },
                wgpu::BindGroupEntry {
                    binding: 7,
                    resource: view(&normal),
                },
                wgpu::BindGroupEntry {
                    binding: 8,
                    resource: view(&arm),
                },
                wgpu::BindGroupEntry {
                    binding: 9,
                    resource: view(&masks),
                },
                wgpu::BindGroupEntry {
                    binding: 10,
                    resource: view(&grid_normals),
                },
                wgpu::BindGroupEntry {
                    binding: 11,
                    resource: wgpu::BindingResource::Sampler(&self.clamp_sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 12,
                    resource: params.as_entire_binding(),
                },
            ],
        });
        self.materials.insert(key, bind_group.clone());
        Ok(bind_group)
    }
}

/// A terrain's layer textures, brought to one size per array: a slice per
/// layer of base color, normal (with the layer's height in alpha) and
/// occlusion-roughness-metallic, and a slice per mask.
struct LayerTextures {
    color: Slices,
    normal: Slices,
    arm: Slices,
    masks: Slices,
}

/// An array's slices, all one size: pixels, or, when every one was
/// imported compressed at that size (ADR-0106), its blocks.
enum Slices {
    Rgba(Vec<RgbaImage>),
    Bc7(Vec<engine_assets::CompressedTexture>),
}

/// One layer's texture as stored.
enum LayerTexture {
    Rgba(RgbaImage),
    Bc7(engine_assets::CompressedTexture),
}

impl LayerTexture {
    fn load(
        hash: &str,
        store: &engine_assets::AssetStore,
        kind: mipmap::TextureKind,
    ) -> Result<Self, RenderError> {
        let bytes = store.get(hash)?;
        match engine_assets::CompressedTexture::from_bytes(&bytes) {
            Some(texture) => {
                let texture = texture?;
                RenderError::check_texture_use(hash, &texture, kind)?;
                Ok(Self::Bc7(texture))
            }
            None => Ok(Self::Rgba(engine_assets::decode_texture(&bytes, hash)?)),
        }
    }

    fn dimensions(&self) -> (u32, u32) {
        match self {
            Self::Rgba(image) => image.dimensions(),
            Self::Bc7(texture) => texture.dimensions(),
        }
    }

    /// Its pixels at `size`.
    fn resized(&self, size: (u32, u32)) -> RgbaImage {
        match self {
            Self::Rgba(image) => resized(image, size),
            Self::Bc7(texture) => resized(&texture.decode(), size),
        }
    }
}

/// The slices of one array: each layer's blocks when all have them at
/// `size`, or its pixels, `missing` for a layer without the texture.
fn slices(layers: Vec<Option<LayerTexture>>, size: (u32, u32), missing: [u8; 4]) -> Slices {
    let whole = |t: &Option<LayerTexture>| matches!(t, Some(LayerTexture::Bc7(t)) if t.dimensions() == size);
    if layers.iter().all(whole) {
        let blocks = layers.into_iter().filter_map(|t| match t {
            Some(LayerTexture::Bc7(texture)) => Some(texture),
            _ => None,
        });
        return Slices::Bc7(blocks.collect());
    }
    let pixels = layers.iter().map(|t| match t {
        Some(texture) => texture.resized(size),
        None => RgbaImage::from_pixel(size.0, size.1, image::Rgba(missing)),
    });
    Slices::Rgba(pixels.collect())
}

/// The size every image of `images` is drawn at: the largest width and
/// height among them, scaled to fit `max` on its longer side.
fn common_size<'a>(images: impl Iterator<Item = &'a LayerTexture>, max: u32) -> (u32, u32) {
    let (w, h) = images.fold((1, 1), |(w, h), i| {
        let (width, height) = i.dimensions();
        (w.max(width), h.max(height))
    });
    let longest = w.max(h);
    if longest <= max {
        return (w, h);
    }
    let scale =
        |v: u32| ((u64::from(v) * u64::from(max)).div_ceil(u64::from(longest)) as u32).max(1);
    (scale(w), scale(h))
}

fn resized(image: &RgbaImage, (w, h): (u32, u32)) -> RgbaImage {
    if image.dimensions() == (w, h) {
        image.clone()
    } else {
        image::imageops::resize(image, w, h, image::imageops::FilterType::Triangle)
    }
}

impl LayerTextures {
    fn load(terrain: &Terrain, store: &engine_assets::AssetStore) -> Result<Self, RenderError> {
        use mipmap::TextureKind::{Linear, Normal, SrgbColor};
        let load = |hash: &Option<String>, kind| match hash {
            Some(hash) => LayerTexture::load(hash, store, kind).map(Some),
            None => Ok(None),
        };
        let mut colors = Vec::new();
        let mut normals = Vec::new();
        let mut arms = Vec::new();
        let mut heights = Vec::new();
        let mut masks = Vec::new();
        for layer in &terrain.layers {
            colors.push(load(&layer.texture, SrgbColor)?);
            normals.push(load(&layer.normal_texture, Normal)?);
            arms.push(load(&layer.arm_texture, Linear)?);
            heights.push(load(&layer.height_texture, Linear)?);
            if let Some(mask) = load(&layer.mask, Linear)? {
                masks.push(Some(mask));
            }
        }
        let size = common_size(
            colors
                .iter()
                .chain(&normals)
                .chain(&arms)
                .chain(&heights)
                .flatten(),
            MAX_LAYER_TEXTURE_SIDE,
        );
        // The normals carry the layer's height in alpha, which their own
        // import doesn't know, so they're put together here and never
        // blocks (ADR-0106).
        let normal = normals
            .iter()
            .zip(&heights)
            .zip(&arms)
            .map(|((normal, height), arm)| {
                let mut out = match normal {
                    Some(normal) => normal.resized(size),
                    None => {
                        RgbaImage::from_pixel(size.0, size.1, image::Rgba([128, 128, 255, 255]))
                    }
                };
                // The layer's height: its height map, else its occlusion
                // (crevices are low), else flat.
                let height = height.as_ref().or(arm.as_ref()).map(|h| h.resized(size));
                for (x, y, p) in out.enumerate_pixels_mut() {
                    p.0[3] = height.as_ref().map_or(128, |h| h.get_pixel(x, y).0[0]);
                }
                out
            })
            .collect();
        let mask_size = common_size(masks.iter().flatten(), MAX_MASK_SIDE);
        let masks = match masks.is_empty() {
            true => Slices::Rgba(vec![RgbaImage::from_pixel(
                1,
                1,
                image::Rgba([0, 0, 0, 255]),
            )]),
            false => slices(masks, mask_size, [0, 0, 0, 255]),
        };
        Ok(Self {
            color: slices(colors, size, [255; 4]),
            normal: Slices::Rgba(normal),
            // No map: no occlusion, full roughness (the layer's factor
            // sets it), not metal.
            arm: slices(arms, size, [255, 255, 0, 255]),
            masks,
        })
    }
}

/// Uploads `slices` as a 2D array with full mip chains: blocks as they're
/// stored, or every level of them decoded where they can't be, so both
/// draw the same texels.
fn upload_array(
    device: &wgpu::Device,
    queue: &GpuQueue,
    label: &str,
    slices: &Slices,
    kind: mipmap::TextureKind,
) -> wgpu::TextureView {
    let (format, count, (width, height)) = match slices {
        Slices::Rgba(images) => (rgba_format(kind), images.len(), images[0].dimensions()),
        Slices::Bc7(textures) => {
            let format = match queue.block_compression() {
                true => bc7_format(kind),
                false => rgba_format(kind),
            };
            (format, textures.len(), textures[0].dimensions())
        }
    };
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: count as u32,
        },
        mip_level_count: mipmap::mip_level_count(width, height),
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    match slices {
        Slices::Rgba(images) => {
            for (layer, slice) in (0u32..).zip(images) {
                for (level, image) in (0u32..).zip(&mipmap::rgba8_chain(slice, kind)) {
                    write_level(
                        queue,
                        &texture,
                        level,
                        layer,
                        image.dimensions(),
                        image.as_raw(),
                    );
                }
            }
        }
        Slices::Bc7(textures) => {
            for (layer, slice) in (0u32..).zip(textures) {
                for (level, l) in (0u32..).zip(slice.levels()) {
                    let size = (l.width, l.height);
                    if format.is_compressed() {
                        write_level(queue, &texture, level, layer, size, l.blocks);
                    } else {
                        write_level(queue, &texture, level, layer, size, l.decode().as_raw());
                    }
                }
            }
        }
    }
    texture.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(wgpu::TextureViewDimension::D2Array),
        ..Default::default()
    })
}

fn write_level(
    queue: &GpuQueue,
    texture: &wgpu::Texture,
    level: u32,
    layer: u32,
    (w, h): (u32, u32),
    bytes: &[u8],
) {
    let (layout, size) = level_layout(texture.format(), w, h);
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: level,
            origin: wgpu::Origin3d {
                x: 0,
                y: 0,
                z: layer,
            },
            aspect: wgpu::TextureAspect::All,
        },
        bytes,
        layout,
        size,
    );
}

/// The size of a terrain's normals texture for a grid of `samples`, on a
/// device whose 2D textures are at most `max` a side: one texel per
/// sample, or, along a side with more samples than that, `max` texels
/// spanning the same corner-to-corner extent.
fn grid_normals_size((columns, rows): (u32, u32), max: u32) -> (u32, u32) {
    (columns.min(max), rows.min(max))
}

/// The heightmap's smooth normals at a `width` x `height` lattice laid
/// corner to corner over the grid: each sample's own
/// (`TerrainGrid::sample_normal`) where the lattice is the grid's, else
/// the samples' normals interpolated bilinearly and renormalized.
fn grid_normals(grid: &TerrainGrid, (width, height): (u32, u32)) -> Vec<Vec3> {
    if (width, height) == (grid.columns, grid.rows) {
        return (0..height)
            .flat_map(|r| (0..width).map(move |c| (c, r)))
            .map(|(c, r)| grid.sample_normal(c, r))
            .collect();
    }
    // Where texel `i` of `n` falls among `samples`: the sample before it
    // and the fraction of the way to the next.
    let at = |i: u32, n: u32, samples: u32| {
        let x = i as f64 * f64::from(samples - 1) / f64::from((n - 1).max(1));
        let i0 = (x.floor() as u32).min(samples - 2);
        (i0, (x - f64::from(i0)) as f32)
    };
    let columns: Vec<(u32, f32)> = (0..width).map(|i| at(i, width, grid.columns)).collect();
    (0..height)
        .flat_map(|r| {
            let (r0, fr) = at(r, height, grid.rows);
            let columns = &columns;
            columns.iter().map(move |&(c0, fc)| {
                let n = |c, r| grid.sample_normal(c, r);
                let top = n(c0, r0).lerp(n(c0 + 1, r0), fc);
                let bottom = n(c0, r0 + 1).lerp(n(c0 + 1, r0 + 1), fc);
                top.lerp(bottom, fr).normalize_or(Vec3::Y)
            })
        })
        .collect()
}

/// The heightmap's smooth normals (`grid_normals`) as `Rgba16Float` with
/// a mip chain of renormalized averages, one texel per sample when that
/// fits the device (`grid_normals_size`), and the texture's size, which
/// the shader samples it by.
fn upload_grid_normals(
    device: &wgpu::Device,
    queue: &GpuQueue,
    grid: &TerrainGrid,
) -> (wgpu::TextureView, (u32, u32)) {
    let (width, height) = grid_normals_size(
        (grid.columns, grid.rows),
        device.limits().max_texture_dimension_2d,
    );
    let mut level = grid_normals(grid, (width, height));
    let levels = mipmap::mip_level_count(width, height);
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("weft-terrain-grid-normals"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: levels,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba16Float,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let (mut w, mut h) = (width, height);
    for l in 0..levels {
        let texels: Vec<u16> = level
            .iter()
            .flat_map(|n| [n.x, n.y, n.z, 0.0])
            .map(|v| half::f16::from_f32(v).to_bits())
            .collect();
        write_level(queue, &texture, l, 0, (w, h), bytemuck::cast_slice(&texels));
        let (nw, nh) = ((w / 2).max(1), (h / 2).max(1));
        level = (0..nh)
            .flat_map(|y| (0..nw).map(move |x| (x, y)))
            .map(|(x, y)| {
                let sum: Vec3 = mipmap::taps(x, y, w, h)
                    .iter()
                    .map(|&(sx, sy)| level[(sy * w + sx) as usize])
                    .sum();
                sum.normalize_or(Vec3::Y)
            })
            .collect();
        (w, h) = (nw, nh);
    }
    (
        texture.create_view(&wgpu::TextureViewDescriptor::default()),
        (width, height),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_assets::Heightmap;

    fn grid(columns: u32, rows: u32, f: impl Fn(u32, u32) -> f32) -> TerrainGrid {
        let samples = (0..rows)
            .flat_map(|r| (0..columns).map(move |c| (c, r)))
            .map(|(c, r)| (f(c, r).clamp(0.0, 1.0) * 65535.0).round() as u16)
            .collect();
        let map = Heightmap {
            width: columns,
            depth: rows,
            samples,
        };
        TerrainGrid::new(&map, [(columns - 1) as f32, (rows - 1) as f32], [0.0, 10.0])
    }

    fn geometry(g: TerrainGrid) -> TerrainGeometry {
        let key = GeometryKey {
            heightmap: "h".to_string(),
            extent: [0; 4],
        };
        TerrainGeometry::new(key, g)
    }

    #[test]
    fn a_grid_is_cut_into_chunks_with_neighbours_and_partial_edges() {
        let g = geometry(grid(150, 70, |_, _| 0.0));
        // 149 cells: 64 + 64 + 21; 69 rows: 64 + 5.
        assert_eq!(g.chunks.len(), 6);
        assert_eq!(g.chunks[2].columns, [128, 149]);
        assert_eq!(g.chunks[5].rows, [64, 69]);
        assert_eq!(g.chunks[0].neighbours, [false, true, false, true]);
        assert_eq!(g.chunks[4].neighbours, [true, true, true, false]);
    }

    #[test]
    fn a_planes_levels_are_exact_and_a_bumps_are_not() {
        let plane = geometry(grid(65, 65, |c, r| (c + r) as f32 / 256.0));
        // Planes are exact at every level; only the floor remains.
        for (level, &e) in plane.chunks[0].errors.iter().enumerate().skip(1) {
            assert!(e <= MIN_ERROR * (1 << level) as f32 + 1e-4, "{e}");
        }
        let bump = geometry(grid(
            65,
            65,
            |c, r| {
                if (c, r) == (33, 33) {
                    0.5
                } else {
                    0.0
                }
            },
        ));
        // Level 0 is the grid; every coarser level skips the bump.
        assert_eq!(bump.chunks[0].errors[0], 0.0);
        assert!((bump.chunks[0].errors[1] - 5.0).abs() < 1e-3);
        // Bands run finest-nearest, each below the last.
        let bands = bump.bands(0);
        assert!(bands[0].hi.is_infinite() && bands[TERRAIN_LEVELS - 1].lo == 0.0);
        for k in 1..TERRAIN_LEVELS {
            assert_eq!(bands[k].hi, bands[k - 1].lo);
            assert!(bands[k].hi <= bands[k - 1].hi * LOD_MIN_RATIO);
        }
    }

    #[test]
    fn level_zero_is_the_grids_triangles_and_skirts_hang_on_inner_sides() {
        let g = geometry(grid(130, 65, |c, r| ((c * 7 + r * 13) % 17) as f32 / 40.0));
        let mesh = g.chunk_mesh(0, 0);
        // 65 x 65 samples, two triangles a cell, and one skirt (+x) of 65
        // samples, both windings.
        assert_eq!(mesh.indices.len(), 64 * 64 * 6 + 64 * 12);
        assert_eq!(mesh.vertices.len(), 65 * 65 + 65 * 2);
        // Every surface triangle faces up, and its centroid lies on the
        // grid's surface.
        for tri in mesh.indices[..64 * 64 * 6].chunks(3) {
            let p = <[u32; 3]>::try_from(tri)
                .unwrap()
                .map(|i| Vec3::from(mesh.vertices[i as usize].position));
            let n = (p[1] - p[0]).cross(p[2] - p[0]);
            assert!(n.y > 0.0);
            let centroid = (p[0] + p[1] + p[2]) / 3.0;
            let h = g.grid.height_at(centroid.x, centroid.z);
            assert!((h - centroid.y).abs() < 1e-4, "{h} {centroid}");
        }
        // The skirt drops by `skirt`.
        let lowest = mesh
            .vertices
            .iter()
            .map(|v| v.position[1])
            .fold(f32::INFINITY, f32::min);
        assert!(lowest < -g.skirt + 1e-3 + 0.0);
        // A coarse level keeps the chunk's corners.
        let coarse = g.chunk_mesh(1, 4);
        assert_eq!(coarse.vertices[0].position, mesh.vertices[64].position);
    }

    #[test]
    fn a_grid_too_big_for_a_texture_gets_normals_that_fit_spanning_it() {
        // One texel per sample where that fits; an 8,193-sample side gets
        // the 8,192 a texture can hold, each side on its own.
        assert_eq!(grid_normals_size((8192, 8192), 8192), (8192, 8192));
        assert_eq!(grid_normals_size((8193, 2), 8192), (8192, 2));
        assert_eq!(grid_normals_size((8193, 8193), 8192), (8192, 8192));
        assert_eq!(grid_normals_size((8193, 8193), 16384), (8193, 8193));

        // A slope along x and a bump along z, 9 x 5 samples.
        let g = grid(9, 5, |c, r| {
            0.1 * c as f32 + 0.3 * (r as f32 * 0.8).sin().abs()
        });
        // At the grid's own size, each sample's normal exactly.
        let own = grid_normals(&g, (9, 5));
        for r in 0..5 {
            for c in 0..9 {
                assert_eq!(own[(r * 9 + c) as usize], g.sample_normal(c, r));
            }
        }
        // Fewer texels: the corners are the corner samples', and every
        // texel is a unit normal between the samples around it.
        let fit = grid_normals(&g, (5, 3));
        assert_eq!(fit.len(), 15);
        for (texel, (c, r)) in [(0, (0, 0)), (4, (8, 0)), (10, (0, 4)), (14, (8, 4))] {
            assert!(
                (fit[texel] - g.sample_normal(c, r)).length() < 1e-6,
                "{texel}"
            );
        }
        // Texel (1, 1) sits on sample (2, 2) exactly.
        assert!((fit[6] - g.sample_normal(2, 2)).length() < 1e-6);
        for n in &fit {
            assert!((n.length() - 1.0).abs() < 1e-5);
        }
        // One texel fewer than the samples, as for 8,193: texel 1 of 8
        // falls 1/7 past sample 1, between its normal and sample 2's.
        let near = grid_normals(&g, (8, 5));
        let (a, b) = (g.sample_normal(1, 0), g.sample_normal(2, 0));
        let expected = a.lerp(b, 1.0 / 7.0).normalize();
        assert!(
            (near[1] - expected).length() < 1e-5,
            "{} vs {expected}",
            near[1]
        );
    }
}
