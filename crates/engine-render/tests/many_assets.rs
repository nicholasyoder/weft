//! A scene of more meshes and textures than the caches once held (256)
//! keeps them all on the GPU (ADR-0132).

use engine_assets::mesh::MeshData;
use engine_assets::AssetStore;
use engine_core::Transform;
use engine_render::{
    render_scene, render_scene_with_context, Camera, EnvironmentSettings, Material, MeshKind,
    MeshRef, RenderContext,
};
use glam::Vec3;
use image::{ImageFormat, Rgba, RgbaImage};

const SIZE: u32 = 128;
const COUNT: u32 = 320;
const ACROSS: u32 = 20;

/// `COUNT` small cards, each its own mesh and its own texture.
fn world(store: &AssetStore) -> hecs::World {
    let mut world = hecs::World::new();
    world.spawn((
        Transform::from_position(Vec3::new(0.0, 0.0, 24.0)),
        Camera {
            target: Vec3::ZERO,
            fov_y_degrees: 50.0,
            near: 0.1,
            far: 100.0,
            exposure: 0.0,
            tonemap: Default::default(),
            msaa: 1,
            bloom: 0.0,
            shadow_distance: 30.0,
            view_model_fov_y_degrees: None,
        },
    ));
    for i in 0..COUNT {
        let half = 0.3 + i as f32 * 0.0005;
        let mesh = MeshData {
            positions: vec![
                [-half, -half, 0.0],
                [half, -half, 0.0],
                [half, half, 0.0],
                [-half, half, 0.0],
            ],
            normals: vec![[0.0, 0.0, 1.0]; 4],
            uvs: vec![[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]],
            indices: vec![0, 1, 2, 0, 2, 3],
        };
        let mesh = store
            .put(&engine_assets::mesh::encode(&mesh).unwrap())
            .unwrap();
        let color = Rgba([
            (i % 256) as u8,
            (i / 256 * 200) as u8,
            (255 - i % 256) as u8,
            255,
        ]);
        let mut png = std::io::Cursor::new(Vec::new());
        RgbaImage::from_pixel(4, 4, color)
            .write_to(&mut png, ImageFormat::Png)
            .unwrap();
        let texture = store.put(&png.into_inner()).unwrap();
        let at = Vec3::new(
            (i % ACROSS) as f32 - ACROSS as f32 / 2.0,
            (i / ACROSS) as f32 - 8.0,
            0.0,
        );
        world.spawn((
            Transform::from_position(at),
            MeshRef {
                mesh: MeshKind::Asset(mesh),
                skin: None,
                tangent: None,
                casts_shadow: false,
                two_sided_shadow: false,
                in_light_probes: true,
                receives_decals: true,
                visible: true,
                lod: None,
            },
            Material {
                color: [0.0; 3],
                emissive: [1.0; 3],
                emissive_texture: Some(texture),
                ..Material::default()
            },
        ));
    }
    world
}

#[test]
fn every_mesh_and_texture_of_a_big_scene_stays_loaded() {
    let dir = std::env::temp_dir().join(format!("render-many-assets-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let store = AssetStore::new(&dir);
    let world = world(&store);
    let environment = EnvironmentSettings::default();
    let mut ctx = RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap();
    let mut frame = |world: &hecs::World| {
        render_scene_with_context(&mut ctx, world, SIZE, SIZE, &dir, environment.clone())
    };
    frame(&world).unwrap();

    // Everything moves, so the next frame asks the caches for all of it.
    for (_, (transform, _)) in world.query::<(&mut Transform, &MeshRef)>().iter() {
        transform.position.y += 0.4;
    }
    let fresh = render_scene(&world, SIZE, SIZE, &dir, environment.clone()).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    // With nothing left to load from, whatever was dropped fails the frame.
    let kept = frame(&world).unwrap();
    assert!(kept.as_raw() == fresh.as_raw(), "the pictures differ");
    let lit = kept.pixels().filter(|p| p.0[2] > 60 || p.0[0] > 60).count();
    assert!(lit > 2_000, "only {lit} pixels of cards");
}
