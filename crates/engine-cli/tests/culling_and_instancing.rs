//! Frustum culling and instanced drawing (ADR-0055), through the real scene
//! text format → `engine render --format json` path: drawables that share
//! a mesh and a material are one draw, a different material splits them,
//! the camera's view culls what's out of it, a caster out of the camera's
//! view still shadows what's in it, and the counts are deterministic.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use assert_cmd::Command;

fn scratch_dir() -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "engine-cli-culling-test-{}-{n}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// One `[[entity]]` with a built-in mesh, a position and scale, and a
/// color.
fn mesh(name: &str, mesh: &str, position: [f32; 3], scale: [f32; 3], color: [f32; 3]) -> String {
    format!(
        "[[entity]]\nname = \"{name}\"\n\
         [entity.components.Transform]\nposition = {position:?}\nscale = {scale:?}\n\
         [entity.components.MeshRef]\nmesh = \"{mesh}\"\n\
         [entity.components.Material]\ncolor = {color:?}\n\n"
    )
}

/// A camera at `position` looking at `target` (MSAA off), a sun travelling
/// along `sun` that casts shadows, then `entities`.
fn scene(position: [f32; 3], target: [f32; 3], sun: [f32; 3], entities: &str) -> String {
    format!(
        "[[entity]]\nname = \"camera\"\n\
         [entity.components.Transform]\nposition = {position:?}\n\
         [entity.components.Camera]\ntarget = {target:?}\nfov_y_degrees = 40.0\nmsaa = 1\n\n\
         [[entity]]\nname = \"sun\"\n[entity.components.Transform]\nposition = [0.0, 0.0, 0.0]\n\
         [entity.components.Light]\ntype = \"directional\"\ndirection = {sun:?}\n\
         color = [1.0, 1.0, 1.0]\nintensity = 3.0\ncasts_shadow = true\n\n{entities}"
    )
}

/// Renders `text` at 128×128 and returns `--format json`'s `stats`, its
/// measured `timing` left out (ADR-0075), and the image.
fn render(dir: &Path, name: &str, text: &str) -> (serde_json::Value, image::RgbaImage) {
    let path = dir.join(format!("{name}.toml"));
    std::fs::write(&path, text).unwrap();
    let out = dir.join(format!("{name}.png"));
    let output = Command::cargo_bin("engine")
        .unwrap()
        .env_remove("DISPLAY")
        .args([
            "render",
            path.to_str().unwrap(),
            "--to",
            out.to_str().unwrap(),
        ])
        .args(["--width", "128", "--height", "128", "--format", "json"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "render failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    json["stats"].as_object_mut().unwrap().remove("timing");
    (
        json["stats"].clone(),
        image::open(&out).unwrap().into_rgba8(),
    )
}

const GREY: [f32; 3] = [0.7, 0.7, 0.7];

#[test]
fn shared_meshes_and_materials_are_one_draw_and_unseen_drawables_are_culled() {
    let dir = scratch_dir();
    let mut entities = mesh("ground", "plane", [0.0; 3], [5.0, 1.0, 5.0], [0.5; 3]);
    // Four grey cubes in a row, then a red one: two draws.
    for x in -2..2 {
        let position = [x as f32, 0.5, 0.0];
        entities += &mesh(&format!("cube{x}"), "cube", position, [0.5; 3], GREY);
    }
    entities += &mesh("red", "cube", [2.0, 0.5, 0.0], [0.5; 3], [0.8, 0.1, 0.1]);
    // Two more grey cubes behind the camera: culled.
    for z in [20, 24] {
        let position = [0.0, 0.5, z as f32];
        entities += &mesh(&format!("behind{z}"), "cube", position, [0.5; 3], GREY);
    }
    entities += &mesh("ball", "sphere", [0.0, 1.5, -1.0], [0.5; 3], GREY);
    let text = scene([0.0, 3.0, 8.0], [0.0; 3], [-0.4, -1.0, -0.3], &entities);
    let (stats, _) = render(&dir, "batched", &text);

    assert_eq!(stats["drawables"], 9);
    // The ground, the grey cubes, the red cube, the ball.
    assert_eq!(stats["main"]["views"], 1);
    assert_eq!(stats["main"]["draws"], 4);
    assert_eq!(stats["main"]["instances"], 7);
    assert_eq!(stats["main"]["culled"], 2);
    // Four cascades. A shadow draw is depth only, so the red cube batches
    // with the grey ones there: at most three draws a view.
    assert_eq!(stats["shadow"]["views"], 4);
    let shadow_draws = stats["shadow"]["draws"].as_u64().unwrap();
    assert!(shadow_draws <= 12, "{stats}");
    assert!(shadow_draws < stats["shadow"]["instances"].as_u64().unwrap());
    assert_eq!(stats["probes"]["views"], 0);

    // The same scene renders the same counts and pixels again.
    let (again, image) = render(&dir, "batched-again", &text);
    let (_, first) = render(&dir, "batched-third", &text);
    assert_eq!(again, stats);
    assert_eq!(image, first);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_caster_out_of_the_cameras_view_still_shadows_what_is_in_it() {
    let dir = scratch_dir();
    // Looking straight down at the ground from 10 m, 40° wide: about 7 m
    // of ground across. The sun comes in low from +x.
    let ground = mesh("ground", "plane", [0.0; 3], [10.0, 1.0, 10.0], [0.6; 3]);
    let sun = [-1.0, -0.5, 0.0];
    let camera = [0.0, 10.0, 0.01];
    // A cube 6 m off to the side and 3 m up, well out of the view, whose
    // shadow falls on the ground under the camera.
    let caster = mesh("caster", "cube", [6.0, 3.0, 0.0], [1.5; 3], GREY);
    let (stats, shadowed) = render(
        &dir,
        "caster",
        &scene(camera, [0.0; 3], sun, &(ground.clone() + &caster)),
    );
    let (_, lit) = render(&dir, "no-caster", &scene(camera, [0.0; 3], sun, &ground));

    assert_eq!(stats["main"]["instances"], 1, "{stats}");
    assert_eq!(stats["main"]["culled"], 1, "{stats}");
    let luma = |image: &image::RgbaImage| {
        let p = image.get_pixel(64, 64).0;
        u32::from(p[0]) + u32::from(p[1]) + u32::from(p[2])
    };
    assert!(
        luma(&shadowed) * 4 < luma(&lit) * 3,
        "the off-screen caster's shadow is missing: {} vs {}",
        luma(&shadowed),
        luma(&lit)
    );
    std::fs::remove_dir_all(&dir).ok();
}
