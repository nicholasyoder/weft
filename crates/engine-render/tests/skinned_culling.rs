//! Skinned meshes that cull (ADR-0065): a skinned mesh's bounds are its
//! joints' bind-pose boxes moved by its `JointPalette` each frame, so it's
//! culled from the views it isn't in like any other mesh, and never from a
//! view its pose reaches into, even when its bind pose is out of it.
//! Through a reused `RenderContext`, a pose moving in and out of view
//! renders and counts exactly as a fresh context does. And the bound's
//! premise: a vertex is its joints' weighted average, even with weights
//! that don't sum to one.

use std::path::{Path, PathBuf};

use engine_core::{JointPalette, Transform};
use engine_render::{
    render_scene, render_scene_with_context, Camera, EnvironmentSettings, Light, LightKind,
    Material, MeshKind, MeshRef, RenderContext, RenderStats,
};
use glam::{Mat4, Vec3};

const SIZE: u32 = 96;

/// Far enough to the side to be out of the camera's view and every
/// cascade's.
const AWAY: Vec3 = Vec3::new(200.0, 0.0, 0.0);

/// The two-joint arm fixture (`engine-assets/tests/fixtures/skinned.gltf`:
/// a 1 m quad in the XY plane, its bottom edge on the root joint, its top
/// on the forearm) imported into a scratch store.
struct Arm {
    store: PathBuf,
    mesh: String,
    skin: Option<String>,
}

impl Arm {
    fn import(name: &str) -> Self {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../engine-assets/tests/fixtures/skinned.gltf");
        let store = std::env::temp_dir().join(format!(
            "engine-render-skinned-culling-{name}-{}",
            std::process::id()
        ));
        let imported =
            engine_assets::import_gltf(&fixture, &engine_assets::AssetStore::new(&store)).unwrap();
        let part = &imported.parts[0];
        assert!(part.skin_hash.is_some());
        Self {
            store,
            mesh: part.mesh_hash.clone(),
            skin: part.skin_hash.clone(),
        }
    }

    /// Spawns the arm at `position`, both joints moved by `root` and
    /// `forearm`.
    fn spawn(
        &self,
        world: &mut hecs::World,
        position: Vec3,
        palette: JointPalette,
        casts_shadow: bool,
    ) -> hecs::Entity {
        world.spawn((
            Transform::from_position(position),
            MeshRef {
                mesh: MeshKind::Asset(self.mesh.clone()),
                skin: self.skin.clone(),
                tangent: None,
                casts_shadow,
                two_sided_shadow: false,
                in_light_probes: false,
                receives_decals: true,
                visible: true,
                lod: None,
            },
            Material {
                color: [0.9, 0.2, 0.2],
                double_sided: true,
                ..Material::default()
            },
            palette,
        ))
    }
}

impl Drop for Arm {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.store).ok();
    }
}

/// Both joints moved by `root`, the forearm also bent by `bend` about Z at
/// its joint.
fn palette(root: Mat4, bend: f32) -> JointPalette {
    let forearm = root
        * Mat4::from_translation(Vec3::Y)
        * Mat4::from_rotation_z(bend)
        * Mat4::from_translation(-Vec3::Y);
    JointPalette {
        matrices: vec![root.to_cols_array_2d(), forearm.to_cols_array_2d()],
    }
}

/// A camera at `(0, 1, 5)` looking at `(0, 0.5, 0)`, a sun casting
/// shadows, and a ground plane.
fn stage() -> hecs::World {
    let mut world = hecs::World::new();
    world.spawn((
        Transform::from_position(Vec3::new(0.0, 1.0, 5.0)),
        Camera {
            target: Vec3::new(0.0, 0.5, 0.0),
            fov_y_degrees: 50.0,
            near: 0.1,
            far: 100.0,
            exposure: 0.0,
            tonemap: Default::default(),
            msaa: 1,
            bloom: 0.0,
            shadow_distance: engine_render::DEFAULT_SHADOW_DISTANCE,
            view_model_fov_y_degrees: None,
        },
    ));
    world.spawn((
        Transform::default(),
        Light {
            kind: LightKind::Directional {
                direction: Vec3::new(-0.4, -1.0, -0.3),
            },
            color: [1.0; 3],
            intensity: 3.0,
            casts_shadow: true,
        },
    ));
    world.spawn((
        Transform {
            scale: Vec3::new(3.0, 1.0, 3.0),
            ..Transform::default()
        },
        MeshRef {
            mesh: MeshKind::Plane,
            skin: None,
            tangent: None,
            casts_shadow: true,
            two_sided_shadow: false,
            in_light_probes: true,
            receives_decals: true,
            visible: true,
            lod: None,
        },
        Material {
            color: [0.6; 3],
            ..Material::default()
        },
    ));
    world
}

fn render(world: &hecs::World, store: &Path) -> (image::RgbaImage, RenderStats) {
    let mut ctx = RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap();
    let image = render_scene_with_context(
        &mut ctx,
        world,
        SIZE,
        SIZE,
        store,
        EnvironmentSettings::default(),
    )
    .unwrap();
    (image, ctx.last_stats())
}

#[test]
fn a_skinned_mesh_out_of_every_view_is_culled_from_each() {
    let arm = Arm::import("out");
    let (empty_image, empty) = render(&stage(), &arm.store);

    // Posed (bent at the elbow), but nowhere near the camera or its
    // cascades.
    let mut world = stage();
    arm.spawn(&mut world, AWAY, palette(Mat4::IDENTITY, 0.8), true);
    let (image, stats) = render(&world, &arm.store);

    assert_eq!(stats.drawables, empty.drawables + 1);
    assert_eq!(stats.main.instances, empty.main.instances, "{stats:?}");
    assert_eq!(stats.main.culled, empty.main.culled + 1, "{stats:?}");
    assert_eq!(stats.shadow.views, empty.shadow.views);
    assert_eq!(stats.shadow.instances, empty.shadow.instances, "{stats:?}");
    assert_eq!(
        stats.shadow.culled,
        empty.shadow.culled + stats.shadow.views,
        "{stats:?}"
    );
    assert!(image == empty_image, "an arm out of view drew something");

    // In front of the camera it's drawn, in the main view and as a caster.
    let mut world = stage();
    arm.spawn(&mut world, Vec3::ZERO, palette(Mat4::IDENTITY, 0.8), true);
    let (image, stats) = render(&world, &arm.store);
    assert_eq!(stats.main.instances, empty.main.instances + 1, "{stats:?}");
    assert_eq!(stats.main.culled, empty.main.culled, "{stats:?}");
    assert!(stats.shadow.instances > empty.shadow.instances, "{stats:?}");
    assert!(image != empty_image);
}

#[test]
fn a_pose_that_reaches_into_view_is_not_culled_with_its_bind_pose() {
    let arm = Arm::import("reach");
    let (empty_image, empty) = render(&stage(), &arm.store);

    // The entity, and so its bind pose, 200 m off to the side, and both
    // joints carrying the whole arm back to the origin: only the pose is
    // in view. It must draw exactly as the arm placed at the origin does.
    let back = Mat4::from_translation(-AWAY);
    let mut world = stage();
    arm.spawn(&mut world, AWAY, palette(back, 0.8), true);
    let (reached, stats) = render(&world, &arm.store);
    let mut world = stage();
    arm.spawn(&mut world, Vec3::ZERO, palette(Mat4::IDENTITY, 0.8), true);
    let (placed, placed_stats) = render(&world, &arm.store);

    assert_eq!(stats, placed_stats);
    assert_eq!(stats.main.instances, empty.main.instances + 1, "{stats:?}");
    assert!(stats.shadow.instances > empty.shadow.instances, "{stats:?}");
    assert!(reached != empty_image, "the reaching arm wasn't drawn");
    // The same quad in the same place, up to rounding: 200 m out and back
    // isn't exact in f32.
    let differs = reached
        .pixels()
        .zip(placed.pixels())
        .filter(|(a, b)| a.0.iter().zip(b.0).any(|(x, y)| x.abs_diff(y) > 2))
        .count();
    assert!(
        differs <= 4,
        "the reaching arm drew differently: {differs} pixels"
    );

    // Only the forearm reaching back: the arm 6 m off to the side, out of
    // view, and its top edge carried to the origin, so the quad stretches
    // into the view, which neither joint's bind pose is in.
    let aside = Vec3::new(6.0, 0.0, 0.0);
    let forearm_back = JointPalette {
        matrices: vec![
            Mat4::IDENTITY.to_cols_array_2d(),
            Mat4::from_translation(-aside).to_cols_array_2d(),
        ],
    };
    let mut world = stage();
    arm.spawn(&mut world, aside, palette(Mat4::IDENTITY, 0.0), false);
    let (_, unposed) = render(&world, &arm.store);
    assert_eq!(unposed.main.culled, empty.main.culled + 1, "{unposed:?}");
    let mut world = stage();
    arm.spawn(&mut world, aside, forearm_back, false);
    let (stretched, stats) = render(&world, &arm.store);
    assert_eq!(stats.main.instances, empty.main.instances + 1, "{stats:?}");
    assert_eq!(stats.main.culled, empty.main.culled, "{stats:?}");
    assert!(stretched != empty_image, "the stretched arm wasn't drawn");
}

/// One context follows the arm's pose frame to frame (ADR-0058's kept
/// drawables and views, ADR-0065's kept batches): out of view, swung into
/// it, bent while in it, and out again. Each frame and its stats equal a
/// fresh context's.
#[test]
fn a_reused_context_follows_a_pose_in_and_out_of_view() {
    let arm = Arm::import("reused");
    let mut world = stage();
    let entity = arm.spawn(&mut world, AWAY, palette(Mat4::IDENTITY, 0.0), true);
    let back = Mat4::from_translation(-AWAY);
    let mut ctx = RenderContext::new_headless(wgpu::Backends::VULKAN).unwrap();
    let (_, empty) = render(&stage(), &arm.store);
    for (i, (root, bend, seen)) in [
        (Mat4::IDENTITY, 0.0, false),
        (back, 0.0, true),
        (back, 0.6, true),
        (back, 1.2, true),
        (Mat4::IDENTITY, 1.2, false),
        (back, 0.3, true),
    ]
    .into_iter()
    .enumerate()
    {
        *world.get::<&mut JointPalette>(entity).unwrap() = palette(root, bend);
        let reused = render_scene_with_context(
            &mut ctx,
            &world,
            SIZE,
            SIZE,
            &arm.store,
            EnvironmentSettings::default(),
        )
        .unwrap();
        let stats = ctx.last_stats();
        let fresh = render_scene(
            &world,
            SIZE,
            SIZE,
            &arm.store,
            EnvironmentSettings::default(),
        )
        .unwrap();
        let (_, fresh_stats) = render(&world, &arm.store);
        assert!(reused == fresh, "frame {i}: the reused context differs");
        assert_eq!(stats, fresh_stats, "frame {i}");
        assert_eq!(
            stats.main.instances,
            empty.main.instances + u32::from(seen),
            "frame {i}: {stats:?}"
        );
    }
}

/// Weights that don't sum to one (glTF requires it; a hand-made or
/// drifted file may not) still put a vertex at its joints' weighted
/// average: the arm with every weight halved is shaded exactly as with its
/// own, by a point light beside it whose falloff and direction depend on
/// where each fragment is. Before skin.wgsl divided by the sum, the shaded
/// position was scaled toward the origin by it.
#[test]
fn weights_that_dont_sum_to_one_shade_as_their_average() {
    let mut arm = Arm::import("weight-sum");
    let store = engine_assets::AssetStore::new(&arm.store);
    let own = arm.skin.clone().unwrap();
    let skin = engine_assets::skin::decode(&store.get(&own).unwrap()).unwrap();
    let halved = engine_assets::skin::SkinData {
        weights: skin.weights.iter().map(|w| w.map(|x| x * 0.5)).collect(),
        ..skin
    };
    let halved = store
        .put(&engine_assets::skin::encode(&halved).unwrap())
        .unwrap();

    let lit = |arm: &Arm| {
        let mut world = stage();
        world.spawn((
            Transform::from_position(Vec3::new(0.6, 0.8, 0.5)),
            Light {
                kind: LightKind::Point { range: 3.0 },
                color: [1.0, 0.8, 0.5],
                intensity: 6.0,
                casts_shadow: false,
            },
        ));
        // Moved off the origin, so a position scaled toward it would be
        // shaded somewhere else.
        arm.spawn(
            &mut world,
            Vec3::new(0.3, 0.2, 0.0),
            palette(Mat4::IDENTITY, 0.4),
            true,
        );
        render(&world, &arm.store).0
    };
    let whole = lit(&arm);
    arm.skin = Some(halved);
    let half = lit(&arm);
    assert!(whole == half, "halved weights shade differently");
}
