use super::{GpuFaults, GpuQueue, DEPTH_FORMAT, HDR_FORMAT};
use crate::error::RenderError;

/// The MSAA sample counts the main pass can use on this device: those both
/// `HDR_FORMAT` (rendered *and* resolved) and `DEPTH_FORMAT` support. Uses
/// the adapter's own answer when the device enabled adapter-specific format
/// features, WebGPU's guaranteed set (1 and 4) otherwise.
pub(super) fn supported_msaa_counts(adapter: &wgpu::Adapter, device: &wgpu::Device) -> Vec<u32> {
    let flags = |format: wgpu::TextureFormat| {
        if device
            .features()
            .contains(wgpu::Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES)
        {
            adapter.get_texture_format_features(format).flags
        } else {
            format.guaranteed_format_features(device.features()).flags
        }
    };
    let (hdr, depth) = (flags(HDR_FORMAT), flags(DEPTH_FORMAT));
    let resolvable = hdr.contains(wgpu::TextureFormatFeatureFlags::MULTISAMPLE_RESOLVE);
    [1, 2, 4, 8, 16]
        .into_iter()
        .filter(|&n| {
            n == 1
                || (resolvable && hdr.sample_count_supported(n) && depth.sample_count_supported(n))
        })
        .collect()
}

/// `Camera.msaa` must be a power of two from 1 to 16 (ADR-0032). Checked at
/// extraction, before any GPU work; whether the adapter supports the count
/// is checked separately in `RenderContext::draw`.
pub(super) fn validate_msaa(samples: u32) -> Result<u32, RenderError> {
    match samples {
        1 | 2 | 4 | 8 | 16 => Ok(samples),
        n => Err(RenderError::InvalidMsaa(n)),
    }
}

/// `samples` against the counts both the HDR color and depth formats
/// support, and (past 1) can resolve.
pub(super) fn check_msaa_supported(samples: u32, supported: &[u32]) -> Result<(), RenderError> {
    if supported.contains(&samples) {
        Ok(())
    } else {
        Err(RenderError::MsaaUnsupported {
            requested: samples,
            supported: supported.to_vec(),
        })
    }
}

/// Instance/adapter/device/queue — the part of the GPU setup that a live
/// windowed loop and a one-shot offscreen render share identically.
/// Vulkan/Metal/DX12 (this engine's only targeted backends, per
/// ADR-0004/ADR-0010) don't need `InstanceDescriptor::display` pre-set —
/// `Instance::create_surface` derives both window and display handles from
/// the window value itself (wgpu's `SurfaceTarget::DisplayAndWindow`), so
/// headless and windowed instance construction share this one path; only
/// `compatible_surface` on the adapter request differs.
pub(crate) struct GraphicsCore {
    // Kept alive even though nothing reads it after adapter creation, out
    // of caution: an adapter/device are generally expected to be used
    // alongside the instance that created them, and keeping it costs
    // nothing. (The actual root cause of a SIGSEGV hit while debugging this
    // phase turned out to be unrelated — see the `InstanceFlags::empty()`
    // comment in `make_instance` and ADR-0010 — but there's no reason to
    // reintroduce an early drop this crate never needed in the first
    // place.)
    #[allow(dead_code)]
    instance: wgpu::Instance,
    pub adapter: wgpu::Adapter,
    pub device: wgpu::Device,
    pub queue: GpuQueue,
    pub faults: GpuFaults,
}

impl GraphicsCore {
    pub(crate) fn new_headless(backends: wgpu::Backends) -> Result<Self, RenderError> {
        let instance = Self::make_instance(backends);
        pollster::block_on(Self::request(instance, None))
    }

    /// Builds a core plus a `Surface` for `window`. Returns the surface
    /// separately (rather than storing it here) since `RenderContext` — the
    /// type built from this core — has no notion of a presentation target;
    /// only `WindowRenderer` (which owns this surface) does.
    pub(crate) fn new_windowed(
        window: std::sync::Arc<winit::window::Window>,
        backends: wgpu::Backends,
    ) -> Result<(Self, wgpu::Surface<'static>), RenderError> {
        let instance = Self::make_instance(backends);
        let surface = instance
            .create_surface(window)
            .map_err(|e| RenderError::SurfaceCreateFailed(e.to_string()))?;
        let core = pollster::block_on(Self::request(instance, Some(&surface)))?;
        Ok((core, surface))
    }

    fn make_instance(backends: wgpu::Backends) -> wgpu::Instance {
        wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends,
            // Explicitly no DEBUG/VALIDATION (wgpu's debug-build default,
            // via `InstanceFlags::from_build_config`) — with it on, wgpu-hal
            // tags every resource via `VK_EXT_debug_utils`
            // `set_object_name`, which was root-caused (via gdb) to
            // segfault inside `libvulkan.so.1` under concurrent Vulkan
            // instance creation from multiple threads (this project's own
            // test suite; see ADR-0010). Not needed at runtime regardless.
            flags: wgpu::InstanceFlags::empty(),
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        })
    }

    async fn request(
        instance: wgpu::Instance,
        compatible_surface: Option<&wgpu::Surface<'_>>,
    ) -> Result<Self, RenderError> {
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::None,
                compatible_surface,
                force_fallback_adapter: false,
                ..Default::default()
            })
            .await
            .map_err(|e| RenderError::AdapterRequestFailed(e.to_string()))?;

        // Adapter-specific format features unlock the MSAA counts beyond
        // WebGPU's guaranteed 1 and 4 (radv adds 2 and 8, lavapipe adds 8)
        // for a `Camera.msaa` that asks for them (ADR-0032). Requested only
        // when offered, so no adapter is turned away for lacking it.
        // Timestamp queries, around passes and inside them, time a frame's
        // passes on the GPU (ADR-0075); without them GPU times are null.
        let required_features = adapter.features()
            & (wgpu::Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES
                | wgpu::Features::TIMESTAMP_QUERY
                | wgpu::Features::TIMESTAMP_QUERY_INSIDE_PASSES
                // GPU-driven culling's indirect draws start at an
                // instance of their own (ADR-0085); without it a frame
                // culls on the CPU.
                | wgpu::Features::INDIRECT_FIRST_INSTANCE
                // BC7 textures as they're stored (ADR-0106); without it
                // they're decoded on the CPU and uploaded as RGBA8.
                | wgpu::Features::TEXTURE_COMPRESSION_BC);
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: Some("weft-render-device"),
                required_features,
                ..Default::default()
            })
            .await
            .map_err(|e| RenderError::DeviceRequestFailed(e.to_string()))?;

        let faults = GpuFaults::watch(&device);
        let queue = GpuQueue::new(device.clone(), queue);
        Ok(Self {
            instance,
            adapter,
            device,
            queue,
            faults,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::RenderError;

    #[test]
    fn msaa_must_be_a_power_of_two_from_1_to_16() {
        for ok in [1, 2, 4, 8, 16] {
            assert_eq!(validate_msaa(ok).unwrap(), ok);
        }
        for bad in [0, 3, 5, 6, 12, 32, u32::MAX] {
            let err = validate_msaa(bad).unwrap_err();
            assert_eq!(err.code(), "RENDER_INVALID_MSAA", "msaa = {bad}");
        }
    }

    #[test]
    fn an_msaa_count_the_adapter_lacks_is_unsupported_never_a_fallback() {
        // lavapipe's set for Rgba16Float + Depth32Float.
        let supported = [1, 4, 8];
        assert!(check_msaa_supported(4, &supported).is_ok());
        assert!(check_msaa_supported(8, &supported).is_ok());
        match check_msaa_supported(2, &supported).unwrap_err() {
            RenderError::MsaaUnsupported {
                requested,
                supported: listed,
            } => {
                assert_eq!(requested, 2);
                assert_eq!(listed, supported);
            }
            other => panic!("expected MsaaUnsupported, got {other:?}"),
        }
    }
}
