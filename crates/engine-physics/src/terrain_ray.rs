//! Rays against a terrain's heightfield, with no cracks between its
//! triangles (ADR-0131).
//!
//! Parry tests each triangle on its own, in `f32`, relative to one of its
//! own corners. Along an edge two triangles share, rounding can put a ray
//! just outside both, and one straight down a grid line went through the
//! ground. It also looks in one cell where a ray on a line touches two.
//!
//! Here the corners are taken relative to the ray and which side of an edge
//! it passes is worked out from that edge's two ends alone, so the two
//! triangles sharing it always agree (Woop, Benthin and Wald, "Watertight
//! Ray/Triangle Intersection", 2013). A ray exactly on an edge hits both.

use glam::{DQuat, DVec2, DVec3, Vec3};
use rapier3d::parry::shape::HeightField;
use rapier3d::prelude as rp;

/// How much further out the outermost samples are taken to be, as a share
/// of the terrain's size: a ray at its very border isn't lost to the
/// rounding of its world position (0.1 mm on 100 m).
const BORDER: f64 = 1.0e-6;

/// How far either side of a cell's lines a ray counts as touching it, in
/// cells.
const TOUCH: f64 = 1.0e-3;

/// The first point of `field`, placed at `pose`, along `ray`: how many
/// `ray.dir`s away, at most `max`, and the normal there, facing the ray's
/// origin.
pub(crate) fn cast(
    field: &HeightField,
    pose: &rp::Pose,
    ray: &rp::Ray,
    max: f32,
) -> Option<(f32, Vec3)> {
    let to_world = pose.rotation.as_dquat().normalize();
    let grid = Grid::of(field);
    let local = LocalRay::new(ray, pose, to_world);
    let (from, to) = grid.span(&local, f64::from(max))?;
    let (distance, normal) = grid.walk(&local, from, to)?;
    Some((distance as f32, (to_world * normal).as_vec3().normalize()))
}

struct LocalRay {
    origin: DVec3,
    dir: DVec3,
}

impl LocalRay {
    fn new(ray: &rp::Ray, pose: &rp::Pose, to_world: DQuat) -> Self {
        let to_local = to_world.inverse();
        Self {
            origin: to_local * (ray.origin.as_dvec3() - pose.translation.as_dvec3()),
            dir: to_local * ray.dir.as_dvec3(),
        }
    }

    fn at(&self, t: f64) -> DVec3 {
        self.origin + self.dir * t
    }
}

/// The heightfield's samples: rows along z, columns along x, centred.
struct Grid<'a> {
    field: &'a HeightField,
    /// Cells along x and z.
    cells: [usize; 2],
    size: DVec3,
    low: f64,
    high: f64,
}

impl<'a> Grid<'a> {
    fn of(field: &'a HeightField) -> Self {
        let bounds = field.local_aabb();
        Self {
            field,
            cells: [field.ncols(), field.nrows()],
            size: field.scale().as_dvec3(),
            low: f64::from(bounds.mins.y),
            high: f64::from(bounds.maxs.y),
        }
    }

    /// Where along one axis (0: x, 1: z) the line `index` is.
    fn line(&self, axis: usize, index: usize) -> f64 {
        let size = if axis == 0 { self.size.x } else { self.size.z };
        let cells = self.cells[axis];
        let out = match index {
            0 => -BORDER,
            i if i == cells => BORDER,
            _ => 0.0,
        };
        size * (index as f64 / cells as f64 - 0.5 + out)
    }

    fn corner(&self, column: usize, row: usize) -> DVec3 {
        let height = f64::from(self.field.heights()[(row, column)]) * self.size.y;
        DVec3::new(self.line(0, column), height, self.line(1, row))
    }

    /// The part of `ray`, within `0..=max`, inside the field's bounds, a
    /// hair's breadth larger all round.
    fn span(&self, ray: &LocalRay, max: f64) -> Option<(f64, f64)> {
        let slack = 1.0e-4 * (1.0 + self.size.x.max(self.size.z) * 1.0e-2);
        let [columns, rows] = self.cells;
        let low = DVec3::new(self.line(0, 0), self.low, self.line(1, 0)) - slack;
        let high = DVec3::new(self.line(0, columns), self.high, self.line(1, rows)) + slack;
        let (mut from, mut to) = (0.0_f64, max);
        for axis in 0..3 {
            let (origin, dir) = (ray.origin[axis], ray.dir[axis]);
            if dir == 0.0 {
                if origin < low[axis] || origin > high[axis] {
                    return None;
                }
                continue;
            }
            let (a, b) = ((low[axis] - origin) / dir, (high[axis] - origin) / dir);
            from = from.max(a.min(b));
            to = to.min(a.max(b));
        }
        (from <= to).then_some((from, to))
    }

    /// The cells between `a` and `b` along an axis, in metres, and any they
    /// touch.
    fn cells_between(&self, axis: usize, a: f64, b: f64) -> std::ops::RangeInclusive<usize> {
        let size = if axis == 0 { self.size.x } else { self.size.z };
        let cells = self.cells[axis];
        let cell = |v: f64| (v / size + 0.5) * cells as f64;
        let last = (cells - 1) as f64;
        let first = (cell(a.min(b)) - TOUCH).floor().clamp(0.0, last);
        let end = (cell(a.max(b)) + TOUCH).floor().clamp(0.0, last);
        first as usize..=end as usize
    }

    /// The nearest hit within `from..=to`: a strip of cells at a time along
    /// the axis the ray goes furthest along, each strip's few cells at once.
    fn walk(&self, ray: &LocalRay, from: f64, to: f64) -> Option<(f64, DVec3)> {
        let side = |p: DVec3| [p.x, p.z];
        let (start, end) = (side(ray.at(from)), side(ray.at(to)));
        let dir = side(ray.dir);
        let travel = |axis: usize| (end[axis] - start[axis]).abs() * self.cells[axis] as f64;
        let along = usize::from(
            travel(1) / self.size.z.max(f64::MIN_POSITIVE)
                > travel(0) / self.size.x.max(f64::MIN_POSITIVE),
        );
        let across = 1 - along;

        let strips = self.cells_between(along, start[along], end[along]);
        // Straight down a line, the later cell first, as below.
        let forward = dir[along] > 0.0;
        let count = strips.end() - strips.start() + 1;
        for n in 0..count {
            let strip = if forward {
                strips.start() + n
            } else {
                strips.end() - n
            };
            // Where the ray crosses this strip.
            let (mut a, mut b) = (from, to);
            if dir[along] != 0.0 {
                let origin = side(ray.origin)[along];
                let enter = (self.line(along, strip) - origin) / dir[along];
                let leave = (self.line(along, strip + 1) - origin) / dir[along];
                a = enter.min(leave).clamp(from, to);
                b = enter.max(leave).clamp(from, to);
            }
            let (a, b) = (side(ray.at(a))[across], side(ray.at(b))[across]);
            let mut nearest: Option<(f64, DVec3)> = None;
            for other in self.cells_between(across, a, b) {
                let (column, row) = if along == 0 {
                    (strip, other)
                } else {
                    (other, strip)
                };
                // Split as parry's (and the renderer's) are.
                let [p00, p10, p01, p11] = [
                    self.corner(column, row),
                    self.corner(column, row + 1),
                    self.corner(column + 1, row),
                    self.corner(column + 1, row + 1),
                ];
                for triangle in [[p00, p10, p01], [p10, p11, p01]] {
                    if let Some(hit) = hit_triangle(ray, triangle) {
                        // On an edge, the later triangle: the one
                        // `TerrainGrid::normal_at` takes.
                        let closer = nearest.is_none_or(|(t, _)| hit.0 <= t + 1.0e-9 * (1.0 + t));
                        if closer && hit.0 <= to {
                            nearest = Some(hit);
                        }
                    }
                }
            }
            if nearest.is_some() {
                return nearest;
            }
        }
        None
    }
}

/// Where `ray` meets a triangle, edges included, and the normal there on
/// the side it comes from.
fn hit_triangle(ray: &LocalRay, corners: [DVec3; 3]) -> Option<(f64, DVec3)> {
    // The ray's longest axis made the third, and the corners sheared along
    // the ray onto the plane of the other two.
    let d = ray.dir;
    let long = d.abs();
    let (x, y, z) = if long.y >= long.x && long.y >= long.z {
        (2, 0, 1)
    } else if long.x >= long.z {
        (1, 2, 0)
    } else {
        (0, 1, 2)
    };
    if d[z] == 0.0 {
        return None;
    }
    let (sx, sy) = (d[x] / d[z], d[y] / d[z]);
    let from = corners.map(|c| c - ray.origin);
    let flat = from.map(|c| DVec2::new(c[x] - sx * c[z], c[y] - sy * c[z]));
    // Each is exactly the negative of the same edge's in its neighbour.
    let side = |a: DVec2, b: DVec2| a.x * b.y - a.y * b.x;
    let u = side(flat[2], flat[1]);
    let v = side(flat[0], flat[2]);
    let w = side(flat[1], flat[0]);
    if (u < 0.0 || v < 0.0 || w < 0.0) && (u > 0.0 || v > 0.0 || w > 0.0) {
        return None;
    }
    let area = u + v + w;
    if area == 0.0 {
        return None;
    }
    let t = (u * from[0][z] + v * from[1][z] + w * from[2][z]) / (area * d[z]);
    if t < 0.0 {
        return None;
    }
    let normal = (corners[1] - corners[0])
        .cross(corners[2] - corners[0])
        .normalize();
    Some((t, if normal.dot(d) > 0.0 { -normal } else { normal }))
}
