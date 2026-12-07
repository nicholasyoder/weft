//! The live windowed run loop (`engine play`). Unlike every other command
//! (`run`/`test`/`inspect`/`replay`), this doesn't batch-execute a fixed
//! tick budget — it opens a window and drives a fixed-timestep accumulator
//! against wall-clock time, reading live keyboard state into
//! `engine_core::Input` (see ADR-0010) each frame. `play` takes
//! caller-supplied registries (like `engine_scene::load` already does),
//! the same `Game` registries `SimSource::build` loads scenes against, so a
//! game binary plays its own components and systems (ADR-0029).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use engine_core::inspect::ComponentDumper;
use engine_core::sim::Sim;
use engine_core::{Input, KeyCode, MouseButton, MouseDelta};
use engine_render::WindowRenderer;
use engine_scene::{ComponentRegistry, SystemRegistry};
use engine_script::ScriptHost;
use winit::application::ApplicationHandler;
use winit::event::{
    DeviceEvent, DeviceId, ElementState, KeyEvent, MouseButton as WinitMouseButton, WindowEvent,
};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{KeyCode as WinitKeyCode, PhysicalKey};
use winit::window::{CursorGrabMode, Window, WindowId};

use crate::diagnostics::CliError;
use crate::frame_times::{FrameTimeLog, FrameTimesSummary};

/// What a `play` session that ended cleanly has to report.
#[derive(Debug, Clone)]
pub struct PlaySummary {
    /// Sounds the audio device refused to play.
    pub dropped_sounds: u64,
    /// How long its frames took (ADR-0075); `None` before a second frame.
    pub frame_times: Option<FrameTimesSummary>,
}

/// Loads `scene`, opens a window, and runs it live until the window is
/// closed, Escape is pressed, or (if set) `max_ticks` is reached — the
/// non-interactive escape hatch that makes this command testable in CI/a
/// headless sandbox without a human at the keyboard. Relative script
/// paths resolve against `script_root` when given (a packaged game,
/// ADR-0044), else the working directory. `frame_times` is whether a line
/// of frame times goes to stderr every second, and whether frames are
/// timed on the GPU too (ADR-0075).
#[allow(clippy::too_many_arguments)]
pub fn play(
    scene: &Path,
    seed: u64,
    assets_dir: &Path,
    components: &ComponentRegistry,
    systems: &SystemRegistry,
    width: u32,
    height: u32,
    backends: wgpu::Backends,
    max_ticks: Option<u64>,
    script_root: Option<&Path>,
    (frame_times, gpu_times): (bool, bool),
) -> Result<PlaySummary, CliError> {
    let (sim, dumpers, host) = build(scene, seed, assets_dir, components, systems, script_root)?;

    let event_loop =
        EventLoop::new().map_err(|e| CliError::play_event_loop_failed(&e.to_string()))?;
    event_loop.set_control_flow(ControlFlow::Poll);

    let mut app = App {
        sim,
        dumpers,
        host,
        components,
        assets_dir: assets_dir.to_path_buf(),
        width,
        height,
        backends,
        window: None,
        renderer: None,
        input: LiveInput::default(),
        accumulator: 0.0,
        last_instant: None,
        max_ticks,
        error: None,
        frame_times: FrameTimeLog::default(),
        print_frame_times: frame_times.then(Instant::now),
        gpu_times,
        gpu_timestamps: None,
    };

    event_loop
        .run_app(&mut app)
        .map_err(|e| CliError::play_event_loop_failed(&e.to_string()))?;

    let dropped_sounds = app
        .sim
        .resources
        .get::<engine_audio::AudioState>()
        .map_or(0, engine_audio::AudioState::dropped_sounds);
    match app.error.take() {
        Some(err) => Err(err),
        None => Ok(PlaySummary {
            dropped_sounds,
            frame_times: app.frame_times.summary(app.gpu_timestamps),
        }),
    }
}

/// Builds the `Sim` a live `play` session runs, plus its script host —
/// split out from `play` itself so it's testable without a window/event
/// loop (see `tests::assets_dir_is_inserted` below).
///
/// `AssetsDir` must be inserted here, the same as `SimSource::build` does
/// for every batch command (`crates/engine-cli/src/lib.rs`) — without it,
/// `animation_step`/`audio_step` both silently no-op every tick (by
/// design, see ADR-0015/ADR-0016), so a live `play` session would never
/// actually animate anything or play any sound at all, even with a
/// perfectly good audio device open. This was a real, previously-latent
/// bug: `live::play` never inserted it before, so `engine play`/`cargo run
/// -p sandbox` never produced any audio, on any machine, regardless of
/// device availability — masked because no test ever ran the live loop
/// against a real device and listened.
fn build(
    scene: &Path,
    seed: u64,
    assets_dir: &Path,
    components: &ComponentRegistry,
    systems: &SystemRegistry,
    script_root: Option<&Path>,
) -> Result<(Sim, Vec<ComponentDumper>, Option<ScriptHost>), CliError> {
    let (mut sim, dumpers) = engine_scene::load(scene, seed, components, systems)
        .map_err(|e| CliError::from_scene_error(scene, &e))?;
    let host = crate::build_script_host(&sim, script_root)?;

    sim.resources
        .insert(engine_core::AssetsDir(assets_dir.to_path_buf()));
    engine_scene::settle_on_ground(&mut sim, scene)
        .map_err(|e| CliError::from_scene_error(scene, &e))?;

    // Opens the real audio device once, up front — doesn't need
    // `ActiveEventLoop` the way the window does, so there's no need to
    // wait for `resumed()`. A missing/unavailable device (a real
    // possibility in a headless sandbox) is not fatal: `kira::backend::
    // cpal::Error::NoDefaultOutputDevice` is logged and `play` continues
    // with no `AudioState` inserted at all, so `audio_step` falls back to
    // its tracking-only default (see ADR-0016) instead of crashing the
    // whole session over an unrelated audio device.
    match engine_audio::LiveAudioBackend::new() {
        Ok(backend) => {
            sim.resources.insert(engine_audio::AudioState::with_backend(
                engine_audio::AudioBackend::Live(Box::new(backend)),
            ));
        }
        Err(e) => {
            eprintln!("warning: no audio device available, continuing with no sound ({e})");
        }
    }

    Ok((sim, dumpers, host))
}

struct App<'a> {
    sim: Sim,
    dumpers: Vec<ComponentDumper>,
    host: Option<ScriptHost>,
    components: &'a ComponentRegistry,
    assets_dir: PathBuf,
    width: u32,
    height: u32,
    backends: wgpu::Backends,
    window: Option<Arc<Window>>,
    renderer: Option<WindowRenderer>,
    input: LiveInput,
    /// Wall-clock seconds accumulated but not yet consumed by a fixed
    /// `sim.dt`-sized `Sim::step()` — the standard fixed-timestep
    /// accumulator pattern, which keeps the simulation's own determinism
    /// guarantee (ADR-0002) intact: each `step()` still advances by exactly
    /// `dt`, regardless of real frame timing.
    accumulator: f32,
    last_instant: Option<Instant>,
    max_ticks: Option<u64>,
    error: Option<CliError>,
    /// Each frame's times (ADR-0075).
    frame_times: FrameTimeLog,
    /// With `--frame-times`, when the last line was printed.
    print_frame_times: Option<Instant>,
    /// Whether frames are timed on the GPU too.
    gpu_times: bool,
    gpu_timestamps: Option<&'static str>,
}

/// Live input gathered from window and device events between sim ticks.
#[derive(Debug, Default)]
struct LiveInput {
    /// Keys and buttons down right now.
    held: Input,
    /// Keys and buttons pressed since the last tick, even if already
    /// released: the next tick sees them held, so a press and release
    /// between two ticks (a touchpad tap, a quick click on a fast display)
    /// isn't lost (ADR-0063).
    pressed: Input,
    /// Raw mouse motion accumulated since the last sim tick consumed it —
    /// handed to the next tick whole, then reset (see `run_due_ticks`), so
    /// no motion is lost on a frame that runs no tick or applied twice on a
    /// frame that runs several.
    mouse_delta: MouseDelta,
}

impl LiveInput {
    fn set_key(&mut self, key: KeyCode, down: bool) {
        self.held.set_held(key, down);
        if down {
            self.pressed.set_held(key, true);
        }
    }

    fn set_button(&mut self, button: MouseButton, down: bool) {
        self.held.set_button_held(button, down);
        if down {
            self.pressed.set_button_held(button, true);
        }
    }

    /// What the next tick sees: held now or pressed since the last tick.
    /// Clears the presses and the motion, which belong to that tick only.
    fn take_tick(&mut self) -> (Input, MouseDelta) {
        let input = self.held.union(&std::mem::take(&mut self.pressed));
        (input, std::mem::take(&mut self.mouse_delta))
    }
}

fn map_mouse_button(button: WinitMouseButton) -> Option<MouseButton> {
    match button {
        WinitMouseButton::Left => Some(MouseButton::Left),
        WinitMouseButton::Right => Some(MouseButton::Right),
        WinitMouseButton::Middle => Some(MouseButton::Middle),
        WinitMouseButton::Back => Some(MouseButton::Back),
        WinitMouseButton::Forward => Some(MouseButton::Forward),
        WinitMouseButton::Other(_) => None,
    }
}

fn map_key(code: WinitKeyCode) -> Option<KeyCode> {
    match code {
        WinitKeyCode::KeyA => Some(KeyCode::A),
        WinitKeyCode::KeyB => Some(KeyCode::B),
        WinitKeyCode::KeyC => Some(KeyCode::C),
        WinitKeyCode::KeyD => Some(KeyCode::D),
        WinitKeyCode::KeyE => Some(KeyCode::E),
        WinitKeyCode::KeyF => Some(KeyCode::F),
        WinitKeyCode::KeyG => Some(KeyCode::G),
        WinitKeyCode::KeyH => Some(KeyCode::H),
        WinitKeyCode::KeyI => Some(KeyCode::I),
        WinitKeyCode::KeyJ => Some(KeyCode::J),
        WinitKeyCode::KeyK => Some(KeyCode::K),
        WinitKeyCode::KeyL => Some(KeyCode::L),
        WinitKeyCode::KeyM => Some(KeyCode::M),
        WinitKeyCode::KeyN => Some(KeyCode::N),
        WinitKeyCode::KeyO => Some(KeyCode::O),
        WinitKeyCode::KeyP => Some(KeyCode::P),
        WinitKeyCode::KeyQ => Some(KeyCode::Q),
        WinitKeyCode::KeyR => Some(KeyCode::R),
        WinitKeyCode::KeyS => Some(KeyCode::S),
        WinitKeyCode::KeyT => Some(KeyCode::T),
        WinitKeyCode::KeyU => Some(KeyCode::U),
        WinitKeyCode::KeyV => Some(KeyCode::V),
        WinitKeyCode::KeyW => Some(KeyCode::W),
        WinitKeyCode::KeyX => Some(KeyCode::X),
        WinitKeyCode::KeyY => Some(KeyCode::Y),
        WinitKeyCode::KeyZ => Some(KeyCode::Z),
        WinitKeyCode::Digit0 => Some(KeyCode::Digit0),
        WinitKeyCode::Digit1 => Some(KeyCode::Digit1),
        WinitKeyCode::Digit2 => Some(KeyCode::Digit2),
        WinitKeyCode::Digit3 => Some(KeyCode::Digit3),
        WinitKeyCode::Digit4 => Some(KeyCode::Digit4),
        WinitKeyCode::Digit5 => Some(KeyCode::Digit5),
        WinitKeyCode::Digit6 => Some(KeyCode::Digit6),
        WinitKeyCode::Digit7 => Some(KeyCode::Digit7),
        WinitKeyCode::Digit8 => Some(KeyCode::Digit8),
        WinitKeyCode::Digit9 => Some(KeyCode::Digit9),
        WinitKeyCode::ArrowUp => Some(KeyCode::Up),
        WinitKeyCode::ArrowDown => Some(KeyCode::Down),
        WinitKeyCode::ArrowLeft => Some(KeyCode::Left),
        WinitKeyCode::ArrowRight => Some(KeyCode::Right),
        WinitKeyCode::Space => Some(KeyCode::Space),
        WinitKeyCode::Enter => Some(KeyCode::Enter),
        WinitKeyCode::Tab => Some(KeyCode::Tab),
        WinitKeyCode::Escape => Some(KeyCode::Escape),
        WinitKeyCode::ShiftLeft => Some(KeyCode::LeftShift),
        WinitKeyCode::ShiftRight => Some(KeyCode::RightShift),
        WinitKeyCode::ControlLeft => Some(KeyCode::LeftControl),
        WinitKeyCode::ControlRight => Some(KeyCode::RightControl),
        WinitKeyCode::AltLeft => Some(KeyCode::LeftAlt),
        WinitKeyCode::AltRight => Some(KeyCode::RightAlt),
        _ => None,
    }
}

/// Whether `run_due_ticks` ran out of banked time or hit `--max-ticks`.
#[derive(Debug, PartialEq, Eq)]
enum DueTicks {
    Ran,
    ReachedMaxTicks,
}

/// The most sim ticks one frame runs; see [`run_due_ticks`].
const MAX_TICKS_PER_FRAME: u32 = 5;

/// Runs every whole `sim.dt` the accumulator has banked, through `step`.
///
/// Each tick gets its own `Input` and `MouseDelta` from `LiveInput::
/// take_tick`, inserted into `Resources` and handed to `step` (which
/// passes it on to scripts). Mouse motion is a delta, so it goes to
/// exactly one tick: all the motion gathered since the last tick goes to
/// the next tick, and the following ticks in the same frame see zero. A
/// frame that banks no whole tick keeps its motion for the next one. A key
/// or button pressed since the last tick is held for the next tick even if
/// it was already released, the same idea for presses (ADR-0063). Inserting
/// one snapshot per *frame* instead (the old behavior) dropped the motion
/// of every frame that ran no tick (most frames, on a display faster than
/// the 60 Hz sim) and applied it twice on a frame that ran two, so mouse
/// look was both too slow and uneven (campsite P22).
///
/// At most [`MAX_TICKS_PER_FRAME`] run per call. A sim slower than real
/// time would otherwise bank more each frame than it could run, spending
/// ever longer catching up (the "spiral of death"); past the cap the
/// leftover time is dropped, and the game visibly slows down instead.
fn run_due_ticks(
    sim: &mut Sim,
    accumulator: &mut f32,
    live: &mut LiveInput,
    max_ticks: Option<u64>,
    mut step: impl FnMut(&mut Sim, &Input) -> Result<(), CliError>,
) -> Result<DueTicks, CliError> {
    for ran in 0.. {
        if *accumulator < sim.dt {
            break;
        }
        if ran == MAX_TICKS_PER_FRAME {
            *accumulator = 0.0;
            break;
        }
        let (input, mouse_delta) = live.take_tick();
        sim.resources.insert(input.clone());
        sim.resources.insert(mouse_delta);
        step(sim, &input)?;
        *accumulator -= sim.dt;
        if max_ticks.is_some_and(|m| sim.tick >= m) {
            return Ok(DueTicks::ReachedMaxTicks);
        }
    }
    Ok(DueTicks::Ran)
}

impl ApplicationHandler for App<'_> {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }

        let window = match event_loop.create_window(
            Window::default_attributes()
                .with_inner_size(winit::dpi::PhysicalSize::new(self.width, self.height))
                .with_title("Weft"),
        ) {
            Ok(w) => Arc::new(w),
            Err(e) => {
                self.error = Some(CliError::play_window_init_failed(&e.to_string()));
                event_loop.exit();
                return;
            }
        };

        match WindowRenderer::new(window.clone(), self.width, self.height, self.backends) {
            Ok(mut renderer) => {
                renderer.set_gpu_timing(self.gpu_times);
                self.renderer = Some(renderer);
            }
            Err(e) => {
                self.error = Some(CliError::from_render_error(&e));
                event_loop.exit();
                return;
            }
        }

        // Grab + hide the cursor for mouse-look: `Locked` (no cursor
        // movement at all, just raw deltas) is preferred, but X11 only
        // supports `Confined` (cursor stays on-screen but does move) —
        // verified against winit 0.30.13's own X11 backend, which
        // hard-errors `Locked` as unsupported. Neither is fatal if it
        // fails (e.g. an unusual platform/compositor) — same "log and
        // keep going" posture as a missing audio device below.
        if window.set_cursor_grab(CursorGrabMode::Locked).is_err() {
            if let Err(e) = window.set_cursor_grab(CursorGrabMode::Confined) {
                eprintln!("warning: cursor grab not supported on this platform, continuing without mouse-look capture ({e})");
            }
        }
        window.set_cursor_visible(false);
        // Discard any synthetic motion the grab call itself may have
        // generated before the first real frame.
        self.input.mouse_delta = MouseDelta::default();

        self.window = Some(window);
        self.last_instant = Some(Instant::now());
    }

    fn device_event(
        &mut self,
        _event_loop: &ActiveEventLoop,
        _device_id: DeviceId,
        event: DeviceEvent,
    ) {
        if let DeviceEvent::MouseMotion { delta: (dx, dy) } = event {
            self.input.mouse_delta.dx += dx as f32;
            self.input.mouse_delta.dy += dy as f32;
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::KeyboardInput {
                event:
                    KeyEvent {
                        physical_key: PhysicalKey::Code(code),
                        state,
                        ..
                    },
                ..
            } => {
                if code == WinitKeyCode::Escape && state == ElementState::Pressed {
                    event_loop.exit();
                    return;
                }
                if let Some(key) = map_key(code) {
                    self.input.set_key(key, state == ElementState::Pressed);
                }
            }
            WindowEvent::MouseInput { state, button, .. } => {
                if let Some(button) = map_mouse_button(button) {
                    self.input
                        .set_button(button, state == ElementState::Pressed);
                }
            }
            WindowEvent::Resized(size) => {
                self.width = size.width;
                self.height = size.height;
                if let Some(renderer) = &mut self.renderer {
                    renderer.resize(size.width, size.height);
                }
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let now = Instant::now();
        let elapsed = now
            .duration_since(self.last_instant.unwrap_or(now))
            .as_secs_f32();
        self.last_instant = Some(now);
        // Clamp against a "spiral of death" catch-up burst after a real
        // stall (e.g. the window being dragged) — better to visibly slow
        // down than to run an unbounded number of sim ticks in one go.
        self.accumulator += elapsed.min(0.25);

        let (dumpers, components) = (&self.dumpers, self.components);
        let host = &mut self.host;
        let sim_start = Instant::now();
        match run_due_ticks(
            &mut self.sim,
            &mut self.accumulator,
            &mut self.input,
            self.max_ticks,
            |sim, input| {
                crate::step_and_dispatch_with_input(sim, dumpers, host.as_mut(), components, input)
            },
        ) {
            Ok(DueTicks::Ran) => {}
            Ok(DueTicks::ReachedMaxTicks) => {
                event_loop.exit();
                return;
            }
            Err(e) => {
                self.error = Some(e);
                event_loop.exit();
                return;
            }
        }

        let sim_ms = sim_start.elapsed().as_secs_f64() * 1e3;

        if let Some(renderer) = &mut self.renderer {
            let environment = self
                .sim
                .resources
                .required::<engine_core::EnvironmentSettings>()
                .clone();
            if let Err(e) = renderer.render(&self.sim.world, &self.assets_dir, environment) {
                self.error = Some(CliError::from_render_error(&e));
                event_loop.exit();
                return;
            }
            self.frame_times.rendered(renderer.take_frame_timings());
            self.gpu_timestamps = renderer.gpu_timestamps();
        }
        self.frame_times.frame(f64::from(elapsed) * 1e3, sim_ms);
        if let Some(printed) = &mut self.print_frame_times {
            if printed.elapsed().as_secs_f32() >= 1.0 {
                *printed = Instant::now();
                if let Some(line) = self.frame_times.line() {
                    eprintln!("{line}");
                }
            }
        }
        if let Some(window) = &self.window {
            window.request_redraw();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Regression test for a real, previously-latent bug: `build` (and
    /// therefore `play`) must insert `AssetsDir`, or `animation_step`/
    /// `audio_step` silently no-op every tick in a live session — no
    /// window/event loop needed to catch this, since it's just a
    /// `Resources` lookup after `build` returns.
    #[test]
    fn assets_dir_is_inserted() {
        let components = crate::testbed::components();
        let systems = crate::testbed::systems();
        let (sim, _dumpers, _host) = build(
            Path::new("tests/fixtures/scenes/basic.toml"),
            1,
            Path::new("assets"),
            &components,
            &systems,
            None,
        )
        .unwrap();

        assert_eq!(
            sim.resources.get::<engine_core::AssetsDir>().map(|a| &a.0),
            Some(&PathBuf::from("assets")),
        );
    }

    fn basic_sim() -> Sim {
        let components = crate::testbed::components();
        let systems = crate::testbed::systems();
        build(
            Path::new("tests/fixtures/scenes/basic.toml"),
            1,
            Path::new("assets"),
            &components,
            &systems,
            None,
        )
        .unwrap()
        .0
    }

    /// Regression test (campsite P22): mouse motion reaches the sim once,
    /// whole, however frames and ticks line up. Frames that bank no tick
    /// keep their motion; a frame that runs several ticks gives it to the
    /// first only.
    #[test]
    fn mouse_motion_reaches_exactly_one_tick() {
        let mut sim = basic_sim();
        let dt = sim.dt;
        let mut accumulator = 0.0;
        let mut pending = LiveInput::default();
        let mut seen = Vec::new();
        let mut frame = |sim: &mut Sim, accumulator: &mut f32, pending: &mut LiveInput| {
            run_due_ticks(sim, accumulator, pending, None, |sim, _| {
                seen.push(*sim.resources.get::<MouseDelta>().unwrap());
                sim.step()
                    .map_err(|(name, e)| CliError::from_system_error(&name, sim.tick, &e))
            })
            .unwrap()
        };

        // Two fast frames that bank less than a tick: nothing runs, and
        // their motion waits.
        for dx in [3.0, 4.0] {
            pending.mouse_delta.dx += dx;
            accumulator += dt * 0.4;
            assert_eq!(
                frame(&mut sim, &mut accumulator, &mut pending),
                DueTicks::Ran
            );
        }
        assert_eq!(sim.tick, 0);

        // A slow frame that banks two ticks: the first gets all the
        // motion so far, the second none.
        pending.mouse_delta.dx += 5.0;
        pending.mouse_delta.dy -= 1.0;
        accumulator += dt * 1.7;
        frame(&mut sim, &mut accumulator, &mut pending);
        assert_eq!(sim.tick, 2);
        assert_eq!(
            seen,
            [MouseDelta { dx: 12.0, dy: -1.0 }, MouseDelta::default()]
        );
        assert_eq!(pending.mouse_delta, MouseDelta::default());
    }

    /// ADR-0063: a click (or key tap) pressed and released between two
    /// ticks is held for exactly the next tick; a button still down stays
    /// held; the tick's `Input` is both in `Resources` and handed to
    /// `step` (which gives it to scripts).
    #[test]
    fn a_press_between_ticks_reaches_one_tick() {
        let mut sim = basic_sim();
        let dt = sim.dt;
        let mut accumulator = 0.0;
        let mut live = LiveInput::default();
        let mut seen = Vec::new();
        let mut frame = |sim: &mut Sim, accumulator: &mut f32, live: &mut LiveInput| {
            run_due_ticks(sim, accumulator, live, None, |sim, input| {
                let resource = sim.resources.get::<Input>().unwrap();
                assert_eq!(
                    resource.is_button_held(MouseButton::Left),
                    input.is_button_held(MouseButton::Left)
                );
                seen.push((
                    input.is_button_held(MouseButton::Left),
                    input.is_button_held(MouseButton::Right),
                    input.is_held(KeyCode::Space),
                ));
                sim.step()
                    .map_err(|(name, e)| CliError::from_system_error(&name, sim.tick, &e))
            })
            .unwrap()
        };

        // A tap of the left button and of Space inside one frame, with no
        // tick in between; Right goes down and stays down.
        live.set_button(MouseButton::Left, true);
        live.set_button(MouseButton::Left, false);
        live.set_key(KeyCode::Space, true);
        live.set_key(KeyCode::Space, false);
        live.set_button(MouseButton::Right, true);
        accumulator += dt * 0.5;
        frame(&mut sim, &mut accumulator, &mut live);
        assert_eq!(sim.tick, 0);

        // The next frame banks two ticks: the taps reach the first only.
        accumulator += dt * 1.6;
        frame(&mut sim, &mut accumulator, &mut live);
        assert_eq!(seen, [(true, true, true), (false, true, false)]);
        assert!(!live.held.is_button_held(MouseButton::Left));
        assert!(live.held.is_button_held(MouseButton::Right));
    }

    #[test]
    fn run_due_ticks_stops_at_max_ticks() {
        let mut sim = basic_sim();
        let mut accumulator = sim.dt * 5.0;
        let mut pending = LiveInput::default();
        let ran = run_due_ticks(
            &mut sim,
            &mut accumulator,
            &mut pending,
            Some(2),
            |sim, _| {
                sim.step()
                    .map_err(|(name, e)| CliError::from_system_error(&name, sim.tick, &e))
            },
        );
        assert_eq!(ran.unwrap(), DueTicks::ReachedMaxTicks);
        assert_eq!(sim.tick, 2);
    }

    #[test]
    fn a_frame_runs_at_most_its_cap_and_drops_the_rest() {
        let mut sim = basic_sim();
        let mut accumulator = sim.dt * 12.5;
        let mut pending = LiveInput::default();
        let ran = run_due_ticks(&mut sim, &mut accumulator, &mut pending, None, |sim, _| {
            sim.step()
                .map_err(|(name, e)| CliError::from_system_error(&name, sim.tick, &e))
        });
        assert_eq!(ran.unwrap(), DueTicks::Ran);
        assert_eq!(sim.tick, u64::from(MAX_TICKS_PER_FRAME));
        assert_eq!(accumulator, 0.0);
    }
}
