//! The stored form of skeletons and animation clips (ADR-0097): every
//! value rounded to a grid, keys as differences from the key before, and
//! the whole compressed with zstd, like meshes (ADR-0084).
//!
//! What decoding gives back is exactly the rounded values, and encoding
//! those again gives the same bytes.

use crate::vertex_codec::{exp2, floor_log2, Reader, Writer};

/// How finely lengths, scales and matrix entries are kept: steps of at
/// most `2^-LENGTH_BITS` of the largest one stored with them, so rounding
/// moves a value by at most 1/131,072 of that: 0.008 mm where the largest
/// is a hip a metre up, 0.015 mm at two.
const LENGTH_BITS: i16 = 16;
/// The finest such grid, for values that are all but zero.
const FINEST: i16 = -32;
/// A quaternion component's grid, `2^-17`: at most 0.0009 degrees off.
pub(crate) const ROTATION_EXP: i16 = -17;
/// A ground motion's turn, in radians: at most 0.0005 degrees off.
pub(crate) const YAW_EXP: i16 = -16;

/// The exponent of the power-of-two grid `values` are kept on, together.
/// Powers of two of the largest are on it, so a scale of 1 stays 1, and
/// the rounded values pick the same grid again.
pub(crate) fn length_exp(values: impl Iterator<Item = f32>) -> i16 {
    let largest = values.fold(0f64, |m, v| m.max(f64::from(v).abs()));
    if largest == 0.0 {
        return FINEST;
    }
    let exp = floor_log2(largest) - LENGTH_BITS;
    // Rounding can take the largest up to the next power of two, whose
    // grid is a step coarser.
    let rounded = (largest / exp2(exp)).round() * exp2(exp);
    (floor_log2(rounded) - LENGTH_BITS).max(FINEST)
}

pub(crate) fn snap(v: f32, exp: i16) -> Result<i64, String> {
    if !v.is_finite() {
        return Err(format!("{v} isn't finite"));
    }
    let q = (f64::from(v) / exp2(exp)).round();
    if q.abs() > (1i64 << 40) as f64 {
        return Err(format!("{v} is out of range"));
    }
    Ok(q as i64)
}

fn unsnap(q: i64, exp: i16) -> f32 {
    // An `i64` zero has no sign, so neither does a decoded one.
    (q as f64 * exp2(exp)) as f32
}

/// Writes `rows` one component after another, each as its difference from
/// the row before, which is small for neighbouring keys.
pub(crate) fn write_rows<const N: usize>(
    w: &mut Writer,
    rows: &[[f32; N]],
    exps: [i16; N],
) -> Result<(), String> {
    for (a, exp) in exps.into_iter().enumerate() {
        let mut previous = 0;
        for row in rows {
            let q = snap(row[a], exp)?;
            w.varint(q - previous);
            previous = q;
        }
    }
    Ok(())
}

pub(crate) fn read_rows<const N: usize>(
    r: &mut Reader,
    count: usize,
    exps: [i16; N],
) -> Result<Vec<[f32; N]>, String> {
    // Each value is at least a byte: more is a corrupt count.
    r.expect(count.saturating_mul(N))?;
    let mut rows = vec![[0f32; N]; count];
    for (a, exp) in exps.into_iter().enumerate() {
        let mut q = 0i64;
        for row in &mut rows {
            q = q.wrapping_add(r.varint()?);
            row[a] = unsnap(q, exp);
        }
    }
    Ok(rows)
}

pub(crate) fn read_exp(r: &mut Reader) -> Result<i16, String> {
    let exp = r.i16()?;
    match (-160..=160).contains(&exp) {
        true => Ok(exp),
        false => Err(format!("a grid exponent of {exp} is out of range")),
    }
}

/// Whether every value of `new` is within one step of `kept`'s, on the
/// grid `kept` is stored on: half a step of rounding, and as much again
/// for what a different build of the converter moved.
pub(crate) fn within_a_step(new: &[f32], kept: &[f32], exp: i16) -> bool {
    new.len() == kept.len()
        && new
            .iter()
            .zip(kept)
            .all(|(n, k)| (f64::from(*n) - f64::from(*k)).abs() <= exp2(exp))
}

/// [`within_a_step`] for a quaternion, whose negation is the same turn.
pub(crate) fn same_rotation(new: [f32; 4], kept: [f32; 4]) -> bool {
    within_a_step(&new, &kept, ROTATION_EXP) || within_a_step(&new.map(|c| -c), &kept, ROTATION_EXP)
}
