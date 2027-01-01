//! A run's frames drawn as it goes (ADR-0129): numbered pictures, each
//! the one `render` gives of that many ticks, and a video of them.

use std::path::{Path, PathBuf};
use std::process::Command;

use engine_cli::diagnostics::CliError;
use engine_cli::{Game, RenderRequest, Response};
use serde_json::Value;

/// Waves, ripples and what floats in them.
const SCENE: &str = "tests/fixtures/scenes/water.toml";
const SIZE: (u32, u32) = (64, 48);

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("engine-cli-sequence-{}", std::process::id()));
    let dir = dir.join(name);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Emitters, a fading beam, a body falling past a wall.
fn busy_scene(dir: &Path) -> PathBuf {
    let text = r#"
[[entity]]
name = "camera"
components.Transform = { position = [0.0, 1.0, 6.0] }
components.Camera = { target = [0.0, 1.0, 0.0] }

[[entity]]
name = "sun"
components.Transform = {}
components.Light = { type = "directional", direction = [-0.4, -1.0, -0.6], color = [1.0, 1.0, 1.0], intensity = 2.0, casts_shadow = true }

[[entity]]
name = "floor"
components.Transform = { scale = [12.0, 0.2, 12.0], position = [0.0, -0.9, 0.0] }
components.MeshRef = { mesh = "cube" }
components.Material = { color = [0.4, 0.5, 0.4] }

[[entity]]
name = "crate"
components.Transform = { position = [0.5, 2.5, 0.0] }
components.MeshRef = { mesh = "cube" }
components.Material = { color = [0.8, 0.3, 0.2] }
components.RigidBody = { body_type = "dynamic" }
components.Collider = { shape = { kind = "box", half_extents = [0.5, 0.5, 0.5] } }
components.InitialVelocity = { linear = [-4.0, 1.0, 0.0], angular = [0.0, 3.0, 5.0] }
components.ParticleEmitter = { rate = 200.0, lifetime = 0.3, space = "world", velocity_spread = [0.5, 0.5, 0.5] }

[[entity]]
name = "shot"
components.Beam = { start = [-3.0, 0.5, 1.0], end = [3.0, 2.0, 0.0], color = [6.0, 4.0, 1.0], duration = 0.2, despawn = true }

[[system]]
name = "beams"
[[system]]
name = "physics"
[[system]]
name = "particles"
"#;
    let path = dir.join("busy.toml");
    std::fs::write(&path, text).unwrap();
    path
}

fn request(scene: &Path, to: &Path, ticks: u64) -> RenderRequest {
    RenderRequest {
        scene: Some(scene.to_path_buf()),
        to: to.to_path_buf(),
        ticks: Some(ticks),
        width: Some(SIZE.0),
        height: Some(SIZE.1),
        assets_dir: Some("tests/fixtures/assets".into()),
        gpu_times: Some(false),
        ..Default::default()
    }
}

fn render(request: RenderRequest) -> Result<Value, CliError> {
    Game::engine().render_op(request).map(|r| r.into_json())
}

fn pixels(path: &Path) -> image::RgbaImage {
    image::open(path).unwrap().into_rgba8()
}

#[test]
fn each_frame_is_the_picture_of_its_tick() {
    let dir = scratch("each");
    for scene in [busy_scene(&dir), PathBuf::from(SCENE)] {
        let name = scene.file_stem().unwrap().to_str().unwrap().to_string();
        let json = render(RenderRequest {
            from: Some(3),
            every: Some(5),
            ..request(&scene, &dir.join(format!("{name}.png")), 19)
        })
        .unwrap();
        let sequence = &json["sequence"];
        // After 3, 8, 13 and 18 ticks.
        assert_eq!(sequence["frames"], 4, "{json}");
        assert_eq!(
            (&sequence["from"], &sequence["every"]),
            (&3.into(), &5.into())
        );
        assert_eq!(sequence["fps"], 12.0);
        let pattern = sequence["files"].as_str().unwrap();
        assert!(pattern.ends_with(&format!("{name}_%05d.png")));
        assert_eq!(json["stats"]["timing"]["frames"], 4);
        let mut last = None;
        for (i, ticks) in [3, 8, 13, 18].into_iter().enumerate() {
            let frame = pixels(Path::new(&pattern.replace("%05d", &format!("{i:05}"))));
            let alone = dir.join(format!("{name}-alone.png"));
            render(request(&scene, &alone, ticks)).unwrap();
            assert!(frame == pixels(&alone), "{name} after {ticks} ticks");
            assert!(last.as_ref() != Some(&frame), "{name}: nothing moved");
            last = Some(frame);
        }
        assert!(!Path::new(&pattern.replace("%05d", "00004")).exists());
    }
}

#[test]
fn what_makes_no_sequence_is_refused() {
    let dir = scratch("refused");
    let scene = busy_scene(&dir);
    let plain = || request(&scene, &dir.join("no.png"), 10);
    let cases = [
        (
            "every",
            RenderRequest {
                every: Some(0),
                ..plain()
            },
        ),
        (
            "every",
            RenderRequest {
                every: Some(11),
                ..plain()
            },
        ),
        (
            "from",
            RenderRequest {
                from: Some(0),
                ..plain()
            },
        ),
        (
            "from",
            RenderRequest {
                from: Some(11),
                ..plain()
            },
        ),
        (
            "frames",
            RenderRequest {
                every: Some(1),
                frames: Some(3),
                ..plain()
            },
        ),
        (
            "moving",
            RenderRequest {
                every: Some(1),
                moving: Some(true),
                ..plain()
            },
        ),
    ];
    for (field, request) in cases {
        let error = serde_json::to_value(render(request).unwrap_err()).unwrap();
        assert_eq!(error["code"], "INVALID_SEQUENCE", "{error}");
        assert_eq!(error["context"]["field"], field, "{error}");
    }
}

fn ffmpeg() -> bool {
    let found = Command::new("ffmpeg").arg("-version").output().is_ok();
    if !found {
        eprintln!("no ffmpeg here: a video isn't checked");
    }
    found
}

/// Every frame of it, decoded.
fn decoded(video: &Path, (width, height): (u32, u32)) -> Vec<image::RgbaImage> {
    let out = Command::new("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(video)
        .args(["-f", "rawvideo", "-pix_fmt", "rgba", "-"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let frames = out.stdout.chunks((width * height * 4) as usize);
    frames
        .map(|f| image::RgbaImage::from_raw(width, height, f.to_vec()).unwrap())
        .collect()
}

#[test]
fn an_mp4_is_every_tick_at_the_sims_speed() {
    if !ffmpeg() {
        return;
    }
    let dir = scratch("video");
    let scene = busy_scene(&dir);
    let to = dir.join("busy.mp4");
    // An odd side, which the codec can't have: a row is added.
    let json = render(RenderRequest {
        height: Some(47),
        ..request(&scene, &to, 24)
    })
    .unwrap();
    assert_eq!(json["sequence"]["frames"], 24);
    assert_eq!(json["sequence"]["fps"], 60.0);
    assert!(json["sequence"]["files"].is_null());
    let frames = decoded(&to, (SIZE.0, 48));
    assert_eq!(frames.len(), 24);
    for ticks in [1, 24] {
        let alone = dir.join("alone.png");
        render(RenderRequest {
            height: Some(47),
            ..request(&scene, &alone, ticks)
        })
        .unwrap();
        let (frame, alone) = (&frames[ticks as usize - 1], pixels(&alone));
        let off: u64 = alone
            .enumerate_pixels()
            .flat_map(|(x, y, p)| {
                let q = frame.get_pixel(x, y);
                (0..3).map(move |c| u64::from(p.0[c].abs_diff(q.0[c])))
            })
            .sum();
        let mean = off as f64 / f64::from(SIZE.0 * 47 * 3);
        assert!(mean < 6.0, "after {ticks} ticks it's {mean} off");
    }
    assert!(!dir.join("busy.mp4.partial").exists());

    // One that fails leaves the last one alone.
    let whole = std::fs::read(&to).unwrap();
    let broken = dir.join("broken.toml");
    let text = std::fs::read_to_string(&scene).unwrap();
    std::fs::write(
        &broken,
        text.replace(
            "MeshRef = { mesh = \"cube\" }\ncomponents.Material = { color = [0.8",
            "MeshRef = { mesh = { asset = \"00\" } }\ncomponents.Material = { color = [0.8",
        ),
    )
    .unwrap();
    assert!(render(request(&broken, &to, 5)).is_err());
    assert_eq!(std::fs::read(&to).unwrap(), whole);
    assert!(!dir.join("busy.mp4.partial").exists());
    // And one ffmpeg can't write says why.
    let nowhere = dir.join("no/such/place.mp4");
    let error = serde_json::to_value(render(request(&scene, &nowhere, 5)).unwrap_err()).unwrap();
    assert_eq!(error["code"], "RENDER_VIDEO_ERROR", "{error}");
    assert!(
        error["message"].as_str().unwrap().contains("No such file"),
        "{error}"
    );
}

#[test]
fn without_ffmpeg_a_video_is_refused_before_anything_runs() {
    let dir = scratch("none");
    let scene = busy_scene(&dir);
    let output = Command::new(assert_cmd::cargo::cargo_bin("engine"))
        .env("PATH", dir.join("empty"))
        .args(["render", scene.to_str().unwrap(), "--ticks", "100000000"])
        .arg("--to")
        .arg(dir.join("no.mp4"))
        .args(["--width", "32", "--height", "32", "--format", "json"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let error: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(error["error"]["code"], "RENDER_NO_FFMPEG", "{error}");
}
