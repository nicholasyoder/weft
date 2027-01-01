//! What a frame draws of the scene's fluids (ADR-0109, ADR-0110): decals
//! and landed drops as the shaders' decals, and drops in the air as
//! particles.

use engine_core::{
    Decal, DecalShape, DropEnd, DropletBurst, FluidProfile, Fluids, Thrown, Transform,
};
use glam::{Mat4, Vec3, Vec4};

use super::extract::{ExtractedParticles, ExtractedScene, ParticleBatch, ParticleMode};
use super::uniforms::{GpuDecal, ParticleInstance};
use crate::error::RenderError;

/// At most this many decals in one frame, landed drops included. A
/// fragment pays only for those in its cluster; this bounds the clusters'
/// bits (128 words each) and what fills them.
pub const MAX_DECALS: usize = 4096;

/// How long a drop's streak is, in seconds of its flight, as a camera's
/// shutter leaves it, and at most this many of its widths.
const STREAK_SECONDS: f32 = 1.0 / 120.0;
const MAX_STREAK: f32 = 5.0;

/// Seconds from a landed drop's `Thrown::age` back to when it landed.
fn since_landing(thrown: &Thrown, end_tick: u32) -> f32 {
    match thrown.ticks {
        0 => 0.0,
        n => thrown.age * (n - end_tick) as f32 / n as f32,
    }
}

/// A decal's numbers, whatever it came from.
struct Mark<'a> {
    fluid: &'a FluidProfile,
    /// Its box's -1 to 1 into the world.
    to_world: Mat4,
    shape: DecalShape,
    softness: f32,
    irregularity: f32,
    seed: u32,
    film: f32,
    angles: [f32; 2],
    strength: f32,
    dryness: f32,
}

impl Mark<'_> {
    fn gpu(&self) -> GpuDecal {
        let m = self.to_world;
        let inverse = m.inverse();
        let axis = |v: Vec4| v.truncate();
        let fluid = self.fluid;
        let edge = (fluid.ior - 1.0) / (fluid.ior + 1.0);
        let absorbed = fluid.absorption().map(|k| k * self.film * 2.0);
        let [from, to] = self.angles.map(|d| d.to_radians().cos());
        let sides = [axis(m.x_axis).length(), axis(m.z_axis).length()];
        let strength = match self.shape {
            DecalShape::Blob => self.strength,
            DecalShape::Box => -self.strength,
        };
        GpuDecal {
            rows: [0, 1, 2].map(|i| inverse.row(i).to_array()),
            sphere: axis(m.w_axis)
                .extend(
                    (axis(m.x_axis).length_squared()
                        + axis(m.y_axis).length_squared()
                        + axis(m.z_axis).length_squared())
                    .sqrt(),
                )
                .to_array(),
            up: axis(m.y_axis)
                .normalize()
                .extend(sides[0].min(sides[1]))
                .to_array(),
            body: Vec3::from(fluid.color).extend(fluid.opacity).to_array(),
            dry: Vec3::from(fluid.dry_color)
                .extend(fluid.dry_alpha)
                .to_array(),
            film: Vec3::from(absorbed).extend(edge * edge).to_array(),
            surface: [
                fluid.wet_roughness.max(0.045),
                fluid.wet_darken,
                fluid.dry_roughness.max(0.045),
                self.dryness,
            ],
            // Exact in an f32.
            shape: [
                self.softness,
                self.irregularity,
                (self.seed & 0xff_ffff) as f32,
                strength,
            ],
            look: [from, to, fluid.wet_smoothing, fluid.bead],
        }
    }
}

pub(super) fn profile<'a>(
    fluids: &'a Fluids,
    entity: hecs::Entity,
    name: &str,
) -> Result<&'a FluidProfile, RenderError> {
    fluids.get(name).ok_or_else(|| RenderError::UnknownFluid {
        entity: format!("{entity:?}"),
        fluid: name.to_string(),
        available: fluids.names(),
    })
}

/// Every mark to draw, in the order they're laid: each `Decal` by entity,
/// then each burst's landed drops. One that has dried clear isn't drawn.
fn extract_decals(world: &hecs::World, fluids: &Fluids) -> Result<Vec<GpuDecal>, RenderError> {
    let mut placed: Vec<_> = world
        .query::<(&Transform, &Decal)>()
        .iter()
        .map(|(e, (t, d))| (e, *t, d.clone()))
        .collect();
    placed.sort_by_key(|(e, ..)| e.to_bits());
    let mut decals = Vec::new();
    for (entity, transform, decal) in &placed {
        let invalid = |reason: String| RenderError::InvalidDecal {
            entity: format!("{entity:?}"),
            reason,
        };
        let fluid = profile(fluids, *entity, &decal.fluid)?;
        decal.validate().map_err(invalid)?;
        let Transform {
            position,
            rotation,
            scale,
        } = *transform;
        let flat = scale.to_array().contains(&0.0);
        if !(position.is_finite() && rotation.is_finite() && scale.is_finite()) || flat {
            return Err(invalid(format!(
                "its Transform must be finite, with no scale of zero (got {transform:?})"
            )));
        }
        let dryness = fluid.dryness(decal.age, decal.dry_rate);
        if fluid.gone(dryness) || decal.strength == 0.0 {
            continue;
        }
        let half = Vec3::new(decal.size[0], decal.depth, decal.size[1]) * 0.5 * scale.abs();
        let mark = Mark {
            fluid,
            to_world: Mat4::from_scale_rotation_translation(half, rotation.normalize(), position),
            shape: decal.shape,
            softness: decal.softness,
            irregularity: decal.irregularity,
            seed: decal.seed,
            film: decal.film,
            angles: decal.angle_fade_degrees,
            strength: decal.strength,
            dryness,
        };
        decals.push(mark.gpu());
    }
    for (entity, _, burst) in bursts(world) {
        let fluid = profile(fluids, entity, &burst.fluid)?;
        let Some(thrown) = &burst.thrown else {
            continue;
        };
        for drop in thrown.drops.iter().filter(|d| d.end_tick <= thrown.ticks) {
            let DropEnd::Mark(mark) = drop.end else {
                continue;
            };
            let age = since_landing(thrown, drop.end_tick);
            let dryness = fluid.dryness(age, burst.dry_rate);
            if fluid.gone(dryness) {
                continue;
            }
            let half = Vec3::new(mark.size[0], mark.depth, mark.size[1]) * 0.5;
            let mark = Mark {
                fluid,
                to_world: Mat4::from_scale_rotation_translation(half, mark.rotation, mark.position),
                shape: DecalShape::Blob,
                softness: 0.12,
                irregularity: mark.irregularity,
                seed: mark.seed,
                film: mark.film,
                angles: [50.0, 75.0],
                strength: 1.0,
                dryness,
            };
            decals.push(mark.gpu());
        }
    }
    match decals.len() > MAX_DECALS {
        true => Err(RenderError::TooManyDecals(decals.len())),
        false => Ok(decals),
    }
}

/// Adds the scene's fluids, as `fluids` describes them, to what a frame
/// draws.
pub(super) fn extract(
    world: &hecs::World,
    fluids: &Fluids,
    time: f64,
    scene: &mut ExtractedScene,
) -> Result<(), RenderError> {
    let streams = super::streams::extract(world, fluids, time);
    let mut streams = streams.map_err(|e| e.naming_entities(world))?;
    let waters = super::water::extract(world, fluids, &streams, time);
    streams.retain(|s| s.stream.visible);
    scene.waters = waters.map_err(|e| e.naming_entities(world))?;
    for stream in &mut streams {
        let mouth = stream.course.mouth();
        let into = scene.waters.iter().find(|w| w.mouths.contains(&mouth));
        stream.runs_into = into.map(|w| w.center.y);
    }
    let decals = extract_decals(world, fluids);
    let decals = decals.map_err(|e| e.naming_entities(world))?;
    // The water's own first: what's spilt on a wet shore lies over it.
    let bands = scene.waters.iter().filter_map(|w| w.wet_band());
    let bands = bands.chain(streams.iter().flat_map(|s| s.bands()));
    scene.decals = bands.chain(decals).collect();
    scene.streams = streams;
    let live = super::rivers::extract(world, scene);
    scene.live = live.map_err(|e| e.naming_entities(world))?;
    let boxes = super::liquid::extract(world, fluids);
    scene.boxes = boxes.map_err(|e| e.naming_entities(world))?;
    if let Some(live) = &scene.live {
        if live.has_foot() {
            // What falls is drawn as what it is.
            let into = scene.waters[live.water].center.y;
            scene.streams.retain(|s| s.runs_into != Some(into));
        }
        for stream in &mut scene.streams {
            stream.from = stream.lip();
        }
    }
    let ribbons = super::ribbons::extract(world, scene.camera_pos, time);
    scene
        .ribbons
        .extend(ribbons.map_err(|e| e.naming_entities(world))?);
    extract_drops(world, fluids, &mut scene.particles).map_err(|e| e.naming_entities(world))
}

fn bursts(world: &hecs::World) -> Vec<(hecs::Entity, Transform, DropletBurst)> {
    let mut bursts: Vec<_> = world
        .query::<(&Transform, &DropletBurst)>()
        .iter()
        .map(|(e, (t, b))| (e, *t, b.clone()))
        .collect();
    bursts.sort_by_key(|(e, ..)| e.to_bits());
    bursts
}

/// Adds the drops in the air to `particles`: lit, blended, soft where they
/// meet something, and drawn out along their way as a shutter leaves them.
fn extract_drops(
    world: &hecs::World,
    fluids: &Fluids,
    particles: &mut ExtractedParticles,
) -> Result<(), RenderError> {
    for (entity, _, burst) in bursts(world) {
        let fluid = profile(fluids, entity, &burst.fluid)?;
        let Some(thrown) = &burst.thrown else {
            continue;
        };
        let start = particles.instances.len() as u32;
        // Air whitens it.
        let [r, g, b] = fluid.color.map(|c| c + (1.0 - c) * fluid.foam);
        for drop in thrown.drops.iter().filter(|d| thrown.ticks < d.end_tick) {
            let p = drop.position(thrown.age, fluid.drag);
            let way = drop.velocity_at(thrown.age, fluid.drag) * STREAK_SECONDS;
            let way = way.clamp_length_max(drop.size * MAX_STREAK);
            particles.instances.push(ParticleInstance {
                center_size: [p.x, p.y, p.z, drop.size],
                color_textured: [r, g, b, 0.0],
            });
            particles.opacities.push(fluid.drop_opacity);
            particles.streaks.push(way.extend(1.0).to_array());
        }
        let end = particles.instances.len() as u32;
        if end > start {
            particles.batches.push(ParticleBatch {
                texture: None,
                range: start..end,
                mode: ParticleMode {
                    alpha: true,
                    lit: true,
                    soft_distance: 0.0,
                },
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_decals_rows_take_its_corners_to_one() {
        let transform = Transform {
            position: Vec3::new(3.0, 1.0, -2.0),
            rotation: glam::Quat::from_rotation_z(1.1),
            scale: Vec3::new(2.0, 1.0, 1.0),
        };
        let mut world = hecs::World::new();
        world.spawn((transform, Decal::new("water", [1.0, 0.4])));
        let decals = extract_decals(&world, &Fluids::default()).unwrap();
        let d = decals[0];
        let corner = transform.position + transform.rotation * Vec3::new(1.0, -0.1, 0.2);
        let local = d.rows.map(|r| Vec4::from(r).dot(corner.extend(1.0)));
        for (got, want) in local.into_iter().zip([1.0, -1.0, 1.0]) {
            assert!((got - want).abs() < 1e-5, "{local:?}");
        }
        let reach = (corner - Vec3::from_slice(&d.sphere[..3])).length();
        assert!((reach - d.sphere[3]).abs() < 1e-5);
    }

    #[test]
    fn what_has_dried_clear_isnt_drawn_and_too_many_or_unknown_fail() {
        let mut world = hecs::World::new();
        let old = |fluid: &str| Decal {
            age: 1e4,
            ..Decal::new(fluid, [1.0, 1.0])
        };
        let fluids = Fluids::default();
        world.spawn((Transform::default(), old("water")));
        assert!(extract_decals(&world, &fluids).unwrap().is_empty());
        let blood = world.spawn((Transform::default(), old("blood")));
        assert_eq!(extract_decals(&world, &fluids).unwrap().len(), 1);
        world.get::<&mut Decal>(blood).unwrap().fluid = "lava".to_string();
        let error = extract_decals(&world, &fluids).unwrap_err();
        assert_eq!(error.code(), "RENDER_UNKNOWN_FLUID");
        *world.get::<&mut Decal>(blood).unwrap() = Decal::new("blood", [1.0, -1.0]);
        let error = extract_decals(&world, &fluids).unwrap_err();
        assert_eq!(error.code(), "RENDER_INVALID_DECAL");
        world.clear();
        for _ in 0..=MAX_DECALS {
            world.spawn((Transform::default(), old("blood")));
        }
        let error = extract_decals(&world, &fluids).unwrap_err();
        assert_eq!(error.code(), "RENDER_TOO_MANY_DECALS");
    }
}
