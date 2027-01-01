//! Compute work put together before it's recorded, with the uniforms each
//! dispatch reads: what live water (`rivers`) and liquids (`liquid`) step
//! by, many ticks at once when a frame is drawn by itself.

use super::timing::{GpuTimer, Mark};
use super::GpuQueue;
use crate::error::RenderError;

/// Uniforms one submission can hold, and the bytes of each.
const SLOTS: u64 = 1024;
pub(super) const SLOT: u64 = 256;

/// One dispatch.
struct Command {
    mark: Mark,
    pipeline: wgpu::ComputePipeline,
    /// Bound at 0 with its uniform's offset, and the others where they say.
    group: wgpu::BindGroup,
    slot: u32,
    others: Option<(u32, wgpu::BindGroup)>,
    size: [u32; 3],
}

#[derive(Default)]
pub(super) struct Recorded {
    uniforms: Vec<u8>,
    commands: Vec<Command>,
}

impl Recorded {
    pub(super) fn is_empty(&self) -> bool {
        self.commands.is_empty()
    }

    /// How many uniforms it holds.
    pub(super) fn slots(&self) -> usize {
        self.uniforms.len() / SLOT as usize
    }

    /// Adds a uniform for what's run next: its slot.
    pub(super) fn uniform<T: bytemuck::Pod>(&mut self, uniform: &T) -> u32 {
        let bytes = bytemuck::bytes_of(uniform);
        assert!(bytes.len() <= SLOT as usize);
        let slot = self.slots();
        self.uniforms.extend_from_slice(bytes);
        self.uniforms.resize((slot + 1) * SLOT as usize, 0);
        slot as u32
    }

    pub(super) fn run(
        &mut self,
        mark: Mark,
        pipeline: &wgpu::ComputePipeline,
        group: &wgpu::BindGroup,
        slot: u32,
        others: Option<(u32, &wgpu::BindGroup)>,
        size: [u32; 3],
    ) {
        self.commands.push(Command {
            mark,
            pipeline: pipeline.clone(),
            group: group.clone(),
            slot,
            others: others.map(|(i, g)| (i, g.clone())),
            size,
        });
    }

    /// Records it, its uniforms in `buffer`: a pass for each run of the
    /// same mark, timed with a `timer`.
    pub(super) fn encode(
        &self,
        queue: &GpuQueue,
        buffer: &wgpu::Buffer,
        encoder: &mut wgpu::CommandEncoder,
        timer: Option<&GpuTimer>,
    ) {
        queue.write_buffer(buffer, 0, &self.uniforms);
        for run in self.commands.chunk_by(|a, b| a.mark == b.mark) {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("weft-liquid-pass"),
                timestamp_writes: timer.and_then(|t| t.compute_pass(run[0].mark)),
            });
            let mut bound: Option<&wgpu::ComputePipeline> = None;
            for c in run {
                if bound != Some(&c.pipeline) {
                    pass.set_pipeline(&c.pipeline);
                    bound = Some(&c.pipeline);
                }
                pass.set_bind_group(0, &c.group, &[c.slot * SLOT as u32]);
                if let Some((i, group)) = &c.others {
                    pass.set_bind_group(*i, group, &[]);
                }
                pass.dispatch_workgroups(c.size[0], c.size[1], c.size[2]);
            }
        }
    }

    /// Records and submits it by itself.
    pub(super) fn submit(
        &self,
        (device, queue): (&wgpu::Device, &GpuQueue),
        buffer: &wgpu::Buffer,
    ) {
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("weft-steps-encoder"),
        });
        self.encode(queue, buffer, &mut encoder, None);
        queue.submit(std::iter::once(encoder.finish()));
    }
}

/// A buffer for `Recorded`'s uniforms.
pub(super) fn uniforms(device: &wgpu::Device) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("weft-steps-uniforms"),
        size: SLOTS * SLOT,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

/// `uniforms`' buffer as a binding of `size` bytes, offset when it's bound.
pub(super) fn uniform_binding(buffer: &wgpu::Buffer, size: usize) -> wgpu::BindGroupEntry<'_> {
    wgpu::BindGroupEntry {
        binding: 0,
        resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
            buffer,
            offset: 0,
            size: std::num::NonZeroU64::new(size as u64),
        }),
    }
}

/// Groups of 64 (or whatever `each` is) for `count`, over two axes when
/// one can't hold them.
pub(super) fn groups(count: u32, each: u32) -> [u32; 3] {
    let all = count.div_ceil(each).max(1);
    match all <= 65_535 {
        true => [all, 1, 1],
        false => [32_768, all.div_ceil(32_768), 1],
    }
}

/// What `buffer` holds, read back and waited for.
pub(super) fn read_floats(
    device: &wgpu::Device,
    queue: &GpuQueue,
    buffer: &wgpu::Buffer,
) -> Result<Vec<f32>, RenderError> {
    let to = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("weft-steps-readback"),
        size: buffer.size(),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_buffer_to_buffer(buffer, 0, &to, 0, buffer.size());
    queue.submit([encoder.finish()]);
    let bytes = super::resources::map_readback(device, &to)?;
    Ok(bytemuck::pod_collect_to_vec(&bytes))
}
