//! The backstop for failures wgpu reports out of band. Its default is to
//! panic on any error no one captured; a context instead records them and
//! each public render call returns them as `RENDER_GPU_ERROR` or
//! `RENDER_DEVICE_LOST`. Bad input should still be rejected up front with
//! a code of its own: this catches what slipped through, and the GPU
//! itself failing (a driver timeout resetting it mid-frame).

use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};
use std::sync::{Arc, Mutex, MutexGuard};

use crate::error::RenderError;

#[derive(Default)]
struct Faults {
    /// Why the device was lost. It stays lost.
    lost: Option<String>,
    /// The first uncaptured error since the last report.
    error: Option<String>,
}

#[derive(Clone, Default)]
pub(crate) struct GpuFaults(Arc<Mutex<Faults>>);

impl GpuFaults {
    /// Takes over `device`'s error reporting.
    pub(super) fn watch(device: &wgpu::Device) -> Self {
        let faults = Self::default();
        let errors = faults.clone();
        device.on_uncaptured_error(Arc::new(move |e: wgpu::Error| {
            errors.lock().error.get_or_insert_with(|| e.to_string());
        }));
        let losses = faults.clone();
        device.set_device_lost_callback(move |reason, message| {
            losses.lock().lost = Some(format!("{reason:?}: {message}"));
        });
        faults
    }

    fn lock(&self) -> MutexGuard<'_, Faults> {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn take(&self) -> Option<RenderError> {
        let mut faults = self.lock();
        let error = faults.error.take();
        match &faults.lost {
            Some(lost) => Some(RenderError::DeviceLost(lost.clone())),
            None => error.map(RenderError::GpuError),
        }
    }

    /// Runs `work` on `device`, reporting any fault it raised in place of
    /// its result. A lost device also makes some wgpu calls panic outright
    /// (`Device::poll`), so a panic with a fault recorded is that fault;
    /// any other panic carries on.
    pub(crate) fn guard<T>(
        &self,
        device: &wgpu::Device,
        work: impl FnOnce() -> Result<T, RenderError>,
    ) -> Result<T, RenderError> {
        let result = catch_unwind(AssertUnwindSafe(work));
        if !matches!(result, Ok(Ok(_))) {
            // Lets a pending device-lost callback fire.
            let _ = catch_unwind(AssertUnwindSafe(|| device.poll(wgpu::PollType::Poll)));
        }
        match (self.take(), result) {
            (Some(fault), _) => Err(fault),
            (None, Ok(result)) => result,
            (None, Err(panic)) => resume_unwind(panic),
        }
    }
}
