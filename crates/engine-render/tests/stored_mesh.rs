//! A mesh stored quantized and compressed (ADR-0084) draws what the same
//! mesh stored as plain `f32`s (the form before it, which still loads)
//! draws, within the quantization's error: a lit, glossy, normal-mapped
//! surface close up, where a normal or tangent off by more would show.

use std::path::Path;

use engine_assets::mesh::MeshData;
use engine_assets::tangent::TangentData;
use engine_assets::AssetStore;
use engine_core::Transform;
use engine_render::{
    render_scene_with_context, Camera, EnvironmentSettings, Light, LightKind, Material, MeshKind,
    MeshRef, RenderContext,
};
use glam::Vec3;

const SIZE: u32 = 160;

/// A lumpy sphere, smooth-shaded, with UVs tiling 3 × 2 times: its
/// coordinates and normals land between any grid's steps.
fn lumpy_sphere() -> MeshData {
    let (rings, segments) = (48u32, 64u32);
    let radius = |theta: f32, phi: f32| 0.9 + 0.08 * (5.0 * theta).sin() * (3.0 * phi).cos();
    let point = |theta: f32, phi: f32| {
        let r = radius(theta, phi);
        Vec3::new(phi.sin() * theta.cos(), phi.cos(), phi.sin() * theta.sin()) * r
    };
    let mut mesh = MeshData {
        positions: vec![],
        normals: vec![],
        uvs: vec![],
        indices: vec![],
    };
    for ring in 0..=rings {
        let v = ring as f32 / rings as f32;
        let phi = (v * 0.98 + 0.01) * std::f32::consts::PI;
        for seg in 0..=segments {
            let u = seg as f32 / segments as f32;
            let theta = u * std::f32::consts::TAU;
            let p = point(theta, phi);
            let e = 1e-3;
            let du = point(theta + e, phi) - point(theta - e, phi);
            let dv = point(theta, phi + e) - point(theta, phi - e);
            mesh.positions.push(p.to_array());
            mesh.normals.push(du.cross(dv).normalize().to_array());
            mesh.uvs.push([u * 3.0, v * 2.0]);
        }
    }
    let stride = segments + 1;
    for ring in 0..rings {
        for seg in 0..segments {
            let a = ring * stride + seg;
            let b = a + stride;
            mesh.indices
                .extend_from_slice(&[a, a + 1, b, a + 1, b + 1, b]);
        }
    }
    mesh
}

/// The scene: a camera close to the sphere, a sun low enough to light it
/// from the side, and the sphere glossy, normal-mapped by a bumpy PNG.
fn scene(mesh: &str, tangent: &str, normal_map: &str) -> hecs::World {
    let mut world = hecs::World::new();
    world.spawn((
        Transform::from_position(Vec3::new(0.4, 0.5, 2.2)),
        Camera {
            target: Vec3::ZERO,
            fov_y_degrees: 50.0,
            near: 0.1,
            far: 20.0,
            exposure: 0.0,
            tonemap: Default::default(),
            msaa: 4,
            bloom: 0.0,
            shadow_distance: 10.0,
            view_model_fov_y_degrees: None,
        },
    ));
    world.spawn((
        Transform::default(),
        Light {
            kind: LightKind::Directional {
                direction: Vec3::new(-0.6, -0.5, 0.75),
            },
            color: [1.0; 3],
            intensity: 3.0,
            casts_shadow: true,
        },
    ));
    world.spawn((
        Transform::default(),
        MeshRef {
            mesh: MeshKind::Asset(mesh.to_string()),
            skin: None,
            tangent: Some(tangent.to_string()),
            casts_shadow: true,
            two_sided_shadow: false,
            in_light_probes: true,
            receives_decals: true,
            visible: true,
            lod: None,
        },
        Material {
            color: [0.7, 0.5, 0.35],
            roughness: 0.25,
            normal_texture: Some(normal_map.to_string()),
            ..Material::default()
        },
    ));
    world
}

/// A tangent-space normal map of bumps, as a PNG.
fn normal_map() -> Vec<u8> {
    let image = image::RgbaImage::from_fn(64, 64, |x, y| {
        let (fx, fy) = (x as f32 / 64.0, y as f32 / 64.0);
        let n = Vec3::new(
            0.35 * (fx * std::f32::consts::TAU * 2.0).cos(),
            0.35 * (fy * std::f32::consts::TAU * 3.0).sin(),
            1.0,
        )
        .normalize();
        let c = |v: f32| ((v * 0.5 + 0.5) * 255.0).round() as u8;
        image::Rgba([c(n.x), c(n.y), c(n.z), 255])
    });
    let mut png = Vec::new();
    image
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
    png
}

fn render(dir: &Path, world: &hecs::World) -> image::RgbaImage {
    let mut ctx = RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap();
    render_scene_with_context(
        &mut ctx,
        world,
        SIZE,
        SIZE,
        dir,
        EnvironmentSettings::default(),
    )
    .unwrap()
}

#[test]
fn a_quantized_mesh_draws_what_its_f32_original_draws() {
    let dir =
        std::env::temp_dir().join(format!("engine-render-stored-mesh-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let store = AssetStore::new(&dir);
    let mesh = lumpy_sphere();
    let tangents = TangentData {
        tangents: engine_assets::tangent::generate(
            &mesh.positions,
            &mesh.normals,
            &mesh.uvs,
            &mesh.indices,
        ),
    };
    let normal_map = store.put(&normal_map()).unwrap();
    // The plain f32 form, as stored before ADR-0084.
    let plain = (
        store.put(&bincode::serialize(&mesh).unwrap()).unwrap(),
        store.put(&bincode::serialize(&tangents).unwrap()).unwrap(),
    );
    let stored_mesh = engine_assets::mesh::encode(&mesh).unwrap();
    let stored_tangents = engine_assets::tangent::encode(&tangents).unwrap();
    assert!(stored_mesh.len() * 3 < bincode::serialize(&mesh).unwrap().len());
    let quantized = (
        store.put(&stored_mesh).unwrap(),
        store.put(&stored_tangents).unwrap(),
    );

    let before = render(&dir, &scene(&plain.0, &plain.1, &normal_map));
    let after = render(&dir, &scene(&quantized.0, &quantized.1, &normal_map));
    let (mut differing, mut worst) = (0, 0u8);
    for (a, b) in before.pixels().zip(after.pixels()) {
        let d = (0..3).map(|c| a.0[c].abs_diff(b.0[c])).max().unwrap();
        worst = worst.max(d);
        differing += usize::from(d > 0);
    }
    // The sphere covers most of the frame; about 1% of its pixels round
    // the other way, by a level or two of 255 (lavapipe: 331 by 1 or 2).
    assert!(worst <= 3, "a pixel {worst} levels off");
    assert!(
        differing < (SIZE * SIZE / 50) as usize,
        "{differing} pixels differ"
    );
    std::fs::remove_dir_all(&dir).ok();
}
