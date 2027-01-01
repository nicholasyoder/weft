//! Running water (ADR-0113): a `Stream`'s course as the strip of mesh that
//! stream.wgsl shades, and the decals that wet what it runs by. What it
//! draws with is `WaterRenderer`'s, beside the lakes'.

use engine_core::{falling, FluidProfile, FluidVolume, Station, Stream, StreamCourse, Transform};
use glam::{Mat3, Mat4, Vec3};
use wgpu::util::DeviceExt;

use super::uniforms::GpuDecal;
use crate::batch::{frustum_planes, WorldBounds};
use crate::error::RenderError;

/// Cells across a stream.
const ACROSS: usize = 12;

/// Seconds white water takes to clear to 1/e.
const CLEARS: f32 = 1.6;

/// Metres of a stream one decal wets, at most.
const BAND_LENGTH: f32 = 2.5;

/// `GpuDecal::shape`'s `w` for what a stream wets: `wet_by`'s own case in
/// pbr_fragment.wgsl.
const STREAM_BAND: f32 = -3.0;

/// `StreamInput` of stream.wgsl.
#[repr(C)]
#[derive(Debug, Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct StreamVertex {
    position_speed: [f32; 4],
    normal_across: [f32; 4],
    side_width: [f32; 4],
    along: [f32; 4],
}

pub(super) const VERTEX_ATTRIBUTES: [wgpu::VertexAttribute; 4] = wgpu::vertex_attr_array![
    0 => Float32x4, 1 => Float32x4, 2 => Float32x4, 3 => Float32x4
];

/// A stream in the frame.
pub(super) struct ExtractedStream {
    pub(super) stream: Stream,
    pub(super) origin: Vec3,
    pub(super) course: StreamCourse,
    pub(super) fluid: FluidProfile,
    /// The height of the lake it runs into, if it does: set once the
    /// scene's are known.
    pub(super) runs_into: Option<f32>,
    /// Seconds into the sim.
    pub(super) time: f64,
    /// The first station drawn: where it falls, when live water runs down
    /// to there.
    pub(super) from: usize,
}

impl ExtractedStream {
    /// Where its last fall begins: the first station that's 3 m over one
    /// a step further on.
    pub(super) fn falls_from(&self) -> Option<usize> {
        let stations = &self.course.stations;
        let falls = |i: usize| {
            let here = stations[i].position;
            stations[i..].iter().any(|s| {
                let off = s.position - here;
                off.y < -3.0 && Vec3::new(off.x, 0.0, off.z).length() < 1.3
            })
        };
        (0..stations.len()).find(|&i| falls(i))
    }

    /// The first station its sheet is drawn from, over that fall.
    pub(super) fn lip(&self) -> usize {
        let stations = &self.course.stations;
        let Some(lip) = self.falls_from() else {
            return 0;
        };
        // From a little before that, under the live water till it ends.
        let before = |i: &usize| stations[lip].along - stations[*i].along < 1.7;
        (0..=lip).find(before).unwrap_or(lip)
    }

    pub(super) fn bounds(&self) -> WorldBounds {
        let (mut low, mut high) = (Vec3::MAX, Vec3::MIN);
        for s in &self.course.stations {
            let half = s.side.abs() * (s.width * 0.5);
            low = low.min(s.position - half);
            high = high.max(s.position + half);
        }
        let (center, extents) = ((low + high) * 0.5, (high - low) * 0.5 + 0.1);
        WorldBounds {
            sphere: (center, extents.length()),
            center,
            extents,
        }
    }

    pub(super) fn in_view(&self, view_proj: Mat4) -> bool {
        self.bounds().in_frustum(&frustum_planes(view_proj))
    }

    pub(super) fn length(&self) -> f32 {
        self.course.stations.last().map_or(0.0, |s| s.along)
    }

    /// The decals that wet its banks, its bed and what's behind its falls.
    pub(super) fn bands(&self) -> Vec<GpuDecal> {
        let margin = self.stream.wet_shore;
        if margin <= 0.0 || self.fluid.wet_darken <= 0.0 {
            return Vec::new();
        }
        let edge = (self.fluid.ior - 1.0) / (self.fluid.ior + 1.0);
        let stations = &self.course.stations;
        let mut bands = Vec::new();
        let mut from = 0;
        while from + 1 < stations.len() {
            let start = &stations[from];
            // As far as it goes nearly straight.
            let to = (from + 1..stations.len())
                .take_while(|&i| {
                    let s = &stations[i];
                    i == from + 1
                        || (s.along - start.along <= BAND_LENGTH && s.way.dot(start.way) > 0.96)
                })
                .last()
                .expect("one at least");
            let end = &stations[to];
            let way = (end.position - start.position).normalize_or(start.way);
            let side = start.side.lerp(end.side, 0.5).normalize_or(start.side);
            let side = (side - way * side.dot(way)).normalize_or(start.side);
            let up = side.cross(way);
            let half = Vec3::new(
                start.width.max(end.width) * 0.5 + margin,
                // Down to its bed, or the rock behind it, and over it.
                (self.stream.depth + margin).max(margin * 2.0) + 0.3,
                start.position.distance(end.position) * 0.5 + 0.35,
            );
            let center = (start.position + end.position) * 0.5;
            let to_world = Mat4::from_translation(center)
                * Mat4::from_mat3(Mat3::from_cols(side, up, way) * Mat3::from_diagonal(half));
            let inverse = to_world.inverse();
            bands.push(GpuDecal {
                rows: [0, 1, 2].map(|i| inverse.row(i).to_array()),
                sphere: center.extend(half.length()).to_array(),
                up: up.extend(half.x.min(half.z)).to_array(),
                body: [0.0; 4],
                dry: [0.0; 4],
                film: [0.0, 0.0, 0.0, edge * edge],
                surface: [
                    self.fluid.wet_roughness.max(0.045),
                    self.fluid.wet_darken,
                    1.0,
                    0.0,
                ],
                shape: [0.0, 0.0, 0.0, STREAM_BAND],
                look: [half.y, margin, self.fluid.wet_smoothing, 0.0],
            });
            from = to;
        }
        bands
    }
}

/// How white it makes itself at a station, 0 to 1.
fn whitens(s: &Station, stream: &Stream) -> f32 {
    let quick = ((s.speed / stream.speed - 1.25) / 1.2).clamp(0.0, 1.0);
    let steep = falling(-s.way.y);
    (stream.foam * (quick * 0.72 + steep * 0.4)).min(1.0)
}

/// The strip's vertices, a row of `ACROSS + 1` a station, and its indices.
/// From station `from` on, where it's as low as live water is.
fn strip(stream: &Stream, course: &StreamCourse, from: usize) -> (Vec<StreamVertex>, Vec<u32>) {
    let mut vertices = Vec::with_capacity(course.stations.len() * (ACROSS + 1));
    let (mut white, mut before) = (0.0_f32, 0.0_f32);
    for (i, s) in course.stations.iter().enumerate() {
        // It carries its foam on into the slow water after a fall.
        white = (white * (-(s.time - before) / CLEARS).exp()).max(whitens(s, stream));
        before = s.time;
        if i < from {
            continue;
        }
        let sunk = match from {
            0 => 0.0,
            _ => 0.07 * (1.0 - (course.stations[from].position.y - s.position.y)).clamp(0.0, 1.0),
        };
        for k in 0..=ACROSS {
            let across = k as f32 / ACROSS as f32 * 2.0 - 1.0;
            let position = s.position + s.side * (across * s.width * 0.5) - Vec3::Y * sunk;
            vertices.push(StreamVertex {
                position_speed: position.extend(s.speed).to_array(),
                normal_across: s.normal.extend(across).to_array(),
                side_width: s.side.extend(s.width).to_array(),
                along: [s.along, s.time, s.thickness, white],
            });
        }
    }
    let side = ACROSS as u32 + 1;
    let mut indices = Vec::new();
    for row in 0..(course.stations.len() - from) as u32 - 1 {
        for i in 0..side - 1 {
            let a = row * side + i;
            let (b, c, d) = (a + 1, a + side, a + side + 1);
            indices.extend([a, b, c, b, d, c]);
        }
    }
    (vertices, indices)
}

/// A stream's strip on the GPU, kept while it runs where it did.
pub(super) struct StreamMesh {
    of: (Stream, Vec3, usize),
    pub(super) vertices: wgpu::Buffer,
    pub(super) indices: wgpu::Buffer,
    pub(super) count: u32,
}

impl StreamMesh {
    pub(super) fn is_of(&self, stream: &ExtractedStream) -> bool {
        self.of.2 == stream.from && self.of.1 == stream.origin && self.of.0 == stream.stream
    }

    pub(super) fn new(device: &wgpu::Device, stream: &ExtractedStream) -> Self {
        let (vertices, indices) = strip(&stream.stream, &stream.course, stream.from);
        let buffer = |label, contents, usage| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label),
                contents,
                usage,
            })
        };
        Self {
            of: (stream.stream.clone(), stream.origin, stream.from),
            vertices: buffer(
                "weft-stream-vertices",
                bytemuck::cast_slice(&vertices),
                wgpu::BufferUsages::VERTEX,
            ),
            indices: buffer(
                "weft-stream-indices",
                bytemuck::cast_slice(&indices),
                wgpu::BufferUsages::INDEX,
            ),
            count: indices.len() as u32,
        }
    }
}

/// The scene's streams, by entity, checked: those to draw, and every one's
/// course, which the lakes they run into need.
pub(super) fn extract(
    world: &hecs::World,
    fluids: &engine_core::Fluids,
    time: f64,
) -> Result<Vec<ExtractedStream>, RenderError> {
    let mut found: Vec<_> = world
        .query::<(&Stream, &Transform)>()
        .iter()
        .map(|(e, (s, t))| (e, s.clone(), *t))
        .collect();
    found.sort_by_key(|(e, ..)| e.to_bits());
    let mut streams = Vec::with_capacity(found.len());
    for (entity, stream, transform) in found {
        let fluid = super::fluids::profile(fluids, entity, &stream.fluid)?.clone();
        stream
            .validate()
            .and_then(|()| FluidVolume::validate_transform(&transform))
            .map_err(|reason| RenderError::InvalidStream {
                entity: format!("{entity:?}"),
                reason,
            })?;
        streams.push(ExtractedStream {
            course: stream.course(transform.position),
            origin: transform.position,
            stream,
            fluid,
            runs_into: None,
            time,
            from: 0,
        });
    }
    Ok(streams)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fall() -> ExtractedStream {
        let stream = Stream::new(
            "water",
            vec![
                [0.0, 5.0, 0.0, 2.0],
                [0.0, 4.9, 6.0, 2.0],
                [0.0, 2.5, 7.0, 2.0],
                [0.0, 0.0, 7.6, 2.4],
                [0.0, -0.1, 20.0, 3.0],
            ],
        );
        ExtractedStream {
            course: stream.course(Vec3::ZERO),
            stream,
            origin: Vec3::ZERO,
            fluid: engine_core::Fluids::default().get("water").unwrap().clone(),
            runs_into: None,
            time: 0.0,
            from: 0,
        }
    }

    #[test]
    fn a_strip_faces_up_is_whole_and_whitens_where_it_falls() {
        let s = fall();
        let (vertices, indices) = strip(&s.stream, &s.course, 0);
        assert_eq!(vertices.len(), s.course.stations.len() * (ACROSS + 1));
        for t in indices.as_chunks::<3>().0 {
            let p = |i: u32| Vec3::from_slice(&vertices[i as usize].position_speed[..3]);
            let n = (p(t[1]) - p(t[0])).cross(p(t[2]) - p(t[0]));
            let own = Vec3::from_slice(&vertices[t[0] as usize].normal_across[..3]);
            assert!(n.dot(own) > 0.0, "{t:?}");
        }
        let white = |z: f32| {
            let near = |v: &&StreamVertex| (v.position_speed[2] - z).abs() < 0.3;
            vertices.iter().find(near).unwrap().along[3]
        };
        assert!(
            white(3.0) < 0.1 && white(7.5) > 0.6,
            "{} {}",
            white(3.0),
            white(7.5)
        );
        // It clears on its way from the fall.
        assert!(white(9.0) > white(14.0) && white(18.0) < 0.15);
    }

    #[test]
    fn its_bands_cover_all_of_it_and_past_its_edges() {
        let s = fall();
        let bands = s.bands();
        for station in &s.course.stations {
            let bank = station.position + station.side * (station.width * 0.5 + 0.1);
            let inside = |b: &GpuDecal| {
                b.rows
                    .iter()
                    .all(|r| glam::Vec4::from(*r).dot(bank.extend(1.0)).abs() < 1.0)
            };
            assert!(bands.iter().any(inside), "{station:?}");
        }
        assert!(bands.len() < 30, "{}", bands.len());
    }
}
