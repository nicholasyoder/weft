//! The HUD's anchors and flat quads (ADR-0123), at the sizes a player has.

use std::path::Path;

use engine_core::{Anchor, HudQuad, Transform, ViewportSize};
use engine_render::{
    render_scene, render_scene_with_context, Camera, EnvironmentSettings, Light, LightKind,
    RenderContext, Text, Tonemap,
};
use glam::{Vec2, Vec3};
use image::{Rgba, RgbaImage};

const SIZES: [(u32, u32); 3] = [(1280, 720), (1920, 1080), (641, 359)];
/// What's drawn behind everything.
const CLEAR: Rgba<u8> = Rgba([63, 63, 80, 255]);

/// Nothing to see, to read a HUD off.
fn world() -> hecs::World {
    let mut world = hecs::World::new();
    world.spawn((
        Transform::default(),
        Camera {
            target: Vec3::NEG_Z,
            fov_y_degrees: 60.0,
            near: 0.1,
            far: 100.0,
            exposure: 0.0,
            tonemap: Tonemap::None,
            msaa: 1,
            bloom: 0.0,
            shadow_distance: 50.0,
            view_model_fov_y_degrees: None,
        },
    ));
    world.spawn((
        Transform::default(),
        Light {
            kind: LightKind::Directional {
                direction: Vec3::NEG_Y,
            },
            color: [1.0; 3],
            intensity: 0.0,
            casts_shadow: false,
        },
    ));
    world
}

fn render(world: &hecs::World, (width, height): (u32, u32)) -> RgbaImage {
    render_scene(
        world,
        width,
        height,
        Path::new("unused"),
        EnvironmentSettings::default(),
    )
    .unwrap()
}

fn text(content: &str, anchor: Anchor, x: f32, y: f32) -> Text {
    Text {
        content: content.to_string(),
        x,
        y,
        size: 32.0,
        color: [1.0; 3],
        font: None,
        anchor,
    }
}

/// The box around what isn't clear, its far corner past the last pixel.
fn drawn(image: &RgbaImage) -> (Vec2, Vec2) {
    let mut low = Vec2::INFINITY;
    let mut high = Vec2::ZERO;
    for (x, y, _) in image.enumerate_pixels().filter(|(_, _, p)| **p != CLEAR) {
        low = low.min(Vec2::new(x as f32, y as f32));
        high = high.max(Vec2::new(x as f32 + 1.0, y as f32 + 1.0));
    }
    assert!(high.x > 0.0, "nothing is drawn");
    (low, high)
}

/// Every pixel of it, and no other, at every anchor and size.
#[test]
fn a_quad_is_where_its_anchor_puts_it() {
    let (w, h) = (60.0, 24.0);
    for size in SIZES {
        let (width, height) = (size.0 as f32, size.1 as f32);
        let (middle, center) = (((width - w) / 2.0).floor(), ((height - h) / 2.0).floor());
        let (right, bottom) = (width - w, height - h);
        for (anchor, x, y) in [
            (Anchor::TopLeft, 0.0, 0.0),
            (Anchor::TopCenter, middle, 0.0),
            (Anchor::TopRight, right, 0.0),
            (Anchor::CenterLeft, 0.0, center),
            (Anchor::Center, middle, center),
            (Anchor::CenterRight, right, center),
            (Anchor::BottomLeft, 0.0, bottom),
            (Anchor::BottomCenter, middle, bottom),
            (Anchor::BottomRight, right, bottom),
        ] {
            // Off the edge it hangs from, always right and down.
            let inset = (Vec2::splat(0.5) - anchor.fraction()) * 32.0;
            let mut world = world();
            world.spawn((HudQuad {
                x: inset.x,
                y: inset.y,
                width: w,
                height: h,
                anchor,
                ..HudQuad::default()
            },));
            let image = render(&world, size);
            let low = Vec2::new(x, y) + inset;
            assert_eq!(
                drawn(&image),
                (low, low + Vec2::new(w, h)),
                "{anchor:?} at {size:?}"
            );
            let lit = image
                .pixels()
                .filter(|p| **p == Rgba([255, 255, 255, 255]))
                .count();
            assert_eq!(lit, 60 * 24, "{anchor:?} at {size:?}: solid");
        }
    }
}

/// Text keeps its distance from what it hangs from whatever the size, and
/// is drawn the same there.
#[test]
fn text_is_where_its_anchor_puts_it() {
    for anchor in Anchor::ALL {
        let f = anchor.fraction();
        let inset = (Vec2::splat(0.5) - f) * 32.0;
        let from_anchor = SIZES.map(|size| {
            let mut world = world();
            world.spawn((text("24 / 90\nHHH", anchor, inset.x, inset.y),));
            let image = render(&world, size);
            let (low, high) = drawn(&image);
            let screen = Vec2::new(size.0 as f32, size.1 as f32);
            let at = (f * screen).floor();
            (low - at, high - at)
        });
        for (low, high) in &from_anchor {
            let (first_low, first_high) = from_anchor[0];
            // Half a pixel of an odd size is rounded off.
            let near = |a: Vec2, b: Vec2| (a - b).abs().max_element() <= 1.0;
            assert!(
                near(*low, first_low) && near(*high, first_high),
                "{anchor:?}: {from_anchor:?}"
            );
            // Its own side of where it hangs, as far in as it's been moved:
            // glyphs have a little room around them.
            let (low, high) = (*low - inset, *high - inset);
            for axis in 0..2 {
                let (low, high) = (low[axis], high[axis]);
                match f[axis] {
                    0.0 => assert!((0.0..14.0).contains(&low), "{anchor:?}: {low}"),
                    1.0 => assert!((-14.0..=0.0).contains(&high), "{anchor:?}: {high}"),
                    _ => assert!((low + high).abs() < 14.0, "{anchor:?}: {low} to {high}"),
                }
            }
        }
    }
}

/// The lines of a right-anchored block end together, and of a centred one
/// share a middle.
#[test]
fn each_line_is_aligned_by_the_anchor() {
    let lines = |anchor: Anchor| {
        let mut world = world();
        world.spawn((text("HHHHHH\nHH", anchor, 0.0, 0.0),));
        let image = render(&world, (640, 360));
        let (low, high) = drawn(&image);
        let split = ((low.y + high.y) / 2.0) as u32;
        let part = |y: u32, h: u32| {
            let (low, high) = drawn(&image::imageops::crop_imm(&image, 0, y, 640, h).to_image());
            (low.x, high.x)
        };
        (part(0, split), part(split, 360 - split))
    };
    let (long, short) = lines(Anchor::CenterLeft);
    assert!((long.0 - short.0).abs() <= 1.0 && long.1 > short.1 + 20.0);
    let (long, short) = lines(Anchor::CenterRight);
    assert!((long.1 - short.1).abs() <= 1.0 && long.0 + 20.0 < short.0);
    let (long, short) = lines(Anchor::Center);
    assert!((long.0 + long.1 - short.0 - short.1).abs() <= 2.0);
    assert!(long.0 + 10.0 < short.0);
}

/// By layer, then entity, then under every text, in linear light as the
/// text is.
#[test]
fn quads_cover_each_other_by_layer_and_lie_under_text() {
    let quad = |color: [f32; 3], alpha: f32, layer: i32| HudQuad {
        width: 40.0,
        height: 40.0,
        color,
        alpha,
        layer,
        anchor: Anchor::Center,
        ..HudQuad::default()
    };
    let (red, green, blue) = ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]);
    let middle = |quads: &[HudQuad]| {
        let mut world = world();
        world.spawn_batch(quads.iter().map(|q| (*q,)));
        render(&world, (64, 64)).get_pixel(32, 32).0
    };
    assert_eq!(
        middle(&[quad(red, 1.0, 0), quad(green, 1.0, 0)]),
        [0, 255, 0, 255]
    );
    assert_eq!(
        middle(&[quad(blue, 1.0, 2), quad(red, 1.0, 1), quad(green, 1.0, -3)]),
        [0, 0, 255, 255]
    );
    let half = middle(&[quad(red, 1.0, 0), quad(blue, 0.5, 1)]);
    assert!(
        (186..=189).contains(&half[0]) && half[0].abs_diff(half[2]) <= 1 && half[1] == 0,
        "{half:?}"
    );
    assert_eq!(middle(&[quad(red, 0.0, 0)]), CLEAR.0);

    let mut world = world();
    world.spawn((text("HH", Anchor::Center, 0.0, 0.0),));
    world.spawn((quad([0.2, 0.0, 0.0], 1.0, 100),));
    let image = render(&world, (64, 64));
    assert!(image.pixels().any(|p| *p == Rgba([255, 255, 255, 255])));
}

/// The HUD is laid out anew for each size one context draws.
#[test]
fn a_resized_context_lays_it_out_again() {
    let mut world = world();
    world.spawn((HudQuad {
        width: 30.0,
        height: 10.0,
        x: -5.0,
        y: -5.0,
        anchor: Anchor::BottomRight,
        ..HudQuad::default()
    },));
    world.spawn((text("+", Anchor::Center, 0.0, 0.0),));
    let mut ctx = RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap();
    for (w, h) in [(1280, 720), (1920, 1080), (1280, 720)] {
        let image = render_scene_with_context(
            &mut ctx,
            &world,
            w,
            h,
            Path::new("unused"),
            EnvironmentSettings::default(),
        )
        .unwrap();
        assert!(image == render(&world, (w, h)), "{w}x{h}");
        assert_eq!(image.get_pixel(w - 6, h - 6).0, [255; 4]);
        assert_eq!(*image.get_pixel(w - 5, h - 5), CLEAR);
    }
}

#[test]
fn a_bad_quad_is_an_error() {
    for (bad, says) in [
        (
            HudQuad {
                width: f32::NAN,
                ..HudQuad::default()
            },
            "width",
        ),
        (
            HudQuad {
                alpha: 2.0,
                ..HudQuad::default()
            },
            "alpha",
        ),
        (
            HudQuad {
                x: f32::INFINITY,
                ..HudQuad::default()
            },
            "x must",
        ),
    ] {
        let mut world = world();
        world.spawn((bad, engine_core::SceneName("bar".into())));
        let err = render_scene(
            &world,
            32,
            32,
            Path::new("unused"),
            EnvironmentSettings::default(),
        )
        .unwrap_err();
        assert_eq!(err.code(), "RENDER_INVALID_HUD_QUAD");
        assert!(err.to_string().contains("bar"), "{err}");
        assert!(err.to_string().contains(says), "{err}");
    }
    assert_eq!(ViewportSize::default(), ViewportSize::new(256, 256));
}

fn context() -> RenderContext {
    RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap()
}

/// The picture of `content` alone on the screen, and the box around it.
fn ink(
    ctx: &mut RenderContext,
    content: &str,
    font: Option<&str>,
    store: &Path,
) -> (RgbaImage, (Vec2, Vec2)) {
    let mut world = world();
    world.spawn((Text {
        font: font.map(str::to_string),
        ..text(content, Anchor::TopLeft, 10.0, 10.0)
    },));
    let environment = EnvironmentSettings::default();
    let image = render_scene_with_context(ctx, &world, 640, 80, store, environment).unwrap();
    let around = drawn(&image);
    (image, around)
}

/// What a game writes that isn't ASCII (ADR-0129), in the engine's own
/// font: each its own sign, not the box for one that's missing.
#[test]
fn text_beyond_ascii_is_drawn() {
    let ctx = &mut context();
    let nowhere = Path::new("unused");
    let signs = "—–…•×°“”‘’·«»¡¿£€©±½²µéèêëñüöäåçßøæÉÑÜ";
    // All of them first: from here on the atlas stays as it is.
    ink(ctx, &format!("{signs}\u{E123}"), None, nowhere);
    let missing = ink(ctx, "\u{E123}", None, nowhere).0;
    let mut seen: Vec<(char, RgbaImage)> = Vec::new();
    for ch in signs.chars() {
        let (image, _) = ink(ctx, &ch.to_string(), None, nowhere);
        assert!(image != missing, "{ch} isn't in the font");
        for (other, theirs) in &seen {
            assert!(image != *theirs, "{ch} is drawn as {other}");
        }
        seen.push((ch, image));
    }
    // Every character of a line has its place: 18 of them, 16 pixels each.
    let (_, (low, high)) = ink(ctx, "DOWN — RESPAWNING…", None, nowhere);
    assert!(low.x >= 10.0 && low.x < 14.0, "{low}");
    assert!((high.x - (10.0 + 18.0 * 16.0)).abs() <= 3.0, "{high}");
    // The dash is between the words, at half the letters' height.
    let (_, (top, bottom)) = ink(ctx, "N", None, nowhere);
    let (_, (dash_top, dash_bottom)) = ink(ctx, "—", None, nowhere);
    assert!(dash_top.y > top.y + 4.0 && dash_bottom.y < bottom.y - 4.0);
    // What only says how to shape text has no place and no box.
    assert_eq!(
        ink(ctx, "A\u{FE0F}\u{200D}\tB", None, nowhere).0,
        ink(ctx, "AB", None, nowhere).0
    );
}

/// An atlas made again for a new character draws what it had as before.
#[test]
fn a_new_character_leaves_the_others_as_they_were() {
    let mut ctx = context();
    let mut frame = |content: &str| {
        let mut world = world();
        world.spawn((text(content, Anchor::TopLeft, 10.0, 10.0),));
        let environment = EnvironmentSettings::default();
        render_scene_with_context(&mut ctx, &world, 320, 60, Path::new("unused"), environment)
            .unwrap()
    };
    let before = frame("Ammo 24/90");
    let dashed = frame("Ammo — 24/90");
    assert!(dashed != before);
    let after = frame("Ammo 24/90");
    for (a, b) in before.pixels().zip(after.pixels()) {
        for c in 0..3 {
            assert!(a.0[c].abs_diff(b.0[c]) <= 2, "{a:?} {b:?}");
        }
    }
    // A great many at once, in a wider atlas, don't crowd one out.
    let many: String = (0xA1..0x900).filter_map(char::from_u32).collect();
    frame(&many);
    assert_eq!(frame("Ammo — 24/90").dimensions(), dashed.dimensions());
    for (a, b) in dashed.pixels().zip(frame("Ammo — 24/90").pixels()) {
        for c in 0..3 {
            assert!(a.0[c].abs_diff(b.0[c]) <= 2, "{a:?} {b:?}");
        }
    }
}

/// A font without a character borrows the engine's own.
#[test]
fn an_imported_font_borrows_what_it_lacks() {
    let dir = std::env::temp_dir().join(format!("engine-render-hud-{}", std::process::id()));
    let store = engine_assets::AssetStore::new(&dir);
    let bytes = std::fs::read("../../games/sandbox/assets-src/PressStart2P-Regular.ttf").unwrap();
    let hash = store.put(&bytes).unwrap();
    let ctx = &mut context();
    let pixel = Some(hash.as_str());
    let (own, _) = ink(ctx, "N", pixel, &dir);
    assert!(own != ink(ctx, "N", None, &dir).0, "its own N");
    // U+2551, two bars, is in one and not the other.
    ink(ctx, "║\u{E123}", pixel, &dir);
    let borrowed = ink(ctx, "║", pixel, &dir).0;
    assert!(borrowed != ink(ctx, "\u{E123}", pixel, &dir).0);
    std::fs::remove_dir_all(&dir).ok();
}
