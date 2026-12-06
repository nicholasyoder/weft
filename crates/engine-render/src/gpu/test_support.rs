//! Helpers the `gpu` modules' tests share.

use glam::Vec3;

use crate::components::{Camera, Light, LightKind, LightProbe, Tonemap};
use crate::drawables::DrawableCache;
use crate::error::RenderError;
use crate::gpu::extract::ExtractedScene;
use crate::terrain::TerrainGeometries;
use engine_core::{EnvironmentSettings, Transform};

/// `extract_scene` into a cache of its own.
pub(super) fn extract_scene(
    world: &hecs::World,
    width: u32,
    height: u32,
    environment: EnvironmentSettings,
) -> Result<ExtractedScene, RenderError> {
    super::extract::extract_scene(
        world,
        width,
        height,
        environment,
        &mut DrawableCache::default(),
        &mut TerrainGeometries::default(),
        None,
    )
}

pub(super) fn camera_at(position: Vec3) -> (Transform, Camera) {
    (
        Transform::from_position(position),
        Camera {
            target: Vec3::ZERO,
            fov_y_degrees: 45.0,
            near: 0.1,
            far: 100.0,
            exposure: 0.0,
            tonemap: Tonemap::default(),
            msaa: crate::components::DEFAULT_MSAA,
            bloom: 0.0,
            shadow_distance: crate::components::DEFAULT_SHADOW_DISTANCE,
        },
    )
}

pub(super) fn point_light(intensity: f32, casts_shadow: bool) -> Light {
    Light {
        kind: LightKind::Point { range: 5.0 },
        color: [1.0, 1.0, 1.0],
        intensity,
        casts_shadow,
    }
}

pub(super) fn spot(direction: Vec3, inner: f32, outer: f32) -> Light {
    Light {
        kind: LightKind::Spot {
            direction,
            range: 10.0,
            inner_cone_degrees: inner,
            outer_cone_degrees: outer,
        },
        color: [1.0, 0.5, 0.25],
        intensity: 7.0,
        casts_shadow: false,
    }
}

pub(super) fn probe(size: Vec3, blend: Vec3) -> LightProbe {
    LightProbe {
        size,
        blend_distance: blend,
        box_projection: true,
    }
}
