//! View models (ADR-0122) and the HUD (ADR-0123) from scene files, and the
//! picture's size as a game's systems read it.

use std::path::PathBuf;

use assert_cmd::Command;
use engine_cli::{registry, Game, RenderRequest, Response, RunRequest};
use engine_core::scheduler::{SystemArgs, SystemError};
use engine_core::{HudQuad, ViewportSize};
use engine_scene::SystemRegistry;
use serde_json::{json, Value};

const SCENE: &str = "tests/fixtures/scenes/first_person_hud.toml";

/// `engine <args> --format json`: stdout's JSON, or stderr's `error`.
fn engine(args: &[&str]) -> Result<Value, Value> {
    let output = Command::cargo_bin("engine")
        .unwrap()
        .args(args)
        .args(["--format", "json"])
        .output()
        .unwrap();
    if output.status.success() {
        Ok(serde_json::from_slice(&output.stdout).unwrap())
    } else {
        let error: Value = serde_json::from_slice(&output.stderr).unwrap();
        Err(error["error"].clone())
    }
}

/// A directory of its own, removed when dropped.
struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("weft-hud-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn write(&self, text: &str) -> PathBuf {
        let path = self.0.join("scene.toml");
        std::fs::write(&path, text).unwrap();
        path
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn the_dump_says_only_what_was_set() {
    let world = engine(&["inspect", "--scene", SCENE, "--ticks", "1"]).unwrap();
    let of = |name: &str| {
        let entities = world["entities"].as_array().unwrap();
        let found = |e: &&Value| e["components"]["SceneName"] == name;
        entities.iter().find(found).unwrap()["components"].clone()
    };
    assert_eq!(of("rifle/body")["ViewModel"], json!({}));
    assert_eq!(of("camera")["Camera"]["view_model_fov_y_degrees"], 55.0);
    assert_eq!(of("ammo")["Text"]["anchor"], "bottom_right");
    assert_eq!(of("health")["HudQuad"]["anchor"], "bottom_left");

    // A scene with none of it dumps as it always did.
    let plain = Dir::new("plain");
    let scene = plain.write(
        "[[entity]]\nname = \"t\"\ncomponents.Text = { content = \"a\", x = 1, y = 2 }\n\
         [[entity]]\nname = \"c\"\ncomponents.Transform = {}\n\
         components.Camera = { target = [0, 0, -1] }\n",
    );
    let world = engine(&["inspect", "--scene", scene.to_str().unwrap()]).unwrap();
    let dump = world.to_string();
    assert!(!dump.contains("anchor") && !dump.contains("view_model"));
}

#[test]
fn a_render_has_both_and_is_the_same_twice() {
    let dir = Dir::new("render");
    let shot = |name: &str, more: &[&str]| {
        let to = dir.0.join(name);
        let mut args = vec!["render", SCENE, "--to", to.to_str().unwrap()];
        args.extend(["--ticks", "1", "--width", "640", "--height", "360"]);
        args.extend(more);
        let stats = engine(&args).unwrap()["stats"].clone();
        (image::open(&to).unwrap().to_rgba8(), stats)
    };
    let (image, stats) = shot("a.png", &[]);
    assert!(image == shot("b.png", &[]).0);
    // The crosshair and the health bar, a screen's width apart.
    assert_eq!(image.get_pixel(320, 180).0, [255; 4]);
    let health = image.get_pixel(30, 330).0;
    assert!(health[0] > 200 && health[1] < 100, "{health:?}");
    // From another viewpoint the rifle isn't held.
    let (_, beside) = shot("c.png", &["--camera", "0,1.6,0@0,1.55,-1@90"]);
    let drawn = |stats: &Value| stats["main"]["instances"].as_u64().unwrap();
    assert_eq!(drawn(&stats), drawn(&beside) + 2);
}

#[test]
fn what_a_scene_cant_have_fails_to_load() {
    let held =
        "components.MeshRef = { mesh = \"cube\" }\ncomponents.Material = { color = [1, 1, 1] }\n\
                components.ViewModel = {}\n";
    for (name, components, code, says) in [
        (
            "bare",
            "components.ViewModel = {}\n".to_string(),
            "SCENE_MISSING_COMPONENT",
            "ViewModel",
        ),
        (
            "solid",
            format!(
                "components.Transform = {{}}\n{held}\
                 components.RigidBody = {{ body_type = \"fixed\" }}\n\
                 components.Collider = {{ shape = {{ kind = \"sphere\", radius = 1.0 }} }}\n"
            ),
            "SCENE_COMPONENT_CONFLICT",
            "ViewModel",
        ),
        (
            "key",
            "components.ViewModel = { fov = 50 }\n".to_string(),
            "SCENE_COMPONENT_ERROR",
            "fov",
        ),
        (
            "quad",
            "components.HudQuad = { width = 10, height = -1 }\n".to_string(),
            "SCENE_COMPONENT_ERROR",
            "height",
        ),
        (
            "anchor",
            "components.Text = { content = \"a\", anchor = \"middle\" }\n".to_string(),
            "SCENE_COMPONENT_ERROR",
            "middle",
        ),
    ] {
        let dir = Dir::new(name);
        let scene = dir.write(&format!("[[entity]]\nname = \"it\"\n{components}"));
        let error = engine(&["run", scene.to_str().unwrap()]).unwrap_err();
        assert_eq!(error["code"], code, "{error}");
        assert!(error["message"].as_str().unwrap().contains(says), "{error}");
        assert_eq!(error["context"]["entity"], "it", "{error}");
    }
}

/// Every quad as wide as the picture: a bar a game sizes itself.
fn span(args: &mut SystemArgs) -> Result<(), SystemError> {
    let viewport = *args.resources.required::<ViewportSize>();
    for (_, quad) in args.world.query_mut::<&mut HudQuad>() {
        quad.width = viewport.width as f32;
        quad.height = viewport.height as f32 / 4.0;
    }
    Ok(())
}

fn systems() -> SystemRegistry {
    let mut systems = registry::systems();
    systems.register("span", span);
    systems
}

#[test]
fn a_games_systems_read_the_pictures_size() {
    let dir = Dir::new("viewport");
    let scene = dir.write(
        "[[entity]]\nname = \"camera\"\ncomponents.Transform = {}\n\
         components.Camera = { target = [0, 0, -1] }\n\
         [[entity]]\nname = \"sun\"\ncomponents.Transform = {}\n\
         components.Light = { type = \"directional\", direction = [0, -1, 0], color = [1, 1, 1], intensity = 1 }\n\
         [[entity]]\nname = \"bar\"\n\
         components.HudQuad = { width = 1, height = 1, anchor = \"bottom_left\", color = [0, 1, 0] }\n\
         [[system]]\nname = \"span\"\n",
    );
    let game = Game::new("spans", registry::components, systems);
    for (width, height) in [(1280u32, 720u32), (1920, 1080)] {
        let to = dir.0.join("shot.png");
        let request = RenderRequest {
            scene: Some(scene.clone()),
            to: to.clone(),
            ticks: Some(1),
            width: Some(width),
            height: Some(height),
            ..Default::default()
        };
        game.render_op(request).unwrap();
        let image = image::open(&to).unwrap().to_rgba8();
        let green = [0, 255, 0, 255];
        for x in [0, width - 1] {
            assert_eq!(image.get_pixel(x, height - 1).0, green);
            assert_eq!(image.get_pixel(x, height - height / 4).0, green);
            assert_ne!(image.get_pixel(x, height - height / 4 - 1).0, green);
        }
    }
    // Where nothing is drawn, the game's own render size.
    let run = |game: &Game| {
        let request = RunRequest {
            scene: Some(scene.clone()),
            ticks: Some(1),
            ..Default::default()
        };
        let world = game.run_op(request).unwrap().into_json();
        let entities = world["world"]["entities"].as_array().unwrap().clone();
        let bar = entities
            .iter()
            .find(|e| e["components"]["SceneName"] == "bar");
        bar.unwrap()["components"]["HudQuad"]["width"]
            .as_f64()
            .unwrap()
    };
    assert_eq!(run(&game), 256.0);
    assert_eq!(run(&game.with_resolution(1600, 900)), 1600.0);
}
