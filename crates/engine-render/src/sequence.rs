//! A run's frames, one after another on one context (ADR-0129): numbered
//! PNGs, or a video that `ffmpeg` is handed them for.

use std::ffi::OsString;
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use engine_core::{EnvironmentSettings, Fluids};

use crate::error::RenderError;
use crate::{
    render_scene_with_context, FrameRepeat, FrameTiming, RenderContext, RenderReport, RenderTiming,
};

/// Draws a run's frames as it goes: [`Self::frame`] for each, then
/// [`Self::finish`]. Its device, pipelines and uploaded assets are kept
/// between them.
pub struct Sequence {
    ctx: RenderContext,
    size: (u32, u32),
    assets_dir: PathBuf,
    to: Output,
    frames: u64,
    timings: Vec<FrameTiming>,
}

enum Output {
    /// `walk.png` for `walk_00000.png` and on.
    Numbered(PathBuf),
    Video(Video),
}

/// `to` with `_%05d` before its extension, as `ffmpeg -i` takes it.
pub fn numbered_pattern(to: &Path) -> PathBuf {
    numbered(to, "%05d")
}

fn numbered(to: &Path, number: &str) -> PathBuf {
    let mut name = to.file_stem().unwrap_or_default().to_os_string();
    name.push("_");
    name.push(number);
    if let Some(extension) = to.extension() {
        name.push(".");
        name.push(extension);
    }
    to.with_file_name(name)
}

/// Whether `to` is a video's name, `.mp4`.
pub fn is_video(to: &Path) -> bool {
    to.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("mp4"))
}

impl Sequence {
    /// To `to`: an `.mp4`, `fps` frames a second (a numerator and a
    /// denominator), or else PNGs numbered from 0. `look`'s `gpu`, `detail`
    /// and `camera` are every frame's. Fails at once when there's no
    /// `ffmpeg` for a video.
    pub fn new(
        size: (u32, u32),
        assets_dir: &Path,
        to: &Path,
        fps: (u64, u64),
        look: &FrameRepeat,
    ) -> Result<Self, RenderError> {
        let mut ctx = RenderContext::new_headless(wgpu::Backends::VULKAN)?;
        ctx.set_gpu_timing(look.gpu);
        ctx.set_detail(look.detail)?;
        ctx.set_camera(look.camera.clone())?;
        // Before ffmpeg hears of it.
        ctx.check_size(size.0, size.1)?;
        Ok(Self {
            ctx,
            size,
            assets_dir: assets_dir.to_path_buf(),
            to: match is_video(to) {
                true => Output::Video(Video::open(to, size, fps)?),
                false => Output::Numbered(to.to_path_buf()),
            },
            frames: 0,
            timings: Vec::new(),
        })
    }

    /// Draws `world`, `sim_time` seconds into the sim, as the next frame.
    pub fn frame(
        &mut self,
        world: &hecs::World,
        environment: EnvironmentSettings,
        sim_time: f64,
        fluids: Fluids,
    ) -> Result<(), RenderError> {
        self.ctx.set_sim_time(sim_time);
        self.ctx.set_fluids(fluids);
        let (width, height) = self.size;
        let image = render_scene_with_context(
            &mut self.ctx,
            world,
            width,
            height,
            &self.assets_dir,
            environment,
        )?;
        self.timings.extend(self.ctx.last_timing().cloned());
        match &mut self.to {
            Output::Numbered(to) => {
                let path = numbered(to, &format!("{:05}", self.frames));
                image.save(&path).map_err(|e| RenderError::EncodeFailed {
                    path: path.display().to_string(),
                    source: e,
                })?;
            }
            Output::Video(video) => video.write(image.as_raw())?,
        }
        self.frames += 1;
        Ok(())
    }

    /// Ends it: the video is there once this returns. The counts are the
    /// last frame's, and the times as [`FrameRepeat`]'s are, over them all.
    /// At least one frame must have been drawn.
    pub fn finish(mut self) -> Result<RenderReport, RenderError> {
        if let Output::Video(video) = &mut self.to {
            video.close()?;
        }
        Ok(RenderReport {
            stats: self.ctx.last_stats(),
            timing: RenderTiming::summarise(&self.timings, false, self.ctx.gpu_timestamps()),
        })
    }
}

/// An `ffmpeg` being handed frames. It writes beside `to`, and takes its
/// place once it's whole: a run that fails leaves what was there.
struct Video {
    to: PathBuf,
    partial: PathBuf,
    /// Taken as it's closed.
    child: Option<Child>,
}

impl Video {
    fn open(
        to: &Path,
        (width, height): (u32, u32),
        (frames, seconds): (u64, u64),
    ) -> Result<Self, RenderError> {
        let mut partial = to.as_os_str().to_os_string();
        partial.push(".partial");
        // As a file whatever it's called.
        let mut output = OsString::from("file:");
        output.push(&partial);
        let child = Command::new("ffmpeg")
            .args(["-v", "error", "-nostdin", "-y"])
            .args(["-f", "rawvideo", "-pix_fmt", "rgba"])
            .args(["-s", &format!("{width}x{height}")])
            .args(["-r", &format!("{frames}/{seconds}")])
            .args(["-i", "pipe:0"])
            // Players take only even sides, and HD's colors.
            .args([
                "-vf",
                "pad=ceil(iw/2)*2:ceil(ih/2)*2,scale=out_color_matrix=bt709:out_range=tv,format=yuv420p",
            ])
            .args(["-colorspace", "bt709", "-color_primaries", "bt709"])
            .args(["-color_trc", "bt709", "-color_range", "tv"])
            .args(["-c:v", "libx264", "-crf", "16"])
            .args(["-movflags", "+faststart", "-f", "mp4"])
            .arg(&output)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| match e.kind() {
                ErrorKind::NotFound => RenderError::NoFfmpeg,
                _ => RenderError::VideoFailed {
                    path: to.display().to_string(),
                    reason: format!("ffmpeg didn't start: {e}"),
                },
            })?;
        Ok(Self {
            to: to.to_path_buf(),
            partial: PathBuf::from(partial),
            child: Some(child),
        })
    }

    fn failed(&self, reason: String) -> RenderError {
        RenderError::VideoFailed {
            path: self.to.display().to_string(),
            reason,
        }
    }

    fn write(&mut self, pixels: &[u8]) -> Result<(), RenderError> {
        let child = self.child.as_mut().expect("open until it's closed");
        let stdin = child.stdin.as_mut().expect("piped");
        match stdin.write_all(pixels) {
            Ok(()) => Ok(()),
            // It has gone, and said why.
            Err(e) => Err(match self.close() {
                Err(why) => why,
                Ok(()) => self.failed(e.to_string()),
            }),
        }
    }

    fn close(&mut self) -> Result<(), RenderError> {
        let Some(mut child) = self.child.take() else {
            return Ok(());
        };
        drop(child.stdin.take());
        let mut said = String::new();
        if let Some(mut stderr) = child.stderr.take() {
            let _ = stderr.read_to_string(&mut said);
        }
        let ended = child.wait().map_err(|e| self.failed(e.to_string()))?;
        if !ended.success() {
            let _ = std::fs::remove_file(&self.partial);
            return Err(self.failed(format!("ffmpeg: {}", said.trim())));
        }
        std::fs::rename(&self.partial, &self.to).map_err(|e| self.failed(e.to_string()))
    }
}

/// One never closed is a run that failed.
impl Drop for Video {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
            let _ = std::fs::remove_file(&self.partial);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_are_numbered_before_the_extension() {
        let of = |to: &str, n: &str| numbered(Path::new(to), n).display().to_string();
        assert_eq!(of("out/walk.png", "00007"), "out/walk_00007.png");
        assert_eq!(of("a.b/shot", "00000"), "a.b/shot_00000");
        assert_eq!(
            numbered_pattern(Path::new("walk.v2.png")),
            Path::new("walk.v2_%05d.png")
        );
        assert!(is_video(Path::new("x/walk.MP4")) && !is_video(Path::new("mp4")));
    }
}
