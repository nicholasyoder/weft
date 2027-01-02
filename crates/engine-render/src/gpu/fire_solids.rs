//! What's solid in a fire's box (ADR-0130): the scene's shapes near it put
//! on its grid, a cell either gas's or theirs. Anything thinner than a cell
//! is still a whole one thick, so nothing gets through it.

use engine_core::FireSolid;
use glam::{Quat, Vec3};

/// Each cell: 255 for a solid one, and which of its neighbours are (bit 0
/// to 5: -x, +x, -y, +y, -z, +z).
pub(super) type Cell = [u8; 2];

/// A grid in the world.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Grid {
    pub(super) low: Vec3,
    pub(super) cell: f32,
    pub(super) n: [u32; 3],
    /// Whether its bottom is a floor, which what lies under it adds nothing
    /// to.
    pub(super) floor: bool,
}

pub(super) struct Mask {
    pub(super) cells: Vec<Cell>,
    n: [u32; 3],
}

/// The part of a line along x that's within `limit` of 0, by what it's at
/// where x is 0 and how much more a metre on.
fn within(at: f32, slope: f32, limit: f32) -> Option<[f32; 2]> {
    if slope.abs() < 1e-9 {
        return (at.abs() <= limit).then_some([f32::NEG_INFINITY, f32::INFINITY]);
    }
    let (a, b) = ((-limit - at) / slope, (limit - at) / slope);
    Some([a.min(b), a.max(b)])
}

fn both(a: [f32; 2], b: [f32; 2]) -> Option<[f32; 2]> {
    let c = [a[0].max(b[0]), a[1].min(b[1])];
    (c[0] <= c[1]).then_some(c)
}

/// Whether `p` is in a shape that has an inside.
pub(super) fn holds(solid: &FireSolid, p: Vec3) -> bool {
    match *solid {
        FireSolid::Box { center, half, turn } => {
            (turn.inverse() * (p - center)).abs().cmple(half).all()
        }
        FireSolid::Ball { center, radius } => p.distance(center) <= radius,
        FireSolid::Capsule { ends, radius } => from_line(p, ends) <= radius,
        FireSolid::Cylinder {
            center,
            half_height,
            radius,
            turn,
        } => {
            let q = turn.inverse() * (p - center);
            q.y.abs() <= half_height && q.x.hypot(q.z) <= radius
        }
        FireSolid::Below { .. } | FireSolid::Triangle(_) => false,
    }
}

fn from_line(p: Vec3, [a, b]: [Vec3; 2]) -> f32 {
    let along = b - a;
    let t = (p - a).dot(along) / along.length_squared().max(1e-12);
    p.distance(a + along * t.clamp(0.0, 1.0))
}

impl Mask {
    /// The mask of `grid` for the `solids` that `counts` says are; `None`
    /// when none of its cells is solid.
    pub(super) fn of(
        solids: &[FireSolid],
        counts: impl Fn(usize) -> bool,
        grid: &Grid,
    ) -> Option<Self> {
        let count = grid.n.iter().product::<u32>() as usize;
        let mut mask = Self {
            cells: vec![[0; 2]; count],
            n: grid.n,
        };
        for (i, solid) in solids.iter().enumerate() {
            if counts(i) {
                mask.add(solid, grid);
            }
        }
        let found = mask.cells.iter().any(|c| c[0] > 0);
        found.then(|| {
            mask.find_neighbours();
            mask
        })
    }

    fn at(&self, [x, y, z]: [u32; 3]) -> usize {
        (x + self.n[0] * (y + self.n[1] * z)) as usize
    }

    /// Whether the cell `p`, metres from the grid's low corner, is in is
    /// solid.
    pub(super) fn is_solid(&self, p: Vec3, cell: f32) -> bool {
        let c = (p / cell).floor();
        let n = Vec3::from(self.n.map(|n| n as f32));
        let inside = c.cmpge(Vec3::ZERO).all() && c.cmplt(n).all();
        inside && self.cells[self.at(c.to_array().map(|c| c as u32))][0] > 0
    }

    fn add(&mut self, solid: &FireSolid, grid: &Grid) {
        let dx = grid.cell;
        // At least a cell across each of these axes.
        let thick = |half: f32, axis: Vec3| half.max(0.5 * dx * axis.abs().element_sum());
        let axes = |turn: Quat| [turn * Vec3::X, turn * Vec3::Y, turn * Vec3::Z];
        match *solid {
            FireSolid::Box { center, half, turn } => {
                let axes = axes(turn);
                let half = [0, 1, 2].map(|a| thick(half[a], axes[a]));
                let reach = (0..3).fold(Vec3::ZERO, |r, a| r + axes[a].abs() * half[a]);
                self.fill(grid, center - reach, center + reach, |o| {
                    let q = o - center;
                    (0..3).try_fold([f32::NEG_INFINITY, f32::INFINITY], |run, a| {
                        both(run, within(q.dot(axes[a]), axes[a].x, half[a])?)
                    })
                });
            }
            FireSolid::Ball { center, radius } => {
                let radius = radius.max(0.87 * dx);
                let reach = Vec3::splat(radius);
                self.fill(grid, center - reach, center + reach, |o| {
                    let q = o - center;
                    let left = radius * radius - q.y * q.y - q.z * q.z;
                    (left >= 0.0).then(|| [-q.x - left.sqrt(), -q.x + left.sqrt()])
                });
            }
            FireSolid::Capsule { ends, radius } => {
                let radius = radius.max(0.87 * dx);
                let reach = Vec3::splat(radius);
                let (low, high) = (ends[0].min(ends[1]) - reach, ends[0].max(ends[1]) + reach);
                self.each(grid, low, high, |p| from_line(p, ends) <= radius);
            }
            FireSolid::Cylinder {
                center,
                half_height,
                radius,
                turn,
            } => {
                let up = turn * Vec3::Y;
                let (half, radius) = (thick(half_height, up), radius.max(0.71 * dx));
                let round = (Vec3::ONE - up * up).max(Vec3::ZERO).map(f32::sqrt) * radius;
                let reach = up.abs() * half + round;
                self.fill(grid, center - reach, center + reach, |o| {
                    let q = o - center;
                    let run = within(q.dot(up), up.x, half)?;
                    // |q + x·X|² less its part along `up`, within r².
                    let (q, way) = (q - up * q.dot(up), Vec3::X - up * up.x);
                    let (a, b) = (way.length_squared(), q.dot(way));
                    let c = q.length_squared() - radius * radius;
                    if a < 1e-9 {
                        return (c <= 0.0).then_some(run);
                    }
                    let d = b * b - a * c;
                    (d >= 0.0)
                        .then(|| [(-b - d.sqrt()) / a, (-b + d.sqrt()) / a])
                        .and_then(|round| both(run, round))
                });
            }
            FireSolid::Below { point, normal } => {
                let high = grid.low + Vec3::from(grid.n.map(|n| n as f32)) * dx;
                // A floor the grid stands on isn't in it.
                self.each(grid, grid.low, high, |p| (p - point).dot(normal) <= 0.0);
            }
            FireSolid::Triangle([a, b, c]) => {
                let (low, high) = (a.min(b).min(c), a.max(b).max(c));
                if grid.floor && high.y <= grid.low.y + 0.02 * dx {
                    return;
                }
                let near = Vec3::splat(0.5 * dx);
                self.each(grid, low - near, high + near, |p| {
                    touches([a - p, b - p, c - p], 0.5 * dx)
                });
            }
        }
    }

    /// The cells whose middles can be from `low` to `high`.
    fn range(grid: &Grid, low: Vec3, high: Vec3) -> Option<[[u32; 2]; 3]> {
        let (low, high) = ((low - grid.low) / grid.cell, (high - grid.low) / grid.cell);
        let side = |a: usize| {
            let from = (low[a] - 0.5).ceil().max(0.0);
            let to = (high[a] - 0.5).floor().min(grid.n[a] as f32 - 1.0);
            (from <= to).then_some([from as u32, to as u32])
        };
        Some([side(0)?, side(1)?, side(2)?])
    }

    /// Makes solid, of each row of cells from `low` to `high`, what `run`
    /// says of it: from where to where along x, metres from the point of it
    /// that it's given.
    fn fill(&mut self, grid: &Grid, low: Vec3, high: Vec3, run: impl Fn(Vec3) -> Option<[f32; 2]>) {
        // Rounding shouldn't lose a cell whose middle is right on a face.
        let near = Vec3::splat(1e-3 * grid.cell);
        let Some([xs, ys, zs]) = Self::range(grid, low - near, high + near) else {
            return;
        };
        for z in zs[0]..=zs[1] {
            for y in ys[0]..=ys[1] {
                let at = grid.low + Vec3::new(0.5, y as f32 + 0.5, z as f32 + 0.5) * grid.cell;
                let Some([from, to]) = run(at) else {
                    continue;
                };
                let from = (from / grid.cell - 1e-3).ceil().max(xs[0] as f32);
                let to = (to / grid.cell + 1e-3).floor().min(xs[1] as f32);
                if from > to {
                    continue;
                }
                let row = self.at([0, y, z]);
                let cells = row + from as usize..=row + to as usize;
                self.cells[cells].iter_mut().for_each(|c| c[0] = 255);
            }
        }
    }

    fn each(&mut self, grid: &Grid, low: Vec3, high: Vec3, is: impl Fn(Vec3) -> bool) {
        let Some([xs, ys, zs]) = Self::range(grid, low, high) else {
            return;
        };
        for z in zs[0]..=zs[1] {
            for y in ys[0]..=ys[1] {
                for x in xs[0]..=xs[1] {
                    let middle = Vec3::new(x as f32, y as f32, z as f32) + 0.5;
                    if is(grid.low + middle * grid.cell) {
                        let at = self.at([x, y, z]);
                        self.cells[at][0] = 255;
                    }
                }
            }
        }
    }

    fn find_neighbours(&mut self) {
        let [nx, ny, nz] = self.n.map(|n| n as usize);
        let strides = [1, nx, nx * ny];
        for i in 0..self.cells.len() {
            if self.cells[i][0] == 0 {
                continue;
            }
            let c = [i % nx, i / nx % ny, i / (nx * ny)];
            for a in 0..3 {
                // To the one before, this is the one after.
                if c[a] > 0 {
                    self.cells[i - strides[a]][1] |= 2 << (2 * a);
                }
                if c[a] + 1 < [nx, ny, nz][a] {
                    self.cells[i + strides[a]][1] |= 1 << (2 * a);
                }
            }
        }
    }
}

/// Whether a triangle touches the cube `half` a side round the origin, by
/// the axes that could tell them apart.
fn touches(v: [Vec3; 3], half: f32) -> bool {
    let apart = |axis: Vec3| {
        let along = v.map(|p| p.dot(axis));
        let reach = half * axis.abs().element_sum() * (1.0 + 1e-4);
        along.iter().all(|a| *a > reach) || along.iter().all(|a| *a < -reach)
    };
    let edges = [v[1] - v[0], v[2] - v[1], v[0] - v[2]];
    let sides = [Vec3::X, Vec3::Y, Vec3::Z];
    !(sides.into_iter().any(apart)
        || apart(edges[0].cross(edges[1]))
        || edges
            .iter()
            .any(|e| sides.iter().any(|s| apart(s.cross(*e)))))
}

#[cfg(test)]
mod tests {
    use super::*;

    const GRID: Grid = Grid {
        low: Vec3::new(-1.0, 0.0, -1.0),
        cell: 0.125,
        n: [16, 16, 16],
        floor: true,
    };

    fn mask(solid: FireSolid) -> Option<Mask> {
        Mask::of(&[solid], |_| true, &GRID)
    }

    /// How many cells are solid, and whether gas can get from the grid's
    /// low x to its high one by sides that touch.
    fn count_and_leak(m: &Mask) -> (usize, bool) {
        let mut seen = vec![false; m.cells.len()];
        let mut next: Vec<[u32; 3]> = (0..256)
            .map(|i| [0, i % 16, i / 16])
            .filter(|c| m.cells[m.at(*c)][0] == 0)
            .collect();
        while let Some(c) = next.pop() {
            if std::mem::replace(&mut seen[m.at(c)], true) {
                continue;
            }
            for a in 0..3 {
                for step in [u32::MAX, 1] {
                    let mut d = c;
                    d[a] = d[a].wrapping_add(step);
                    if d[a] < 16 && m.cells[m.at(d)][0] == 0 && !seen[m.at(d)] {
                        next.push(d);
                    }
                }
            }
        }
        let leaks = (0..256).any(|i| seen[m.at([15, i % 16, i / 16])]);
        (m.cells.iter().filter(|c| c[0] > 0).count(), leaks)
    }

    #[test]
    fn a_wall_thinner_than_a_cell_keeps_gas_in_however_its_turned() {
        for (i, angle) in [0.0, 0.3, 0.6, -0.5].into_iter().enumerate() {
            for x in [0.0, 0.03, 0.0625] {
                let turn = Quat::from_rotation_y(angle) * Quat::from_rotation_z(0.5 * angle);
                let wall = mask(FireSolid::Box {
                    center: Vec3::new(x, 1.0, 0.0),
                    half: Vec3::new(0.01, 4.0, 4.0),
                    turn,
                })
                .unwrap();
                let (count, leaks) = count_and_leak(&wall);
                assert!(!leaks, "{angle} {x}");
                assert!(count < 256 * 4, "{angle} {x}: {count}");
                // The same as a surface.
                let corner = |y: f32, z: f32| {
                    Vec3::new(x, 1.0, 0.0) + turn * Vec3::new(0.0, 4.0 * y, 4.0 * z)
                };
                let (a, b, c, d) = (
                    corner(-1.0, -1.0),
                    corner(1.0, -1.0),
                    corner(1.0, 1.0),
                    corner(-1.0, 1.0),
                );
                let halves = [
                    FireSolid::Triangle([a, b, c]),
                    FireSolid::Triangle([a, c, d]),
                ];
                let surface = Mask::of(&halves, |_| true, &GRID).unwrap();
                assert!(!count_and_leak(&surface).1, "{i} {x}");
            }
        }
    }

    #[test]
    fn a_shape_fills_about_its_volume() {
        let half = 0.45;
        let turn = Quat::from_rotation_x(0.4) * Quat::from_rotation_z(0.7);
        let center = Vec3::new(0.05, 1.0, -0.02);
        let pi = std::f32::consts::PI;
        for (solid, volume) in [
            (
                FireSolid::Box {
                    center,
                    half: Vec3::splat(half),
                    turn,
                },
                8.0 * half.powi(3),
            ),
            (
                FireSolid::Ball {
                    center,
                    radius: half,
                },
                4.0 / 3.0 * pi * half.powi(3),
            ),
            (
                FireSolid::Capsule {
                    ends: [center - turn * Vec3::X * 0.3, center + turn * Vec3::X * 0.3],
                    radius: 0.4,
                },
                4.0 / 3.0 * pi * 0.4_f32.powi(3) + 0.6 * pi * 0.16,
            ),
            (
                FireSolid::Cylinder {
                    center,
                    half_height: half,
                    radius: half,
                    turn,
                },
                2.0 * pi * half.powi(3),
            ),
        ] {
            let m = mask(solid).unwrap();
            let filled = count_and_leak(&m).0 as f32 * GRID.cell.powi(3);
            assert!((filled / volume - 1.0).abs() < 0.12, "{solid:?}: {filled}");
            for (i, c) in m.cells.iter().enumerate() {
                let at = Vec3::new((i % 16) as f32, (i / 16 % 16) as f32, (i / 256) as f32);
                let p = GRID.low + (at + 0.5) * GRID.cell;
                // One whose middle is right on a face may go either way.
                let is = holds(&solid, p);
                let nudge = Vec3::X * 2e-3 * GRID.cell;
                if [p - nudge, p + nudge]
                    .iter()
                    .all(|p| holds(&solid, *p) == is)
                {
                    assert_eq!(c[0] > 0, is, "{solid:?} {p}");
                }
                assert_eq!(c[0] > 0, m.is_solid(p - GRID.low, GRID.cell));
            }
        }
    }

    #[test]
    fn the_ground_it_stands_on_isnt_in_it() {
        let floor = [
            FireSolid::Box {
                center: Vec3::NEG_Y * 0.05,
                half: Vec3::new(9.0, 0.05, 9.0),
                turn: Quat::IDENTITY,
            },
            FireSolid::Below {
                point: Vec3::ZERO,
                normal: Vec3::Y,
            },
            FireSolid::Triangle([Vec3::X * 9.0, Vec3::Z * 9.0, Vec3::new(-9.0, 0.0, -9.0)]),
        ];
        assert!(Mask::of(&floor, |_| true, &GRID).is_none());
        assert!(Mask::of(
            &floor,
            |i| i == 1,
            &Grid {
                low: Vec3::NEG_Y,
                ..GRID
            }
        )
        .is_some());
    }

    #[test]
    fn a_cell_knows_which_of_its_neighbours_are_solid() {
        let m = mask(FireSolid::Ball {
            center: GRID.low + Vec3::new(5.5, 6.5, 7.5) * GRID.cell,
            radius: 0.01,
        })
        .unwrap();
        let at = |c| m.cells[m.at(c)];
        assert_eq!(at([5, 6, 7]), [255, 0]);
        assert_eq!(at([6, 6, 7]), [0, 1]);
        assert_eq!(at([4, 6, 7]), [0, 2]);
        assert_eq!(at([5, 7, 7]), [0, 4]);
        assert_eq!(at([5, 5, 7]), [0, 8]);
        assert_eq!(at([5, 6, 8]), [0, 16]);
        assert_eq!(at([5, 6, 6]), [0, 32]);
    }
}
