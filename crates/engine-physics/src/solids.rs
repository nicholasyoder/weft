//! What's fixed in a part of the world, as plain shapes: what fire and
//! smoke go round (ADR-0130).

use engine_core::FireSolid;
use glam::{Quat, Vec3};
use rapier3d::parry::bounding_volume::Aabb;
use rapier3d::parry::shape::TypedShape;
use rapier3d::prelude as rp;

use crate::system::PhysicsState;

impl PhysicsState {
    /// A number that changes whenever a fixed body comes, goes or changes:
    /// what [`Self::fixed_solids`] gave is good for as long as it's the same.
    pub fn fixed_revision(&self) -> u64 {
        self.fixed_revision
    }

    /// Every `fixed` collider that reaches into the box from `low` to
    /// `high`, by entity; of a terrain or a mesh, the triangles that do.
    /// Sensors aren't solid, nor is one whose `filter` is 0, which nothing
    /// touches.
    pub fn fixed_solids(&self, low: Vec3, high: Vec3) -> Vec<FireSolid> {
        let region = Aabb::new(low, high);
        let touched = |_, collider: &rp::Collider| collider.collision_groups().filter.bits() != 0;
        let filter = rp::QueryFilter::only_fixed()
            .exclude_sensors()
            .predicate(&touched);
        let near = self.world.query_pipeline_with_filter(filter);
        let mut found: Vec<_> = near
            .intersect_aabb_conservative(region)
            .filter_map(|(handle, collider)| {
                let entity = self.entity_by_collider.get(&handle)?;
                Some((entity.to_bits(), collider))
            })
            .collect();
        found.sort_by_key(|(entity, _)| *entity);
        let mut out = Vec::new();
        for (_, collider) in found {
            add(collider, &region, &mut out);
        }
        out
    }
}

fn add(collider: &rp::Collider, region: &Aabb, out: &mut Vec<FireSolid>) {
    let pose = collider.position();
    let center: Vec3 = pose.translation;
    let turn: Quat = pose.rotation;
    let world = |p: Vec3| center + turn * p;
    let within = region.transform_by(&pose.inverse());
    let mut triangle = |a: Vec3, b: Vec3, c: Vec3| {
        let corners = [world(a), world(b), world(c)];
        let low = corners[0].min(corners[1]).min(corners[2]);
        let high = corners[0].max(corners[1]).max(corners[2]);
        if low.cmple(region.maxs).all() && high.cmpge(region.mins).all() {
            out.push(FireSolid::Triangle(corners));
        }
    };
    match collider.shape().as_typed_shape() {
        TypedShape::Cuboid(b) => out.push(FireSolid::Box {
            center,
            half: b.half_extents,
            turn,
        }),
        TypedShape::Ball(b) => out.push(FireSolid::Ball {
            center,
            radius: b.radius,
        }),
        TypedShape::Capsule(c) => out.push(FireSolid::Capsule {
            ends: [world(c.segment.a), world(c.segment.b)],
            radius: c.radius,
        }),
        TypedShape::Cylinder(c) => out.push(FireSolid::Cylinder {
            center,
            half_height: c.half_height,
            radius: c.radius,
            turn,
        }),
        TypedShape::HalfSpace(h) => out.push(FireSolid::Below {
            point: center,
            normal: turn * h.normal,
        }),
        TypedShape::HeightField(h) => {
            h.map_elements_in_local_aabb(&within, &mut |_, t| triangle(t.a, t.b, t.c));
        }
        TypedShape::TriMesh(m) => {
            let mut near: Vec<u32> = m.bvh().intersect_aabb(&within).collect();
            near.sort_unstable();
            for i in near {
                let t = m.triangle(i);
                triangle(t.a, t.b, t.c);
            }
        }
        // Every shape a `Collider` can have is above.
        _ => {}
    }
}
