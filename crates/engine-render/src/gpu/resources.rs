use crate::gpu::GpuQueue;
use std::collections::HashMap;
use std::sync::Arc;

use glam::{Mat4, Vec3};

use super::live_cache::LiveCache;
use crate::batch::{draw_bind_group_layout, MaterialUniform, ViewUniform};
use crate::batch::{Aabb, SkinBounds, WorldBounds};
use crate::components::{AlphaMode, MeshKind};
use crate::drawables::Drawable;
use crate::drawables::{DrawableCache, Prepared};
use crate::error::RenderError;
use crate::mesh;
use crate::terrain::TerrainGpu;
use crate::{ibl, mipmap};

/// A mesh's vertex and index buffers, its index count, and its box in its
/// own space, which every pass culls with (ADR-0055); `None` for a mesh
/// with no vertices.
pub(super) type MeshBuffers = (wgpu::Buffer, wgpu::Buffer, u32, Option<Aabb>);

/// A skinned mesh's vertex and index buffers, its index count, and its
/// bounds per joint (ADR-0065), which its `JointPalette` poses into its
/// box each frame.
pub(super) type SkinnedBuffers = (wgpu::Buffer, wgpu::Buffer, u32, Arc<SkinBounds>);

/// Looks up `entity` in `pool`, updating its buffer's contents in place via
/// `queue.write_buffer` when it already exists and is the right size, or
/// creating a fresh buffer+bind-group (mirroring the pre-Phase-6
/// `create_buffer_init`+`create_bind_group` shape exactly) when it doesn't —
/// the mechanism the skinned joint-matrix pool uses (every other per-draw
/// value is in the frame's draw buffers, ADR-0055).
/// A size mismatch is never expected in practice (a skinned entity's joint
/// count is fixed by its skin, which doesn't change frame to frame) but
/// falls back
/// to a fresh allocation rather than risking a `write_buffer` panic.
#[allow(clippy::too_many_arguments)]
fn write_pooled_buffer<'a, K: std::hash::Hash + Eq + Copy>(
    device: &wgpu::Device,
    queue: &GpuQueue,
    layout: &wgpu::BindGroupLayout,
    pool: &'a mut HashMap<K, (wgpu::Buffer, wgpu::BindGroup)>,
    entity: K,
    label: &str,
    contents: &[u8],
    usage: wgpu::BufferUsages,
) -> &'a wgpu::BindGroup {
    let needs_new = match pool.get(&entity) {
        Some((buffer, _)) => buffer.size() != contents.len() as u64,
        None => true,
    };
    if needs_new {
        let buffer = queue.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some(label),
            contents,
            usage: usage | wgpu::BufferUsages::COPY_DST,
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(label),
            layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: buffer.as_entire_binding(),
            }],
        });
        pool.insert(entity, (buffer, bind_group));
    } else {
        let (buffer, _) = pool.get(&entity).unwrap();
        queue.write_buffer(buffer, 0, contents);
    }
    &pool.get(&entity).unwrap().1
}

/// The layouts, sampler and default textures every mesh pass shares.
pub(super) struct SharedResources {
    /// Group 0 of every mesh pipeline (ADR-0055, `draw_bindings.wgsl`):
    /// the view and material uniforms at dynamic offsets `draw_stride`
    /// apart, the frame's model matrices and visible lists.
    pub(super) draw_layout: wgpu::BindGroupLayout,
    pub(super) draw_stride: usize,
    /// A material's textures (group 1), also the UI's glyph atlases'.
    pub(super) texture_layout: wgpu::BindGroupLayout,
    /// A skinned draw's joint matrices (ADR-0015): a per-draw storage
    /// buffer, the skinned pipelines' third bind group.
    pub(super) joint_layout: wgpu::BindGroupLayout,
    /// The material textures' sampler.
    pub(super) sampler: wgpu::Sampler,
    /// Shared 1x1 white view — the "no texture here" default for *any* of
    /// the texture bind group's slots (base color, and since Phase 2,
    /// metallic-roughness too): white is simultaneously a no-op color tint
    /// and a no-op rough/metal multiplier, so one texture covers both.
    pub(super) white_view: wgpu::TextureView,
    /// Shared 1x1 flat-tangent-space-normal view `(128,128,255)` — decodes to
    /// `(0,0,1)`, the "no perturbation" default for the normal-map slot
    /// (Phase 3). Plain white would decode to an out-of-range direction, so
    /// this can't reuse `white_view`.
    pub(super) flat_normal_view: wgpu::TextureView,
    /// The material bind group of an untextured material: `white_view` in
    /// every slot but the normal map's, which is `flat_normal_view`.
    pub(super) white_bind_group: wgpu::BindGroup,
}

impl SharedResources {
    pub(super) fn new(device: &wgpu::Device, queue: &GpuQueue) -> Self {
        let draw_layout = draw_bind_group_layout(device);
        let draw_stride = std::mem::size_of::<ViewUniform>()
            .max(std::mem::size_of::<MaterialUniform>())
            .next_multiple_of(device.limits().min_uniform_buffer_offset_alignment as usize);

        let texture_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("weft-texture-layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                // Metallic-roughness texture (Phase 2) — reuses the
                // same sampler at binding 1, glTF's own base-color and
                // metallic-roughness textures are required to be
                // sampler-compatible, and this engine already has
                // exactly one shared sampler.
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                // Normal map (Phase 3) — reuses the same shared sampler
                // too, same reasoning as binding 2 above.
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                // Emissive texture (ADR-0037) — a slot in this group,
                // not a new group: the skinned pipeline is already at
                // wgpu's default 4. Same shared sampler.
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                // Occlusion map (ADR-0043), R channel, linear. Often
                // the same texture as binding 2 (an ORM/ARM map), in
                // which case it's the same view, not a second upload.
                wgpu::BindGroupLayoutEntry {
                    binding: 5,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });

        let joint_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("weft-joint-layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("weft-sampler"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            address_mode_w: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            // Trilinear, plus 16x anisotropic for surfaces seen at grazing
            // angles (floors, roads). wgpu quietly drops this to 1x on
            // adapters without anisotropic filtering.
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            anisotropy_clamp: 16,
            ..Default::default()
        });
        // Untextured drawables sample a shared 1x1 white texture rather than
        // branching in the shader — white * color reproduces the flat-color
        // look exactly, and white as a rough/metal multiplier is likewise a
        // no-op, so one shader code path covers both cases.
        let white_view = upload_white_texture_view(device, queue);
        let flat_normal_view = upload_flat_normal_view(device, queue);
        let white_bind_group = create_white_texture_bind_group(
            device,
            &texture_layout,
            &sampler,
            &white_view,
            &flat_normal_view,
        );
        Self {
            draw_layout,
            draw_stride,
            texture_layout,
            joint_layout,
            sampler,
            white_view,
            flat_normal_view,
            white_bind_group,
        }
    }
}

/// Every drawable's GPU data, loaded on first use and kept: the built-in
/// meshes, imported meshes and skins, material bind groups, and the
/// skinned meshes' joint buffers.
pub(super) struct AssetCaches {
    cube_buffers: MeshBuffers,
    /// An impostor's card (ADR-0069): four corners whose UVs place them on
    /// the card, at corners of the unit sphere's box, which bounds it.
    impostor_buffers: MeshBuffers,
    plane_buffers: MeshBuffers,
    sphere_buffers: MeshBuffers,
    /// Keyed by (mesh_hash, tangent_hash) — Phase 3 lets a `MeshRef`
    /// reference an independent tangent-data asset, so the bare mesh hash no
    /// longer uniquely identifies the vertex buffer a drawable needs (same
    /// reasoning `texture_cache`/`skin_cache` already apply).
    mesh_cache: LiveCache<(String, Option<String>), MeshBuffers>,
    /// Keyed by every texture slot a material can fill (`MaterialTextures`):
    /// since Phase 2 a material references several independent textures, so
    /// no one hash alone identifies the bind group a drawable needs.
    texture_cache: LiveCache<MaterialTextures, wgpu::BindGroup>,
    /// Keyed by (mesh_hash, skin_hash) — a mesh could in principle be
    /// referenced with different skins, though `engine import` never
    /// produces that today.
    skin_cache: LiveCache<(String, String, Option<String>), SkinnedBuffers>,
    /// A swaying mesh's pieces (ADR-0083), by mesh and pivot: the second
    /// vertex buffer of its swaying pipelines.
    sway_cache: LiveCache<(MeshKind, engine_core::SwayPivot), wgpu::Buffer>,
    /// The skinned meshes' joint matrices, one buffer per entity (Phase 6),
    /// updated in place each frame and evicted at the end of `draw()` once
    /// its entity is gone. Shared by the main, shadow and capture passes,
    /// which all fill it from the same `JointPalette` matrices.
    joint_pool: HashMap<hecs::Entity, (wgpu::Buffer, wgpu::BindGroup)>,
}

impl AssetCaches {
    pub(super) fn new(queue: &GpuQueue) -> Self {
        let cube_buffers = upload_mesh(queue, &mesh::cube());
        let impostor_buffers = upload_mesh(queue, &mesh::impostor_card());
        let plane_buffers = upload_mesh(queue, &mesh::plane());
        let sphere_buffers = upload_mesh(queue, &mesh::sphere());
        Self {
            cube_buffers,
            impostor_buffers,
            plane_buffers,
            sphere_buffers,
            mesh_cache: LiveCache::new(),
            texture_cache: LiveCache::new(),
            skin_cache: LiveCache::new(),
            sway_cache: LiveCache::new(),
            joint_pool: HashMap::new(),
        }
    }

    /// Every drawable's GPU state for this frame (ADR-0055): its buffers,
    /// loaded on first use, its material textures, a skinned mesh's joints,
    /// and its bounds in the world. Loaded once, whatever the number of
    /// views that draw it.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn prepare<'d>(
        &mut self,
        device: &wgpu::Device,
        queue: &GpuQueue,
        shared: &SharedResources,
        terrain: &mut TerrainGpu,
        drawables: impl IntoIterator<Item = &'d Drawable>,
        asset_store: &engine_assets::AssetStore,
    ) -> Result<Vec<Prepared>, RenderError> {
        drawables
            .into_iter()
            .map(|drawable| self.prepare_one(device, queue, shared, terrain, drawable, asset_store))
            .collect()
    }

    /// One drawable's GPU state (`prepare`).
    fn prepare_one(
        &mut self,
        device: &wgpu::Device,
        queue: &GpuQueue,
        shared: &SharedResources,
        terrain: &mut TerrainGpu,
        drawable: &Drawable,
        asset_store: &engine_assets::AssetStore,
    ) -> Result<Prepared, RenderError> {
        if let Some(chunk) = &drawable.terrain {
            // A terrain's chunk (ADR-0070): its own mesh and textures.
            let textures = terrain.material(
                chunk,
                device,
                queue,
                asset_store,
                &shared.sampler,
                &shared.white_view,
                &shared.flat_normal_view,
            )?;
            let (vertex, index, count, bounds) =
                terrain.chunk_buffers(chunk, drawable.level, queue);
            let model = drawable.transform.to_matrix();
            return Ok(Prepared {
                model,
                vertex,
                index,
                count,
                textures,
                joints: None,
                bounds: bounds.map(|b| b.to_world(model)),
                placements: None,
                sway: None,
            });
        }
        let textures = material_bind_group(
            drawable,
            &mut self.texture_cache,
            device,
            queue,
            asset_store,
            &shared.texture_layout,
            &shared.sampler,
            &shared.white_view,
            &shared.flat_normal_view,
            &shared.white_bind_group,
        )?;
        let (vertex, index, count, bounds, joints) =
            self.mesh_buffers_for(device, queue, &shared.joint_layout, drawable, asset_store)?;
        // A swaying mesh (ADR-0082) is culled by its box grown by the
        // most the strongest wind moves it, whatever the wind is now: it
        // never leans out of what a view tests.
        let bounds = bounds.map(|b| match &drawable.sway {
            Some(s) => {
                let reach = Vec3::splat(s.pad(b.min, b.max));
                Aabb {
                    min: b.min - reach,
                    max: b.max + reach,
                }
            }
            None => b,
        });
        // Its pieces (ADR-0083), for the detail motion.
        let sway = self.sway_buffer(queue, drawable, asset_store)?;
        let model = drawable.transform.to_matrix();
        let (bounds, placements) = match &drawable.cluster {
            // A scatter cell (ADR-0078): each placement's, and the box
            // around them all.
            Some(cluster) => match bounds {
                Some(b) => {
                    let each = placement_bounds(b, &cluster.data.models);
                    (cluster_bounds(&each), Some(each))
                }
                None => (None, None),
            },
            None => (bounds.map(|b| b.to_world(model)), None),
        };
        Ok(Prepared {
            model,
            vertex,
            index,
            count,
            textures,
            joints,
            bounds,
            placements,
            sway,
        })
    }

    /// A swaying mesh's second vertex buffer (ADR-0083): each vertex's
    /// reach and its piece's phase and amplitude (`sway::sway_vertices`),
    /// found on first use from the mesh and kept by mesh and pivot. `None`
    /// for a drawable without a `Sway`, and for an impostor's card, which
    /// has no pieces (a skinned mesh can't sway).
    fn sway_buffer(
        &mut self,
        queue: &GpuQueue,
        drawable: &Drawable,
        asset_store: &engine_assets::AssetStore,
    ) -> Result<Option<wgpu::Buffer>, RenderError> {
        let Some(key) = sway_key(drawable) else {
            return Ok(None);
        };
        if let Some(buffer) = self.sway_cache.get(&key) {
            return Ok(Some(buffer.clone()));
        }
        let (positions, indices) = match &drawable.mesh {
            MeshKind::Asset(hash) => {
                let data = engine_assets::mesh::decode(&asset_store.get(hash)?)?;
                (data.positions, data.indices)
            }
            builtin => {
                let data = match builtin {
                    MeshKind::Cube => mesh::cube(),
                    MeshKind::Plane => mesh::plane(),
                    _ => mesh::sphere(),
                };
                (
                    data.vertices.iter().map(|v| v.position).collect(),
                    data.indices,
                )
            }
        };
        let data = crate::sway::sway_vertices(&positions, &indices, key.1);
        let buffer = queue.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("weft-mesh-sway"),
            contents: bytemuck::cast_slice(&data),
            usage: wgpu::BufferUsages::VERTEX,
        });
        self.sway_cache.insert(key, buffer.clone());
        Ok(Some(buffer))
    }

    /// Fills in the GPU state of every drawable in `cache` that has none
    /// (ADR-0058): those new or changed since the last frame. Then drops
    /// what nothing draws any more, if the caches hold too much of it
    /// (ADR-0132). `cache` may have numbered some of that (`ids`), so every
    /// drawable is then prepared again, in order, from what was kept.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn prepare_cached(
        &mut self,
        device: &wgpu::Device,
        queue: &GpuQueue,
        shared: &SharedResources,
        terrain: &mut TerrainGpu,
        cache: &mut DrawableCache,
        asset_store: &engine_assets::AssetStore,
    ) -> Result<(), RenderError> {
        // Only the drawables that may lack it (ADR-0077).
        let candidates: Vec<usize> = match cache.unprepared.take() {
            Some(unprepared) => unprepared.into_iter().map(|i| i as usize).collect(),
            None => (0..cache.drawables.len()).collect(),
        };
        for i in candidates {
            if cache.prepared[i].is_none() {
                cache.prepared[i] = Some(self.prepare_one(
                    device,
                    queue,
                    shared,
                    terrain,
                    &cache.drawables[i],
                    asset_store,
                )?);
            }
        }
        if self.trim(&cache.drawables) {
            cache.forget_prepared();
            for i in 0..cache.drawables.len() {
                cache.prepared[i] = Some(self.prepare_one(
                    device,
                    queue,
                    shared,
                    terrain,
                    &cache.drawables[i],
                    asset_store,
                )?);
            }
        }
        cache.unprepared = Some(Vec::new());
        Ok(())
    }

    /// Drops meshes and textures none of `drawables` uses, if there are too
    /// many of them (`LiveCache::trim`), and returns whether it did.
    fn trim(&mut self, drawables: &[Drawable]) -> bool {
        let mut dropped = self.texture_cache.trim(|| {
            drawables
                .iter()
                .filter(|d| d.terrain.is_none())
                .map(MaterialTextures::of)
        });
        dropped |= self
            .mesh_cache
            .trim(|| drawables.iter().filter_map(mesh_key));
        dropped |= self
            .skin_cache
            .trim(|| drawables.iter().filter_map(skin_key));
        dropped |= self
            .sway_cache
            .trim(|| drawables.iter().filter_map(sway_key));
        dropped
    }

    /// Drops the joint buffers of entities no longer in `drawables`
    /// (Phase 6): an entity despawned since the last frame shouldn't keep
    /// its GPU buffer alive forever.
    pub(super) fn forget_unused_joints(&mut self, drawables: &[Drawable]) {
        let live: std::collections::HashSet<hecs::Entity> = drawables
            .iter()
            .filter(|d| live_skinned(d))
            .map(|d| d.entity)
            .collect();
        self.joint_pool.retain(|e, _| live.contains(e));
    }

    /// A drawable's vertex and index buffers, index count and bounds in its
    /// own space (`MeshBuffers`), loading its mesh on first use, plus a
    /// skinned mesh's joint matrices, written into the entity's pooled
    /// joint buffer.
    #[allow(clippy::type_complexity)]
    fn mesh_buffers_for(
        &mut self,
        device: &wgpu::Device,
        queue: &GpuQueue,
        joint_layout: &wgpu::BindGroupLayout,
        drawable: &Drawable,
        asset_store: &engine_assets::AssetStore,
    ) -> Result<
        (
            wgpu::Buffer,
            wgpu::Buffer,
            u32,
            Option<Aabb>,
            Option<wgpu::BindGroup>,
        ),
        RenderError,
    > {
        Ok(
            match (&drawable.mesh, &drawable.skin, &drawable.joint_matrices) {
                (MeshKind::Asset(mesh_hash), Some(skin_hash), Some(matrices)) => {
                    let key = (
                        mesh_hash.clone(),
                        skin_hash.clone(),
                        drawable.tangent.clone(),
                    );
                    if self.skin_cache.get(&key).is_none() {
                        let buffers = load_skinned_mesh_buffers(
                            &key.0,
                            &key.1,
                            key.2.as_deref(),
                            queue,
                            asset_store,
                        )?;
                        self.skin_cache.insert(key.clone(), buffers);
                    }
                    let (vb, ib, count, skin_bounds) = self.skin_cache.get(&key).unwrap().clone();
                    // The box this pose fills (ADR-0065), or none (never
                    // culled) when the bound can't hold.
                    let bounds = skin_bounds.posed(matrices);
                    // Shared with the main pass (Phase 6): both fill
                    // the same entity's slot from the identical
                    // `matrices`, so whichever runs first creates it
                    // and the other rewrites it.
                    let joints = write_pooled_buffer(
                        device,
                        queue,
                        joint_layout,
                        &mut self.joint_pool,
                        drawable.entity,
                        "weft-joint-matrices",
                        bytemuck::cast_slice(matrices.as_slice()),
                        wgpu::BufferUsages::STORAGE,
                    )
                    .clone();
                    (vb, ib, count, bounds, Some(joints))
                }
                (_, _, _) if drawable.impostor.is_some() => {
                    let (vb, ib, count, bounds) = self.impostor_buffers.clone();
                    (vb, ib, count, bounds, None)
                }
                (mesh, _, _) => {
                    let (vb, ib, count, bounds) = match mesh {
                        MeshKind::Cube => self.cube_buffers.clone(),
                        MeshKind::Plane => self.plane_buffers.clone(),
                        MeshKind::Sphere => self.sphere_buffers.clone(),
                        MeshKind::Asset(hash) => {
                            let key = (hash.clone(), drawable.tangent.clone());
                            if self.mesh_cache.get(&key).is_none() {
                                let buffers = load_mesh_buffers(
                                    hash,
                                    drawable.tangent.as_deref(),
                                    queue,
                                    asset_store,
                                )?;
                                self.mesh_cache.insert(key.clone(), buffers);
                            }
                            self.mesh_cache.get(&key).unwrap().clone()
                        }
                    };
                    (vb, ib, count, bounds, None)
                }
            },
        )
    }
}

/// What `drawable`'s mesh is cached by, if it's an imported one.
fn mesh_key(drawable: &Drawable) -> Option<(String, Option<String>)> {
    match &drawable.mesh {
        MeshKind::Asset(hash) => Some((hash.clone(), drawable.tangent.clone())),
        _ => None,
    }
}

/// What `drawable`'s skinned mesh is cached by, if it's one.
fn skin_key(drawable: &Drawable) -> Option<(String, String, Option<String>)> {
    match (&drawable.mesh, &drawable.skin) {
        (MeshKind::Asset(mesh), Some(skin)) => {
            Some((mesh.clone(), skin.clone(), drawable.tangent.clone()))
        }
        _ => None,
    }
}

/// What `drawable`'s pieces are cached by, if it sways and has any.
fn sway_key(drawable: &Drawable) -> Option<(MeshKind, engine_core::SwayPivot)> {
    if drawable.impostor.is_some() || drawable.skin.is_some() {
        return None;
    }
    let sway = drawable.sway.as_ref()?;
    Some((drawable.mesh.clone(), sway.sway.pivot))
}

/// Each scatter placement's bounds in the world (ADR-0078): the mesh's
/// box at the placement's model, as an entity there would have.
pub(crate) fn placement_bounds(mesh: Aabb, models: &[[[f32; 4]; 4]]) -> Arc<[WorldBounds]> {
    models
        .iter()
        .map(|m| mesh.to_world(Mat4::from_cols_array_2d(m)))
        .collect()
}

/// The bounds around every one of `each`: a box, and the sphere around it.
/// `None` when one isn't finite.
pub(crate) fn cluster_bounds(each: &[WorldBounds]) -> Option<WorldBounds> {
    let (mut min, mut max) = (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY));
    for world in each {
        min = min.min(world.center - world.extents);
        max = max.max(world.center + world.extents);
    }
    let all = Aabb { min, max };
    (min.is_finite() && max.is_finite()).then(|| WorldBounds {
        sphere: all.sphere(),
        center: (min + max) * 0.5,
        extents: (max - min) * 0.5,
    })
}

pub(super) fn upload_mesh(queue: &GpuQueue, data: &mesh::MeshData) -> MeshBuffers {
    let vertex_buffer = queue.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("weft-mesh-vertices"),
        contents: bytemuck::cast_slice(&data.vertices),
        usage: wgpu::BufferUsages::VERTEX,
    });
    let index_buffer = queue.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("weft-mesh-indices"),
        contents: bytemuck::cast_slice(&data.indices),
        usage: wgpu::BufferUsages::INDEX,
    });
    let bounds = Aabb::around(data.vertices.iter().map(|v| Vec3::from(v.position)));
    (
        vertex_buffer,
        index_buffer,
        data.indices.len() as u32,
        bounds,
    )
}

fn load_mesh_buffers(
    hash: &str,
    tangent_hash: Option<&str>,
    queue: &GpuQueue,
    store: &engine_assets::AssetStore,
) -> Result<MeshBuffers, RenderError> {
    let bytes = store.get(hash)?;
    let mesh_data = engine_assets::mesh::decode(&bytes)?;
    let tangent_data = match tangent_hash {
        Some(h) => Some(engine_assets::tangent::decode(&store.get(h)?)?),
        None => None,
    };
    let render_mesh = mesh::from_asset(&mesh_data, tangent_data.as_ref())?;
    Ok(upload_mesh(queue, &render_mesh))
}

fn upload_skinned_mesh(queue: &GpuQueue, data: &mesh::SkinnedMeshData) -> SkinnedBuffers {
    let vertex_buffer = queue.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("weft-skinned-mesh-vertices"),
        contents: bytemuck::cast_slice(&data.vertices),
        usage: wgpu::BufferUsages::VERTEX,
    });
    let index_buffer = queue.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("weft-skinned-mesh-indices"),
        contents: bytemuck::cast_slice(&data.indices),
        usage: wgpu::BufferUsages::INDEX,
    });
    let bounds = SkinBounds::new(
        data.vertices
            .iter()
            .map(|v| (v.position, v.joints, v.weights)),
    );
    (
        vertex_buffer,
        index_buffer,
        data.indices.len() as u32,
        Arc::new(bounds),
    )
}

fn load_skinned_mesh_buffers(
    mesh_hash: &str,
    skin_hash: &str,
    tangent_hash: Option<&str>,
    queue: &GpuQueue,
    store: &engine_assets::AssetStore,
) -> Result<SkinnedBuffers, RenderError> {
    let mesh_bytes = store.get(mesh_hash)?;
    let mesh_data = engine_assets::mesh::decode(&mesh_bytes)?;
    let skin_bytes = store.get(skin_hash)?;
    let skin_data = engine_assets::skin::decode(&skin_bytes)?;
    let tangent_data = match tangent_hash {
        Some(h) => Some(engine_assets::tangent::decode(&store.get(h)?)?),
        None => None,
    };
    let skinned_mesh = mesh::from_skinned_asset(&mesh_data, &skin_data, tangent_data.as_ref())?;
    Ok(upload_skinned_mesh(queue, &skinned_mesh))
}

/// Every texture slot a material can fill, by content hash — the
/// `texture_cache` key, so two materials share a bind group only when all
/// of their textures match. All `None` bypasses the cache entirely (the
/// shared `white_bind_group`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct MaterialTextures {
    base_color: Option<String>,
    metallic_roughness: Option<String>,
    normal: Option<String>,
    /// ADR-0037.
    emissive: Option<String>,
    /// ADR-0043. May equal `metallic_roughness` (an ORM map), which
    /// `load_texture_bind_group` uploads once for both slots.
    occlusion: Option<String>,
    /// A cutout's `alpha_cutoff` as `f32` bits (ADR-0048), when it has a
    /// base color texture: its mips then keep their alpha coverage at that
    /// cutoff, so the same image under a different cutoff, or not as a
    /// cutout, is a different upload. `None` otherwise.
    coverage_cutoff: Option<u32>,
}

impl MaterialTextures {
    /// What `drawable`'s material reads.
    fn of(drawable: &Drawable) -> Self {
        Self {
            base_color: drawable.texture.clone(),
            metallic_roughness: drawable.metallic_roughness_texture.clone(),
            normal: drawable.normal_texture.clone(),
            emissive: drawable.emissive_texture.clone(),
            occlusion: drawable.occlusion_texture.clone(),
            // An impostor's alpha is a coverage to average, not a cutout's
            // (ADR-0069).
            coverage_cutoff: match (drawable.alpha_mode, &drawable.texture) {
                (AlphaMode::Mask, Some(_)) if drawable.impostor.is_none() => {
                    Some(drawable.alpha_cutoff.to_bits())
                }
                _ => None,
            },
        }
    }

    fn is_untextured(&self) -> bool {
        self.base_color.is_none()
            && self.metallic_roughness.is_none()
            && self.normal.is_none()
            && self.emissive.is_none()
            && self.occlusion.is_none()
    }
}

/// Uploads `rgba` with its full mip chain (see `mipmap.rs`). `kind` picks
/// both the texture format and how levels are averaged: base-color
/// textures are sRGB (sampled through an sRGB view, and averaged in linear
/// light), while the metallic-roughness and normal textures hold raw
/// linear data per the glTF spec — sampling those through an sRGB view
/// would silently skew every roughness/metallic value or normal.
///
/// `coverage_cutoff` (ADR-0048) rescales each mip's alpha to keep level 0's
/// coverage at that cutoff (`mipmap::preserve_alpha_coverage`), for a
/// cutout's base color.
fn upload_rgba_texture(
    device: &wgpu::Device,
    queue: &GpuQueue,
    rgba: &image::RgbaImage,
    kind: mipmap::TextureKind,
    coverage_cutoff: Option<f32>,
) -> wgpu::TextureView {
    let mut chain = mipmap::rgba8_chain(rgba, kind);
    if let Some(cutoff) = coverage_cutoff {
        mipmap::preserve_alpha_coverage(&mut chain, cutoff);
    }
    upload_rgba_chain(device, queue, &chain, kind)
}

fn upload_rgba_chain(
    device: &wgpu::Device,
    queue: &GpuQueue,
    chain: &[image::RgbaImage],
    kind: mipmap::TextureKind,
) -> wgpu::TextureView {
    let levels: Vec<(u32, u32, &[u8])> = chain
        .iter()
        .map(|level| (level.width(), level.height(), level.as_raw().as_slice()))
        .collect();
    upload_mip_chain(device, queue, "weft-texture", rgba_format(kind), &levels)
}

/// The uncompressed format `kind` is sampled in.
pub(crate) fn rgba_format(kind: mipmap::TextureKind) -> wgpu::TextureFormat {
    match kind {
        mipmap::TextureKind::SrgbColor => wgpu::TextureFormat::Rgba8UnormSrgb,
        mipmap::TextureKind::Linear | mipmap::TextureKind::Normal => {
            wgpu::TextureFormat::Rgba8Unorm
        }
    }
}

/// The BC7 format `kind` is sampled in.
pub(crate) fn bc7_format(kind: mipmap::TextureKind) -> wgpu::TextureFormat {
    match kind {
        mipmap::TextureKind::SrgbColor => wgpu::TextureFormat::Bc7RgbaUnormSrgb,
        mipmap::TextureKind::Linear | mipmap::TextureKind::Normal => {
            wgpu::TextureFormat::Bc7RgbaUnorm
        }
    }
}

/// Uploads a compressed texture (ADR-0106) with the mips it's stored with:
/// its blocks as they are, or decoded where they can't be.
fn upload_compressed_texture(
    device: &wgpu::Device,
    queue: &GpuQueue,
    texture: &engine_assets::CompressedTexture,
) -> wgpu::TextureView {
    if !queue.block_compression() {
        let chain: Vec<_> = texture.levels().map(|level| level.decode()).collect();
        return upload_rgba_chain(device, queue, &chain, texture.kind());
    }
    let levels: Vec<(u32, u32, &[u8])> = texture
        .levels()
        .map(|level| (level.width, level.height, level.blocks))
        .collect();
    let format = bc7_format(texture.kind());
    upload_mip_chain(device, queue, "weft-texture", format, &levels)
}

/// How a `width`×`height` level of `format`, tightly packed, is laid out,
/// and the size it's copied at: whole blocks, for a compressed format.
pub(crate) fn level_layout(
    format: wgpu::TextureFormat,
    width: u32,
    height: u32,
) -> (wgpu::TexelCopyBufferLayout, wgpu::Extent3d) {
    let (w, h) = format.block_dimensions();
    let block_bytes = format.block_copy_size(None).expect("a color format");
    let (columns, rows) = (width.div_ceil(w), height.div_ceil(h));
    (
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(columns * block_bytes),
            rows_per_image: Some(rows),
        },
        wgpu::Extent3d {
            width: columns * w,
            height: rows * h,
            depth_or_array_layers: 1,
        },
    )
}

/// Creates a texture holding every level in `levels` (level 0 first, each
/// tightly packed, in rows of `format`'s blocks if it has them) and returns a view of all of them.
fn upload_mip_chain(
    device: &wgpu::Device,
    queue: &GpuQueue,
    label: &str,
    format: wgpu::TextureFormat,
    levels: &[(u32, u32, &[u8])],
) -> wgpu::TextureView {
    let (width, height, _) = levels[0];
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: levels.len() as u32,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    for (mip_level, &(w, h, bytes)) in levels.iter().enumerate() {
        let (layout, size) = level_layout(format, w, h);
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: mip_level as u32,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            bytes,
            layout,
            size,
        );
    }
    texture.create_view(&wgpu::TextureViewDescriptor::default())
}

/// Writes every mip level in `levels` (level 0 first) of a square array
/// texture whose level 0 is `size` texels on a side: `layers` layers from
/// `first_layer` on, each level tightly packed at `texel_bytes` a texel.
/// The cubes (ADR-0054 and the IBL's) are six layers each.
pub(super) fn write_square_mips<'a>(
    queue: &GpuQueue,
    texture: &wgpu::Texture,
    size: u32,
    texel_bytes: u32,
    first_layer: u32,
    layers: u32,
    levels: impl IntoIterator<Item = &'a [u8]>,
) {
    for (level, bytes) in levels.into_iter().enumerate() {
        let size = size >> level;
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: level as u32,
                origin: wgpu::Origin3d {
                    x: 0,
                    y: 0,
                    z: first_layer,
                },
                aspect: wgpu::TextureAspect::All,
            },
            bytes,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(texel_bytes * size),
                rows_per_image: Some(size),
            },
            wgpu::Extent3d {
                width: size,
                height: size,
                depth_or_array_layers: layers,
            },
        );
    }
}

/// Uploads a decoded environment map as an `Rgb9e5Ufloat` texture with a
/// full mip chain — the stored texels are already in that packing, so
/// level 0 goes up as-is. The format is filterable and sampleable in
/// WebGPU core, at 4 bytes a texel.
pub(super) fn upload_environment_map(
    device: &wgpu::Device,
    queue: &GpuQueue,
    map: &engine_assets::environment_map::EnvironmentMap,
) -> wgpu::TextureView {
    let chain = mipmap::rgb9e5_chain(&map.texels, map.width, map.height);
    let levels: Vec<(u32, u32, &[u8])> = chain
        .iter()
        .enumerate()
        .map(|(level, texels)| {
            (
                (map.width >> level).max(1),
                (map.height >> level).max(1),
                bytemuck::cast_slice(texels),
            )
        })
        .collect();
    upload_mip_chain(
        device,
        queue,
        "weft-environment-map",
        wgpu::TextureFormat::Rgb9e5Ufloat,
        &levels,
    )
}

/// Uploads the split-sum BRDF LUT (`ibl::brdf_lut`) as `Rg16Float`, which
/// is filterable in WebGPU core. No mips: it's always sampled at LOD 0.
pub(super) fn upload_brdf_lut(device: &wgpu::Device, queue: &GpuQueue) -> wgpu::TextureView {
    let lut = ibl::brdf_lut();
    let size = ibl::BRDF_LUT_SIZE;
    let extent = wgpu::Extent3d {
        width: size,
        height: size,
        depth_or_array_layers: 1,
    };
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("weft-brdf-lut"),
        size: extent,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rg16Float,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    queue.write_texture(
        texture.as_image_copy(),
        bytemuck::cast_slice(lut),
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(4 * size),
            rows_per_image: Some(size),
        },
        extent,
    );
    texture.create_view(&wgpu::TextureViewDescriptor::default())
}

/// A 1x1 white view — simultaneously a no-op color tint and a no-op
/// rough/metal multiplier, so it serves as the shared default for every
/// slot in the material texture layout. Uploaded once and retained in
/// `SharedResources::white_view` rather than rebuilt per
/// bind group.
pub(super) fn upload_white_texture_view(
    device: &wgpu::Device,
    queue: &GpuQueue,
) -> wgpu::TextureView {
    let white = image::RgbaImage::from_pixel(1, 1, image::Rgba([255, 255, 255, 255]));
    upload_rgba_texture(device, queue, &white, mipmap::TextureKind::SrgbColor, None)
}

/// A 1x1 flat tangent-space-normal view `(128,128,255)` — decodes to
/// `(0,0,1)`, the "no perturbation" default for the normal-map slot (Phase
/// 3). Linear, not sRGB — its channels are packed directions, not color,
/// same reasoning as the metallic-roughness texture's `load_rgba_view`
/// call below.
pub(super) fn upload_flat_normal_view(
    device: &wgpu::Device,
    queue: &GpuQueue,
) -> wgpu::TextureView {
    let flat = image::RgbaImage::from_pixel(1, 1, image::Rgba([128, 128, 255, 255]));
    upload_rgba_texture(device, queue, &flat, mipmap::TextureKind::Normal, None)
}

pub(super) fn create_white_texture_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    sampler: &wgpu::Sampler,
    white_view: &wgpu::TextureView,
    flat_normal_view: &wgpu::TextureView,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("weft-white-texture-bind-group"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(white_view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::TextureView(white_view),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: wgpu::BindingResource::TextureView(flat_normal_view),
            },
            wgpu::BindGroupEntry {
                binding: 4,
                resource: wgpu::BindingResource::TextureView(white_view),
            },
            // No occlusion (ADR-0043): white's R channel is 1, and the
            // uniform's effective strength is 0 anyway.
            wgpu::BindGroupEntry {
                binding: 5,
                resource: wgpu::BindingResource::TextureView(white_view),
            },
        ],
    })
}

/// Loads and uploads one imported texture asset by content hash. `kind`
/// selects the color space and mip filtering (see `upload_rgba_texture`).
pub(super) fn load_rgba_view(
    hash: &str,
    device: &wgpu::Device,
    queue: &GpuQueue,
    store: &engine_assets::AssetStore,
    kind: mipmap::TextureKind,
    coverage_cutoff: Option<f32>,
) -> Result<wgpu::TextureView, RenderError> {
    let bytes = store.get(hash)?;
    // Compressed, its mips come with it, a cutout's already keeping their
    // coverage at the cutoff it was imported with (ADR-0106).
    if let Some(texture) = engine_assets::CompressedTexture::from_bytes(&bytes) {
        let texture = texture?;
        RenderError::check_texture_use(hash, &texture, kind)?;
        RenderError::check_texture_size(device, "texture", hash, texture.dimensions())?;
        return Ok(upload_compressed_texture(device, queue, &texture));
    }
    // A PNG or a JPEG, whichever import stored (ADR-0066).
    let rgba = engine_assets::decode_texture(&bytes, hash)?;
    RenderError::check_texture_size(device, "texture", hash, rgba.dimensions())?;
    Ok(upload_rgba_texture(
        device,
        queue,
        &rgba,
        kind,
        coverage_cutoff,
    ))
}

#[allow(clippy::too_many_arguments)]
fn load_texture_bind_group(
    textures: &MaterialTextures,
    device: &wgpu::Device,
    queue: &GpuQueue,
    store: &engine_assets::AssetStore,
    layout: &wgpu::BindGroupLayout,
    sampler: &wgpu::Sampler,
    white_view: &wgpu::TextureView,
    flat_normal_view: &wgpu::TextureView,
) -> Result<wgpu::BindGroup, RenderError> {
    let view = |hash: &Option<String>, kind, fallback: &wgpu::TextureView| match hash {
        Some(hash) => load_rgba_view(hash, device, queue, store, kind, None),
        None => Ok(fallback.clone()),
    };
    // A cutout's base color keeps its alpha coverage down the mip chain
    // (ADR-0048).
    let color_view = match &textures.base_color {
        Some(hash) => load_rgba_view(
            hash,
            device,
            queue,
            store,
            mipmap::TextureKind::SrgbColor,
            textures.coverage_cutoff.map(f32::from_bits),
        )?,
        None => white_view.clone(),
    };
    let mr_view = view(
        &textures.metallic_roughness,
        mipmap::TextureKind::Linear,
        white_view,
    )?;
    let normal_view = view(
        &textures.normal,
        mipmap::TextureKind::Normal,
        flat_normal_view,
    )?;
    // Emissive maps are color, sRGB-encoded like base color (glTF's
    // `emissiveTexture`). White is the no-op multiplier.
    let emissive_view = view(
        &textures.emissive,
        mipmap::TextureKind::SrgbColor,
        white_view,
    )?;
    // Occlusion (ADR-0043): linear, R channel. An ORM/ARM map (Poly Haven,
    // most glTF exporters) is the metallic-roughness texture as well; reuse
    // that view instead of decoding and uploading the same image twice.
    let occlusion_view = match &textures.occlusion {
        Some(hash) if textures.metallic_roughness.as_ref() == Some(hash) => mr_view.clone(),
        hash => view(hash, mipmap::TextureKind::Linear, white_view)?,
    };
    Ok(device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("weft-imported-texture-bind-group"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&color_view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::TextureView(&mr_view),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: wgpu::BindingResource::TextureView(&normal_view),
            },
            wgpu::BindGroupEntry {
                binding: 4,
                resource: wgpu::BindingResource::TextureView(&emissive_view),
            },
            wgpu::BindGroupEntry {
                binding: 5,
                resource: wgpu::BindingResource::TextureView(&occlusion_view),
            },
        ],
    }))
}

/// `drawable`'s material bind group (group 1), from `cache` or loaded and
/// cached: the shared white one for an untextured material. Shared by the
/// main pass and the shadow pass's cutouts (ADR-0048).
#[allow(clippy::too_many_arguments)]
pub(super) fn material_bind_group(
    drawable: &Drawable,
    cache: &mut LiveCache<MaterialTextures, wgpu::BindGroup>,
    device: &wgpu::Device,
    queue: &GpuQueue,
    store: &engine_assets::AssetStore,
    layout: &wgpu::BindGroupLayout,
    sampler: &wgpu::Sampler,
    white_view: &wgpu::TextureView,
    flat_normal_view: &wgpu::TextureView,
    white_bind_group: &wgpu::BindGroup,
) -> Result<wgpu::BindGroup, RenderError> {
    let key = MaterialTextures::of(drawable);
    if key.is_untextured() {
        return Ok(white_bind_group.clone());
    }
    if let Some(bind_group) = cache.get(&key) {
        return Ok(bind_group.clone());
    }
    let bind_group = load_texture_bind_group(
        &key,
        device,
        queue,
        store,
        layout,
        sampler,
        white_view,
        flat_normal_view,
    )?;
    cache.insert(key, bind_group.clone());
    Ok(bind_group)
}

/// Maps `buffer` after the work that fills it has been submitted, waits,
/// and copies its contents out.
pub(super) fn map_readback(
    device: &wgpu::Device,
    buffer: &wgpu::Buffer,
) -> Result<Vec<u8>, RenderError> {
    let slice = buffer.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |result| {
        let _ = tx.send(result);
    });
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .map_err(|e| RenderError::ReadbackFailed(e.to_string()))?;
    rx.recv()
        .map_err(|e| RenderError::ReadbackFailed(e.to_string()))?
        .map_err(|e| RenderError::ReadbackFailed(e.to_string()))?;
    let bytes = slice
        .get_mapped_range()
        .map_err(|e| RenderError::ReadbackFailed(e.to_string()))?
        .to_vec();
    buffer.unmap();
    Ok(bytes)
}

/// Six captured `Rgba16Float` faces of `size`² (ADR-0054) as a cube level
/// in the cube's own texel layout: each face is rendered as a right-handed
/// view (`capture_face_view_proj`), mirrored left to right against it.
pub(super) fn read_capture(bytes: &[u8], size: u32) -> ibl::CubeLevel<4> {
    let size_us = size as usize;
    let mut texels = Vec::with_capacity(6 * size_us * size_us);
    for face in 0..6 {
        for y in 0..size_us {
            for x in 0..size_us {
                let at = 8 * ((face * size_us + y) * size_us + (size_us - 1 - x));
                texels.push(std::array::from_fn(|c| {
                    let bits = u16::from_le_bytes([bytes[at + 2 * c], bytes[at + 2 * c + 1]]);
                    half::f16::from_bits(bits).to_f32()
                }));
            }
        }
    }
    ibl::CubeLevel { size, texels }
}

/// Pixels on their way back to the CPU: `copy_out` records the copy,
/// `read` waits for it once the encoder is submitted.
pub(super) struct Readback {
    buffer: wgpu::Buffer,
    width: u32,
    height: u32,
    padded_bytes_per_row: u32,
}

/// Records a copy of `texture` (`width`x`height`, 4 bytes a texel) into a
/// readback buffer through `encoder`.
pub(super) fn copy_out(
    device: &wgpu::Device,
    encoder: &mut wgpu::CommandEncoder,
    texture: &wgpu::Texture,
    width: u32,
    height: u32,
) -> Readback {
    let unpadded_bytes_per_row = width * 4;
    let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let padded_bytes_per_row = unpadded_bytes_per_row.div_ceil(align) * align;

    let output_buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("weft-readback-buffer"),
        size: (padded_bytes_per_row * height) as wgpu::BufferAddress,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &output_buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded_bytes_per_row),
                rows_per_image: Some(height),
            },
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );

    Readback {
        buffer: output_buffer,
        width,
        height,
        padded_bytes_per_row,
    }
}

impl Readback {
    /// Waits for the submitted copy and returns the pixels.
    pub(super) fn read(self, device: &wgpu::Device) -> Result<image::RgbaImage, RenderError> {
        let Readback {
            buffer,
            width,
            height,
            padded_bytes_per_row,
        } = self;
        let unpadded_bytes_per_row = width * 4;
        let padded = map_readback(device, &buffer)?;
        let mut pixels = Vec::with_capacity((width * height * 4) as usize);
        for row in 0..height {
            let start = (row * padded_bytes_per_row) as usize;
            let end = start + unpadded_bytes_per_row as usize;
            pixels.extend_from_slice(&padded[start..end]);
        }

        image::RgbaImage::from_raw(width, height, pixels)
            .ok_or_else(|| RenderError::ReadbackFailed("pixel buffer size mismatch".to_string()))
    }
}

/// Whether a drawable draws skinned, holding a joint buffer in the pool.
pub(super) fn live_skinned(d: &Drawable) -> bool {
    matches!(
        (&d.mesh, &d.skin, &d.joint_matrices),
        (MeshKind::Asset(_), Some(_), Some(_))
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn textures(
        mr: Option<&str>,
        normal: Option<&str>,
        emissive: Option<&str>,
    ) -> MaterialTextures {
        MaterialTextures {
            base_color: Some("base-color-hash".to_string()),
            metallic_roughness: mr.map(str::to_string),
            normal: normal.map(str::to_string),
            emissive: emissive.map(str::to_string),
            occlusion: None,
            coverage_cutoff: None,
        }
    }

    /// Materials sharing a base-color hash but differing in any other
    /// texture must key distinctly in `texture_cache` — otherwise the
    /// second material's draw would silently reuse the first's bind group
    /// and render with the wrong metallic-roughness, normal, or emissive
    /// map (Phase 2 / ADR-0019, ADR-0037).
    #[test]
    fn texture_cache_key_distinguishes_every_texture_slot() {
        assert_ne!(
            textures(Some("mr-a"), None, None),
            textures(Some("mr-b"), None, None)
        );
        assert_ne!(
            textures(None, Some("normal-a"), None),
            textures(None, Some("normal-b"), None)
        );
        assert_ne!(
            textures(None, None, Some("emissive-a")),
            textures(None, None, Some("emissive-b"))
        );
        assert_ne!(
            textures(None, None, None),
            textures(None, None, Some("emissive-a"))
        );
        // ADR-0043: an ARM map used for roughness alone and the same map
        // used for occlusion too are different bind groups.
        assert_ne!(
            textures(Some("arm"), None, None),
            MaterialTextures {
                occlusion: Some("arm".to_string()),
                ..textures(Some("arm"), None, None)
            }
        );
        // ADR-0048: a cutout's base color has coverage-preserving mips, so
        // the same image as a cutout, or under another cutoff, is another
        // upload.
        let cutout = |cutoff: f32| MaterialTextures {
            coverage_cutoff: Some(cutoff.to_bits()),
            ..textures(None, None, None)
        };
        assert_ne!(textures(None, None, None), cutout(0.5));
        assert_ne!(cutout(0.5), cutout(0.25));
        assert_eq!(cutout(0.5), cutout(0.5));
    }

    /// Identical texture sets must key identically so the cache hits, and
    /// only the all-`None` set counts as untextured.
    #[test]
    fn texture_cache_key_matches_when_every_hash_matches() {
        assert_eq!(textures(None, None, None), textures(None, None, None));
        assert!(!textures(None, None, None).is_untextured());
        let emissive_only = MaterialTextures {
            base_color: None,
            metallic_roughness: None,
            normal: None,
            emissive: Some("emissive-a".to_string()),
            occlusion: None,
            coverage_cutoff: None,
        };
        assert!(!emissive_only.is_untextured());
        assert!(!MaterialTextures {
            emissive: None,
            occlusion: Some("ao".to_string()),
            ..emissive_only.clone()
        }
        .is_untextured());
        assert!(MaterialTextures {
            emissive: None,
            ..emissive_only
        }
        .is_untextured());
    }

    #[test]
    fn read_capture_mirrors_each_row() {
        let size = 4u32;
        let mut bytes = vec![0u8; (6 * size * size * 8) as usize];
        // Face 1, row 2, pixel column 0: red 1.0.
        let at = 8 * ((size * size) + 2 * size) as usize;
        bytes[at..at + 2].copy_from_slice(&half::f16::from_f32(1.0).to_bits().to_le_bytes());
        let cube = read_capture(&bytes, size);
        let texel = (size * size + 2 * size + size - 1) as usize;
        assert_eq!(cube.texels[texel], [1.0, 0.0, 0.0, 0.0]);
        assert_eq!(cube.texels.iter().filter(|t| t[0] != 0.0).count(), 1);
    }
}
