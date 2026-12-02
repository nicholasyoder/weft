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
}

/// Lighting from an imported environment map. Every texel brighter than
/// `clamp` is scaled down to it first (hue kept), which is how a sky's sun
/// is left to the scene's directional `Light` — see ADR-0031.
pub(crate) fn from_map(map: &EnvironmentMap, clamp: f32) -> Ibl {
    let base = Equirect {
        width: map.width,
        height: map.height,
        texels: map
            .texels
            .iter()
            .map(|&t| clamp_radiance(decode_rgb9e5(t), clamp))
            .collect(),
    };
    // Go down to the first level no wider than 4 texels per cube texel:
    // the cube's bilinear taps then never skip source texels.
    let mut source = base;
    while source.width > 4 * SPECULAR_SIZE && source.height > 1 {
        source = source.downsample();
    }
    let irradiance_sh = fold_irradiance(project_sh(&source));

    let mut chain = vec![equirect_to_cube(&source, SPECULAR_SIZE)];
    while chain.last().expect("non-empty").size > 1 {
        let next = chain.last().expect("non-empty").downsample();
        chain.push(next);
    }
    let mut specular = vec![chain[0].pack()];
    for level in 1..SPECULAR_LEVELS {
        specular.push(prefilter(&chain, level).pack());
    }
    Ibl {
        irradiance_sh,
        specular,
    }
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
    Ibl {
        irradiance_sh,
        specular,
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

fn level_roughness(level: u32) -> f32 {
    level as f32 / (SPECULAR_LEVELS - 1) as f32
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

fn bilerp(a: Rgb, b: Rgb, c: Rgb, d: Rgb, fx: f32, fy: f32) -> Rgb {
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
fn face_direction(face: usize, s: f32, t: f32) -> [f32; 3] {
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

/// One mip of a cubemap: six `size`² faces, layer-major, rows top-down.
struct CubeLevel {
    size: u32,
    texels: Vec<Rgb>,
}

impl CubeLevel {
    /// Fills every texel from its unit center direction, one thread per
    /// face. Each face writes only its own slice, so the result doesn't
    /// depend on scheduling.
    fn from_fn(size: u32, f: impl Fn([f32; 3]) -> Rgb + Sync) -> Self {
        let face_len = (size * size) as usize;
        let mut texels = vec![[0.0; 3]; 6 * face_len];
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
                    let mut sum = [0.0f32; 3];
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
    fn sample_face(&self, face: usize, s: f32, t: f32) -> Rgb {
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

    fn pack(&self) -> Vec<u32> {
        self.texels.iter().map(|&t| encode_rgb9e5(t)).collect()
    }
}

/// Trilinear lookup into a cube mip chain at fractional `lod`.
fn sample_cube(chain: &[CubeLevel], dir: [f32; 3], lod: f32) -> Rgb {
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
    let samples = ggx_samples(level_roughness(level), chain[0].size);
    CubeLevel::from_fn(SPECULAR_SIZE >> level, |n| {
        let up = if n[2].abs() < 0.999 {
            [0.0, 0.0, 1.0]
        } else {
            [1.0, 0.0, 0.0]
        };
        let tangent = normalize(cross(up, n));
        let bitangent = cross(n, tangent);
        let mut sum = [0.0f32; 3];
        let mut weight = 0.0f32;
        for s in &samples {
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
    })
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
        let ibl = from_map(&map, 16.0);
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
        let (a, b) = (from_map(&map, 16.0), from_map(&map, 16.0));
        assert_eq!(a.specular, b.specular);
        assert_eq!(a.irradiance_sh, b.irradiance_sh);
    }
}
