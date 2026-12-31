//! The queue every upload goes through, in bounded submissions (ADR-0079).
//!
//! `wgpu::Queue::write_texture` and `write_buffer` copy their bytes into a
//! staging buffer and ride along with the next `submit`, so a first frame
//! that loads a whole scene (692 MB on the trail) was one GPU job. wgpu
//! puts staging in host-visible device-local memory first; without
//! resizable BAR that's a 256 MB window shared with every other process
//! (the compositor's buffers too). Overfilled, the kernel evicted and
//! migrated buffers for seconds and the job outran amdgpu's 2 s timeout,
//! freezing the desktop until the ring was reset.
//!
//! Here, once [`UPLOAD_CHUNK`] bytes are staged they're submitted on their
//! own, after waiting for the chunk before, so at most two chunks of
//! staging are alive and each job is a few milliseconds. A write larger
//! than a chunk is split into layers and row bands. Small per-frame writes
//! never reach a chunk and ride with the frame, as before.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};

/// The bytes staged before they're submitted on their own.
pub(crate) const UPLOAD_CHUNK: u64 = 16 << 20;

/// How many uploads were submitted on their own, and the most staged in
/// any one submission ([`GpuQueue::stats`]).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct UploadStats {
    pub chunks: u64,
    pub largest: u64,
}

#[derive(Default)]
struct Pace {
    /// Bytes written since the last submission.
    staged: u64,
    /// The last chunk submitted on its own, until it's waited for.
    in_flight: Option<wgpu::SubmissionIndex>,
    stats: UploadStats,
}

/// A `wgpu::Queue` whose writes are paced into bounded submissions. It has
/// no `Deref` to the queue, so no write can go around it.
pub(crate) struct GpuQueue {
    queue: wgpu::Queue,
    device: wgpu::Device,
    pace: Mutex<Pace>,
    /// Whether BC7 textures are uploaded as they are (ADR-0106).
    block_compression: AtomicBool,
}

impl GpuQueue {
    pub(crate) fn new(device: wgpu::Device, queue: wgpu::Queue) -> Self {
        let bc = device
            .features()
            .contains(wgpu::Features::TEXTURE_COMPRESSION_BC);
        Self {
            queue,
            device,
            pace: Mutex::default(),
            block_compression: AtomicBool::new(bc),
        }
    }

    /// Whether BC7 textures are uploaded as they're stored (ADR-0106):
    /// the device can, and it's on. Decoded to RGBA8 first if not.
    pub(crate) fn block_compression(&self) -> bool {
        self.block_compression.load(Ordering::Relaxed)
    }

    /// Turns that off, or on where the device can.
    pub(crate) fn set_block_compression(&self, on: bool) {
        let can = self
            .device
            .features()
            .contains(wgpu::Features::TEXTURE_COMPRESSION_BC);
        self.block_compression.store(on && can, Ordering::Relaxed);
    }

    fn lock(&self) -> MutexGuard<'_, Pace> {
        self.pace
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Makes room for `bytes` more in this submission: if what's staged
    /// would pass a chunk, it's submitted first.
    fn reserve(&self, bytes: u64) {
        let mut pace = self.lock();
        if pace.staged > 0 && pace.staged + bytes > UPLOAD_CHUNK {
            self.flush(&mut pace);
        }
        pace.staged += bytes;
    }

    /// Submits what's staged on its own, once the chunk before it is done.
    fn flush(&self, pace: &mut Pace) {
        if let Some(before) = pace.in_flight.take() {
            // A lost device fails here; the fault is reported by the
            // render call's guard (`GpuFaults`), so the result can go.
            let _ = self.device.poll(wgpu::PollType::Wait {
                submission_index: Some(before),
                timeout: None,
            });
        }
        pace.stats.chunks += 1;
        pace.stats.largest = pace.stats.largest.max(pace.staged);
        pace.in_flight = Some(self.queue.submit(std::iter::empty()));
        pace.staged = 0;
    }

    /// `wgpu::Queue::submit`, with everything staged so far.
    pub(crate) fn submit<I: IntoIterator<Item = wgpu::CommandBuffer>>(
        &self,
        command_buffers: I,
    ) -> wgpu::SubmissionIndex {
        let mut pace = self.lock();
        pace.stats.largest = pace.stats.largest.max(pace.staged);
        pace.staged = 0;
        pace.in_flight = None;
        self.queue.submit(command_buffers)
    }

    pub(crate) fn present(&self, surface_texture: wgpu::SurfaceTexture) {
        self.queue.present(surface_texture);
    }

    pub(crate) fn get_timestamp_period(&self) -> f32 {
        self.queue.get_timestamp_period()
    }

    /// The uploads paced so far.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn stats(&self) -> UploadStats {
        self.lock().stats
    }

    /// `wgpu::Queue::write_buffer`, in chunk-sized pieces.
    pub(crate) fn write_buffer(&self, buffer: &wgpu::Buffer, offset: u64, data: &[u8]) {
        for (start, piece) in buffer_pieces(data.len()) {
            self.reserve(piece as u64);
            self.queue
                .write_buffer(buffer, offset + start as u64, &data[start..start + piece]);
        }
    }

    /// `DeviceExt::create_buffer_init`, written through the queue: its
    /// contents are staged and paced like any other write (wgpu's own
    /// mapped-at-creation path stages them in the same memory).
    pub(crate) fn create_buffer_init(
        &self,
        descriptor: &wgpu::util::BufferInitDescriptor<'_>,
    ) -> wgpu::Buffer {
        let align = wgpu::COPY_BUFFER_ALIGNMENT as usize;
        let contents = descriptor.contents;
        let size = contents.len().next_multiple_of(align);
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: descriptor.label,
            size: size as u64,
            usage: descriptor.usage | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let whole = contents.len() - contents.len() % align;
        self.write_buffer(&buffer, 0, &contents[..whole]);
        if whole < contents.len() {
            // `write_buffer` takes whole words: the tail, zero-padded, as
            // `create_buffer_init` pads it.
            let mut tail = [0u8; wgpu::COPY_BUFFER_ALIGNMENT as usize];
            tail[..contents.len() - whole].copy_from_slice(&contents[whole..]);
            self.write_buffer(&buffer, whole as u64, &tail);
        }
        buffer
    }

    /// `wgpu::Queue::write_texture`, a layer and a band of rows at a time
    /// when it's larger than a chunk.
    pub(crate) fn write_texture(
        &self,
        texture: wgpu::TexelCopyTextureInfo<'_>,
        data: &[u8],
        layout: wgpu::TexelCopyBufferLayout,
        size: wgpu::Extent3d,
    ) {
        let bands = texture_bands(texture.texture.format(), layout, size);
        for band in bands {
            self.reserve(band.bytes);
            self.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    origin: wgpu::Origin3d {
                        x: texture.origin.x,
                        y: texture.origin.y + band.row,
                        z: texture.origin.z + band.layer,
                    },
                    ..texture
                },
                data,
                wgpu::TexelCopyBufferLayout {
                    offset: band.offset,
                    ..layout
                },
                band.size,
            );
        }
    }
}

/// `(start, len)` pieces of a `len`-byte buffer write, each at most a
/// chunk and a whole number of words but the last.
fn buffer_pieces(len: usize) -> impl Iterator<Item = (usize, usize)> {
    let chunk = UPLOAD_CHUNK as usize;
    (0..len.div_ceil(chunk)).map(move |i| (i * chunk, chunk.min(len - i * chunk)))
}

/// A piece of a texture write: texel rows `row..` of layer `layer`, read
/// from `offset` in the data.
#[derive(Debug, PartialEq, Eq)]
struct Band {
    layer: u32,
    row: u32,
    offset: u64,
    size: wgpu::Extent3d,
    bytes: u64,
}

/// A texture write as pieces of at most a chunk each (one row at least),
/// or whole when it fits or its layout can't be split (no
/// `bytes_per_row`). A block-compressed texture's rows are of blocks.
fn texture_bands(
    format: wgpu::TextureFormat,
    layout: wgpu::TexelCopyBufferLayout,
    size: wgpu::Extent3d,
) -> Vec<Band> {
    let whole = |bytes| Band {
        layer: 0,
        row: 0,
        offset: layout.offset,
        size,
        bytes,
    };
    let Some(row_bytes) = layout.bytes_per_row.map(u64::from) else {
        let bytes = size.width as u64 * format.block_copy_size(None).unwrap_or(4) as u64;
        return vec![whole(bytes)];
    };
    let block = format.block_dimensions().1;
    let block_rows = size.height.div_ceil(block);
    let rows_per_image = layout.rows_per_image.unwrap_or(block_rows);
    let layer_bytes = row_bytes * rows_per_image as u64;
    let total = layer_bytes * size.depth_or_array_layers as u64;
    if total <= UPLOAD_CHUNK {
        return vec![whole(total)];
    }
    let rows_per_band = (UPLOAD_CHUNK / row_bytes).clamp(1, block_rows as u64) as u32;
    let mut bands = Vec::new();
    for layer in 0..size.depth_or_array_layers {
        let mut row = 0;
        while row < block_rows {
            let rows = rows_per_band.min(block_rows - row);
            bands.push(Band {
                layer,
                row: row * block,
                offset: layout.offset + layer as u64 * layer_bytes + row as u64 * row_bytes,
                size: wgpu::Extent3d {
                    width: size.width,
                    height: (rows * block).min(size.height - row * block),
                    depth_or_array_layers: 1,
                },
                bytes: row_bytes * rows as u64,
            });
            row += rows;
        }
    }
    bands
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout(bytes_per_row: u32, rows: u32) -> wgpu::TexelCopyBufferLayout {
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(bytes_per_row),
            rows_per_image: Some(rows),
        }
    }

    fn extent(width: u32, height: u32, layers: u32) -> wgpu::Extent3d {
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: layers,
        }
    }

    #[test]
    fn a_write_within_a_chunk_stays_whole() {
        let bands = texture_bands(
            wgpu::TextureFormat::Rgba8UnormSrgb,
            layout(4 * 2048, 2048),
            extent(2048, 2048, 1),
        );
        assert_eq!(bands.len(), 1);
        assert_eq!(bands[0].bytes, 16 << 20);
        assert_eq!(bands[0].size, extent(2048, 2048, 1));
    }

    #[test]
    fn a_larger_write_is_split_into_row_bands_that_cover_it_once() {
        // An 8192² RGBA8 level is 256 MB: 16 bands of 512 rows.
        let bands = texture_bands(
            wgpu::TextureFormat::Rgba8Unorm,
            layout(4 * 8192, 8192),
            extent(8192, 8192, 1),
        );
        assert_eq!(bands.len(), 16);
        let mut next_row = 0;
        for band in &bands {
            assert!(band.bytes <= UPLOAD_CHUNK);
            assert_eq!(band.row, next_row);
            assert_eq!(band.offset, band.row as u64 * 4 * 8192);
            assert_eq!(band.size.width, 8192);
            next_row += band.size.height;
        }
        assert_eq!(next_row, 8192);
    }

    #[test]
    fn a_compressed_write_is_split_into_rows_of_blocks() {
        // An 8192² BC7 level is 64 MB: 4 bands of 512 rows of blocks.
        let bands = texture_bands(
            wgpu::TextureFormat::Bc7RgbaUnorm,
            layout(16 * 2048, 2048),
            extent(8192, 8192, 1),
        );
        assert_eq!(bands.len(), 4);
        for (i, band) in (0u32..).zip(&bands) {
            assert_eq!(band.bytes, UPLOAD_CHUNK);
            assert_eq!(band.row, i * 2048);
            assert_eq!(band.offset, u64::from(i) * UPLOAD_CHUNK);
            assert_eq!(band.size, extent(8192, 2048, 1));
        }
        // One that fits is written whole, however it's sized.
        let small = texture_bands(
            wgpu::TextureFormat::Bc7RgbaUnorm,
            layout(16 * 256, 256),
            extent(1024, 1024, 1),
        );
        assert_eq!((small.len(), small[0].bytes), (1, 1 << 20));
    }

    #[test]
    fn array_layers_are_split_one_by_one_with_their_offsets() {
        // Six 2048² Rgba16Float layers: 32 MB each, two bands apiece.
        let row = 8 * 2048;
        let bands = texture_bands(
            wgpu::TextureFormat::Rgba16Float,
            layout(row, 2048),
            extent(2048, 2048, 6),
        );
        assert_eq!(bands.len(), 12);
        for (i, band) in bands.iter().enumerate() {
            let (layer, half) = (i as u32 / 2, i as u32 % 2);
            assert_eq!((band.layer, band.row), (layer, half * 1024));
            assert_eq!(
                band.offset,
                (layer as u64 * 2048 + half as u64 * 1024) * row as u64
            );
            assert_eq!(band.size, extent(2048, 1024, 1));
        }
    }

    #[test]
    fn a_row_wider_than_a_chunk_is_still_written_a_row_at_a_time() {
        let row = (UPLOAD_CHUNK + 4) as u32;
        let bands = texture_bands(
            wgpu::TextureFormat::R8Unorm,
            layout(row, 3),
            extent(row, 3, 1),
        );
        assert_eq!(bands.len(), 3);
        assert!(bands.iter().all(|b| b.size.height == 1));
    }

    #[test]
    fn buffer_writes_are_split_into_chunks() {
        let chunk = UPLOAD_CHUNK as usize;
        assert_eq!(buffer_pieces(0).count(), 0);
        assert_eq!(buffer_pieces(12).collect::<Vec<_>>(), vec![(0, 12)]);
        assert_eq!(
            buffer_pieces(2 * chunk + 8).collect::<Vec<_>>(),
            vec![(0, chunk), (chunk, chunk), (2 * chunk, 8)]
        );
    }
}
