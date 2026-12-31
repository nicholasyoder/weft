//! The stored form of meshes and tangents (ADR-0084): attributes quantized
//! to grids and octahedral unit vectors, run through meshoptimizer's
//! vertex and index codecs, and the whole compressed with zstd.
//!
//! What decoding gives back is exactly the quantized values, and encoding
//! those again gives the same bytes: quantizing is idempotent, so a mesh
//! read from the store, or quantized at import with [`crate::mesh::quantize`],
//! stores as itself.

/// How finely a mesh's positions are kept: a grid at least `2^16` steps
/// across the mesh's longest side (17 bits at most), so the most a
/// position moves is 1/131,072 of the mesh's size: 0.15 mm on a 19 m fir.
pub(crate) const POSITION_STEPS: f64 = 65536.0;
/// A UV's grid, `2^-UV_BITS` apart in texture space whatever the mesh's
/// size (tiling UVs keep the same precision in every repeat): the most a
/// UV moves is 1/65,536 of a texture, 0.03 texels at 2K.
pub(crate) const UV_BITS: i32 = 15;
/// Bits for each octahedral component of a normal or tangent: at most
/// 0.07 degrees off.
pub(crate) const OCT_BITS: u32 = 12;
/// zstd's level: on the trail's meshes 9 is 1% larger than 15 and 2.5%
/// larger than 19, encoding 3.4 and 7.5 times as fast.
const ZSTD_LEVEL: i32 = 9;

/// A power-of-two grid along each of N axes: a value is `(origin + q) ·
/// 2^exp`, with `q` from 0. Values on the grid are exactly representable
/// in `f32` unless they're beyond its precision, so a round number (a kit
/// module's 3.0 m edge) stays exact.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Grid<const N: usize> {
    pub exp: i16,
    pub origin: [i64; N],
}

impl<const N: usize> Grid<N> {
    fn step(&self) -> f64 {
        exp2(self.exp)
    }

    pub fn value(&self, q: [u32; N]) -> [f32; N] {
        let step = self.step();
        std::array::from_fn(|a| ((self.origin[a] + i64::from(q[a])) as f64 * step) as f32)
    }
}

pub(crate) fn exp2(e: i16) -> f64 {
    2f64.powi(i32::from(e))
}

/// The exponent of the largest power of two at most `x` (> 0).
pub(crate) fn floor_log2(x: f64) -> i16 {
    let e = x.log2().floor();
    // log2 can land a hair off for a value right at a power of two.
    let mut e = e as i32;
    if 2f64.powi(e) > x {
        e -= 1;
    } else if 2f64.powi(e + 1) <= x {
        e += 1;
    }
    e as i16
}

/// The grid for `points`: its exponent is `rule`'s (given the extent and
/// largest magnitude), never finer than `f32` keeps at that magnitude, and
/// chosen again from the quantized points until it doesn't coarsen, so
/// quantizing what this gives back picks the same grid or a finer one
/// that holds every point already: quantizing is idempotent.
pub(crate) fn quantize<const N: usize>(
    points: &[[f32; N]],
    what: &str,
    rule: impl Fn(f64) -> i16,
) -> Result<(Grid<N>, Vec<[u32; N]>), String> {
    if let Some(p) = points.iter().find(|p| p.iter().any(|c| !c.is_finite())) {
        return Err(format!("{what} {p:?} isn't finite"));
    }
    let choose = |points: &mut dyn Iterator<Item = [f64; N]>| -> i16 {
        let (mut lo, mut hi) = ([f64::MAX; N], [f64::MIN; N]);
        let mut largest = 0f64;
        for p in points {
            for a in 0..N {
                lo[a] = lo[a].min(p[a]);
                hi[a] = hi[a].max(p[a]);
                largest = largest.max(p[a].abs());
            }
        }
        if largest == 0.0 {
            return 0;
        }
        let extent = (0..N).map(|a| hi[a] - lo[a]).fold(0f64, f64::max);
        // f32 keeps 24 significant bits: a grid finer than its spacing at
        // the largest magnitude would hold nothing more.
        let precision = floor_log2(largest) - 23;
        if extent == 0.0 {
            precision
        } else {
            rule(extent).max(precision)
        }
    };
    let mut exp = choose(&mut points.iter().map(|p| p.map(f64::from)));
    for _ in 0..4 {
        let step = exp2(exp);
        let snapped: Vec<[i64; N]> = points
            .iter()
            .map(|p| p.map(|c| (f64::from(c) / step).round() as i64))
            .collect();
        let origin: [i64; N] =
            std::array::from_fn(|a| snapped.iter().map(|q| q[a]).min().unwrap_or(0));
        let grid = Grid { exp, origin };
        let quantized: Vec<[u32; N]> = snapped
            .iter()
            .map(|q| std::array::from_fn(|a| (q[a] - origin[a]) as u32))
            .collect();
        let again = choose(&mut quantized.iter().map(|q| grid.value(*q).map(f64::from)));
        if again <= exp {
            return Ok((grid, quantized));
        }
        exp = again;
    }
    unreachable!("a grid coarsens at most twice")
}

/// The position rule: at least `POSITION_STEPS` steps across the extent.
pub(crate) fn position_exp(extent: f64) -> i16 {
    floor_log2(extent / POSITION_STEPS)
}

/// The UV rule: `2^-UV_BITS`, whatever the extent.
pub(crate) fn uv_exp(_extent: f64) -> i16 {
    -UV_BITS as i16
}

/// A unit vector folded onto the octahedron and quantized to signed
/// `bits`-bit components.
pub(crate) fn oct_encode(v: [f32; 3], bits: u32) -> [i16; 2] {
    let [x, y, z] = v.map(f64::from);
    let l1 = x.abs() + y.abs() + z.abs();
    let (x, y, z) = if l1 > 0.0 {
        (x / l1, y / l1, z / l1)
    } else {
        (0.0, 0.0, 1.0)
    };
    let sign = |c: f64| if c >= 0.0 { 1.0 } else { -1.0 };
    let (u, w) = if z < 0.0 {
        ((1.0 - y.abs()) * sign(x), (1.0 - x.abs()) * sign(y))
    } else {
        (x, y)
    };
    let m = f64::from((1u32 << (bits - 1)) - 1);
    let (mut qu, mut qw) = ((u * m).round() as i16, (w * m).round() as i16);
    // On the square's edges the lower half folds onto itself: `(u, ±1)`
    // and `(-u, ±1)` are one vector (and likewise across `u = ±1`), so
    // which one a vector decoded from there re-encodes to would hang on
    // the sign of a rounding error. Keep one.
    let edge = (m as i16).abs();
    if qw.abs() == edge {
        qu = qu.abs();
    }
    if qu.abs() == edge {
        qw = qw.abs();
    }
    [qu, qw]
}

/// The unit vector `oct_encode` gave `q` for.
pub(crate) fn oct_decode(q: [i16; 2], bits: u32) -> [f32; 3] {
    let m = f64::from((1u32 << (bits - 1)) - 1);
    let (x, y) = (f64::from(q[0]) / m, f64::from(q[1]) / m);
    let z = 1.0 - x.abs() - y.abs();
    let t = (-z).max(0.0);
    let sign = |c: f64| if c >= 0.0 { 1.0 } else { -1.0 };
    let (x, y) = (x - t * sign(x), y - t * sign(y));
    let len = (x * x + y * y + z * z).sqrt();
    [(x / len) as f32, (y / len) as f32, (z / len) as f32]
}

/// Little-endian fields, written in order.
#[derive(Default)]
pub(crate) struct Writer(pub Vec<u8>);

impl Writer {
    pub fn u8(&mut self, v: u8) {
        self.0.push(v);
    }
    pub fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    pub fn i16(&mut self, v: i16) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    pub fn i64(&mut self, v: i64) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    pub fn f32(&mut self, v: f32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    /// A signed integer in as few bytes as it needs: zigzag, then seven
    /// bits a byte, low first.
    pub fn varint(&mut self, v: i64) {
        let mut z = ((v << 1) ^ (v >> 63)) as u64;
        while z >= 0x80 {
            self.0.push(z as u8 | 0x80);
            z >>= 7;
        }
        self.0.push(z as u8);
    }
    /// A length-prefixed block.
    pub fn block(&mut self, bytes: &[u8]) {
        self.u32(bytes.len() as u32);
        self.0.extend_from_slice(bytes);
    }
    pub fn grid<const N: usize>(&mut self, grid: &Grid<N>) {
        self.i16(grid.exp);
        for o in grid.origin {
            self.i64(o);
        }
    }
}

/// Reads what [`Writer`] wrote, failing on a short or malformed blob.
pub(crate) struct Reader<'a> {
    bytes: &'a [u8],
}

impl<'a> Reader<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Self { bytes }
    }
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        if self.bytes.len() < n {
            return Err("the blob ends early".to_string());
        }
        let (head, rest) = self.bytes.split_at(n);
        self.bytes = rest;
        Ok(head)
    }
    pub fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }
    pub fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    pub fn i16(&mut self) -> Result<i16, String> {
        Ok(i16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }
    pub fn i64(&mut self) -> Result<i64, String> {
        Ok(i64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    pub fn f32(&mut self) -> Result<f32, String> {
        Ok(f32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    pub fn varint(&mut self) -> Result<i64, String> {
        let mut z = 0u64;
        for shift in (0..64).step_by(7) {
            let byte = self.u8()?;
            z |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return Ok((z >> 1) as i64 ^ -((z & 1) as i64));
            }
        }
        Err("an integer runs past 64 bits".to_string())
    }
    /// Fails unless at least `n` more bytes are there: what a count read
    /// from the blob is checked against before anything is allocated.
    pub fn expect(&self, n: usize) -> Result<(), String> {
        match self.bytes.len() >= n {
            true => Ok(()),
            false => Err("the blob ends early".to_string()),
        }
    }
    pub fn block(&mut self) -> Result<&'a [u8], String> {
        let n = self.u32()? as usize;
        self.take(n)
    }
    pub fn grid<const N: usize>(&mut self) -> Result<Grid<N>, String> {
        let exp = self.i16()?;
        let mut origin = [0i64; N];
        for o in &mut origin {
            *o = self.i64()?;
        }
        if !(-1100..=1100).contains(&exp) {
            return Err(format!("a grid exponent of {exp} is out of range"));
        }
        Ok(Grid { exp, origin })
    }
    pub fn finish(self) -> Result<(), String> {
        match self.bytes.is_empty() {
            true => Ok(()),
            false => Err(format!("{} bytes left over", self.bytes.len())),
        }
    }
}

/// `magic`, then `payload` compressed.
pub(crate) fn seal(magic: &[u8; 8], payload: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = magic.to_vec();
    let compressed = zstd::bulk::compress(payload, ZSTD_LEVEL).map_err(|e| e.to_string())?;
    out.extend_from_slice(&(payload.len() as u64).to_le_bytes());
    out.extend_from_slice(&compressed);
    Ok(out)
}

/// The payload `seal` compressed, or `None` when `bytes` don't start with
/// `magic` (a blob from before ADR-0084).
pub(crate) fn unseal(magic: &[u8; 8], bytes: &[u8]) -> Option<Result<Vec<u8>, String>> {
    let rest = bytes.strip_prefix(magic.as_slice())?;
    Some((|| {
        let (size, compressed) = rest.split_first_chunk::<8>().ok_or("the blob ends early")?;
        let size = u64::from_le_bytes(*size);
        // A size past anything zstd could have shrunk to these bytes is a
        // corrupt header, not an allocation to attempt.
        if size > (compressed.len() as u64).saturating_mul(1 << 17) + (1 << 20) {
            return Err(format!("a payload of {size} bytes is implausible"));
        }
        zstd::bulk::decompress(compressed, size as usize).map_err(|e| e.to_string())
    })())
}

/// Vertices through meshoptimizer's vertex codec (format version 1, its
/// densest level).
pub(crate) fn encode_vertices<T>(vertices: &[T]) -> Result<Vec<u8>, String> {
    meshopt::encode_vertex_buffer_level(vertices, 3, Some(1)).map_err(|e| e.to_string())
}

pub(crate) fn decode_vertices<T: Clone + Default>(
    count: usize,
    bytes: &[u8],
) -> Result<Vec<T>, String> {
    // The codec packs at most ~255 vertices a byte (a constant stream of
    // 4-byte vertices); more is a corrupt count, not an allocation.
    if count > (bytes.len() + 64) * 256 {
        return Err(format!(
            "{count} vertices can't be in {} bytes",
            bytes.len()
        ));
    }
    meshopt::decode_vertex_buffer(bytes, count).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn floor_log2_is_exact_at_powers_of_two() {
        for e in -60..60 {
            let x = 2f64.powi(e);
            assert_eq!(floor_log2(x), e as i16);
            assert_eq!(floor_log2(x * 1.5), e as i16);
            assert_eq!(floor_log2(x * 0.999_999), (e - 1) as i16);
        }
    }

    #[test]
    fn oct_round_trips_within_its_error_and_is_idempotent() {
        let mut worst = 0f64;
        let mut seed = 1u64;
        let mut next = || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            ((seed >> 33) as f64 / (1u64 << 31) as f64) * 2.0 - 1.0
        };
        for i in 0..200_000 {
            let mut v = [next(), next(), next()];
            if i < 6 {
                v = [0.0; 3];
                v[i / 2] = if i % 2 == 0 { 1.0 } else { -1.0 };
            }
            let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
            if len < 1e-3 {
                continue;
            }
            let v = v.map(|c| (c / len) as f32);
            let q = oct_encode(v, OCT_BITS);
            let d = oct_decode(q, OCT_BITS);
            let dot: f64 = (0..3).map(|a| f64::from(v[a]) * f64::from(d[a])).sum();
            worst = worst.max(dot.clamp(-1.0, 1.0).acos().to_degrees());
            assert_eq!(oct_encode(d, OCT_BITS), q, "{v:?}");
        }
        assert!(worst < 0.07, "{worst} degrees");
    }

    #[test]
    fn a_grid_keeps_round_numbers_and_is_idempotent() {
        let points = vec![[3.0f32, 0.5, -1.25], [0.0, 19.3, 7.1], [-2.7, 0.001, 0.0]];
        let (grid, q) = quantize(&points, "position", position_exp).unwrap();
        let decoded: Vec<[f32; 3]> = q.iter().map(|q| grid.value(*q)).collect();
        assert_eq!(decoded[0], [3.0, 0.5, -1.25]);
        for (p, d) in points.iter().zip(&decoded) {
            for a in 0..3 {
                assert!((p[a] - d[a]).abs() <= 22.0 / 131_072.0, "{p:?} {d:?}");
            }
        }
        let (grid2, q2) = quantize(&decoded, "position", position_exp).unwrap();
        let again: Vec<[f32; 3]> = q2.iter().map(|q| grid2.value(*q)).collect();
        assert_eq!(again, decoded);
    }

    #[test]
    fn a_grid_never_outruns_f32_far_from_the_origin() {
        let points = vec![[100_000.0f32, 0.0, 0.0], [100_000.01, 0.0, 0.0]];
        let (grid, q) = quantize(&points, "position", position_exp).unwrap();
        let decoded: Vec<[f32; 3]> = q.iter().map(|q| grid.value(*q)).collect();
        assert_eq!(decoded[0][0], 100_000.0);
        assert!((decoded[1][0] - 100_000.01).abs() <= 0.004);
    }

    #[test]
    fn non_finite_values_fail() {
        let err = quantize(&[[f32::NAN, 0.0]], "UV", uv_exp).unwrap_err();
        assert!(err.contains("isn't finite"), "{err}");
    }
}
