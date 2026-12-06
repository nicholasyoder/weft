//! Image-based lighting, precomputed on the CPU (see ADR-0031).
//!
//! A scene's environment becomes three things the forward shaders read:
//!
//! - **Diffuse irradiance as 9 spherical-harmonic coefficients** (bands
//!   0-2), already convolved with the clamped cosine and divided by π, so
//!   the shader's polynomial gives the cosine-weighted average radiance
//!   around a normal. They live in the lighting uniform, not a texture.
//! - **A prefiltered specular cubemap**: [`SPECULAR_SIZE`]² per face,
//!   [`SPECULAR_LEVELS`] mips, mip `i` convolved with a GGX lobe of
//!   perceptual roughness `i / (SPECULAR_LEVELS - 1)`. Stored as `RGB9E5`.
//! - **A BRDF integration LUT** (Karis's split-sum scale and bias), which
//!   doesn't depend on the scene at all.
//!
//! The source is either an imported equirect map ([`from_map`]) or, for
//! scenes without one, the hemisphere sky/ground gradient
//! ([`from_gradient`]), so both kinds of scene take the same shader path.
//!
//! A map can be ground-occluded (ADR-0045): everything below its horizon
//! is zeroed before prefiltering, and the shader adds a uniform ground of
//! per-frame radiance there instead. Its diffuse share is exactly
//! `(1 − n.y) / 2`; its specular share is [`ground_lobe`], the zeroed half
//! prefiltered through this same pipeline, so sky and ground add up to a
//! seamless environment at every roughness.
//!
//! Everything here is plain single-precision CPU arithmetic in a fixed
//! order, so the result is the same bytes whichever GPU driver then samples
//! it. Prefiltering a bright sun on the GPU would make every lit pixel
//! depend on a driver's sin/cos and texture-LOD precision.

use std::f32::consts::PI;
use std::sync::OnceLock;

use engine_assets::environment_map::{decode_rgb9e5, encode_rgb9e5, EnvironmentMap};

use crate::mipmap;

/// Face size of the prefiltered specular cube's top mip (the mirror level).
pub(crate) const SPECULAR_SIZE: u32 = 128;
/// Mip count of the prefiltered specular cube: 128² down to 4². A 4²
/// face is plenty for a roughness-1 lobe, which spans most of a hemisphere.
pub(crate) const SPECULAR_LEVELS: u32 = 6;
/// GGX samples per prefiltered texel. Each one reads a mip of the source
/// cube matched to the sample's solid angle (filtered importance sampling),
/// so a small count is already smooth.
const SPECULAR_SAMPLES: u32 = 64;
/// The BRDF LUT is this many texels square: x is `n·v`, y is roughness.
pub(crate) const BRDF_LUT_SIZE: u32 = 64;
const BRDF_LUT_SAMPLES: u32 = 128;

type Rgb = [f32; 3];

/// One scene environment, ready to upload.
pub(crate) struct Ibl {
    /// Cosine-weighted average radiance around a normal, as the
    /// coefficients of `sh0 + sh1·y + sh2·z + sh3·x + sh4·xy + sh5·yz +
    /// sh6·(3z² − 1) + sh7·xz + sh8·(x² − y²)` (rgb; `.w` unused).
    pub irradiance_sh: [[f32; 4]; 9],
    /// The prefiltered specular cube, one entry per mip: six faces of
    /// `size²` packed `RGB9E5` texels, in wgpu's layer order (+X, −X, +Y,
    /// −Y, +Z, −Z), rows top-down.
    pub specular: Vec<Vec<u32>>,
    /// Irradiance over π that an upward-facing plane gets from the part of
    /// the environment above the horizon (the clamped map's, exactly, not
    /// via SH): the sky's share of a ground's lighting (ADR-0045), and
    /// how bright the sky is for a light probe's bounce (ADR-0054). The
    /// gradient fallback's is its closed form.
    pub sky_up: Rgb,
    /// The sky's color for distance haze (ADR-0071), in the map's own
    /// frame: [`haze_sky`]'s table, [`HAZE_MAP_AZIMUTHS`] per row.
    pub haze_sky: Vec<Rgb>,
}

/// Lighting from an imported environment map. Every texel brighter than
/// `clamp` is scaled down to it first (hue kept), which is how a sky's sun
/// is left to the scene's directional `Light` — see ADR-0031.
///
/// With `ground`, every texel whose centre is below the horizon is zeroed
/// first (ADR-0045), so the result is the sky alone and the shader adds the
/// ground. The horizon falls between texel rows for an even height, and
/// stays there through the 2×2 downsamples below.
pub(crate) fn from_map(map: &EnvironmentMap, clamp: f32, ground: bool) -> Ibl {
    let mut base = Equirect {
        width: map.width,
        height: map.height,
        texels: map
            .texels
            .iter()
            .map(|&t| clamp_radiance(decode_rgb9e5(t), clamp))
            .collect(),
    };
    if ground {
        base.zero_below_horizon();
    }
    // Go down to the first level no wider than 4 texels per cube texel:
    // the cube's bilinear taps then never skip source texels.
    let mut source = base;
    while source.width > 4 * SPECULAR_SIZE && source.height > 1 {
        source = source.downsample();
    }
    let irradiance_sh = fold_irradiance(project_sh(&source));
    let sky_up = upward_irradiance(&source);
    let haze_sky = haze_sky(&source);

    let chain = cube_chain(&source);
    let mut specular = vec![chain[0].pack()];
    for level in 1..SPECULAR_LEVELS {
        specular.push(prefilter(&chain, level).pack());
    }
    Ibl {
        irradiance_sh,
        specular,
        sky_up,
        haze_sky,
    }
}

/// The source equirect resampled to the specular cube's top size, then
/// box-downsampled to 1².
fn cube_chain(source: &Equirect) -> Vec<CubeLevel> {
    mip_chain(equirect_to_cube(source, SPECULAR_SIZE))
}

/// `top` and its box-downsampled mips, down to 1².
fn mip_chain<const N: usize>(top: CubeLevel<N>) -> Vec<CubeLevel<N>> {
    let mut chain = vec![top];
    while chain.last().expect("non-empty").size > 1 {
        let next = chain.last().expect("non-empty").downsample();
        chain.push(next);
    }
    chain
}

/// Entries per prefiltered level in [`ground_lobe`].
pub(crate) const GROUND_LOBE_ENTRIES: usize = 64;
/// The width of the equirect the ground lobe is measured on: the width
/// every map of 512 texels or more is prefiltered from (see [`from_map`]).
const GROUND_LOBE_SOURCE_WIDTH: u32 = 4 * SPECULAR_SIZE;
/// Azimuths averaged per entry, so the cube's face layout doesn't show.
const GROUND_LOBE_AZIMUTHS: u32 = 8;

/// How much of each prefiltered level's lobe falls below the horizon
/// (ADR-0045): the value the specular cube would hold, at mip `level` and
/// a direction of height `y`, for an environment that is 0 above the
/// horizon and 1 below. A ground-occluded map's cube is its sky with the
/// lower half zeroed, so adding `ground radiance × lobe` restores a
/// seamless environment, horizon included, at every roughness.
///
/// Laid out level-major, [`GROUND_LOBE_ENTRIES`] per level, entry `k` at
/// `s = 2k / (N − 1) − 1` and `y = sign(s) · s²`, which spends most entries
/// near the horizon, where the mirror level's step is. The shader
/// interpolates linearly in `s` and between levels, like the cube's
/// trilinear lookup. Measured once per process through the same equirect →
/// cube → GGX pipeline as every map, so it matches the cube's own blur.
pub(crate) fn ground_lobe() -> &'static [f32] {
    static LOBE: OnceLock<Vec<f32>> = OnceLock::new();
    LOBE.get_or_init(|| {
        let (width, height) = (GROUND_LOBE_SOURCE_WIDTH, GROUND_LOBE_SOURCE_WIDTH / 2);
        let step = Equirect {
            width,
            height,
            texels: (0..height)
                .flat_map(|y| {
                    let below = if y >= height / 2 { 1.0 } else { 0.0 };
                    (0..width).map(move |_| [below; 3])
                })
                .collect(),
        };
        let chain = cube_chain(&step);
        let samples: Vec<_> = (1..SPECULAR_LEVELS)
            .map(|level| ggx_samples(level_roughness(level), SPECULAR_SIZE))
            .collect();
        let mut lobe = Vec::with_capacity(SPECULAR_LEVELS as usize * GROUND_LOBE_ENTRIES);
        for level in 0..SPECULAR_LEVELS as usize {
            for k in 0..GROUND_LOBE_ENTRIES {
                let s = 2.0 * k as f32 / (GROUND_LOBE_ENTRIES - 1) as f32 - 1.0;
                let y = s * s.abs();
                let horizontal = (1.0 - y * y).max(0.0).sqrt();
                let mut sum = 0.0f32;
                for a in 0..GROUND_LOBE_AZIMUTHS {
                    // Offset by half a step, so no azimuth sits exactly on
                    // a cube face's diagonal.
                    let phi = 2.0 * PI * (a as f32 + 0.5) / GROUND_LOBE_AZIMUTHS as f32;
                    let n = [horizontal * phi.cos(), y, horizontal * phi.sin()];
                    sum += if level == 0 {
                        sample_cube(&chain, n, 0.0)[0]
                    } else {
                        prefilter_at(&chain, &samples[level - 1], n)[0]
                    };
                }
                lobe.push(sum / GROUND_LOBE_AZIMUTHS as f32);
            }
        }
        lobe
    })
}

/// Lighting from the hemisphere fallback: radiance `mix(ground, sky, y ·
/// 0.5 + 0.5)` along direction `(x, y, z)`. That's linear in `y`, so its
/// irradiance and every GGX-filtered mip are exact closed forms.
pub(crate) fn from_gradient(sky: Rgb, ground: Rgb) -> Ibl {
    let mean: Rgb = std::array::from_fn(|i| 0.5 * (sky[i] + ground[i]));
    let half_diff: Rgb = std::array::from_fn(|i| 0.5 * (sky[i] - ground[i]));
    // E(n)/π of `mean + half_diff · y` is `mean + (2/3) · half_diff · n.y`.
    let mut irradiance_sh = [[0.0; 4]; 9];
    irradiance_sh[0] = [mean[0], mean[1], mean[2], 0.0];
    irradiance_sh[1] = [
        half_diff[0] * 2.0 / 3.0,
        half_diff[1] * 2.0 / 3.0,
        half_diff[2] * 2.0 / 3.0,
        0.0,
    ];

    // A GGX lobe around `r` averages `y` to `k · r.y`, `k` being the lobe's
    // mean cosine — measured with the very sample set `prefilter` uses.
    let specular = (0..SPECULAR_LEVELS)
        .map(|level| {
            let k = if level == 0 {
                1.0
            } else {
                let samples = ggx_samples(level_roughness(level), SPECULAR_SIZE);
                let total: f32 = samples.iter().map(|s| s.n_dot_l).sum();
                samples.iter().map(|s| s.n_dot_l * s.dir[2]).sum::<f32>() / total
            };
            CubeLevel::from_fn(SPECULAR_SIZE >> level, |dir| {
                std::array::from_fn(|i| mean[i] + half_diff[i] * k * dir[1])
            })
            .pack()
        })
        .collect();
    // ∫ (mean + half_diff · y) · y dΩ / π over the upper hemisphere.
    let sky_up = std::array::from_fn(|i| mean[i] + half_diff[i] * 2.0 / 3.0);
    // The haze's sky is measured like a map's, on the gradient drawn out.
    let (width, height) = (HAZE_SOURCE_WIDTH, HAZE_SOURCE_WIDTH / 2);
    let mut gradient = Equirect {
        width,
        height,
        texels: Vec::with_capacity((width * height) as usize),
    };
    for y in 0..height {
        let (dir, _) = gradient.texel_direction(0, y);
        let t = dir[1] * 0.5 + 0.5;
        let radiance: Rgb = std::array::from_fn(|i| ground[i] + (sky[i] - ground[i]) * t);
        gradient
            .texels
            .extend(std::iter::repeat_n(radiance, width as usize));
    }
    Ibl {
        irradiance_sh,
        specular,
        sky_up,
        haze_sky: haze_sky(&gradient),
    }
}

fn clamp_radiance(rgb: Rgb, clamp: f32) -> Rgb {
    let max = rgb[0].max(rgb[1]).max(rgb[2]);
    if max > clamp {
        let scale = clamp / max;
        rgb.map(|c| c * scale)
    } else {
        rgb
    }
}

// --------------------------------------------------------------------- haze

/// Elevations, in degrees, of the rows of the haze's sky table (ADR-0071):
/// close together near the horizon, where far ground is seen.
pub(crate) const HAZE_ELEVATIONS: [f32; 5] = [0.0, 10.0, 25.0, 45.0, 90.0];
/// Entries per row of a map's own haze table, in its frame; the frame's
/// table, turned into the world, has `gpu.rs`'s `HAZE_AZIMUTHS`.
pub(crate) const HAZE_MAP_AZIMUTHS: usize = 48;
/// The blur's sharpness `κ`: each entry weights the sky by
/// `exp(κ (cos θ − 1))`, θ from its direction, so `1/e` at ~10°. Wide
/// enough that a cloud doesn't tint the haze under it, narrow enough
/// that a far ridge fades into the sky just above it.
const HAZE_LOBE_SHARPNESS: f64 = 64.0;
/// The table is measured on the source box-downsampled to this width
/// (2.8° texels).
const HAZE_SOURCE_WIDTH: u32 = 128;

/// The unit direction at `azimuth` radians (from +X toward +Z, the
/// equirect's convention) and `elevation` degrees above the horizon.
pub(crate) fn haze_direction(azimuth: f32, elevation: f32) -> [f32; 3] {
    let e = elevation.to_radians();
    [e.cos() * azimuth.cos(), e.sin(), e.cos() * azimuth.sin()]
}

/// Entry `k`'s azimuth in a row of `n`: from −π, every `2π / n`.
pub(crate) fn haze_azimuth(k: usize, n: usize) -> f32 {
    -PI + 2.0 * PI * k as f32 / n as f32
}

/// The sky's color for haze (ADR-0071): for each of [`HAZE_ELEVATIONS`]
/// and [`HAZE_MAP_AZIMUTHS`] (row-major), the environment above the
/// horizon averaged around that direction by a ~10° lobe. Only texels
/// above the horizon count, so a map's lower half (or a ground's zeroed
/// one) never darkens the horizon row: haze seen looking down takes the
/// horizon's color. Accumulated in f64 in a fixed order.
fn haze_sky(source: &Equirect) -> Vec<Rgb> {
    let mut small: Option<Equirect> = None;
    loop {
        let current = small.as_ref().unwrap_or(source);
        if current.width <= HAZE_SOURCE_WIDTH || current.height <= 2 {
            break;
        }
        small = Some(current.downsample());
    }
    let eq = small.as_ref().unwrap_or(source);
    let mut sky = Vec::new();
    for y in 0..eq.height {
        for x in 0..eq.width {
            let (dir, solid_angle) = eq.texel_direction(x, y);
            if dir[1] > 0.0 {
                sky.push((
                    dir.map(f64::from),
                    solid_angle,
                    eq.texels[(y * eq.width + x) as usize],
                ));
            }
        }
    }
    let mut table = Vec::with_capacity(HAZE_ELEVATIONS.len() * HAZE_MAP_AZIMUTHS);
    for elevation in HAZE_ELEVATIONS {
        for k in 0..HAZE_MAP_AZIMUTHS {
            let center =
                haze_direction(haze_azimuth(k, HAZE_MAP_AZIMUTHS), elevation).map(f64::from);
            let mut sum = [0.0f64; 3];
            let mut total = 0.0f64;
            for (dir, solid_angle, radiance) in &sky {
                let cos = dir[0] * center[0] + dir[1] * center[1] + dir[2] * center[2];
                let w = (HAZE_LOBE_SHARPNESS * (cos - 1.0)).exp() * solid_angle;
                total += w;
                for (s, r) in sum.iter_mut().zip(radiance) {
                    *s += w * f64::from(*r);
                }
            }
            table.push(sum.map(|s| if total > 0.0 { (s / total) as f32 } else { 0.0 }));
        }
    }
    table
}

/// A haze table's color in row `row` along `dir`, interpolated in
/// azimuth between its `n` entries (wrapping).
pub(crate) fn haze_lookup(table: &[Rgb], n: usize, row: usize, dir: [f32; 3]) -> Rgb {
    let phi = dir[2].atan2(dir[0]);
    let x = (phi + PI) / (2.0 * PI) * n as f32;
    let k0f = x.floor();
    let f = x - k0f;
    let k0 = (k0f as i64).rem_euclid(n as i64) as usize;
    let k1 = (k0 + 1) % n;
    let (a, b) = (table[row * n + k0], table[row * n + k1]);
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * f)
}

fn level_roughness(level: u32) -> f32 {
    level as f32 / (SPECULAR_LEVELS - 1) as f32
}

// ------------------------------------------------------------ light probes

/// Face size of a light probe's prefiltered cubes at their mirror level
/// (ADR-0054). A probe has as many levels as the environment's cube
/// ([`SPECULAR_LEVELS`]), so the shader's roughness-to-mip mapping is the
/// same: 64² down to 2².
pub(crate) const PROBE_SIZE: u32 = 64;
/// A probe's faces are rendered at twice [`PROBE_SIZE`] and box-filtered
/// down, so its mirror level is anti-aliased and the prefilter's
/// importance samples have a finer source to read.
pub(crate) const PROBE_CAPTURE_SIZE: u32 = 2 * PROBE_SIZE;
/// Captured radiance brighter than this is scaled down to it, hue kept:
/// the environment map's default lighting clamp (ADR-0031), for the same
/// reason. A lamp's bulb or glass seen by a probe stands for light its
/// `Light` already gives, so only its glow survives into the probe.
pub(crate) const PROBE_RADIANCE_CLAMP: f32 = 16.0;

/// One light probe, prefiltered (ADR-0054). Its layers:
///
/// - **local**: the radiance of the scene's surfaces as the probe sees
///   them, lit by the scene's lights and emission (and by the probes'
///   local light, from the previous capture pass), with the sky black;
///   alpha is the probe's **sky visibility**, 1 where it sees the sky.
/// - **bounce**: the surfaces lit by a uniform sky of radiance 1 seen
///   through their own probes' sky visibility (and outside every probe,
///   the whole unit sky), so the shader scales it by how bright the
///   scene's sky is this frame.
pub(crate) struct ProbeIbl {
    /// The local layer's irradiance SH (rgb) and the sky visibility's
    /// (w), folded like [`Ibl::irradiance_sh`]: the polynomial gives the
    /// cosine-weighted average around a normal.
    pub sh_local: [[f32; 4]; 9],
    /// The bounce layer's irradiance SH (rgb; w zero).
    pub sh_bounce: [[f32; 4]; 9],
    /// Each prefiltered level, six faces of `(PROBE_SIZE >> level)²`
    /// `Rgba16Float` texels as bits: local radiance and visibility.
    pub local: Vec<Vec<[u16; 4]>>,
    /// The same for the bounce layer (alpha zero).
    pub bounce: Vec<Vec<[u16; 4]>>,
}

/// Prefilters one probe's captured faces: `local` and `bounce` are six
/// [`PROBE_CAPTURE_SIZE`]² faces in the cube's face order and orientation
/// ([`face_direction`]), as rendered; `local`'s alpha is how much of each
/// texel geometry covers. Radiance is clamped at [`PROBE_RADIANCE_CLAMP`]
/// first. Everything else is the environment's own pipeline: a box mip
/// chain, GGX levels by filtered importance sampling, and an SH
/// projection, here of the capture's own cube.
pub(crate) fn from_capture(local: CubeLevel<4>, bounce: CubeLevel<4>) -> ProbeIbl {
    let local = CubeLevel {
        size: local.size,
        texels: local
            .texels
            .iter()
            .map(|t| {
                let [r, g, b] = clamp_radiance([t[0], t[1], t[2]], PROBE_RADIANCE_CLAMP);
                [r, g, b, (1.0 - t[3]).clamp(0.0, 1.0)]
            })
            .collect(),
    };
    let bounce = CubeLevel {
        size: bounce.size,
        texels: bounce
            .texels
            .iter()
            .map(|t| clamp_radiance([t[0], t[1], t[2]], PROBE_RADIANCE_CLAMP))
            .collect(),
    };
    let local_chain = mip_chain(local);
    let bounce_chain = mip_chain(bounce);
    // The mirror level is the capture box-filtered to `PROBE_SIZE`.
    let top = local_chain
        .iter()
        .position(|level| level.size == PROBE_SIZE)
        .expect("a capture is at least PROBE_SIZE");
    let half = |v: f32| half::f16::from_f32(v).to_bits();
    let pack4 = |level: &CubeLevel<4>| level.texels.iter().map(|t| t.map(half)).collect();
    let pack3 = |level: &CubeLevel<3>| {
        level
            .texels
            .iter()
            .map(|t| [half(t[0]), half(t[1]), half(t[2]), 0])
            .collect()
    };
    let mut local_levels = vec![pack4(&local_chain[top])];
    let mut bounce_levels = vec![pack3(&bounce_chain[top])];
    for level in 1..SPECULAR_LEVELS {
        let size = PROBE_SIZE >> level;
        local_levels.push(pack4(&prefilter_sized(&local_chain, level, size)));
        bounce_levels.push(pack3(&prefilter_sized(&bounce_chain, level, size)));
    }
    let scales = sh_fold_scales();
    let local_sh = project_sh_cube(&local_chain[top]);
    let bounce_sh = project_sh_cube(&bounce_chain[top]);
    ProbeIbl {
        sh_local: std::array::from_fn(|i| local_sh[i].map(|c| c * scales[i])),
        sh_bounce: std::array::from_fn(|i| {
            let [r, g, b] = bounce_sh[i].map(|c| c * scales[i]);
            [r, g, b, 0.0]
        }),
        local: local_levels,
        bounce: bounce_levels,
    }
}

/// Projects a cube level onto the SH basis, each texel weighted by its
/// exact solid angle, accumulated in f64 (like [`project_sh`]).
fn project_sh_cube<const N: usize>(level: &CubeLevel<N>) -> [[f32; N]; 9] {
    let size = level.size;
    let mut sum = [[0.0f64; N]; 9];
    for face in 0..6 {
        for y in 0..size {
            for x in 0..size {
                let s = (x as f32 + 0.5) / size as f32;
                let t = (y as f32 + 0.5) / size as f32;
                let dir = normalize(face_direction(face, s, t));
                let solid_angle = cube_texel_solid_angle(size, x, y);
                let value = level.texels[(face as u32 * size * size + y * size + x) as usize];
                for (coeff, basis) in sum.iter_mut().zip(sh_basis(dir)) {
                    for (c, v) in coeff.iter_mut().zip(value) {
                        *c += f64::from(v) * f64::from(basis) * solid_angle;
                    }
                }
            }
        }
    }
    sum.map(|c| c.map(|v| v as f32))
}

/// The exact solid angle of texel `(x, y)` of a `size`² cube face.
fn cube_texel_solid_angle(size: u32, x: u32, y: u32) -> f64 {
    let edge = |i: u32| 2.0 * f64::from(i) / f64::from(size) - 1.0;
    let area = |a: f64, b: f64| (a * b).atan2((a * a + b * b + 1.0).sqrt());
    let (x0, x1, y0, y1) = (edge(x), edge(x + 1), edge(y), edge(y + 1));
    area(x0, y0) - area(x0, y1) - area(x1, y0) + area(x1, y1)
}

/// The factor [`fold_irradiance`] applies to each coefficient: the
/// clamped cosine's band weight over π times the basis constant.
fn sh_fold_scales() -> [f32; 9] {
    let [k0, k1, k2, k20, k22] = sh_constants();
    let band = [
        1.0,
        2.0 / 3.0,
        2.0 / 3.0,
        2.0 / 3.0,
        0.25,
        0.25,
        0.25,
        0.25,
        0.25,
    ];
    let constant = [k0, k1, k1, k1, k2, k2, k20, k2, k22];
    std::array::from_fn(|i| band[i] * constant[i])
}

// ---------------------------------------------------------------- equirect

/// Linear-RGB equirect texels, row-major from the top (`+Y`) row, in the
/// Blender / three.js convention `sky_shader.wgsl` documents.
struct Equirect {
    width: u32,
    height: u32,
    texels: Vec<Rgb>,
}

impl Equirect {
    /// Zeroes every texel whose centre is below the horizon (ADR-0045).
    fn zero_below_horizon(&mut self) {
        let first = (self.height / 2 + self.height % 2) as usize;
        let row = self.width as usize;
        self.texels[first * row..].fill([0.0; 3]);
    }

    /// The next 2×2 box-filtered mip (the same rule as `mipmap.rs`).
    fn downsample(&self) -> Self {
        let (w, h) = ((self.width / 2).max(1), (self.height / 2).max(1));
        let mut texels = Vec::with_capacity((w * h) as usize);
        for y in 0..h {
            for x in 0..w {
                let mut sum = [0.0f32; 3];
                for (sx, sy) in mipmap::taps(x, y, self.width, self.height) {
                    let t = self.texels[(sy * self.width + sx) as usize];
                    for (s, c) in sum.iter_mut().zip(t) {
                        *s += c;
                    }
                }
                texels.push(sum.map(|s| s * 0.25));
            }
        }
        Self {
            width: w,
            height: h,
            texels,
        }
    }

    /// Bilinear radiance along unit direction `dir`: wraps across the
    /// u = 0/1 seam, clamps at the poles.
    fn sample(&self, dir: [f32; 3]) -> Rgb {
        let u = 0.5 + dir[2].atan2(dir[0]) / (2.0 * PI);
        let v = dir[1].clamp(-1.0, 1.0).acos() / PI;
        let x = u * self.width as f32 - 0.5;
        let y = (v * self.height as f32 - 0.5).clamp(0.0, (self.height - 1) as f32);
        let (x0f, y0f) = (x.floor(), y.floor());
        let (fx, fy) = (x - x0f, y - y0f);
        let w = self.width as i64;
        let x0 = (x0f as i64).rem_euclid(w) as u32;
        let x1 = ((x0f as i64) + 1).rem_euclid(w) as u32;
        let y0 = y0f as u32;
        let y1 = (y0 + 1).min(self.height - 1);
        let at = |x: u32, y: u32| self.texels[(y * self.width + x) as usize];
        bilerp(at(x0, y0), at(x1, y0), at(x0, y1), at(x1, y1), fx, fy)
    }

    /// Unit direction through the center of texel `(x, y)`, plus the
    /// texel's exact solid angle.
    fn texel_direction(&self, x: u32, y: u32) -> ([f32; 3], f64) {
        let (w, h) = (f64::from(self.width), f64::from(self.height));
        let theta0 = f64::from(y) * std::f64::consts::PI / h;
        let theta1 = f64::from(y + 1) * std::f64::consts::PI / h;
        let solid_angle = (theta0.cos() - theta1.cos()) * 2.0 * std::f64::consts::PI / w;
        let theta = (f64::from(y) + 0.5) * std::f64::consts::PI / h;
        let phi = 2.0 * std::f64::consts::PI * ((f64::from(x) + 0.5) / w - 0.5);
        let dir = [
            (theta.sin() * phi.cos()) as f32,
            theta.cos() as f32,
            (theta.sin() * phi.sin()) as f32,
        ];
        (dir, solid_angle)
    }
}

fn bilerp<const N: usize>(
    a: [f32; N],
    b: [f32; N],
    c: [f32; N],
    d: [f32; N],
    fx: f32,
    fy: f32,
) -> [f32; N] {
    std::array::from_fn(|i| {
        let top = a[i] + (b[i] - a[i]) * fx;
        let bottom = c[i] + (d[i] - c[i]) * fx;
        top + (bottom - top) * fy
    })
}

// ------------------------------------------------------ spherical harmonics

/// The real SH basis, bands 0-2, at unit direction `d`.
fn sh_basis(d: [f32; 3]) -> [f32; 9] {
    let [x, y, z] = d;
    let [k0, k1, k2, k20, k22] = sh_constants();
    [
        k0,
        k1 * y,
        k1 * z,
        k1 * x,
        k2 * x * y,
        k2 * y * z,
        k20 * (3.0 * z * z - 1.0),
        k2 * x * z,
        k22 * (x * x - y * y),
    ]
}

/// `Y00`, `Y1m`, `Y2(-2,-1,1)`, `Y20`, `Y22` normalization constants.
fn sh_constants() -> [f32; 5] {
    let inv_pi = 1.0 / std::f64::consts::PI;
    [
        0.5 * inv_pi.sqrt(),
        (0.75 * inv_pi).sqrt(),
        0.5 * (15.0 * inv_pi).sqrt(),
        0.25 * (5.0 * inv_pi).sqrt(),
        0.25 * (15.0 * inv_pi).sqrt(),
    ]
    .map(|k| k as f32)
}

/// Projects radiance onto the SH basis, weighting each texel by its exact
/// solid angle. Accumulates in f64 so a 2K map's sum doesn't drift.
fn project_sh(eq: &Equirect) -> [Rgb; 9] {
    let mut sum = [[0.0f64; 3]; 9];
    for y in 0..eq.height {
        for x in 0..eq.width {
            let (dir, solid_angle) = eq.texel_direction(x, y);
            let radiance = eq.texels[(y * eq.width + x) as usize];
            for (coeff, basis) in sum.iter_mut().zip(sh_basis(dir)) {
                for (c, r) in coeff.iter_mut().zip(radiance) {
                    *c += f64::from(r) * f64::from(basis) * solid_angle;
                }
            }
        }
    }
    sum.map(|c| c.map(|v| v as f32))
}

/// Irradiance over π on an upward-facing plane, `∫ L · max(y, 0) dΩ / π`,
/// each texel weighted by its exact solid angle, accumulated in f64.
fn upward_irradiance(eq: &Equirect) -> Rgb {
    let mut sum = [0.0f64; 3];
    for y in 0..eq.height {
        for x in 0..eq.width {
            let (dir, solid_angle) = eq.texel_direction(x, y);
            if dir[1] <= 0.0 {
                continue;
            }
            let radiance = eq.texels[(y * eq.width + x) as usize];
            for (s, r) in sum.iter_mut().zip(radiance) {
                *s += f64::from(r) * f64::from(dir[1]) * solid_angle;
            }
        }
    }
    sum.map(|s| (s / std::f64::consts::PI) as f32)
}

/// Convolves radiance coefficients with the clamped cosine (Ramamoorthi &
/// Hanrahan's Â_l, divided by π) and folds each basis function's constant
/// in, leaving the bare polynomial documented on [`Ibl::irradiance_sh`].
fn fold_irradiance(radiance: [Rgb; 9]) -> [[f32; 4]; 9] {
    let [k0, k1, k2, k20, k22] = sh_constants();
    let band = [
        1.0,
        2.0 / 3.0,
        2.0 / 3.0,
        2.0 / 3.0,
        0.25,
        0.25,
        0.25,
        0.25,
        0.25,
    ];
    let constant = [k0, k1, k1, k1, k2, k2, k20, k2, k22];
    std::array::from_fn(|i| {
        let s = band[i] * constant[i];
        [
            radiance[i][0] * s,
            radiance[i][1] * s,
            radiance[i][2] * s,
            0.0,
        ]
    })
}

// -------------------------------------------------------------------- cube

/// The Vulkan / WebGPU cube-face convention: unnormalized direction through
/// face coordinates `(s, t)` in `[0, 1]`, `t` increasing down the rows.
pub(crate) fn face_direction(face: usize, s: f32, t: f32) -> [f32; 3] {
    let (a, b) = (2.0 * s - 1.0, 2.0 * t - 1.0);
    match face {
        0 => [1.0, -b, -a],
        1 => [-1.0, -b, a],
        2 => [a, 1.0, b],
        3 => [a, -1.0, -b],
        4 => [a, -b, 1.0],
        _ => [-a, -b, -1.0],
    }
}

/// The inverse of [`face_direction`]: which face `dir` hits, and where.
fn direction_face(dir: [f32; 3]) -> (usize, f32, f32) {
    let [x, y, z] = dir;
    let (ax, ay, az) = (x.abs(), y.abs(), z.abs());
    let (face, sc, tc, ma) = if ax >= ay && ax >= az {
        if x >= 0.0 {
            (0, -z, -y, ax)
        } else {
            (1, z, -y, ax)
        }
    } else if ay >= az {
        if y >= 0.0 {
            (2, x, z, ay)
        } else {
            (3, x, -z, ay)
        }
    } else if z >= 0.0 {
        (4, x, -y, az)
    } else {
        (5, -x, -y, az)
    };
    (face, 0.5 * (sc / ma + 1.0), 0.5 * (tc / ma + 1.0))
}

fn normalize(v: [f32; 3]) -> [f32; 3] {
    let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    v.map(|c| c / len)
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

/// One mip of a cubemap: six `size`² faces, layer-major, rows top-down,
/// `N` channels a texel (RGB for an environment; a light probe's layers
/// have four, ADR-0054).
pub(crate) struct CubeLevel<const N: usize = 3> {
    pub size: u32,
    pub texels: Vec<[f32; N]>,
}

impl CubeLevel<3> {
    fn pack(&self) -> Vec<u32> {
        self.texels.iter().map(|&t| encode_rgb9e5(t)).collect()
    }
}

impl<const N: usize> CubeLevel<N> {
    /// Fills every texel from its unit center direction, one thread per
    /// face. Each face writes only its own slice, so the result doesn't
    /// depend on scheduling.
    fn from_fn(size: u32, f: impl Fn([f32; 3]) -> [f32; N] + Sync) -> Self {
        let face_len = (size * size) as usize;
        let mut texels = vec![[0.0; N]; 6 * face_len];
        std::thread::scope(|scope| {
            for (face, out) in texels.chunks_mut(face_len).enumerate() {
                let f = &f;
                scope.spawn(move || {
                    for y in 0..size {
                        for x in 0..size {
                            let s = (x as f32 + 0.5) / size as f32;
                            let t = (y as f32 + 0.5) / size as f32;
                            let dir = normalize(face_direction(face, s, t));
                            out[(y * size + x) as usize] = f(dir);
                        }
                    }
                });
            }
        });
        Self { size, texels }
    }

    fn downsample(&self) -> Self {
        let (src, size) = (self.size, (self.size / 2).max(1));
        let mut texels = Vec::with_capacity(6 * (size * size) as usize);
        for face in 0..6 {
            let base = face * (src * src);
            for y in 0..size {
                for x in 0..size {
                    let mut sum = [0.0f32; N];
                    for (sx, sy) in mipmap::taps(x, y, src, src) {
                        let t = self.texels[(base + sy * src + sx) as usize];
                        for (s, c) in sum.iter_mut().zip(t) {
                            *s += c;
                        }
                    }
                    texels.push(sum.map(|s| s * 0.25));
                }
            }
        }
        Self { size, texels }
    }

    /// Bilinear within one face, clamped at its edges.
    fn sample_face(&self, face: usize, s: f32, t: f32) -> [f32; N] {
        let n = self.size;
        let max = (n - 1) as f32;
        let x = (s * n as f32 - 0.5).clamp(0.0, max);
        let y = (t * n as f32 - 0.5).clamp(0.0, max);
        let (x0, y0) = (x.floor() as u32, y.floor() as u32);
        let (x1, y1) = ((x0 + 1).min(n - 1), (y0 + 1).min(n - 1));
        let base = face as u32 * n * n;
        let at = |x: u32, y: u32| self.texels[(base + y * n + x) as usize];
        bilerp(
            at(x0, y0),
            at(x1, y0),
            at(x0, y1),
            at(x1, y1),
            x - x0 as f32,
            y - y0 as f32,
        )
    }
}

/// Trilinear lookup into a cube mip chain at fractional `lod`.
fn sample_cube<const N: usize>(chain: &[CubeLevel<N>], dir: [f32; 3], lod: f32) -> [f32; N] {
    let (face, s, t) = direction_face(dir);
    let lod = lod.clamp(0.0, (chain.len() - 1) as f32);
    let l0 = lod.floor() as usize;
    let l1 = (l0 + 1).min(chain.len() - 1);
    let f = lod - l0 as f32;
    let a = chain[l0].sample_face(face, s, t);
    if f == 0.0 {
        return a;
    }
    let b = chain[l1].sample_face(face, s, t);
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * f)
}

/// Resamples the equirect into a cube face set, 2×2 supersampled.
fn equirect_to_cube(eq: &Equirect, size: u32) -> CubeLevel {
    let face_len = (size * size) as usize;
    let mut texels = vec![[0.0; 3]; 6 * face_len];
    std::thread::scope(|scope| {
        for (face, out) in texels.chunks_mut(face_len).enumerate() {
            scope.spawn(move || {
                for y in 0..size {
                    for x in 0..size {
                        let mut sum = [0.0f32; 3];
                        for (dx, dy) in [(0.25, 0.25), (0.75, 0.25), (0.25, 0.75), (0.75, 0.75)] {
                            let s = (x as f32 + dx) / size as f32;
                            let t = (y as f32 + dy) / size as f32;
                            let c = eq.sample(normalize(face_direction(face, s, t)));
                            for (acc, v) in sum.iter_mut().zip(c) {
                                *acc += v;
                            }
                        }
                        out[(y * size + x) as usize] = sum.map(|v| v * 0.25);
                    }
                }
            });
        }
    });
    CubeLevel { size, texels }
}

// ---------------------------------------------------------------- GGX / LUT

/// Van der Corput radical inverse, base 2.
fn radical_inverse(i: u32) -> f32 {
    (i.reverse_bits() as f64 / 4_294_967_296.0) as f32
}

/// A GGX-distributed half vector around `+Z` for Hammersley point `i` of
/// `count`, with `alpha` = roughness².
fn ggx_half_vector(i: u32, count: u32, alpha: f32) -> [f32; 3] {
    let (xi1, xi2) = (i as f32 / count as f32, radical_inverse(i));
    let phi = 2.0 * PI * xi1;
    let cos_theta = ((1.0 - xi2) / (1.0 + (alpha * alpha - 1.0) * xi2)).sqrt();
    let sin_theta = (1.0 - cos_theta * cos_theta).max(0.0).sqrt();
    [sin_theta * phi.cos(), sin_theta * phi.sin(), cos_theta]
}

/// One prefiltering sample, in the tangent frame of a texel whose normal
/// (and view and reflection direction, the split-sum assumption) is `+Z`.
struct PrefilterSample {
    dir: [f32; 3],
    n_dot_l: f32,
    /// Source mip whose texel solid angle matches this sample's share of
    /// the lobe (filtered importance sampling, GPU Gems 3 ch. 20).
    lod: f32,
}

fn ggx_samples(roughness: f32, source_size: u32) -> Vec<PrefilterSample> {
    let alpha = roughness * roughness;
    let texel_solid_angle = 4.0 * PI / (6.0 * (source_size * source_size) as f32);
    (0..SPECULAR_SAMPLES)
        .filter_map(|i| {
            let h = ggx_half_vector(i, SPECULAR_SAMPLES, alpha);
            let n_dot_h = h[2];
            // L = reflect(-V, H) with V = +Z.
            let dir = [
                2.0 * n_dot_h * h[0],
                2.0 * n_dot_h * h[1],
                2.0 * n_dot_h * n_dot_h - 1.0,
            ];
            let n_dot_l = dir[2];
            if n_dot_l <= 0.0 {
                return None;
            }
            let a2 = alpha * alpha;
            let d = n_dot_h * n_dot_h * (a2 - 1.0) + 1.0;
            let ggx = a2 / (PI * d * d);
            // pdf(L) = D · (n·h) / (4 · v·h), and v·h = n·h here.
            let pdf = ggx / 4.0;
            let sample_solid_angle = 1.0 / (SPECULAR_SAMPLES as f32 * pdf);
            let lod = (0.5 * (sample_solid_angle / texel_solid_angle).log2() + 1.0).max(0.0);
            Some(PrefilterSample { dir, n_dot_l, lod })
        })
        .collect()
}

/// GGX-convolves the source chain's top level into prefiltered mip `level`.
fn prefilter(chain: &[CubeLevel], level: u32) -> CubeLevel {
    prefilter_sized(chain, level, SPECULAR_SIZE >> level)
}

/// [`prefilter`] into a level of `size`², for a chain of any width.
fn prefilter_sized<const N: usize>(chain: &[CubeLevel<N>], level: u32, size: u32) -> CubeLevel<N> {
    let samples = ggx_samples(level_roughness(level), chain[0].size);
    CubeLevel::from_fn(size, |n| prefilter_at(chain, &samples, n))
}

/// The GGX-weighted average of the chain around unit direction `n`.
fn prefilter_at<const N: usize>(
    chain: &[CubeLevel<N>],
    samples: &[PrefilterSample],
    n: [f32; 3],
) -> [f32; N] {
    let up = if n[2].abs() < 0.999 {
        [0.0, 0.0, 1.0]
    } else {
        [1.0, 0.0, 0.0]
    };
    let tangent = normalize(cross(up, n));
    let bitangent = cross(n, tangent);
    let mut sum = [0.0f32; N];
    let mut weight = 0.0f32;
    for s in samples {
        let l: [f32; 3] = std::array::from_fn(|i| {
            tangent[i] * s.dir[0] + bitangent[i] * s.dir[1] + n[i] * s.dir[2]
        });
        let c = sample_cube(chain, l, s.lod);
        for (acc, v) in sum.iter_mut().zip(c) {
            *acc += v * s.n_dot_l;
        }
        weight += s.n_dot_l;
    }
    sum.map(|v| v / weight)
}

/// The split-sum BRDF LUT (Karis 2013): texel `(x, y)` holds the scale and
/// bias applied to F0 for `n·v = (x + 0.5) / N` and perceptual roughness
/// `(y + 0.5) / N`, as `Rg16Float` bits. Built once per process.
pub(crate) fn brdf_lut() -> &'static [[u16; 2]] {
    static LUT: OnceLock<Vec<[u16; 2]>> = OnceLock::new();
    LUT.get_or_init(|| {
        let n = BRDF_LUT_SIZE;
        let mut out = Vec::with_capacity((n * n) as usize);
        for y in 0..n {
            for x in 0..n {
                let [a, b] =
                    integrate_brdf((x as f32 + 0.5) / n as f32, (y as f32 + 0.5) / n as f32);
                out.push([
                    half::f16::from_f32(a).to_bits(),
                    half::f16::from_f32(b).to_bits(),
                ]);
            }
        }
        out
    })
}

fn integrate_brdf(n_dot_v: f32, roughness: f32) -> [f32; 2] {
    let alpha = roughness * roughness;
    // Smith-GGX with the IBL remapping k = α / 2.
    let k = alpha / 2.0;
    let g1 = |c: f32| c / (c * (1.0 - k) + k);
    let v = [(1.0 - n_dot_v * n_dot_v).sqrt(), 0.0, n_dot_v];
    let (mut a, mut b) = (0.0f32, 0.0f32);
    for i in 0..BRDF_LUT_SAMPLES {
        let h = ggx_half_vector(i, BRDF_LUT_SAMPLES, alpha);
        let v_dot_h = v[0] * h[0] + v[1] * h[1] + v[2] * h[2];
        let l_z = 2.0 * v_dot_h * h[2] - v[2];
        if l_z <= 0.0 {
            continue;
        }
        let v_dot_h = v_dot_h.max(0.0);
        let g = g1(n_dot_v) * g1(l_z);
        let g_vis = g * v_dot_h / (h[2] * n_dot_v);
        let fc = (1.0 - v_dot_h).powi(5);
        a += (1.0 - fc) * g_vis;
        b += fc * g_vis;
    }
    let count = BRDF_LUT_SAMPLES as f32;
    [a / count, b / count]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f32, b: f32, tolerance: f32) -> bool {
        (a - b).abs() <= tolerance
    }

    /// An equirect whose radiance is `f(direction)` at every texel.
    fn equirect(width: u32, f: impl Fn([f32; 3]) -> Rgb) -> Equirect {
        let mut eq = Equirect {
            width,
            height: width / 2,
            texels: Vec::new(),
        };
        for y in 0..eq.height {
            for x in 0..width {
                let (dir, _) = eq.texel_direction(x, y);
                eq.texels.push(f(dir));
            }
        }
        eq
    }

    /// The haze's sky (ADR-0071) only sees above the horizon: a sky that's
    /// uniform up there gives that color in every entry, horizon row
    /// included, whatever is below it; a gradient's rows brighten with
    /// elevation.
    #[test]
    fn the_haze_sky_is_the_sky_above_the_horizon_blurred() {
        let sky = [0.4, 0.6, 0.9];
        let half = equirect(512, |d| if d[1] > 0.0 { sky } else { [5.0, 0.0, 0.0] });
        let table = haze_sky(&half);
        assert_eq!(table.len(), HAZE_ELEVATIONS.len() * HAZE_MAP_AZIMUTHS);
        for entry in &table {
            for c in 0..3 {
                assert!(close(entry[c], sky[c], 1e-4), "{entry:?}");
            }
        }
        let gradient = from_gradient([1.0; 3], [0.0; 3]).haze_sky;
        let rows: Vec<f32> = (0..HAZE_ELEVATIONS.len())
            .map(|r| gradient[r * HAZE_MAP_AZIMUTHS][0])
            .collect();
        assert!(rows.windows(2).all(|w| w[0] < w[1]), "{rows:?}");
        // The zenith row sees a cap around straight up: nearly all sky.
        assert!(rows[4] > 0.97 && rows[0] > 0.5, "{rows:?}");
    }

    /// A lookup finds the entry for its azimuth and interpolates between
    /// neighbours, wrapping at ±π.
    #[test]
    fn haze_lookup_interpolates_in_azimuth_and_wraps() {
        // Red toward +X (azimuth 0), fading to none toward −X.
        let eq = equirect(512, |d| [0.5 + 0.5 * d[0], 0.0, 0.0]);
        let table = haze_sky(&eq);
        let n = HAZE_MAP_AZIMUTHS;
        let toward_x = haze_lookup(&table, n, 0, [1.0, 0.0, 0.0])[0];
        let away = haze_lookup(&table, n, 0, [-1.0, 0.0, 0.0])[0];
        let away_other_side = haze_lookup(&table, n, 0, [-1.0, 0.0, -1e-6])[0];
        assert!(toward_x > 0.9 && away < 0.1, "{toward_x} {away}");
        assert!(close(away, away_other_side, 1e-4));
        let between = haze_lookup(&table, n, 0, haze_direction(PI / n as f32, 0.0))[0];
        let mean = 0.5 * (table[n / 2][0] + table[n / 2 + 1][0]);
        assert!(close(between, mean, 1e-5), "{between} vs {mean}");
    }

    #[test]
    fn cube_face_mapping_round_trips() {
        for face in 0..6 {
            for &(s, t) in &[(0.5, 0.5), (0.1, 0.8), (0.9, 0.2), (0.3, 0.3)] {
                let (f, s2, t2) = direction_face(normalize(face_direction(face, s, t)));
                assert_eq!(f, face);
                assert!(close(s, s2, 1e-5) && close(t, t2, 1e-5), "{face} {s} {t}");
            }
        }
    }

    /// The Vulkan spec's face table, spot-checked: +X's top-left texel
    /// looks toward +Y and +Z, +Y's top row toward −Z.
    #[test]
    fn cube_faces_follow_the_vulkan_convention() {
        assert_eq!(face_direction(0, 0.0, 0.0), [1.0, 1.0, 1.0]);
        assert_eq!(face_direction(2, 0.5, 0.0), [0.0, 1.0, -1.0]);
        assert_eq!(face_direction(4, 1.0, 0.5), [1.0, 0.0, 1.0]);
        assert_eq!(direction_face([0.0, 0.0, -1.0]).0, 5);
        assert_eq!(direction_face([0.0, -1.0, 0.0]).0, 3);
    }

    fn gradient_equirect(sky: Rgb, ground: Rgb, width: u32) -> Equirect {
        let mut eq = Equirect {
            width,
            height: width / 2,
            texels: Vec::new(),
        };
        for y in 0..eq.height {
            for x in 0..eq.width {
                let (dir, _) = eq.texel_direction(x, y);
                let t = dir[1] * 0.5 + 0.5;
                eq.texels.push(std::array::from_fn(|i| {
                    ground[i] + (sky[i] - ground[i]) * t
                }));
            }
        }
        eq
    }

    /// The numeric projection of a map agrees with the closed form the
    /// no-map fallback uses, so both kinds of scene light the same way.
    #[test]
    fn projected_gradient_matches_the_closed_form_fallback() {
        let (sky, ground) = ([0.4, 0.6, 1.0], [0.3, 0.2, 0.1]);
        let numeric = fold_irradiance(project_sh(&gradient_equirect(sky, ground, 256)));
        let closed = from_gradient(sky, ground).irradiance_sh;
        for (a, b) in numeric.iter().zip(closed.iter()) {
            for c in 0..3 {
                assert!(close(a[c], b[c], 2e-3), "{numeric:?}\nvs\n{closed:?}");
            }
        }
    }

    /// A uniform environment of radiance L has E/π = L everywhere, and
    /// every prefiltered mip is L too.
    #[test]
    fn a_uniform_map_lights_uniformly() {
        let map = EnvironmentMap {
            width: 64,
            height: 32,
            texels: vec![encode_rgb9e5([0.5, 1.0, 2.0]); 64 * 32],
        };
        let ibl = from_map(&map, 16.0, false);
        assert!(close(ibl.irradiance_sh[0][0], 0.5, 1e-3));
        assert!(close(ibl.irradiance_sh[0][2], 2.0, 1e-3));
        for coeff in &ibl.irradiance_sh[1..] {
            assert!(coeff.iter().all(|c| c.abs() < 1e-3), "{coeff:?}");
        }
        assert_eq!(ibl.specular.len(), SPECULAR_LEVELS as usize);
        for (level, texels) in ibl.specular.iter().enumerate() {
            let size = SPECULAR_SIZE >> level;
            assert_eq!(texels.len(), (6 * size * size) as usize);
            for &t in texels {
                let rgb = decode_rgb9e5(t);
                assert!(close(rgb[1], 1.0, 4e-3), "level {level}: {rgb:?}");
            }
        }
    }

    /// A sun above the clamp is cut to the clamp before lighting, hue
    /// intact, so it can't also light shadowed surfaces.
    #[test]
    fn radiance_above_the_clamp_is_scaled_down() {
        assert_eq!(clamp_radiance([64.0, 32.0, 16.0], 16.0), [16.0, 8.0, 4.0]);
        assert_eq!(clamp_radiance([1.0, 2.0, 3.0], 16.0), [1.0, 2.0, 3.0]);
    }

    /// Rougher mips blur a bright spot: its peak falls and its surroundings
    /// brighten, monotonically with roughness.
    #[test]
    fn rougher_mips_are_blurrier() {
        let mut texels = vec![encode_rgb9e5([0.1; 3]); 128 * 64];
        // A bright patch toward +X (the equirect's center).
        for y in 28..36 {
            for x in 60..68 {
                texels[y * 128 + x] = encode_rgb9e5([10.0; 3]);
            }
        }
        let ibl = from_map(
            &EnvironmentMap {
                width: 128,
                height: 64,
                texels,
            },
            16.0,
            false,
        );
        // +X face center, and a texel 45 degrees off it.
        let center = |level: usize| {
            let size = SPECULAR_SIZE as usize >> level;
            decode_rgb9e5(ibl.specular[level][size / 2 * size + size / 2])[0]
        };
        let peaks: Vec<f32> = (0..SPECULAR_LEVELS as usize).map(center).collect();
        for pair in peaks.windows(2) {
            assert!(
                pair[0] > pair[1],
                "peak should fall with roughness: {peaks:?}"
            );
        }
    }

    /// `ground_lobe` at height `y` and integer `level`, interpolated the
    /// way `pbr_fragment.wgsl`'s `ground_lobe` does within a level.
    fn lobe_at(y: f32, level: usize) -> f32 {
        let lobe = &ground_lobe()[level * GROUND_LOBE_ENTRIES..][..GROUND_LOBE_ENTRIES];
        let last = (GROUND_LOBE_ENTRIES - 1) as f32;
        let x = ((y.signum() * y.abs().sqrt()) * 0.5 + 0.5) * last;
        let k0 = (x.floor() as usize).min(GROUND_LOBE_ENTRIES - 1);
        let k1 = (k0 + 1).min(GROUND_LOBE_ENTRIES - 1);
        let f = x - k0 as f32;
        lobe[k0] + (lobe[k1] - lobe[k0]) * f
    }

    /// The lobe is a share: 1 straight down, 0 straight up, about half on
    /// the horizon, never increasing with height, and a mirror's is a
    /// step where a rough lobe's is a wide ramp.
    #[test]
    fn the_ground_lobe_is_the_share_below_the_horizon() {
        let lobe = ground_lobe();
        assert_eq!(lobe.len(), SPECULAR_LEVELS as usize * GROUND_LOBE_ENTRIES);
        for level in 0..SPECULAR_LEVELS as usize {
            let row = &lobe[level * GROUND_LOBE_ENTRIES..][..GROUND_LOBE_ENTRIES];
            // Symmetric about the horizon: what a lobe pointing up sees
            // of the ground, one pointing down sees of the sky.
            assert!(
                close(row[0] + row[GROUND_LOBE_ENTRIES - 1], 1.0, 0.01),
                "level {level}: {row:?}"
            );
            assert!(close(lobe_at(0.0, level), 0.5, 0.01), "level {level}");
            for pair in row.windows(2) {
                assert!(pair[1] <= pair[0] + 1e-4, "level {level}: {row:?}");
            }
        }
        // 10 degrees up: a mirror sees no ground, the roughest lobe a lot.
        let up = 10f32.to_radians().sin();
        assert!(lobe_at(up, 0) < 0.01, "{}", lobe_at(up, 0));
        assert!(lobe_at(up, 5) > 0.2, "{}", lobe_at(up, 5));
        assert!(lobe_at(-up, 0) > 0.99, "{}", lobe_at(-up, 0));
        assert_eq!((lobe[0], lobe[GROUND_LOBE_ENTRIES - 1]), (1.0, 0.0));
    }

    /// The decisive property (ADR-0045): a ground-occluded map's cube plus
    /// `radiance × lobe` is seamless. A uniform map, its lower half
    /// replaced by a ground of the same radiance, prefilters back to that
    /// radiance at every level and direction, horizon included; and its
    /// SH sees only the sky, `(1 + n.y) / 2` of it, which the shader's
    /// `(1 − n.y) / 2` ground share makes whole.
    #[test]
    fn a_ground_of_the_skys_radiance_restores_a_uniform_environment() {
        let radiance = 0.75;
        let map = EnvironmentMap {
            width: 512,
            height: 256,
            texels: vec![encode_rgb9e5([radiance; 3]); 512 * 256],
        };
        let ibl = from_map(&map, 16.0, true);
        for (level, texels) in ibl.specular.iter().enumerate() {
            let size = SPECULAR_SIZE >> level;
            // The +X face's centre column runs from 45 degrees up to 45
            // down; the +Y and -Y faces' centres are straight up and down.
            let column = (0..size).map(|row| (0usize, size / 2, row));
            let poles = [(2usize, size / 2, size / 2), (3, size / 2, size / 2)];
            for (face, x, y) in column.chain(poles) {
                let s = (x as f32 + 0.5) / size as f32;
                let t = (y as f32 + 0.5) / size as f32;
                let dir = normalize(face_direction(face, s, t));
                let index = face as u32 * size * size + y * size + x;
                let sky = decode_rgb9e5(texels[index as usize])[0];
                let total = sky + radiance * lobe_at(dir[1], level);
                assert!(
                    close(total, radiance, 0.04 * radiance),
                    "level {level}, y {:.3}: sky {sky} + ground = {total}",
                    dir[1]
                );
            }
        }
        // Irradiance: sky only, so up sees all of it and down none.
        let sh = ibl.irradiance_sh;
        let up = sh[0][0] + sh[1][0] - sh[8][0] - sh[6][0];
        let down = sh[0][0] - sh[1][0] - sh[8][0] - sh[6][0];
        assert!(close(up, radiance, 0.01), "{up}");
        assert!(close(down, 0.0, 0.01), "{down}");
        assert!(close(ibl.sky_up[0], radiance, 1e-3), "{:?}", ibl.sky_up);
    }

    /// Without a ground nothing changes, and the sky's upward irradiance
    /// is the whole upper hemisphere's either way.
    #[test]
    fn the_ground_only_zeroes_below_the_horizon() {
        let (width, height) = (64u32, 32u32);
        // Blue sky above, bright orange below.
        let texels: Vec<u32> = (0..height)
            .flat_map(|y| {
                let rgb = if y < height / 2 {
                    [0.2, 0.4, 1.0]
                } else {
                    [3.0, 1.0, 0.1]
                };
                (0..width).map(move |_| encode_rgb9e5(rgb))
            })
            .collect();
        let map = EnvironmentMap {
            width,
            height,
            texels,
        };
        let (open, occluded) = (from_map(&map, 16.0, false), from_map(&map, 16.0, true));
        assert!(close(open.sky_up[2], occluded.sky_up[2], 1e-5));
        assert!(
            close(occluded.sky_up[2], 1.0, 1e-2),
            "{:?}",
            occluded.sky_up
        );
        // Straight down (-Y face centre) the open map is orange, the
        // occluded one black; straight up (+Y) they agree.
        let centre = |ibl: &Ibl, face: u32| {
            let size = SPECULAR_SIZE;
            decode_rgb9e5(
                ibl.specular[0][(face * size * size + size / 2 * size + size / 2) as usize],
            )
        };
        assert!(centre(&open, 3)[0] > 2.5);
        assert_eq!(centre(&occluded, 3), [0.0; 3]);
        assert_eq!(centre(&open, 2), centre(&occluded, 2));
    }

    #[test]
    fn brdf_lut_is_physically_bounded() {
        let lut = brdf_lut();
        assert_eq!(lut.len(), (BRDF_LUT_SIZE * BRDF_LUT_SIZE) as usize);
        for texel in lut {
            let [a, b] = texel.map(|bits| half::f16::from_bits(bits).to_f32());
            assert!(a >= 0.0 && b >= 0.0 && a + b <= 1.0 + 1e-3, "{a} {b}");
        }
        // Smooth and head-on: almost all energy, almost no Fresnel bias.
        let smooth_head_on =
            lut[(BRDF_LUT_SIZE - 1) as usize].map(|b| half::f16::from_bits(b).to_f32());
        assert!(
            smooth_head_on[0] > 0.9 && smooth_head_on[1] < 0.05,
            "{smooth_head_on:?}"
        );
    }

    #[test]
    fn ibl_is_deterministic() {
        let texels: Vec<u32> = (0..64 * 32)
            .map(|i| encode_rgb9e5([(i % 7) as f32, (i % 13) as f32 * 0.1, 0.3]))
            .collect();
        let map = EnvironmentMap {
            width: 64,
            height: 32,
            texels,
        };
        let (a, b) = (from_map(&map, 16.0, false), from_map(&map, 16.0, false));
        assert_eq!(a.specular, b.specular);
        assert_eq!(a.irradiance_sh, b.irradiance_sh);
    }

    /// A probe capture's faces, each texel from its direction.
    fn capture(f: impl Fn([f32; 3]) -> [f32; 4] + Sync) -> CubeLevel<4> {
        CubeLevel::from_fn(PROBE_CAPTURE_SIZE, f)
    }

    fn sh_at(sh: &[[f32; 4]; 9], n: [f32; 3]) -> [f32; 4] {
        let [x, y, z] = n;
        let terms = [
            1.0,
            y,
            z,
            x,
            x * y,
            y * z,
            3.0 * z * z - 1.0,
            x * z,
            x * x - y * y,
        ];
        std::array::from_fn(|c| terms.iter().zip(sh).map(|(t, s)| t * s[c]).sum())
    }

    #[test]
    fn cube_texels_cover_the_sphere() {
        let mut total = 0.0;
        for y in 0..8 {
            for x in 0..8 {
                total += cube_texel_solid_angle(8, x, y);
            }
        }
        assert!(
            (6.0 * total - 4.0 * std::f64::consts::PI).abs() < 1e-9,
            "{total}"
        );
    }

    /// A probe that sees nothing but sky (ADR-0054): visibility 1 in every
    /// direction and at every level, no local light, no bounce.
    #[test]
    fn a_probe_in_the_open_sees_only_sky() {
        let probe = from_capture(capture(|_| [0.0; 4]), capture(|_| [0.0; 4]));
        for n in [[0.0, 1.0, 0.0], [0.0, -1.0, 0.0], [0.6, 0.0, 0.8]] {
            let [r, g, b, v] = sh_at(&probe.sh_local, n);
            assert!(close(v, 1.0, 1e-4), "{v}");
            assert!(r == 0.0 && g == 0.0 && b == 0.0);
        }
        assert_eq!(probe.local.len(), SPECULAR_LEVELS as usize);
        for (level, texels) in probe.local.iter().enumerate() {
            let size = (PROBE_SIZE >> level) as usize;
            assert_eq!(texels.len(), 6 * size * size);
            let one = half::f16::from_f32(1.0).to_bits();
            assert!(texels.iter().all(|t| t == &[0, 0, 0, one]));
        }
        assert!(probe.bounce.iter().flatten().all(|t| t == &[0; 4]));
    }

    /// Covered all round by surfaces of radiance L: no sky, and the local
    /// layer is L everywhere; the bounce layer is its own.
    #[test]
    fn a_closed_probe_sees_only_its_surfaces() {
        let probe = from_capture(
            capture(|_| [0.5, 0.25, 2.0, 1.0]),
            capture(|_| [0.1, 0.2, 0.3, 1.0]),
        );
        let [r, g, b, v] = sh_at(&probe.sh_local, [0.0, 0.0, 1.0]);
        assert!(close(r, 0.5, 1e-3) && close(g, 0.25, 1e-3) && close(b, 2.0, 1e-3));
        assert!(close(v, 0.0, 1e-4), "{v}");
        let [r, ..] = sh_at(&probe.sh_bounce, [1.0, 0.0, 0.0]);
        assert!(close(r, 0.1, 1e-3), "{r}");
        let top = &probe.local[SPECULAR_LEVELS as usize - 1];
        assert!(top
            .iter()
            .all(|t| half::f16::from_bits(t[2]).to_f32() == 2.0 && t[3] == 0));
    }

    /// Sky above the horizon and ground below: an upward normal sees all
    /// sky, a downward one none, a horizontal one half.
    #[test]
    fn sky_visibility_follows_what_the_probe_sees() {
        let probe = from_capture(
            capture(|d| {
                if d[1] > 0.0 {
                    [0.0; 4]
                } else {
                    [0.2, 0.2, 0.2, 1.0]
                }
            }),
            capture(|_| [0.0; 4]),
        );
        let v = |n| sh_at(&probe.sh_local, n)[3];
        assert!(v([0.0, 1.0, 0.0]) > 0.95, "{}", v([0.0, 1.0, 0.0]));
        assert!(v([0.0, -1.0, 0.0]) < 0.05, "{}", v([0.0, -1.0, 0.0]));
        assert!(
            close(v([1.0, 0.0, 0.0]), 0.5, 0.02),
            "{}",
            v([1.0, 0.0, 0.0])
        );
        let mirror = &probe.local[0];
        let size = PROBE_SIZE as usize;
        // +Y's face is all sky, −Y's all ground.
        let one = half::f16::from_f32(1.0).to_bits();
        assert!(mirror[2 * size * size..3 * size * size]
            .iter()
            .all(|t| t[3] == one));
        assert!(mirror[3 * size * size..4 * size * size]
            .iter()
            .all(|t| t[3] == 0));
    }

    /// A capture's radiance is clamped like an environment map's, hue kept.
    #[test]
    fn captured_radiance_is_clamped() {
        let probe = from_capture(capture(|_| [100.0, 50.0, 0.0, 1.0]), capture(|_| [0.0; 4]));
        let t = probe.local[0][0];
        let r = half::f16::from_bits(t[0]).to_f32();
        let g = half::f16::from_bits(t[1]).to_f32();
        assert_eq!((r, g), (PROBE_RADIANCE_CLAMP, PROBE_RADIANCE_CLAMP / 2.0));
    }

    #[test]
    fn probe_prefiltering_is_deterministic() {
        let f = |d: [f32; 3]| {
            [
                d[0].abs(),
                (d[1] * 3.0).sin().abs(),
                d[2],
                f32::from(d[1] < 0.3),
            ]
        };
        let a = from_capture(capture(f), capture(f));
        let b = from_capture(capture(f), capture(f));
        assert_eq!(a.local, b.local);
        assert_eq!(a.bounce, b.bounce);
        assert_eq!(a.sh_local, b.sh_local);
    }
}
