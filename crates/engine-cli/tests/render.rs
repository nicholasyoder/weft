use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use assert_cmd::Command;

const RENDER_SCENE: &str = "tests/fixtures/scenes/render_basic.toml";
const GOLDEN: &str = "tests/fixtures/scenes/render_basic.golden.png";
const RENDER_IMPORTED_SCENE: &str = "tests/fixtures/scenes/render_imported.toml";
const IMPORTED_GOLDEN: &str = "tests/fixtures/scenes/render_imported.golden.png";
const IMPORTED_ASSETS_DIR: &str = "tests/fixtures/assets";
const RENDER_IMPORTED_MULTI_SCENE: &str = "tests/fixtures/scenes/render_imported_multi.toml";
const IMPORTED_MULTI_GOLDEN: &str = "tests/fixtures/scenes/render_imported_multi.golden.png";
const RENDER_TEXT_SCENE: &str = "tests/fixtures/scenes/render_text.toml";
const TEXT_GOLDEN: &str = "tests/fixtures/scenes/render_text.golden.png";
const ANIMATION_SCENE: &str = "tests/fixtures/scenes/animation_demo.toml";
const ANIMATION_GOLDEN: &str = "tests/fixtures/scenes/render_animation.golden.png";
const ANIMATION_ASSETS_DIR: &str = "tests/fixtures/assets";
const PBR_TEXTURE_SCENE: &str = "tests/fixtures/scenes/render_pbr_texture.toml";
const PBR_TEXTURE_GOLDEN: &str = "tests/fixtures/scenes/render_pbr_texture.golden.png";
const PBR_TEXTURE_ASSETS_DIR: &str = "tests/fixtures/assets";
const NORMAL_MAP_SCENE: &str = "tests/fixtures/scenes/render_normal_map.toml";
const NORMAL_MAP_GOLDEN: &str = "tests/fixtures/scenes/render_normal_map.golden.png";
const NORMAL_MAP_ASSETS_DIR: &str = "tests/fixtures/assets";
const MULTI_LIGHT_SCENE: &str = "tests/fixtures/scenes/render_multi_light.toml";
const MULTI_LIGHT_GOLDEN: &str = "tests/fixtures/scenes/render_multi_light.golden.png";
const SHADOW_SCENE: &str = "tests/fixtures/scenes/render_shadow.toml";
const SHADOW_GOLDEN: &str = "tests/fixtures/scenes/render_shadow.golden.png";
const AMBIENT_ENVIRONMENT_SCENE: &str = "tests/fixtures/scenes/render_ambient_environment.toml";
const AMBIENT_ENVIRONMENT_GOLDEN: &str =
    "tests/fixtures/scenes/render_ambient_environment.golden.png";
const HDR_SCENE: &str = "tests/fixtures/scenes/render_hdr.toml";
const HDR_GOLDEN: &str = "tests/fixtures/scenes/render_hdr.golden.png";
const SKYBOX_SCENE: &str = "tests/fixtures/scenes/render_skybox.toml";
const SKYBOX_GOLDEN: &str = "tests/fixtures/scenes/render_skybox.golden.png";
const SKYBOX_ASSETS_DIR: &str = "tests/fixtures/assets";
const UV_TILING_SCENE: &str = "tests/fixtures/scenes/render_uv_tiling.toml";
const UV_TILING_GOLDEN: &str = "tests/fixtures/scenes/render_uv_tiling.golden.png";
const UV_TILING_ASSETS_DIR: &str = "tests/fixtures/assets";
const EMISSIVE_SCENE: &str = "tests/fixtures/scenes/render_emissive.toml";
const EMISSIVE_GOLDEN: &str = "tests/fixtures/scenes/render_emissive.golden.png";
const EMISSIVE_ASSETS_DIR: &str = "tests/fixtures/assets";
const BLOOM_SCENE: &str = "tests/fixtures/scenes/render_bloom.toml";
const BLOOM_GOLDEN: &str = "tests/fixtures/scenes/render_bloom.golden.png";
const PARTICLES_SCENE: &str = "tests/fixtures/scenes/render_particles.toml";
const PARTICLES_GOLDEN: &str = "tests/fixtures/scenes/render_particles.golden.png";
const CROSSFADE_SCENE: &str = "tests/fixtures/scenes/render_environment_crossfade.toml";
const CROSSFADE_GOLDEN: &str = "tests/fixtures/scenes/render_environment_crossfade.golden.png";
const SUN_DISC_SCENE: &str = "tests/fixtures/scenes/render_sun_disc.toml";
const SUN_DISC_GOLDEN: &str = "tests/fixtures/scenes/render_sun_disc.golden.png";
const CROSSFADE_ASSETS_DIR: &str = "tests/fixtures/assets";
const OCCLUSION_SCENE: &str = "tests/fixtures/scenes/render_occlusion.toml";
const OCCLUSION_GOLDEN: &str = "tests/fixtures/scenes/render_occlusion.golden.png";
const OCCLUSION_ASSETS_DIR: &str = "tests/fixtures/assets";
const ALPHA_SCENE: &str = "tests/fixtures/scenes/render_alpha.toml";
const ALPHA_GOLDEN: &str = "tests/fixtures/scenes/render_alpha.golden.png";
const SEE_THROUGH_SCENE: &str = "tests/fixtures/scenes/render_see_through.toml";
const SEE_THROUGH_GOLDEN: &str = "tests/fixtures/scenes/render_see_through.golden.png";
const TWO_SIDED_SCENE: &str = "tests/fixtures/scenes/render_two_sided.toml";
const TWO_SIDED_GOLDEN: &str = "tests/fixtures/scenes/render_two_sided.golden.png";
const SPOT_LIGHT_SCENE: &str = "tests/fixtures/scenes/render_spot_light.toml";
const SPOT_LIGHT_GOLDEN: &str = "tests/fixtures/scenes/render_spot_light.golden.png";
const GROUND_SCENE: &str = "tests/fixtures/scenes/render_ground.toml";
const GROUND_GOLDEN: &str = "tests/fixtures/scenes/render_ground.golden.png";
const SPOT_SHADOW_SCENE: &str = "tests/fixtures/scenes/render_spot_shadow.toml";
const SPOT_SHADOW_GOLDEN: &str = "tests/fixtures/scenes/render_spot_shadow.golden.png";
const POINT_SHADOW_SCENE: &str = "tests/fixtures/scenes/render_point_shadow.toml";
const POINT_SHADOW_GOLDEN: &str = "tests/fixtures/scenes/render_point_shadow.golden.png";
const CUTOUT_LOCAL_SHADOW_SCENE: &str = "tests/fixtures/scenes/render_cutout_local_shadow.toml";
const CUTOUT_LOCAL_SHADOW_GOLDEN: &str =
    "tests/fixtures/scenes/render_cutout_local_shadow.golden.png";
const ONE_SIDED_SHADOW_SCENE: &str = "tests/fixtures/scenes/render_one_sided_shadow.toml";
const ONE_SIDED_SHADOW_GOLDEN: &str = "tests/fixtures/scenes/render_one_sided_shadow.golden.png";
const LIGHT_PROBES_SCENE: &str = "tests/fixtures/scenes/render_light_probes.toml";
const LIGHT_PROBES_GOLDEN: &str = "tests/fixtures/scenes/render_light_probes.golden.png";
const LIGHT_PROBE_BLEND_SCENE: &str = "tests/fixtures/scenes/render_light_probe_blend.toml";
const LIGHT_PROBE_BLEND_GOLDEN: &str = "tests/fixtures/scenes/render_light_probe_blend.golden.png";
const LIGHT_PROBE_PARALLAX_SCENE: &str = "tests/fixtures/scenes/render_light_probe_parallax.toml";
const LIGHT_PROBE_PARALLAX_GOLDEN: &str =
    "tests/fixtures/scenes/render_light_probe_parallax.golden.png";

/// Per-channel tolerance for the golden-image comparison. Not blind byte
/// equality: `lavapipe`/Mesa version drift across machines can shift
/// software-rasterized pixels slightly even for an unchanged scene — the
/// roadmap calls this out explicitly as an accepted trade-off.
const MAX_CHANNEL_DIFF: i16 = 8;

/// Up to this fraction of pixels may exceed `MAX_CHANNEL_DIFF`, as long as
/// none exceeds `MAX_OUTLIER_DIFF`. Trilinear/anisotropic filtering of
/// minified textures is implementation-defined (LOD precision, footprint
/// shape), so radv and lavapipe disagree by up to ~20 on a handful of
/// texels in the textured goldens (ADR-0026). A real regression — e.g.
/// losing mips, which brings back aliasing — moves many pixels by far more.
///
/// The outlier cap is 48, not 32, since MSAA (ADR-0032): an edge that
/// passes almost exactly through a sample point can be covered on one
/// driver and not the other, which moves that pixel by a quarter of the
/// edge's contrast. The suite's strongest edge (bright geometry against the
/// dark clear color) is ~190 levels, so one flipped sample of four is ≤ 48.
/// Seen once, at the frame-edge corner of the shared ground plane (34 in
/// `render_ambient_environment` on lavapipe vs. radv).
const MAX_OUTLIER_FRACTION: f64 = 0.01;
const MAX_OUTLIER_DIFF: i16 = 48;

fn scratch_png() -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!(
        "engine-cli-render-test-{}-{n}.png",
        std::process::id()
    ))
}

fn images_match_within_tolerance(a: &image::RgbaImage, b: &image::RgbaImage) -> bool {
    if a.dimensions() != b.dimensions() {
        return false;
    }
    let mut outliers = 0usize;
    for (pa, pb) in a.pixels().zip(b.pixels()) {
        let diff =
            pa.0.iter()
                .zip(pb.0.iter())
                .map(|(&ca, &cb)| (ca as i16 - cb as i16).abs())
                .max()
                .unwrap_or(0);
        if diff > MAX_OUTLIER_DIFF {
            return false;
        }
        if diff > MAX_CHANNEL_DIFF {
            outliers += 1;
        }
    }
    outliers as f64 <= MAX_OUTLIER_FRACTION * (a.width() * a.height()) as f64
}

#[test]
fn render_matches_golden_image_within_tolerance() {
    let out = scratch_png();
    Command::cargo_bin("engine")
        .unwrap()
        .env_remove("DISPLAY")
        .args([
            "render",
            RENDER_SCENE,
            "--to",
            out.to_str().unwrap(),
            "--width",
            "64",
            "--height",
            "64",
        ])
        .assert()
        .success();

    let fresh = image::open(&out).unwrap().into_rgba8();
    let golden = image::open(GOLDEN).unwrap().into_rgba8();
    assert!(
        images_match_within_tolerance(&fresh, &golden),
        "rendered image drifted from the golden reference (tolerance {MAX_CHANNEL_DIFF}/channel, {MAX_OUTLIER_FRACTION} outliers up to {MAX_OUTLIER_DIFF})"
    );
}

#[test]
fn cli_render_subcommand_works_with_no_display_server() {
    let out = scratch_png();
    Command::cargo_bin("engine")
        .unwrap()
        .env_remove("DISPLAY")
        .args([
            "render",
            RENDER_SCENE,
            "--to",
            out.to_str().unwrap(),
            "--width",
            "32",
            "--height",
            "32",
            "--format",
            "json",
        ])
        .assert()
        .success()
        .stdout(predicates::str::contains("\"status\":\"ok\""));

    let image = image::open(&out).unwrap();
    assert_eq!((image.width(), image.height()), (32, 32));
}

/// Rendered at 128², not 64²: the Cesium logo's hard texel edges are where
/// radv and lavapipe filter differently (ADR-0026), and how far apart they
/// land scales with how brightly the box is lit. At 64² those edges were
/// 0.98% of the frame under image-based lighting (ADR-0031), against a 1%
/// budget; at 128² they're 0.42%, since edges grow with width and the frame
/// with its square.
#[test]
fn render_of_imported_gltf_asset_matches_golden_image_within_tolerance() {
    let out = scratch_png();
    Command::cargo_bin("engine")
        .unwrap()
        .env_remove("DISPLAY")
        .args([
            "render",
            RENDER_IMPORTED_SCENE,
            "--to",
            out.to_str().unwrap(),
            "--assets-dir",
            IMPORTED_ASSETS_DIR,
            "--width",
            "128",
            "--height",
            "128",
        ])
        .assert()
        .success();

    let fresh = image::open(&out).unwrap().into_rgba8();
    let golden = image::open(IMPORTED_GOLDEN).unwrap().into_rgba8();
    assert!(
        images_match_within_tolerance(&fresh, &golden),
        "rendered image drifted from the golden reference (tolerance {MAX_CHANNEL_DIFF}/channel, {MAX_OUTLIER_FRACTION} outliers up to {MAX_OUTLIER_DIFF})"
    );
}

#[test]
fn render_of_a_multi_part_imported_gltf_matches_golden_image_within_tolerance() {
    // Proves the multi-mesh/multi-primitive import arc (ADR-0020) end-to-end
    // in a real render, not just via unit-level asset-hash checks: two
    // sibling entities (imported from `multi_mesh.gltf`, each a separate
    // `MeshRef`) both draw, at their file-baked relative offset, in one
    // scene — the same "definition of done" bar every other render golden
    // in this file already holds itself to.
    let out = scratch_png();
    Command::cargo_bin("engine")
        .unwrap()
        .env_remove("DISPLAY")
        .args([
            "render",
            RENDER_IMPORTED_MULTI_SCENE,
            "--to",
            out.to_str().unwrap(),
            "--assets-dir",
            IMPORTED_ASSETS_DIR,
            "--width",
            "64",
            "--height",
            "64",
        ])
        .assert()
        .success();

    let fresh = image::open(&out).unwrap().into_rgba8();
    let golden = image::open(IMPORTED_MULTI_GOLDEN).unwrap().into_rgba8();
    assert!(
        images_match_within_tolerance(&fresh, &golden),
        "rendered image drifted from the golden reference (tolerance {MAX_CHANNEL_DIFF}/channel, {MAX_OUTLIER_FRACTION} outliers up to {MAX_OUTLIER_DIFF})"
    );
}

#[test]
fn render_of_text_over_a_3d_scene_matches_golden_image_within_tolerance() {
    let out = scratch_png();
    Command::cargo_bin("engine")
        .unwrap()
        .env_remove("DISPLAY")
        .args([
            "render",
            RENDER_TEXT_SCENE,
            "--to",
            out.to_str().unwrap(),
            "--width",
            "64",
            "--height",
            "64",
        ])
        .assert()
        .success();

    let fresh = image::open(&out).unwrap().into_rgba8();
    let golden = image::open(TEXT_GOLDEN).unwrap().into_rgba8();
    assert!(
        images_match_within_tolerance(&fresh, &golden),
        "rendered image drifted from the golden reference (tolerance {MAX_CHANNEL_DIFF}/channel, {MAX_OUTLIER_FRACTION} outliers up to {MAX_OUTLIER_DIFF})"
    );
}

/// The concrete GPU-skinning-through-the-real-binary proof: `animation_demo`
/// run for 30 ticks (0.5s at the default timestep) puts its forearm joint at
/// 45°, visibly bent compared to its bind pose — see
/// `crates/engine-cli/tests/animation.rs` for the matching numeric
/// `JointPalette` assertion this golden image is the rendered counterpart
/// of.
#[test]
fn render_of_a_metallic_roughness_textured_mesh_matches_golden_image_within_tolerance() {
    let out = scratch_png();
    Command::cargo_bin("engine")
        .unwrap()
        .env_remove("DISPLAY")
        .args([
            "render",
            PBR_TEXTURE_SCENE,
            "--to",
            out.to_str().unwrap(),
            "--assets-dir",
            PBR_TEXTURE_ASSETS_DIR,
            "--width",
            "64",
            "--height",
            "64",
        ])
        .assert()
        .success();

    let fresh = image::open(&out).unwrap().into_rgba8();
    let golden = image::open(PBR_TEXTURE_GOLDEN).unwrap().into_rgba8();
    assert!(
        images_match_within_tolerance(&fresh, &golden),
        "rendered image drifted from the golden reference (tolerance {MAX_CHANNEL_DIFF}/channel, {MAX_OUTLIER_FRACTION} outliers up to {MAX_OUTLIER_DIFF})"
    );
}

#[test]
fn render_of_a_normal_mapped_mesh_matches_golden_image_within_tolerance() {
    let out = scratch_png();
    Command::cargo_bin("engine")
        .unwrap()
        .env_remove("DISPLAY")
        .args([
            "render",
            NORMAL_MAP_SCENE,
            "--to",
            out.to_str().unwrap(),
            "--assets-dir",
            NORMAL_MAP_ASSETS_DIR,
            "--width",
            "64",
            "--height",
            "64",
        ])
        .assert()
        .success();

    let fresh = image::open(&out).unwrap().into_rgba8();
    let golden = image::open(NORMAL_MAP_GOLDEN).unwrap().into_rgba8();
    assert!(
        images_match_within_tolerance(&fresh, &golden),
        "rendered image drifted from the golden reference (tolerance {MAX_CHANNEL_DIFF}/channel, {MAX_OUTLIER_FRACTION} outliers up to {MAX_OUTLIER_DIFF})"
    );
}

#[test]
fn render_of_a_skinned_animated_mesh_matches_golden_image_within_tolerance() {
    let out = scratch_png();
    Command::cargo_bin("engine")
        .unwrap()
        .env_remove("DISPLAY")
        .args([
            "render",
            ANIMATION_SCENE,
            "--to",
            out.to_str().unwrap(),
            "--assets-dir",
            ANIMATION_ASSETS_DIR,
            "--ticks",
            "30",
            "--width",
            "64",
            "--height",
            "64",
        ])
        .assert()
        .success();

    let fresh = image::open(&out).unwrap().into_rgba8();
    let golden = image::open(ANIMATION_GOLDEN).unwrap().into_rgba8();
    assert!(
        images_match_within_tolerance(&fresh, &golden),
        "rendered image drifted from the golden reference (tolerance {MAX_CHANNEL_DIFF}/channel, {MAX_OUTLIER_FRACTION} outliers up to {MAX_OUTLIER_DIFF})"
    );
}

/// Two colored point lights plus a dim directional fill, visibly
/// distinguishable — the concrete proof the multi-light shader loop
/// actually runs through the real binary, not just `extract_scene`'s unit
/// coverage (see Phase 4 / ADR-0019).
#[test]
fn render_of_a_multi_light_scene_matches_golden_image_within_tolerance() {
    let out = scratch_png();
    Command::cargo_bin("engine")
        .unwrap()
        .env_remove("DISPLAY")
        .args([
            "render",
            MULTI_LIGHT_SCENE,
            "--to",
            out.to_str().unwrap(),
            "--width",
            "64",
            "--height",
            "64",
        ])
        .assert()
        .success();

    let fresh = image::open(&out).unwrap().into_rgba8();
    let golden = image::open(MULTI_LIGHT_GOLDEN).unwrap().into_rgba8();
    assert!(
        images_match_within_tolerance(&fresh, &golden),
        "rendered image drifted from the golden reference (tolerance {MAX_CHANNEL_DIFF}/channel, {MAX_OUTLIER_FRACTION} outliers up to {MAX_OUTLIER_DIFF})"
    );
}

/// A cube casting a visible shadow onto the ground plane below it — the
/// concrete proof the shadow-map pass actually darkens occluded fragments
/// through the real binary, not just `extract_scene`'s unit coverage (see
/// Phase 5 / ADR-0019).
#[test]
fn render_of_a_shadow_casting_scene_matches_golden_image_within_tolerance() {
    let out = scratch_png();
    Command::cargo_bin("engine")
        .unwrap()
        .env_remove("DISPLAY")
        .args([
            "render",
            SHADOW_SCENE,
            "--to",
            out.to_str().unwrap(),
            "--width",
            "64",
            "--height",
            "64",
        ])
        .assert()
        .success();

    let fresh = image::open(&out).unwrap().into_rgba8();
    let golden = image::open(SHADOW_GOLDEN).unwrap().into_rgba8();
    assert!(
        images_match_within_tolerance(&fresh, &golden),
        "rendered image drifted from the golden reference (tolerance {MAX_CHANNEL_DIFF}/channel, {MAX_OUTLIER_FRACTION} outliers up to {MAX_OUTLIER_DIFF})"
    );
}

/// A metallic, low-roughness sphere whose sun-facing side is lit directly
/// while its far side gets zero direct light — proof through the real
/// binary that hemisphere ambient (see the ambient-lighting ADR) keeps a
/// metal's unlit side reading as an environment-tinted reflection instead
/// of flat near-black, and that a scene's `[environment]` table actually
/// reaches the shader.
#[test]
fn render_of_an_environment_lit_scene_matches_golden_image_within_tolerance() {
    let out = scratch_png();
    Command::cargo_bin("engine")
        .unwrap()
        .env_remove("DISPLAY")
        .args([
            "render",
            AMBIENT_ENVIRONMENT_SCENE,
            "--to",
            out.to_str().unwrap(),
            "--width",
            "64",
            "--height",
            "64",
        ])
        .assert()
        .success();

    let fresh = image::open(&out).unwrap().into_rgba8();
    let golden = image::open(AMBIENT_ENVIRONMENT_GOLDEN)
        .unwrap()
        .into_rgba8();
    assert!(
        images_match_within_tolerance(&fresh, &golden),
        "rendered image drifted from the golden reference (tolerance {MAX_CHANNEL_DIFF}/channel, {MAX_OUTLIER_FRACTION} outliers up to {MAX_OUTLIER_DIFF})"
    );
}

/// HDR target + tone mapping, through the real CLI: a sun bright enough
/// that the lit faces would clip to flat white without the tone-map pass,
/// authored with a non-default `exposure` and an explicit `tonemap`.
#[test]
fn render_of_an_overexposed_hdr_scene_matches_golden_image_within_tolerance() {
    let out = scratch_png();
    Command::cargo_bin("engine")
        .unwrap()
        .env_remove("DISPLAY")
        .args([
            "render",
            HDR_SCENE,
            "--to",
            out.to_str().unwrap(),
            "--width",
            "64",
            "--height",
            "64",
        ])
        .assert()
        .success();

    let fresh = image::open(&out).unwrap().into_rgba8();
    let golden = image::open(HDR_GOLDEN).unwrap().into_rgba8();
    assert!(
        images_match_within_tolerance(&fresh, &golden),
        "rendered image drifted from the golden reference (tolerance {MAX_CHANNEL_DIFF}/channel, {MAX_OUTLIER_FRACTION} outliers up to {MAX_OUTLIER_DIFF})"
    );
}

#[test]
fn render_of_an_hdr_skybox_matches_golden_image_within_tolerance() {
    let out = scratch_png();
    Command::cargo_bin("engine")
        .unwrap()
        .env_remove("DISPLAY")
        .args([
            "render",
            SKYBOX_SCENE,
            "--to",
            out.to_str().unwrap(),
            "--assets-dir",
            SKYBOX_ASSETS_DIR,
            "--width",
            "64",
            "--height",
            "64",
        ])
        .assert()
        .success();

    let fresh = image::open(&out).unwrap().into_rgba8();
    let golden = image::open(SKYBOX_GOLDEN).unwrap().into_rgba8();
    assert!(
        images_match_within_tolerance(&fresh, &golden),
        "rendered image drifted from the golden reference (tolerance {MAX_CHANNEL_DIFF}/channel, {MAX_OUTLIER_FRACTION} outliers up to {MAX_OUTLIER_DIFF})"
    );
}

/// Material UV transform (ADR-0028): a 4×4-tiled ground plane, and a cube
/// tiled 2×1 with a half-tile u offset. Reviewed at 256² against the same
/// scene with the UV fields removed (one stretched tile on the plane, one
/// per cube face). The texture is deliberately smooth: hard texel edges
/// tiled across the screen put radv and lavapipe over the outlier budget.
#[test]
fn render_of_uv_tiled_materials_matches_golden_image_within_tolerance() {
    let out = scratch_png();
    Command::cargo_bin("engine")
        .unwrap()
        .env_remove("DISPLAY")
        .args([
            "render",
            UV_TILING_SCENE,
            "--to",
            out.to_str().unwrap(),
            "--assets-dir",
            UV_TILING_ASSETS_DIR,
            "--width",
            "256",
            "--height",
            "256",
        ])
        .assert()
        .success();

    let fresh = image::open(&out).unwrap().into_rgba8();
    let golden = image::open(UV_TILING_GOLDEN).unwrap().into_rgba8();
    assert!(
        images_match_within_tolerance(&fresh, &golden),
        "rendered image drifted from the golden reference (tolerance {MAX_CHANNEL_DIFF}/channel, {MAX_OUTLIER_FRACTION} outliers up to {MAX_OUTLIER_DIFF})"
    );
}

/// Emissive materials (ADR-0037) in a dim scene: an HDR ember sphere, a
/// soft blue cube below 1, and a small cube whose emission is masked by
/// the smooth uv_tile texture, next to a plain cube. Reviewed at 256²
/// against the same scene with the emissive lines removed, where the three
/// emitters are near-black. radv and lavapipe differ by at most 8.
#[test]
fn render_of_emissive_materials_matches_golden_image_within_tolerance() {
    let out = scratch_png();
    Command::cargo_bin("engine")
        .unwrap()
        .env_remove("DISPLAY")
        .args([
            "render",
            EMISSIVE_SCENE,
            "--to",
            out.to_str().unwrap(),
            "--assets-dir",
            EMISSIVE_ASSETS_DIR,
            "--width",
            "256",
            "--height",
            "256",
        ])
        .assert()
        .success();

    let fresh = image::open(&out).unwrap().into_rgba8();
    let golden = image::open(EMISSIVE_GOLDEN).unwrap().into_rgba8();
    assert!(
        images_match_within_tolerance(&fresh, &golden),
        "rendered image drifted from the golden reference (tolerance {MAX_CHANNEL_DIFF}/channel, {MAX_OUTLIER_FRACTION} outliers up to {MAX_OUTLIER_DIFF})"
    );
}

/// Bloom (ADR-0038) at `Camera.bloom = 0.08`, at night: the ember sphere
/// and the small white-hot cube glow softly into the dark around them,
/// while the dim blue emitter, the lit cubes and the sky stay crisp.
/// Reviewed against `render_bloom_off.toml` (the same scene with bloom 0),
/// which differs only around the two hot emitters. radv and lavapipe
/// differ by at most 2 per channel.
#[test]
fn render_of_bloom_matches_golden_image_within_tolerance() {
    let out = scratch_png();
    Command::cargo_bin("engine")
        .unwrap()
        .env_remove("DISPLAY")
        .args([
            "render",
            BLOOM_SCENE,
            "--to",
            out.to_str().unwrap(),
            "--width",
            "256",
            "--height",
            "256",
        ])
        .assert()
        .success();

    let fresh = image::open(&out).unwrap().into_rgba8();
    let golden = image::open(BLOOM_GOLDEN).unwrap().into_rgba8();
    assert!(
        images_match_within_tolerance(&fresh, &golden),
        "rendered image drifted from the golden reference (tolerance {MAX_CHANNEL_DIFF}/channel, {MAX_OUTLIER_FRACTION} outliers up to {MAX_OUTLIER_DIFF})"
    );
}

/// Additive particles (ADR-0039), at night with bloom 0.06: a campfire-like
/// fountain of flames over a disc plus a few sparks, after the default 60
/// ticks of the `particles` system (each emitter is then 3 s into its
/// run). The dark post in front hides the particles behind it (depth
/// test), and the hot cores glow (they're in the HDR frame before bloom).
/// radv and lavapipe differ by at most 2 per channel.
#[test]
fn render_of_additive_particles_matches_golden_image_within_tolerance() {
    let out = scratch_png();
    Command::cargo_bin("engine")
        .unwrap()
        .env_remove("DISPLAY")
        .args([
            "render",
            PARTICLES_SCENE,
            "--to",
            out.to_str().unwrap(),
            "--width",
            "256",
            "--height",
            "256",
        ])
        .assert()
        .success();

    let fresh = image::open(&out).unwrap().into_rgba8();
    let golden = image::open(PARTICLES_GOLDEN).unwrap().into_rgba8();
    assert!(
        images_match_within_tolerance(&fresh, &golden),
        "rendered image drifted from the golden reference (tolerance {MAX_CHANNEL_DIFF}/channel, {MAX_OUTLIER_FRACTION} outliers up to {MAX_OUTLIER_DIFF})"
    );
}

/// Environment-map crossfade (ADR-0040), halfway from the day test sky to
/// the dusk one, over a sky half blue, half orange. Both maps' suns are
/// taken out of the sky (ADR-0042; until then they showed at half
/// strength), and there's no shadow-casting light to draw a disc. The
/// mirror sphere reflects the mix, and the rough sphere and cube are lit
/// by both irradiances. Reviewed beside the same scene at blend 0 and 1.
#[test]
fn render_of_environment_crossfade_matches_golden_image_within_tolerance() {
    let out = scratch_png();
    Command::cargo_bin("engine")
        .unwrap()
        .env_remove("DISPLAY")
        .args([
            "render",
            CROSSFADE_SCENE,
            "--to",
            out.to_str().unwrap(),
            "--assets-dir",
            CROSSFADE_ASSETS_DIR,
            "--width",
            "256",
            "--height",
            "256",
        ])
        .assert()
        .success();

    let fresh = image::open(&out).unwrap().into_rgba8();
    let golden = image::open(CROSSFADE_GOLDEN).unwrap().into_rgba8();
    assert!(
        images_match_within_tolerance(&fresh, &golden),
        "rendered image drifted from the golden reference (tolerance {MAX_CHANNEL_DIFF}/channel, {MAX_OUTLIER_FRACTION} outliers up to {MAX_OUTLIER_DIFF})"
    );
}

/// The sun disc (ADR-0042): the crossfade golden's two skies at blend 0.5,
/// both maps' suns taken out, and one disc, 3 degrees across and dimmed
/// so its limb and the light's warm color show, exactly where the
/// shadow-casting light comes from. Reviewed at 512² beside the same scene
/// with the light turned (the disc moves with it) and with the default
/// size and intensity (a small white sun).
#[test]
fn render_of_the_sun_disc_matches_golden_image_within_tolerance() {
    let out = scratch_png();
    Command::cargo_bin("engine")
        .unwrap()
        .env_remove("DISPLAY")
        .args([
            "render",
            SUN_DISC_SCENE,
            "--to",
            out.to_str().unwrap(),
            "--assets-dir",
            CROSSFADE_ASSETS_DIR,
            "--width",
            "256",
            "--height",
            "256",
        ])
        .assert()
        .success();

    let fresh = image::open(&out).unwrap().into_rgba8();
    let golden = image::open(SUN_DISC_GOLDEN).unwrap().into_rgba8();
    assert!(
        images_match_within_tolerance(&fresh, &golden),
        "rendered image drifted from the golden reference (tolerance {MAX_CHANNEL_DIFF}/channel, {MAX_OUTLIER_FRACTION} outliers up to {MAX_OUTLIER_DIFF})"
    );
}

/// Occlusion maps (ADR-0043): three glossy cubes with one ORM texture,
/// unoccluded, at occlusion strength 0.5 and at 1. On the sky-lit front
/// faces the texture's grooves darken and the sky's sheen dims with the
/// strength; the sunlit tops barely change, since direct light isn't
/// occluded. Every pre-existing golden renders byte-identically with this
/// change (no material in them has an occlusion map).
#[test]
fn render_of_occlusion_maps_matches_golden_image_within_tolerance() {
    let out = scratch_png();
    Command::cargo_bin("engine")
        .unwrap()
        .env_remove("DISPLAY")
        .args([
            "render",
            OCCLUSION_SCENE,
            "--to",
            out.to_str().unwrap(),
            "--assets-dir",
            OCCLUSION_ASSETS_DIR,
            "--width",
            "256",
            "--height",
            "256",
        ])
        .assert()
        .success();

    let fresh = image::open(&out).unwrap().into_rgba8();
    let golden = image::open(OCCLUSION_GOLDEN).unwrap().into_rgba8();
    assert!(
        images_match_within_tolerance(&fresh, &golden),
        "rendered image drifted from the golden reference (tolerance {MAX_CHANNEL_DIFF}/channel, {MAX_OUTLIER_FRACTION} outliers up to {MAX_OUTLIER_DIFF})"
    );
}

/// ADR-0048: a cutout grille with its holes and their shadow, and the
/// box seen through a blended pane (ADR-0107) beside the same pane opaque.
#[test]
fn render_of_alpha_modes_matches_golden_image_within_tolerance() {
    let out = scratch_png();
    Command::cargo_bin("engine")
        .unwrap()
        .env_remove("DISPLAY")
        .args([
            "render",
            ALPHA_SCENE,
            "--to",
            out.to_str().unwrap(),
            "--assets-dir",
            IMPORTED_ASSETS_DIR,
            "--width",
            "256",
            "--height",
            "256",
        ])
        .assert()
        .success();

    let fresh = image::open(&out).unwrap().into_rgba8();
    let golden = image::open(ALPHA_GOLDEN).unwrap().into_rgba8();
    assert!(
        images_match_within_tolerance(&fresh, &golden),
        "rendered alpha-mode image drifted from the golden reference"
    );
    std::fs::remove_file(&out).ok();
}

/// ADR-0107 and ADR-0108: panes of three indices over bars, glass balls, a
/// pool over steps, sheets one behind the other, and smoke, soft and lit
/// beside unlit and cut off.
#[test]
fn render_of_see_through_things_matches_golden_image_within_tolerance() {
    let out = scratch_png();
    Command::cargo_bin("engine")
        .unwrap()
        .env_remove("DISPLAY")
        .args([
            "render",
            SEE_THROUGH_SCENE,
            "--to",
            out.to_str().unwrap(),
            "--assets-dir",
            IMPORTED_ASSETS_DIR,
            "--width",
            "320",
            "--height",
            "180",
        ])
        .assert()
        .success();

    let fresh = image::open(&out).unwrap().into_rgba8();
    let golden = image::open(SEE_THROUGH_GOLDEN).unwrap().into_rgba8();
    assert!(
        images_match_within_tolerance(&fresh, &golden),
        "rendered see-through image drifted from the golden reference"
    );
    std::fs::remove_file(&out).ok();
}

/// The ground-occluded lower hemisphere (ADR-0045): a sky map with no
/// ground in it, a brown `ground_albedo` standing in below the horizon,
/// and the camera on the objects' shadowed sides. The rough sphere's
/// underside and the cube's shadowed face are lit warm by the sunlit
/// ground instead of blue by the mirrored sky, and the mirror sphere
/// reflects the ground below its equator. Every pre-existing golden renders
/// byte-identically with this change (none sets a ground).
#[test]
fn render_of_a_ground_occluded_environment_matches_golden_image_within_tolerance() {
    let out = scratch_png();
    Command::cargo_bin("engine")
        .unwrap()
        .env_remove("DISPLAY")
        .args([
            "render",
            GROUND_SCENE,
            "--to",
            out.to_str().unwrap(),
            "--assets-dir",
            CROSSFADE_ASSETS_DIR,
            "--width",
            "256",
            "--height",
            "256",
        ])
        .assert()
        .success();

    let fresh = image::open(&out).unwrap().into_rgba8();
    let golden = image::open(GROUND_GOLDEN).unwrap().into_rgba8();
    assert!(
        images_match_within_tolerance(&fresh, &golden),
        "rendered image drifted from the golden reference (tolerance {MAX_CHANNEL_DIFF}/channel, {MAX_OUTLIER_FRACTION} outliers up to {MAX_OUTLIER_DIFF})"
    );
}

#[test]
fn rendering_a_scene_with_a_non_finite_exposure_is_a_structured_error() {
    let out = scratch_png();
    Command::cargo_bin("engine")
        .unwrap()
        .env_remove("DISPLAY")
        .args([
            "render",
            "tests/fixtures/scenes/render_invalid_exposure.toml",
            "--to",
            out.to_str().unwrap(),
        ])
        .assert()
        .failure()
        .stderr(predicates::str::contains("SCENE_COMPONENT_ERROR"));
}

#[test]
fn rendering_a_scene_with_an_unknown_tonemap_is_a_structured_error() {
    let out = scratch_png();
    Command::cargo_bin("engine")
        .unwrap()
        .env_remove("DISPLAY")
        .args([
            "render",
            "tests/fixtures/scenes/render_unknown_tonemap.toml",
            "--to",
            out.to_str().unwrap(),
        ])
        .assert()
        .failure()
        .stderr(predicates::str::contains("SCENE_COMPONENT_ERROR"))
        .stderr(predicates::str::contains("filmic"));
}

#[test]
fn rendering_a_scene_with_more_than_one_shadow_caster_is_a_structured_error() {
    let out = scratch_png();
    Command::cargo_bin("engine")
        .unwrap()
        .env_remove("DISPLAY")
        .args([
            "render",
            "tests/fixtures/scenes/render_multiple_shadow_casters.toml",
            "--to",
            out.to_str().unwrap(),
        ])
        .assert()
        .failure()
        .stderr(predicates::str::contains("RENDER_MULTIPLE_SHADOW_CASTERS"));
}

/// More shadow views than the local budget (ADR-0051) is a structured
/// error naming every local caster, not a dropped shadow.
#[test]
fn rendering_a_scene_over_the_local_shadow_budget_is_a_structured_error() {
    let out = scratch_png();
    let output = Command::cargo_bin("engine")
        .unwrap()
        .env_remove("DISPLAY")
        .args([
            "render",
            "tests/fixtures/scenes/render_shadow_budget.toml",
            "--to",
            out.to_str().unwrap(),
            "--format",
            "json",
        ])
        .assert()
        .failure()
        .get_output()
        .stderr
        .clone();
    let text = String::from_utf8_lossy(&output);
    let error: serde_json::Value = text
        .lines()
        .rev()
        .find_map(|line| serde_json::from_str(line).ok())
        .unwrap();
    assert_eq!(error["error"]["code"], "RENDER_SHADOW_BUDGET_EXCEEDED");
    assert_eq!(error["error"]["context"]["views"], 36);
    assert_eq!(error["error"]["context"]["budget"], 32);
    let views: Vec<_> = error["error"]["context"]["casters"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["views"].as_u64().unwrap())
        .collect();
    assert_eq!(views, [6, 6, 6, 6, 6, 1, 5]);
}

/// Writes a scene with a camera, a cube, and `n` point lights to a scratch
/// file. Generated rather than checked in: the cap is 1024 lights now
/// (ADR-0030), too many for a hand-written fixture.
fn n_light_scene(n: usize) -> PathBuf {
    let mut scene = String::from(
        "[[entity]]\nname = \"camera\"\n[entity.components.Transform]\nposition = [2.5, 2.0, 4.0]\n\
         [entity.components.Camera]\ntarget = [0.0, 0.0, 0.0]\nfov_y_degrees = 45.0\n\n\
         [[entity]]\nname = \"cube\"\n[entity.components.Transform]\nposition = [0.0, 0.0, 0.0]\n\
         [entity.components.MeshRef]\nmesh = \"cube\"\n\
         [entity.components.Material]\ncolor = [1.0, 1.0, 1.0]\n\n",
    );
    for i in 0..n {
        scene.push_str(&format!(
            "[[entity]]\nname = \"light_{i}\"\n[entity.components.Transform]\nposition = [{x}, 1.5, 0.0]\n\
             [entity.components.Light]\ntype = \"point\"\nrange = 5.0\ncolor = [1.0, 1.0, 1.0]\nintensity = 0.2\n\n",
            x = i as f32 * 0.01 - 1.0,
        ));
    }
    let path = scratch_png().with_extension("toml");
    std::fs::write(&path, scene).unwrap();
    path
}

#[test]
fn rendering_a_scene_with_more_than_four_lights_succeeds() {
    let scene = n_light_scene(5);
    let out = scratch_png();
    Command::cargo_bin("engine")
        .unwrap()
        .env_remove("DISPLAY")
        .args([
            "render",
            scene.to_str().unwrap(),
            "--to",
            out.to_str().unwrap(),
        ])
        .assert()
        .success();
    assert!(out.exists());
}

#[test]
fn rendering_a_scene_with_more_than_max_lights_is_a_structured_error() {
    let scene = n_light_scene(1025);
    let out = scratch_png();
    Command::cargo_bin("engine")
        .unwrap()
        .env_remove("DISPLAY")
        .args([
            "render",
            scene.to_str().unwrap(),
            "--to",
            out.to_str().unwrap(),
            "--format",
            "json",
        ])
        .assert()
        .failure()
        .stderr(predicates::str::contains(
            "\"code\":\"RENDER_TOO_MANY_LIGHTS\"",
        ));
}

/// A zero side, or one past the GPU's largest texture, is a structured
/// error naming the size and the limit, not a wgpu panic or an infinite
/// aspect ratio.
#[test]
fn rendering_at_an_invalid_size_is_a_structured_error() {
    for (width, height) in [("0", "64"), ("64", "0"), ("100000", "64")] {
        let out = scratch_png();
        let output = Command::cargo_bin("engine")
            .unwrap()
            .env_remove("DISPLAY")
            .args([
                "render",
                RENDER_SCENE,
                "--to",
                out.to_str().unwrap(),
                "--width",
                width,
                "--height",
                height,
                "--format",
                "json",
            ])
            .output()
            .unwrap();
        assert!(!output.status.success());
        // The last line: a Vulkan driver may print a warning before it.
        let stderr = String::from_utf8(output.stderr).unwrap();
        let err: serde_json::Value = serde_json::from_str(stderr.lines().last().unwrap()).unwrap();
        let err = &err["error"];
        assert_eq!(err["code"], "RENDER_INVALID_SIZE", "{err}");
        assert_eq!(err["context"]["width"], width.parse::<u32>().unwrap());
        assert_eq!(err["context"]["height"], height.parse::<u32>().unwrap());
        assert!(err["context"]["max"].as_u64().unwrap() >= 2048);
        assert!(!out.exists());
    }
}

#[test]
fn rendering_a_scene_with_an_unknown_asset_hash_is_a_structured_error() {
    let out = scratch_png();
    Command::cargo_bin("engine")
        .unwrap()
        .env_remove("DISPLAY")
        .args([
            "render",
            RENDER_IMPORTED_SCENE,
            "--to",
            out.to_str().unwrap(),
            "--assets-dir",
            "tests/fixtures/nonexistent-assets-dir",
        ])
        .assert()
        .failure()
        .stderr(predicates::str::contains("RENDER_ASSET_ERROR"));
}

#[test]
fn rendering_a_scenario_with_no_camera_is_a_structured_error() {
    let out = scratch_png();
    // `basic`'s scene-file source has no Camera entity.
    Command::cargo_bin("engine")
        .unwrap()
        .env_remove("DISPLAY")
        .args([
            "render",
            "tests/fixtures/scenes/physics_demo.toml",
            "--to",
            out.to_str().unwrap(),
        ])
        .assert()
        .failure()
        .stderr(predicates::str::contains("RENDER_NO_CAMERA"));
}

/// `render` dispatches the scene's Lua scripts every tick, like `inspect`
/// and `mix` — it used to step only the native systems, so a script's
/// writes never reached the image. A script that turns a cube red must
/// show red at the cube, and a scene without it must not.
#[test]
fn render_runs_the_scenes_scripts_every_tick() {
    let dir = scratch_png().with_extension("dir");
    std::fs::create_dir_all(&dir).unwrap();
    let script = dir.join("redden.lua");
    std::fs::write(
        &script,
        "function on_tick(components, tick, dt)\n\
         \x20   local m = components.Material\n\
         \x20   m.color = { 1.0, 0.0, 0.0 }\n\
         \x20   return { Material = m }\n\
         end\n",
    )
    .unwrap();
    let scene = |name: &str, script_table: &str| {
        let path = dir.join(format!("{name}.toml"));
        std::fs::write(
            &path,
            format!(
                "[[entity]]\nname = \"camera\"\n\n\
                 [entity.components.Transform]\nposition = [0.0, 0.0, 2.0]\n\n\
                 [entity.components.Camera]\ntarget = [0.0, 0.0, 0.0]\n\n\
                 [[entity]]\nname = \"cube\"\n\n\
                 [entity.components.Transform]\n\n\
                 [entity.components.MeshRef]\nmesh = \"cube\"\n\n\
                 [entity.components.Material]\ncolor = [1.0, 1.0, 1.0]\n\n{script_table}"
            ),
        )
        .unwrap();
        path
    };
    let center = |scene: &std::path::Path| {
        let out = dir.join(format!(
            "{}.png",
            scene.file_stem().unwrap().to_str().unwrap()
        ));
        Command::cargo_bin("engine")
            .unwrap()
            .env_remove("DISPLAY")
            .args([
                "render",
                scene.to_str().unwrap(),
                "--to",
                out.to_str().unwrap(),
                "--width",
                "64",
                "--height",
                "64",
                "--ticks",
                "1",
            ])
            .assert()
            .success();
        image::open(&out).unwrap().into_rgba8().get_pixel(32, 32).0
    };

    let plain = center(&scene("plain", ""));
    let scripted = center(&scene(
        "scripted",
        &format!(
            "[entity.components.Script]\npath = \"{}\"\nfunction = \"on_tick\"\n",
            script.display()
        ),
    ));
    assert!(
        plain[1] > 40 && u32::from(plain[1]) * 2 > u32::from(plain[0]),
        "the unscripted cube should be lit white: {plain:?}"
    );
    assert!(
        scripted[0] > 40
            && u32::from(scripted[0]) > 4 * u32::from(scripted[1])
            && u32::from(scripted[0]) > 4 * u32::from(scripted[2]),
        "the script should have turned the cube red: {scripted:?}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// ADR-0049: a rotated UV transform, and double-sided cutouts seen and
/// shadowing from the front and from behind.
#[test]
fn render_of_rotated_uvs_and_double_sided_cutouts_matches_golden_image_within_tolerance() {
    let out = scratch_png();
    Command::cargo_bin("engine")
        .unwrap()
        .env_remove("DISPLAY")
        .args([
            "render",
            TWO_SIDED_SCENE,
            "--to",
            out.to_str().unwrap(),
            "--assets-dir",
            IMPORTED_ASSETS_DIR,
            "--width",
            "256",
            "--height",
            "256",
        ])
        .assert()
        .success();

    let fresh = image::open(&out).unwrap().into_rgba8();
    let golden = image::open(TWO_SIDED_GOLDEN).unwrap().into_rgba8();
    assert!(
        images_match_within_tolerance(&fresh, &golden),
        "rendered two-sided image drifted from the golden reference"
    );
    std::fs::remove_file(&out).ok();
}

/// Spot lights (ADR-0050): a soft cone (inner 0°, outer 30°) and a hard-
/// edged one (inner 22°, outer 26°), each landing on a floor and climbing
/// the wall behind it, with the wall above the lights unlit.
#[test]
fn render_of_spot_lights_matches_golden_image_within_tolerance() {
    let out = scratch_png();
    Command::cargo_bin("engine")
        .unwrap()
        .env_remove("DISPLAY")
        .args([
            "render",
            SPOT_LIGHT_SCENE,
            "--to",
            out.to_str().unwrap(),
            "--width",
            "256",
            "--height",
            "256",
        ])
        .assert()
        .success();

    let fresh = image::open(&out).unwrap().into_rgba8();
    let golden = image::open(SPOT_LIGHT_GOLDEN).unwrap().into_rgba8();
    assert!(
        images_match_within_tolerance(&fresh, &golden),
        "rendered spot-light image drifted from the golden reference"
    );
    std::fs::remove_file(&out).ok();
}

/// Renders `scene` at 256² (with the fixture asset store) and compares it
/// with `golden`.
fn assert_matches_golden_256(scene: &str, golden: &str) {
    let out = scratch_png();
    Command::cargo_bin("engine")
        .unwrap()
        .env_remove("DISPLAY")
        .args([
            "render",
            scene,
            "--to",
            out.to_str().unwrap(),
            "--assets-dir",
            "tests/fixtures/assets",
            "--width",
            "256",
            "--height",
            "256",
        ])
        .assert()
        .success();
    let fresh = image::open(&out).unwrap().into_rgba8();
    let reference = image::open(golden).unwrap().into_rgba8();
    assert!(
        images_match_within_tolerance(&fresh, &reference),
        "{scene} drifted from its golden reference"
    );
    std::fs::remove_file(&out).ok();
}

/// Spot-light shadows (ADR-0051): a narrow spot's one perspective view
/// (a cube's shadow along the floor) and a wide spot's cube faces (a
/// post's, the cube's and a sphere's shadows thrown away from it).
#[test]
fn render_of_spot_light_shadows_matches_golden_image_within_tolerance() {
    assert_matches_golden_256(SPOT_SHADOW_SCENE, SPOT_SHADOW_GOLDEN);
}

/// A point light's shadows in every direction (ADR-0051): a cube along
/// each axis, its shadow on the floor, the ceiling and two walls in view.
#[test]
fn render_of_point_light_shadows_matches_golden_image_within_tolerance() {
    assert_matches_golden_256(POINT_SHADOW_SCENE, POINT_SHADOW_GOLDEN);
}

/// Cutouts in local lights' shadows (ADR-0048, ADR-0051): a grille's holes
/// as pools of light on the wall behind it, from a spot and, through a
/// double-sided grille seen from behind, a point light.
#[test]
fn render_of_cutouts_in_local_light_shadows_matches_golden_image_within_tolerance() {
    assert_matches_golden_256(CUTOUT_LOCAL_SHADOW_SCENE, CUTOUT_LOCAL_SHADOW_GOLDEN);
}

/// Two-sided shadows from one-sided meshes (ADR-0053): two one-sided walls
/// lit from behind by the sun and a spot; the one with `two_sided_shadow`
/// shadows the ground beyond it, the other lets both lights through.
#[test]
fn render_of_two_sided_shadows_from_one_sided_walls_matches_golden_image_within_tolerance() {
    assert_matches_golden_256(ONE_SIDED_SHADOW_SCENE, ONE_SIDED_SHADOW_GOLDEN);
}

/// Light probes (ADR-0054): a room with a window, seen through its front
/// wall, lit inside by one probe (the sky through the window, the sunlit
/// patch on the floor and the walls' bounce), the ground outside by the
/// open sky.
#[test]
fn render_of_a_room_lit_by_a_light_probe_matches_golden_image_within_tolerance() {
    assert_matches_golden_256(LIGHT_PROBES_SCENE, LIGHT_PROBES_GOLDEN);
}

/// Two light probes splitting the room, crossfading across their overlap
/// (ADR-0054).
#[test]
fn render_of_two_blended_light_probes_matches_golden_image_within_tolerance() {
    assert_matches_golden_256(LIGHT_PROBE_BLEND_SCENE, LIGHT_PROBE_BLEND_GOLDEN);
}

/// A box-projected probe reflection (ADR-0054): the room's polished floor
/// reflects the glowing panel on its back wall straight below it.
#[test]
fn render_of_a_box_projected_light_probe_matches_golden_image_within_tolerance() {
    assert_matches_golden_256(LIGHT_PROBE_PARALLAX_SCENE, LIGHT_PROBE_PARALLAX_GOLDEN);
}

/// Alternate viewpoints via `--camera` (ADR-0093, hiker P22):
/// - Selecting a named camera from a multi-camera scene renders from it and
///   matches an explicit `pos@target@fov` override with the same pose
///   byte-for-byte.
/// - Selecting the other named camera produces a distinct viewpoint.
/// - `relative_to` adds its world-space offset to the named entity's final
///   `Transform.position`, matching the equivalent world coordinates.
/// - Leading negative coordinates (`-2.5,2,4@0,0,0`) parse cleanly on the CLI.
#[test]
fn render_camera_override_switches_viewpoints_and_matches_named_cameras() {
    let two_cameras = "tests/fixtures/scenes/render_two_cameras.toml";
    let render_with = |camera: &str| {
        let out = scratch_png();
        let output = Command::cargo_bin("engine")
            .unwrap()
            .env_remove("DISPLAY")
            .args([
                "render",
                two_cameras,
                "--to",
                out.to_str().unwrap(),
                "--width",
                "64",
                "--height",
                "64",
                "--ticks",
                "1",
                "--camera",
                camera,
                "--no-gpu-times",
                "--format",
                "json",
            ])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "`engine render --camera {camera}` failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let bytes = std::fs::read(&out).unwrap();
        std::fs::remove_file(&out).ok();
        (bytes, json)
    };

    let (cam_a, json_a) = render_with("camera-a");
    let (cam_b, json_b) = render_with("camera-b");
    assert_eq!(json_a["camera"], "camera-a");
    assert_eq!(json_b["camera"], "camera-b");
    assert_ne!(
        cam_a, cam_b,
        "camera-a and camera-b look from opposite sides"
    );

    // Explicit world coordinates matching camera-a and camera-b (including a
    // leading hyphen on camera-b's x = -2.5).
    let (explicit_a, _) = render_with("2.5,2,4@0,0,0@45");
    let (explicit_b, _) = render_with("-2.5,2,4@0,0,0@45");
    assert_eq!(cam_a, explicit_a, "explicit view should match camera-a");
    assert_eq!(cam_b, explicit_b, "explicit view should match camera-b");

    // `cube` sits at [0, 0.5, 0], so `cube:2.5,1.5,4@0,-0.5,0@45` puts the
    // camera at [2.5, 2.0, 4.0] looking at [0, 0, 0] — identical to camera-a.
    let (relative_a, json_rel) = render_with("cube:2.5,1.5,4@0,-0.5,0@45");
    assert_eq!(cam_a, relative_a, "relative_to cube should match camera-a");
    assert_eq!(json_rel["camera"]["relative_to"], "cube");
}
