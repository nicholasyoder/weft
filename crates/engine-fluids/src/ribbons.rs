//! The `ribbons` system (ADR-0114): lays each [`Ribbon`]'s points where its
//! entity goes, ages them, and carries those on water along with it.

use std::sync::Arc;

use engine_core::scheduler::{SystemArgs, SystemError};
use engine_core::{entity_label, Ribbon, RibbonPoint, RibbonTrail, Transform, MAX_RIBBON_POINTS};
use engine_physics::{water_time, WaterAt, Waters};
use glam::Vec3;

/// Further than this in a tick an entity was put, not moved: its strip ends
/// and another starts. Metres a second.
const PUT: f32 = 120.0;
/// How far over the water, and how far under it, what lays a wake may be,
/// metres.
const OVER: f32 = 0.5;
const UNDER: f32 = 1.2;
/// How far over the surface a wake lies.
const FILM: f32 = 0.01;

/// The `ribbons` system. After "physics", so a strip reaches its entity
/// where it's drawn.
pub fn ribbons_step(args: &mut SystemArgs) -> Result<(), SystemError> {
    let mut found: Vec<(hecs::Entity, Ribbon, Transform, Option<RibbonTrail>)> = args
        .world
        .query::<(&Ribbon, &Transform, Option<&RibbonTrail>)>()
        .iter()
        .map(|(e, (r, t, trail))| (e, r.clone(), *t, trail.cloned()))
        .collect();
    found.sort_by_key(|(e, ..)| e.to_bits());
    let waters = match found.iter().any(|(_, r, ..)| r.on_water) {
        true => Waters::of(args.world, water_time(args.tick, args.dt)),
        false => Waters::default(),
    };
    for (entity, ribbon, transform, trail) in found {
        let failed = |reason: String| {
            let label = entity_label(args.world, entity);
            SystemError::new("RIBBON_INVALID", format!("entity '{label}': {reason}"))
                .with_entity(label)
        };
        ribbon.validate().map_err(failed)?;
        let at =
            transform.position + transform.rotation * (transform.scale * Vec3::from(ribbon.offset));
        if !at.is_finite() {
            return Err(failed(format!(
                "its Transform must be finite (got {transform:?})"
            )));
        }
        let up = (transform.rotation * Vec3::Y).normalize_or(Vec3::Y);
        let trail = lay(&ribbon, trail.unwrap_or_default(), at, up, &waters, args.dt);
        args.world
            .insert_one(entity, trail)
            .expect("it's in the world");
    }
    Ok(())
}

/// `trail` a tick on, its entity now at `at`.
fn lay(
    ribbon: &Ribbon,
    trail: RibbonTrail,
    at: Vec3,
    up: Vec3,
    waters: &Waters,
    dt: f32,
) -> RibbonTrail {
    let on = |p: Vec3, w: &WaterAt| (Vec3::new(p.x, w.height + FILM, p.z), w.normal);
    let mut points: Vec<RibbonPoint> = Vec::with_capacity(trail.points.len() + 1);
    let mut broken = false;
    for p in trail.points.iter() {
        let mut p = *p;
        p.age += dt;
        if p.age >= ribbon.lifetime {
            broken = true;
            continue;
        }
        if ribbon.on_water {
            let flow = waters.beneath(p.position.x, p.position.z, p.position.y + 0.1);
            if let Some(w) = flow {
                let moved = p.position + Vec3::new(w.flow.x, 0.0, w.flow.z) * dt;
                (p.position, p.up) = on(moved, &w);
                if let Some(w) = waters.beneath(moved.x, moved.z, moved.y + 0.1) {
                    (p.position, p.up) = on(moved, &w);
                }
            }
        }
        // What was before it is gone.
        p.starts |= std::mem::take(&mut broken);
        points.push(p);
    }

    let moved = trail.was.map_or(0.0, |was| was.distance(at));
    let quick = |moved: f32| ribbon.emitting && moved >= ribbon.min_speed * dt;
    let head = match ribbon.on_water {
        false => quick(moved).then_some((at, up)),
        true => waters.beneath(at.x, at.z, at.y + OVER).and_then(|w| {
            // Through the water, whichever of the two moves: what drifts
            // with a current leaves no wake, and what stands in one does.
            let went = at - trail.was.unwrap_or(at) - w.flow * dt;
            let deep = w.height - at.y;
            (quick(went.length()) && (-OVER..UNDER).contains(&deep)).then(|| on(at, &w))
        }),
    };
    let head = head.map(|(position, up)| {
        // Laid on from where it was a tick ago, or started again.
        let last = points
            .last()
            .filter(|_| trail.head.is_some() && moved <= PUT * dt);
        RibbonPoint {
            position,
            up,
            age: 0.0,
            along: last.map_or(0.0, |l| l.along + l.position.distance(position)),
            starts: last.is_none(),
        }
    });
    if let Some(head) = head {
        let far = points
            .last()
            .is_none_or(|l| l.position.distance(head.position) >= ribbon.spacing);
        if head.starts || far {
            points.push(head);
        }
    }
    let extra = points.len().saturating_sub(MAX_RIBBON_POINTS);
    points.drain(..extra);
    RibbonTrail {
        points: Arc::from(points),
        head: head.map(|h| RibbonPoint { starts: false, ..h }),
        was: Some(at),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_core::sim::Sim;
    use engine_core::FluidVolume;

    fn trailing(ribbon: Ribbon) -> (Sim, hecs::Entity) {
        let mut sim = Sim::new(1, 1.0 / 60.0);
        sim.scheduler_mut().add_system("ribbons", ribbons_step);
        let e = sim.world.spawn((Transform::default(), ribbon));
        (sim, e)
    }

    /// Moves it `way` a second for `ticks`.
    fn run(sim: &mut Sim, e: hecs::Entity, way: Vec3, ticks: u32) -> RibbonTrail {
        for _ in 0..ticks {
            sim.world.get::<&mut Transform>(e).unwrap().position += way / 60.0;
            sim.step().unwrap();
        }
        let trail = sim.world.get::<&RibbonTrail>(e).unwrap();
        (*trail).clone()
    }

    #[test]
    fn it_follows_its_entity_and_its_points_go_as_they_age() {
        let (mut sim, e) = trailing(Ribbon {
            lifetime: 0.5,
            spacing: 0.2,
            ..Ribbon::default()
        });
        let trail = run(&mut sim, e, Vec3::X * 3.0, 90);
        let s = trail.summary();
        // Half a second of it, at 3 m/s.
        assert!((s.length - 1.5).abs() < 0.25, "{s:?}");
        assert!((6..=10).contains(&s.points), "{s:?}");
        assert!((trail.head.unwrap().position.x - 4.5).abs() < 1e-4);
        assert!(trail.points.windows(2).all(|p| p[0].age > p[1].age));
        assert!(trail.points[0].starts && !trail.points[1].starts);
        // It stops, and what's left of it dies out.
        let trail = run(&mut sim, e, Vec3::ZERO, 60);
        assert!(trail.points.len() <= 1, "{trail:?}");
    }

    #[test]
    fn two_runs_lay_the_same_one() {
        let once = || {
            let (mut sim, e) = trailing(Ribbon::default());
            run(&mut sim, e, Vec3::new(1.0, 0.7, -2.0), 50).summary()
        };
        assert_eq!(once(), once());
    }

    #[test]
    fn one_put_elsewhere_or_switched_off_starts_another_strip() {
        let (mut sim, e) = trailing(Ribbon {
            lifetime: 20.0,
            ..Ribbon::default()
        });
        run(&mut sim, e, Vec3::X * 2.0, 30);
        sim.world.get::<&mut Transform>(e).unwrap().position.z = 50.0;
        run(&mut sim, e, Vec3::X * 2.0, 30);
        sim.world.get::<&mut Ribbon>(e).unwrap().emitting = false;
        let trail = run(&mut sim, e, Vec3::X * 2.0, 30);
        assert!(trail.head.is_none());
        sim.world.get::<&mut Ribbon>(e).unwrap().emitting = true;
        let trail = run(&mut sim, e, Vec3::X * 2.0, 30);
        assert_eq!(trail.points.iter().filter(|p| p.starts).count(), 3);
        assert!(trail.summary().length < 4.0);
    }

    #[test]
    fn a_wake_lies_on_the_water_and_drifts_with_it() {
        let (mut sim, e) = trailing(Ribbon {
            on_water: true,
            lifetime: 10.0,
            offset: [0.0, -0.9, 0.0],
            ..Ribbon::default()
        });
        let mut volume = FluidVolume::new("water", [40.0, 2.0, 40.0]);
        volume.waves.height = 0.0;
        volume.current = [0.0, 0.5];
        sim.world.spawn((Transform::default(), volume));
        // Wading, its feet half a metre down.
        sim.world.get::<&mut Transform>(e).unwrap().position.y = 0.4;
        let trail = run(&mut sim, e, Vec3::X, 120);
        let first = trail.points[0];
        assert!((first.position.y - FILM).abs() < 1e-5);
        assert!((first.position.z - 1.0).abs() < 0.03, "{first:?}");
        assert_eq!(first.up, Vec3::Y);
        // Drifting with it, it leaves none behind.
        sim.world.get::<&mut Ribbon>(e).unwrap().min_speed = 0.2;
        assert!(run(&mut sim, e, Vec3::Z * 0.5, 10).head.is_none());
        assert!(run(&mut sim, e, Vec3::ZERO, 10).head.is_some());
        // Out of it, it lays none.
        sim.world.get::<&mut Transform>(e).unwrap().position.y = 1.5;
        assert!(run(&mut sim, e, Vec3::X, 1).head.is_none());
    }

    #[test]
    fn a_bad_one_from_a_system_is_named() {
        let (mut sim, e) = trailing(Ribbon::default());
        sim.world.get::<&mut Ribbon>(e).unwrap().lifetime = f32::NAN;
        let error = format!("{:?}", sim.step().unwrap_err());
        assert!(
            error.contains("RIBBON_INVALID") && error.contains("lifetime"),
            "{error}"
        );
    }
}
