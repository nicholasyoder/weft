//! Ribbons (ADR-0114) as ribbon.wgsl draws them: each `RibbonTrail`'s points
//! made into strips, facing whoever looks or lying flat, one thing each in
//! the see-through pass's order. Beams (ADR-0127) are strips too.

use engine_core::{Ribbon, RibbonBlend, RibbonFacing, RibbonPattern, RibbonPoint, RibbonTrail};
use glam::Vec3;

use crate::beam::Beam;
use crate::error::RenderError;

/// `RibbonInput` of ribbon.wgsl.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct RibbonVertex {
    position_opacity: [f32; 4],
    color_lit: [f32; 4],
    uv: [f32; 4],
    normal_mode: [f32; 4],
}

pub(super) const VERTEX_ATTRIBUTES: [wgpu::VertexAttribute; 4] = wgpu::vertex_attr_array![
    0 => Float32x4, 1 => Float32x4, 2 => Float32x4, 3 => Float32x4
];

/// `RibbonInput::normal_mode`'s flags over the pattern's number.
const COVERS: f32 = 8.0;
const ON_WATER: f32 = 16.0;

/// A ribbon in the frame.
pub(super) struct ExtractedRibbon {
    /// Triangles.
    pub(super) vertices: Vec<RibbonVertex>,
    /// What they're within.
    pub(super) sphere: (Vec3, f32),
    /// It lies on water, which is then drawn before it.
    pub(super) on_water: bool,
    /// It reads the depth behind it.
    pub(super) soft: bool,
}

/// The scene's ribbons that show from `eye`, by entity, checked.
pub(super) fn extract(
    world: &hecs::World,
    eye: Vec3,
    time: f64,
) -> Result<Vec<ExtractedRibbon>, RenderError> {
    let mut found: Vec<_> = world
        .query::<(&Ribbon, &RibbonTrail)>()
        .iter()
        .map(|(e, (r, t))| (e, r.clone(), t.clone()))
        .collect();
    found.sort_by_key(|(e, ..)| e.to_bits());
    let mut ribbons = Vec::new();
    for (entity, ribbon, trail) in found {
        ribbon
            .validate()
            .map_err(|reason| RenderError::InvalidRibbon {
                entity: format!("{entity:?}"),
                reason,
            })?;
        let points: Vec<RibbonPoint> = trail.all().copied().collect();
        let vertices = strips(&ribbon, &points, eye, time);
        if vertices.is_empty() {
            continue;
        }
        ribbons.push(ExtractedRibbon {
            sphere: around(&vertices),
            vertices,
            on_water: ribbon.on_water,
            soft: ribbon.soft_distance > 0.0,
        });
    }
    Ok(ribbons)
}

/// The ball `vertices` are within.
fn around(vertices: &[RibbonVertex]) -> (Vec3, f32) {
    let (mut low, mut high) = (Vec3::MAX, Vec3::MIN);
    for v in vertices {
        let p = Vec3::from_slice(&v.position_opacity[..3]);
        (low, high) = (low.min(p), high.max(p));
    }
    ((low + high) * 0.5, (high - low).length() * 0.5)
}

/// How many pieces a beam is drawn in: haze and its least width are worked
/// out where they meet.
const BEAM_PIECES: usize = 16;
/// The least a beam is across, pixels.
const BEAM_PIXELS: f32 = 2.0;

/// The scene's beams that show from `eye`, by entity, checked. `pixel` is
/// how many metres across one is, a metre away.
pub(super) fn beams(
    world: &hecs::World,
    eye: Vec3,
    pixel: f32,
) -> Result<Vec<ExtractedRibbon>, RenderError> {
    let mut found: Vec<_> = world
        .query::<&Beam>()
        .iter()
        .map(|(e, b)| (e, b.clone()))
        .collect();
    found.sort_by_key(|(e, _)| e.to_bits());
    let mut strips = Vec::new();
    for (entity, beam) in found {
        beam.validate().map_err(|reason| RenderError::InvalidBeam {
            entity: format!("{entity:?}"),
            reason,
        })?;
        let vertices = beam_strip(&beam, eye, pixel);
        if !vertices.is_empty() {
            strips.push(ExtractedRibbon {
                sphere: around(&vertices),
                vertices,
                on_water: false,
                soft: false,
            });
        }
    }
    Ok(strips)
}

/// The triangles of `beam`; none when it doesn't show.
fn beam_strip(beam: &Beam, eye: Vec3, pixel: f32) -> Vec<RibbonVertex> {
    let (start, end) = (Vec3::from(beam.start), Vec3::from(beam.end));
    let opacity = beam.shown();
    let Some(way) = (end - start).try_normalize() else {
        return Vec::new();
    };
    if opacity <= 0.0 || beam.width <= 0.0 {
        return Vec::new();
    }
    // The same all along a straight line.
    let side = way
        .cross(eye - start)
        .normalize_or(way.any_orthonormal_vector());
    let normal = side.cross(way);
    let mode = match beam.blend {
        RibbonBlend::Alpha => COVERS,
        RibbonBlend::Additive => 0.0,
    };
    let [r, g, b] = beam.color;
    let edges = |i: usize| -> [RibbonVertex; 2] {
        let along = i as f32 / BEAM_PIECES as f32;
        let p = start.lerp(end, along);
        let width = beam.width.max(BEAM_PIXELS * pixel * p.distance(eye));
        [-1.0, 1.0].map(|across| RibbonVertex {
            position_opacity: (p + side * (across * width * 0.5))
                .extend(opacity)
                .to_array(),
            color_lit: [r, g, b, 0.0],
            uv: [across, along, width, 0.0],
            normal_mode: normal.extend(mode).to_array(),
        })
    };
    let mut vertices = Vec::with_capacity(BEAM_PIECES * 6);
    for i in 0..BEAM_PIECES {
        let ([a, b], [c, d]) = (edges(i), edges(i + 1));
        vertices.extend([a, b, c, c, b, d]);
    }
    vertices
}

/// The triangles of `ribbon` through `points`, `time` seconds into the sim.
fn strips(ribbon: &Ribbon, points: &[RibbonPoint], eye: Vec3, time: f64) -> Vec<RibbonVertex> {
    let run = (f64::from(ribbon.scroll) * time).rem_euclid(f64::from(ribbon.tile) * 4096.0) as f32;
    let pattern = match ribbon.pattern {
        RibbonPattern::Smooth => 0.0,
        RibbonPattern::Streaks => 1.0,
        RibbonPattern::Foam => 2.0,
        RibbonPattern::Wake => 3.0,
    };
    let mode = pattern
        + match ribbon.blend {
            RibbonBlend::Alpha => COVERS,
            RibbonBlend::Additive => 0.0,
        }
        + if ribbon.on_water { ON_WATER } else { 0.0 };
    let edges = |i: usize| -> [RibbonVertex; 2] {
        let p = points[i];
        // Its neighbours on its own strip.
        let before = (i > 0 && !p.starts).then(|| points[i - 1].position);
        let after = points.get(i + 1).filter(|n| !n.starts).map(|n| n.position);
        let way = after.unwrap_or(p.position) - before.unwrap_or(p.position);
        let way = way.normalize_or(Vec3::X);
        let toward = (eye - p.position).normalize_or(Vec3::Y);
        let side = match ribbon.facing {
            RibbonFacing::Camera if !ribbon.on_water => way.cross(toward),
            _ => way.cross(p.up),
        };
        let side = side.normalize_or(way.any_orthonormal_vector());
        let normal = match ribbon.facing {
            RibbonFacing::Camera if !ribbon.on_water => side.cross(way).normalize_or(toward),
            _ => p.up,
        };
        let t = (p.age / ribbon.lifetime).clamp(0.0, 1.0);
        let mix = |a: f32, b: f32| a + (b - a) * t;
        let width = mix(ribbon.width_start, ribbon.width_end);
        let color: [f32; 3] =
            std::array::from_fn(|c| mix(ribbon.color_start[c], ribbon.color_end[c]));
        // None at either end of a strip, over its last point.
        let end = before.is_none() || (after.is_none() && i + 1 < points.len());
        let opacity = match end {
            true => 0.0,
            false => mix(ribbon.opacity_start, ribbon.opacity_end),
        };
        [-1.0, 1.0].map(|across| RibbonVertex {
            position_opacity: (p.position + side * (across * width * 0.5))
                .extend(opacity)
                .to_array(),
            color_lit: [
                color[0],
                color[1],
                color[2],
                f32::from(u8::from(ribbon.lit)),
            ],
            uv: [
                across,
                (p.along + run) / ribbon.tile,
                width / ribbon.tile,
                ribbon.soft_distance,
            ],
            normal_mode: normal.extend(mode).to_array(),
        })
    };
    let mut vertices = Vec::with_capacity(points.len() * 6);
    for (i, _) in points.iter().enumerate().skip(1).filter(|(_, p)| !p.starts) {
        let ([a, b], [c, d]) = (edges(i - 1), edges(i));
        vertices.extend([a, b, c, c, b, d]);
    }
    vertices
}

#[cfg(test)]
mod tests {
    use super::*;

    fn points(n: usize) -> Vec<RibbonPoint> {
        (0..n)
            .map(|i| RibbonPoint {
                position: Vec3::X * i as f32,
                up: Vec3::Y,
                age: (n - 1 - i) as f32 * 0.1,
                along: i as f32,
                starts: i == 0,
            })
            .collect()
    }

    #[test]
    fn it_narrows_and_fades_as_it_ages() {
        let ribbon = Ribbon {
            lifetime: 0.8,
            width_start: 1.0,
            width_end: 0.2,
            ..Ribbon::default()
        };
        let v = strips(&ribbon, &points(9), Vec3::new(4.0, 0.0, 9.0), 0.0);
        assert_eq!(v.len(), 8 * 6);
        let at = |i: usize| (v[i].position_opacity, v[i + 1].position_opacity);
        let width = |(a, b): ([f32; 4], [f32; 4])| {
            Vec3::from_slice(&a[..3]).distance(Vec3::from_slice(&b[..3]))
        };
        // Halfway along it, halfway through its life.
        let (a, b) = at(4 * 6);
        assert!((width((a, b)) - 0.6).abs() < 1e-5);
        assert!((a[3] - 0.5).abs() < 1e-5);
        // None at its tail.
        assert_eq!(v[0].position_opacity[3], 0.0);
        // Its broad side is to the eye.
        assert!(a[2].abs() < 0.05 && (a[1] - b[1]).abs() > 0.5);
    }

    #[test]
    fn a_flat_one_lies_down_a_new_strip_is_apart_and_it_scrolls() {
        let ribbon = Ribbon {
            facing: RibbonFacing::Flat,
            scroll: 2.0,
            tile: 0.5,
            ..Ribbon::default()
        };
        let mut p = points(6);
        p[3].starts = true;
        let v = strips(&ribbon, &p, Vec3::Y * 5.0, 1.5);
        assert_eq!(v.len(), 4 * 6);
        assert!(v.iter().all(|v| v.position_opacity[1] == 0.0));
        assert_eq!(v[0].uv[1], 3.0 / 0.5);
        assert_eq!(v, strips(&ribbon, &p, Vec3::Y * 5.0, 1.5));
    }
}
