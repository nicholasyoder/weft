//! Headless Vulkan (RTX 5000) Phase 4 verification harness for general N-legged
//! procedural locomotion.
//!
//! Generates three genuinely GPU-skinned multi-part robots (2-leg digitigrade
//! mech, 4-leg Spot-style quadruped, 6-leg hexapod) into a temporary
//! content-addressed asset store, runs four motion scenarios through the full
//! `engine_cli::Game::render_op` pipeline (physics + animation + GPU skinning +
//! shadow maps + ffmpeg), and outputs four `.mp4` verification clips into
//! `$ORCA_CHAT_SCRATCH_DIR` (or `--out-dir <path>`):
//!
//! 1. `quadruped_gaits.mp4`: idle → walk → trot → gallop → hard stop → turn-in-place → strafe
//! 2. `quadruped_terrain.mp4`: flat → 18° uphill ramp → 6-step staircase → rubble bumps → drop-off landing
//! 3. `quadruped_combat_limp.mp4`: walking + head look-at tracking + shotgun hit impulses + disabled leg limp → collapse
//! 4. `biped_and_hexapod.mp4`: side-by-side 2-leg reverse-knee mech & 6-leg hexapod climbing ramp + stairs

use std::path::{Path, PathBuf};

use engine_anim::{
    DisabledLegMode, GaitPreset, GaitSchedule, JointOverride, JointOverrides, LegChain, LegDef,
    LegState, LeggedLocomotion, LocomotionCommand, LocomotionEvents, ModelForward, OverrideMode,
    StabilityStatus,
};
use engine_assets::mesh::{self, MeshData};
use engine_assets::skeleton::{self, Joint, Skeleton, Trs};
use engine_assets::skin::{self, SkinData};
use engine_assets::AssetStore;
use engine_cli::ops::RenderRequest;
use engine_cli::registry::{dump, load, Named};
use engine_cli::Game;
use engine_core::scheduler::{SystemArgs, SystemError};
use engine_core::{entity_named, Camera, Transform};
use engine_physics::PhysicsState;
use glam::{Mat4, Quat, Vec3};
use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------------------
// Synthetic multi-material skinned robot mesh builder
// ---------------------------------------------------------------------------

struct SkinnedBuilder {
    positions: Vec<[f32; 3]>,
    normals: Vec<[f32; 3]>,
    uvs: Vec<[f32; 2]>,
    indices: Vec<u32>,
    joints: Vec<[u16; 4]>,
    weights: Vec<[f32; 4]>,
}

impl SkinnedBuilder {
    fn new() -> Self {
        Self {
            positions: Vec::new(),
            normals: Vec::new(),
            uvs: Vec::new(),
            indices: Vec::new(),
            joints: Vec::new(),
            weights: Vec::new(),
        }
    }

    /// Appends an axis-aligned box rigidly weighted (1.0) to `joint`, centered
    /// at `center` with half-extents `half` in bind/model space.
    fn add_box(&mut self, joint: u16, center: Vec3, half: Vec3) {
        self.add_oriented_box(joint, center, Quat::IDENTITY, half);
    }

    /// Appends an oriented box rigidly weighted (1.0) to `joint`.
    fn add_oriented_box(&mut self, joint: u16, center: Vec3, rot: Quat, half: Vec3) {
        let faces: [([f32; 3], [[f32; 3]; 4]); 6] = [
            // +X
            (
                [1.0, 0.0, 0.0],
                [
                    [1.0, -1.0, 1.0],
                    [1.0, -1.0, -1.0],
                    [1.0, 1.0, -1.0],
                    [1.0, 1.0, 1.0],
                ],
            ),
            // -X
            (
                [-1.0, 0.0, 0.0],
                [
                    [-1.0, -1.0, -1.0],
                    [-1.0, -1.0, 1.0],
                    [-1.0, 1.0, 1.0],
                    [-1.0, 1.0, -1.0],
                ],
            ),
            // +Y
            (
                [0.0, 1.0, 0.0],
                [
                    [-1.0, 1.0, 1.0],
                    [1.0, 1.0, 1.0],
                    [1.0, 1.0, -1.0],
                    [-1.0, 1.0, -1.0],
                ],
            ),
            // -Y
            (
                [0.0, -1.0, 0.0],
                [
                    [-1.0, -1.0, -1.0],
                    [1.0, -1.0, -1.0],
                    [1.0, -1.0, 1.0],
                    [-1.0, -1.0, 1.0],
                ],
            ),
            // +Z
            (
                [0.0, 0.0, 1.0],
                [
                    [-1.0, -1.0, 1.0],
                    [1.0, -1.0, 1.0],
                    [1.0, 1.0, 1.0],
                    [-1.0, 1.0, 1.0],
                ],
            ),
            // -Z
            (
                [0.0, 0.0, -1.0],
                [
                    [1.0, -1.0, -1.0],
                    [-1.0, -1.0, -1.0],
                    [-1.0, 1.0, -1.0],
                    [1.0, 1.0, -1.0],
                ],
            ),
        ];

        for (n_raw, corners) in faces {
            let base = self.positions.len() as u32;
            let n = (rot * Vec3::from(n_raw)).normalize();
            let uvs = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
            for (c, uv) in corners.iter().zip(uvs) {
                let p = center + rot * (Vec3::from(*c) * half);
                self.positions.push(p.to_array());
                self.normals.push(n.to_array());
                self.uvs.push(uv);
                self.joints.push([joint, 0, 0, 0]);
                self.weights.push([1.0, 0.0, 0.0, 0.0]);
            }
            self.indices
                .extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
        }
    }

    /// Appends a strut box spanning from `a` to `b` with cross-section half-width `radius`.
    fn add_strut(&mut self, joint: u16, a: Vec3, b: Vec3, radius: f32) {
        let delta = b - a;
        let len = delta.length();
        if len <= 1e-5 {
            return;
        }
        let dir = delta / len;
        let rot = Quat::from_rotation_arc(Vec3::Y, dir);
        let mid = 0.5 * (a + b);
        self.add_oriented_box(joint, mid, rot, Vec3::new(radius, len * 0.5, radius));
    }

    fn store(self, store: &AssetStore) -> (String, String) {
        let mesh_data = MeshData {
            positions: self.positions,
            normals: self.normals,
            uvs: self.uvs,
            indices: self.indices,
        };
        let skin_data = SkinData {
            joints: self.joints,
            weights: self.weights,
        };
        let mh = store.put(&mesh::encode(&mesh_data).unwrap()).unwrap();
        let sh = store.put(&skin::encode(&skin_data).unwrap()).unwrap();
        (mh, sh)
    }
}

struct StoredPart {
    name: String,
    mesh: String,
    skin: String,
    color: [f32; 3],
    roughness: f32,
    metallic: f32,
    emissive: [f32; 3],
}

impl StoredPart {
    fn new(
        name: &str,
        mesh: String,
        skin: String,
        color: [f32; 3],
        roughness: f32,
        metallic: f32,
        emissive: [f32; 3],
    ) -> Self {
        Self {
            name: name.into(),
            mesh,
            skin,
            color,
            roughness,
            metallic,
            emissive,
        }
    }
}

struct StoredRobot {
    skeleton_hash: String,
    parts: Vec<StoredPart>,
}

fn trs(t: [f32; 3]) -> Trs {
    Trs {
        translation: t,
        rotation: [0.0, 0.0, 0.0, 1.0],
        scale: [1.0, 1.0, 1.0],
    }
}

fn compute_rest_and_ibms(s: &mut Skeleton) -> Vec<Vec3> {
    let mut world = Vec::with_capacity(s.joints.len());
    for joint in &s.joints {
        let t = &joint.local_rest_transform;
        let local = Mat4::from_scale_rotation_translation(
            Vec3::from(t.scale),
            Quat::from_array(t.rotation),
            Vec3::from(t.translation),
        );
        let m = match joint.parent {
            Some(p) => world[p as usize] * local,
            None => local,
        };
        world.push(m);
    }
    for (joint, m) in s.joints.iter_mut().zip(&world) {
        joint.inverse_bind_matrix = m.inverse().to_cols_array_2d();
    }
    world.iter().map(|m| m.w_axis.truncate()).collect()
}

fn build_spot_quadruped(store: &AssetStore) -> StoredRobot {
    let j = |name: &str, parent, t| Joint {
        name: Some(name.into()),
        parent,
        inverse_bind_matrix: Mat4::IDENTITY.to_cols_array_2d(),
        local_rest_transform: trs(t),
    };
    let mut joints = vec![
        j("root", None, [0.0, 0.0, 0.0]),        // 0
        j("chassis", Some(0), [0.0, 0.58, 0.0]), // 1
        j("head", Some(1), [0.0, 0.11, -0.44]),  // 2
    ];
    let corners = [
        ("fl", -0.17_f32, -0.07_f32, -0.38_f32),
        ("fr", 0.17, 0.07, -0.38),
        ("bl", -0.17, -0.07, 0.38),
        ("br", 0.17, 0.07, 0.38),
    ];
    let mut leg_ids = Vec::new();
    for (tag, hx, ox, hz) in corners {
        let hip_i = joints.len() as u16;
        joints.push(j(&format!("hip_{tag}"), Some(1), [hx, -0.02, hz]));
        let upper_i = joints.len() as u16;
        joints.push(j(&format!("upper_{tag}"), Some(hip_i), [ox, 0.0, 0.0]));
        let lower_i = joints.len() as u16;
        joints.push(j(
            &format!("lower_{tag}"),
            Some(upper_i),
            [0.0, -0.28, 0.15],
        ));
        let foot_i = joints.len() as u16;
        joints.push(j(
            &format!("foot_{tag}"),
            Some(lower_i),
            [0.0, -0.28, -0.15],
        ));
        leg_ids.push((hip_i, upper_i, lower_i, foot_i));
    }
    let mut skel = Skeleton { joints };
    let rest = compute_rest_and_ibms(&mut skel);
    let skel_hash = store.put(&skeleton::encode(&skel).unwrap()).unwrap();

    let mut armor = SkinnedBuilder::new();
    let mut frame = SkinnedBuilder::new();
    let mut accent = SkinnedBuilder::new();
    let mut visor = SkinnedBuilder::new();

    // Main yellow tactical Spot-style armored chassis & upper thigh fairings.
    armor.add_box(
        1,
        rest[1] + Vec3::new(0.0, 0.04, 0.0),
        Vec3::new(0.18, 0.095, 0.44),
    );
    armor.add_box(
        1,
        rest[1] + Vec3::new(0.0, 0.13, 0.06),
        Vec3::new(0.13, 0.04, 0.24),
    );
    // Head housing + bright cyan optic visor.
    frame.add_box(
        2,
        rest[2] + Vec3::new(0.0, 0.0, -0.05),
        Vec3::new(0.11, 0.075, 0.11),
    );
    visor.add_box(
        2,
        rest[2] + Vec3::new(0.0, 0.01, -0.165),
        Vec3::new(0.085, 0.032, 0.015),
    );

    // Underbelly dark frame.
    frame.add_box(
        1,
        rest[1] + Vec3::new(0.0, -0.06, 0.0),
        Vec3::new(0.15, 0.04, 0.40),
    );

    // Legs: hip actuator drum (accent orange), upper thigh (yellow/dark), knee drum (orange), lower shin (dark), foot pad (accent).
    for (h, u, l, f) in leg_ids {
        let p_h = rest[h as usize];
        let p_u = rest[u as usize];
        let p_l = rest[l as usize];
        let p_f = rest[f as usize];
        accent.add_box(h, p_h, Vec3::new(0.055, 0.065, 0.075));
        frame.add_strut(h, p_h, p_u, 0.042);
        armor.add_strut(u, p_u, p_l, 0.046);
        accent.add_box(l, p_l, Vec3::new(0.052, 0.052, 0.052));
        frame.add_strut(l, p_l, p_f, 0.034);
        accent.add_box(
            f,
            p_f + Vec3::new(0.0, 0.025, 0.0),
            Vec3::new(0.048, 0.025, 0.055),
        );
    }

    let (am, as_) = armor.store(store);
    let (fm, fs) = frame.store(store);
    let (jm, js) = accent.store(store);
    let (vm, vs) = visor.store(store);
    StoredRobot {
        skeleton_hash: skel_hash,
        parts: vec![
            StoredPart::new("armor", am, as_, [0.92, 0.68, 0.08], 0.35, 0.25, [0.0; 3]),
            StoredPart::new("frame", fm, fs, [0.16, 0.18, 0.21], 0.45, 0.65, [0.0; 3]),
            StoredPart::new("joints", jm, js, [0.92, 0.30, 0.06], 0.35, 0.40, [0.0; 3]),
            StoredPart::new(
                "visor",
                vm,
                vs,
                [0.05, 0.75, 0.95],
                0.15,
                0.10,
                [0.4, 2.2, 3.2],
            ),
        ],
    }
}

fn build_biped_mech(store: &AssetStore) -> StoredRobot {
    let j = |name: &str, parent, t| Joint {
        name: Some(name.into()),
        parent,
        inverse_bind_matrix: Mat4::IDENTITY.to_cols_array_2d(),
        local_rest_transform: trs(t),
    };
    let mut joints = vec![
        j("root", None, [0.0, 0.0, 0.0]),        // 0
        j("chassis", Some(0), [0.0, 0.92, 0.0]), // 1
        j("head", Some(1), [0.0, 0.28, -0.14]),  // 2
    ];
    let mut leg_ids = Vec::new();
    for (tag, x) in [("l", -0.26_f32), ("r", 0.26)] {
        let u = joints.len() as u16;
        joints.push(j(&format!("upper_{tag}"), Some(1), [x, -0.06, 0.0]));
        let l = joints.len() as u16;
        // Reverse-knee digitigrade mech (+Z knee bend when facing -Z).
        joints.push(j(&format!("lower_{tag}"), Some(u), [0.0, -0.43, 0.20]));
        let f = joints.len() as u16;
        joints.push(j(&format!("foot_{tag}"), Some(l), [0.0, -0.43, -0.20]));
        leg_ids.push((u, l, f));
    }
    let mut skel = Skeleton { joints };
    let rest = compute_rest_and_ibms(&mut skel);
    let skel_hash = store.put(&skeleton::encode(&skel).unwrap()).unwrap();

    let mut armor = SkinnedBuilder::new();
    let mut frame = SkinnedBuilder::new();
    let mut visor = SkinnedBuilder::new();

    // Heavy steel-blue armored mech torso & shoulder pods.
    armor.add_box(
        1,
        rest[1] + Vec3::new(0.0, 0.18, 0.02),
        Vec3::new(0.28, 0.22, 0.24),
    );
    armor.add_box(
        1,
        rest[1] + Vec3::new(-0.32, 0.26, 0.0),
        Vec3::new(0.10, 0.13, 0.18),
    );
    armor.add_box(
        1,
        rest[1] + Vec3::new(0.32, 0.26, 0.0),
        Vec3::new(0.10, 0.13, 0.18),
    );
    frame.add_box(
        1,
        rest[1] + Vec3::new(0.0, -0.05, 0.0),
        Vec3::new(0.24, 0.07, 0.14),
    );
    // Glowing amber cockpit slit on head.
    visor.add_box(
        2,
        rest[2] + Vec3::new(0.0, 0.0, -0.14),
        Vec3::new(0.14, 0.05, 0.02),
    );

    for (u, l, f) in leg_ids {
        let p_u = rest[u as usize];
        let p_l = rest[l as usize];
        let p_f = rest[f as usize];
        armor.add_strut(u, p_u, p_l, 0.068);
        frame.add_box(l, p_l, Vec3::new(0.075, 0.075, 0.075));
        frame.add_strut(l, p_l, p_f, 0.052);
        armor.add_box(
            f,
            p_f + Vec3::new(0.0, 0.035, -0.04),
            Vec3::new(0.095, 0.035, 0.16),
        );
    }

    let (am, as_) = armor.store(store);
    let (fm, fs) = frame.store(store);
    let (vm, vs) = visor.store(store);
    StoredRobot {
        skeleton_hash: skel_hash,
        parts: vec![
            StoredPart::new("armor", am, as_, [0.22, 0.44, 0.62], 0.35, 0.55, [0.0; 3]),
            StoredPart::new("frame", fm, fs, [0.18, 0.19, 0.22], 0.45, 0.70, [0.0; 3]),
            StoredPart::new(
                "visor",
                vm,
                vs,
                [1.0, 0.65, 0.10],
                0.15,
                0.10,
                [3.0, 1.8, 0.2],
            ),
        ],
    }
}

fn build_hexapod(store: &AssetStore) -> StoredRobot {
    let j = |name: &str, parent, t| Joint {
        name: Some(name.into()),
        parent,
        inverse_bind_matrix: Mat4::IDENTITY.to_cols_array_2d(),
        local_rest_transform: trs(t),
    };
    let mut joints = vec![
        j("root", None, [0.0, 0.0, 0.0]),        // 0
        j("chassis", Some(0), [0.0, 0.38, 0.0]), // 1
        j("head", Some(1), [0.0, 0.04, -0.44]),  // 2
    ];
    let specs = [
        ("fl", -1.0_f32, -0.34_f32, -0.14_f32),
        ("fr", 1.0, -0.34, -0.14),
        ("ml", -1.0, 0.0, 0.0),
        ("mr", 1.0, 0.0, 0.0),
        ("bl", -1.0, 0.34, 0.14),
        ("br", 1.0, 0.34, 0.14),
    ];
    let mut leg_ids = Vec::new();
    for (tag, side, hz, fz_off) in specs {
        let h = joints.len() as u16;
        joints.push(j(&format!("hip_{tag}"), Some(1), [side * 0.22, 0.0, hz]));
        let u = joints.len() as u16;
        joints.push(j(&format!("upper_{tag}"), Some(h), [side * 0.06, 0.0, 0.0]));
        let l = joints.len() as u16;
        joints.push(j(
            &format!("lower_{tag}"),
            Some(u),
            [side * 0.26, 0.16, fz_off * 0.5],
        ));
        let f = joints.len() as u16;
        joints.push(j(
            &format!("foot_{tag}"),
            Some(l),
            [side * 0.18, -0.54, fz_off * 0.5],
        ));
        leg_ids.push((h, u, l, f));
    }
    let mut skel = Skeleton { joints };
    let rest = compute_rest_and_ibms(&mut skel);
    let skel_hash = store.put(&skeleton::encode(&skel).unwrap()).unwrap();

    let mut armor = SkinnedBuilder::new();
    let mut frame = SkinnedBuilder::new();
    let mut visor = SkinnedBuilder::new();

    // Crimson/charcoal hexapod carapace.
    armor.add_box(
        1,
        rest[1] + Vec3::new(0.0, 0.06, 0.0),
        Vec3::new(0.24, 0.09, 0.44),
    );
    frame.add_box(
        1,
        rest[1] + Vec3::new(0.0, -0.04, 0.0),
        Vec3::new(0.20, 0.04, 0.40),
    );
    visor.add_box(
        2,
        rest[2] + Vec3::new(0.0, 0.0, -0.03),
        Vec3::new(0.11, 0.04, 0.03),
    );

    for (h, u, l, f) in leg_ids {
        let p_h = rest[h as usize];
        let p_u = rest[u as usize];
        let p_l = rest[l as usize];
        let p_f = rest[f as usize];
        frame.add_box(h, p_h, Vec3::new(0.045, 0.055, 0.045));
        armor.add_strut(u, p_u, p_l, 0.038);
        frame.add_box(l, p_l, Vec3::new(0.048, 0.048, 0.048));
        frame.add_strut(l, p_l, p_f, 0.028);
        armor.add_box(
            f,
            p_f + Vec3::new(0.0, 0.02, 0.0),
            Vec3::new(0.038, 0.02, 0.038),
        );
    }

    let (am, as_) = armor.store(store);
    let (fm, fs) = frame.store(store);
    let (vm, vs) = visor.store(store);
    StoredRobot {
        skeleton_hash: skel_hash,
        parts: vec![
            StoredPart::new("armor", am, as_, [0.76, 0.16, 0.18], 0.35, 0.40, [0.0; 3]),
            StoredPart::new("frame", fm, fs, [0.16, 0.17, 0.20], 0.45, 0.70, [0.0; 3]),
            StoredPart::new(
                "visor",
                vm,
                vs,
                [0.20, 1.0, 0.45],
                0.15,
                0.10,
                [0.4, 2.8, 0.8],
            ),
        ],
    }
}

// ---------------------------------------------------------------------------
// Custom scenario driver component & system
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "scenario", rename_all = "snake_case")]
enum VerifyDriver {
    QuadrupedGaits,
    QuadrupedTerrain {
        #[serde(default)]
        vertical_vel: f32,
    },
    QuadrupedCombatLimp,
    BipedAndHexapod,
}

impl Named for VerifyDriver {
    const NAME: &'static str = "VerifyDriver";
}

fn verify_driver_system(args: &mut SystemArgs) -> Result<(), SystemError> {
    let t = args.tick as f32 * args.dt;
    let dt = args.dt;

    let drivers: Vec<(hecs::Entity, VerifyDriver)> = args
        .world
        .query::<&VerifyDriver>()
        .iter()
        .map(|(e, d)| (e, d.clone()))
        .collect();

    for (entity, mut driver) in drivers {
        match &mut driver {
            VerifyDriver::QuadrupedGaits => {
                // 0.0-1.0s: idle
                // 1.0-3.0s: slow walk (1.5 m/s forward -Z)
                // 3.0-5.0s: diagonal trot (3.3 m/s forward -Z)
                // 5.0-6.4s: fast gallop (5.2 m/s forward -Z)
                // 6.4-7.4s: hard stop & settle
                // 7.4-8.4s: 180-deg turn in place
                // 8.4-9.0s: lateral strafe (+X)
                let (fwd_speed, strafe_speed, yaw_rate) = if t < 1.0 {
                    (0.0, 0.0, 0.0)
                } else if t < 3.0 {
                    (1.5, 0.0, 0.0)
                } else if t < 5.0 {
                    (3.3, 0.0, 0.0)
                } else if t < 6.4 {
                    (5.2, 0.0, 0.0)
                } else if t < 7.4 {
                    (0.0, 0.0, 0.0)
                } else if t < 8.4 {
                    (0.0, 0.0, std::f32::consts::PI)
                } else {
                    (0.0, 1.8, 0.0)
                };

                let mut tr = *args.world.get::<&Transform>(entity).unwrap();
                tr.rotation = (Quat::from_rotation_y(yaw_rate * dt) * tr.rotation).normalize();
                let fwd = tr.rotation * Vec3::NEG_Z;
                let right = tr.rotation * Vec3::X;
                let vel = fwd * fwd_speed + right * strafe_speed;
                tr.position += vel * dt;
                *args.world.get::<&mut Transform>(entity).unwrap() = tr;

                update_chase_camera(args.world, tr.position, Vec3::new(3.4, 1.65, 2.3), 0.55);
            }
            VerifyDriver::QuadrupedTerrain { vertical_vel } => {
                // Uses real PhysicsState::move_character on a kinematic capsule
                // carrying the visual Spot model over ramp, stairs, rubble, and a drop-off!
                let body = entity_named(args.world, "course_body").unwrap();
                let speed = if t < 0.4 { 0.0 } else { 2.35 };
                *vertical_vel -= 12.0 * dt;
                let desired = Vec3::new(0.0, *vertical_vel * dt, -speed * dt);
                let result = {
                    let physics = args
                        .resources
                        .get_mut::<PhysicsState>()
                        .expect("physics registered");
                    physics
                        .move_character(body, desired)
                        .map_err(|e| SystemError::from(e.named(args.world, body)))?
                };
                if result.grounded && *vertical_vel < 0.0 {
                    *vertical_vel = -0.5;
                }
                let body_pos = args.world.get::<&Transform>(body).unwrap().position;
                // Capsule half_height=0.25 + radius=0.30 -> bottom at body_pos.y - 0.55.
                let model_pos = Vec3::new(body_pos.x, body_pos.y - 0.55, body_pos.z);
                args.world.get::<&mut Transform>(entity).unwrap().position = model_pos;
                if let Ok(mut cmd) = args.world.get::<&mut LocomotionCommand>(entity) {
                    cmd.airborne = !result.grounded && *vertical_vel < -1.5;
                }
                update_chase_camera(args.world, model_pos, Vec3::new(4.2, 1.85, 1.8), 0.55);
            }
            VerifyDriver::QuadrupedCombatLimp => {
                // 0.0-2.0s: Stand and track orbiting target orb while absorbing two strong
                //   lateral/frontal shotgun impulses (feet stay locked, chassis rocks!).
                // 2.0-3.2s: Walk forward while tracking orb.
                // 3.2-5.7s: Front-left leg detached -> sags and limps forward on 3 legs!
                // 5.7-7.7s: Two more legs disabled -> Collapse!
                let speed_scale = args
                    .world
                    .get::<&LeggedLocomotion>(entity)
                    .map(|l| l.runtime.speed_scale)
                    .unwrap_or(1.0);
                let base_speed = if t < 2.0 || t > 6.2 { 0.0 } else { 2.0 };
                let mut tr = *args.world.get::<&Transform>(entity).unwrap();
                tr.position.z -= base_speed * speed_scale * dt;
                *args.world.get::<&mut Transform>(entity).unwrap() = tr;

                // Orbiting target orb kept well inside camera frame ahead-right of robot.
                let orb_pos = tr.position
                    + Vec3::new(
                        0.85 + 0.65 * (t * 1.6).sin(),
                        1.05 + 0.28 * (t * 2.2).cos(),
                        -1.85,
                    );
                if let Some(orb) = entity_named(args.world, "target_orb") {
                    args.world.get::<&mut Transform>(orb).unwrap().position = orb_pos;
                }
                if let Ok(mut ov) = args.world.get::<&mut JointOverrides>(entity) {
                    ov.entries = vec![JointOverride {
                        joint: "head".into(),
                        mode: OverrideMode::LookAtWorld {
                            target: orb_pos,
                            local_forward: Vec3::NEG_Z,
                            local_up: Vec3::Y,
                            max_yaw: 1.35,
                            max_pitch: 0.65,
                            weight: 1.0,
                        },
                    }];
                }

                // Trigger unmistakable shotgun recoil impulses while standing (0.6s & 1.3s).
                if args.tick == 36 || args.tick == 78 {
                    let sign = if args.tick == 36 { 1.0 } else { -1.0 };
                    if let Ok(mut cmd) = args.world.get::<&mut LocomotionCommand>(entity) {
                        cmd.apply_impulse(
                            Vec3::new(sign * 2.8, -0.4, 1.4),
                            Vec3::new(0.0, 0.28, -0.15),
                        );
                    }
                }
                // Disable front-left leg at tick 195 (3.25s) -> Detached + limp on 3 legs!
                if args.tick == 195 {
                    if let Ok(mut loco) = args.world.get::<&mut LeggedLocomotion>(entity) {
                        loco.set_leg_state(
                            "fl",
                            LegState::Disabled {
                                mode: DisabledLegMode::Detached,
                            },
                        );
                    }
                }
                // Disable back-right (Fold) + front-right (Drag) at tick 345 (5.75s) -> Collapse!
                if args.tick == 345 {
                    if let Ok(mut loco) = args.world.get::<&mut LeggedLocomotion>(entity) {
                        loco.set_leg_state(
                            "br",
                            LegState::Disabled {
                                mode: DisabledLegMode::Fold,
                            },
                        );
                        loco.set_leg_state(
                            "fr",
                            LegState::Disabled {
                                mode: DisabledLegMode::Drag,
                            },
                        );
                    }
                }
                update_chase_camera(args.world, tr.position, Vec3::new(3.2, 1.55, 2.2), 0.55);
            }
            VerifyDriver::BipedAndHexapod => {
                // Both 2-leg mech and 6-leg hexapod climb a 14-deg ramp + stairs together.
                let speed = if t < 0.4 {
                    0.0
                } else if t < 3.0 {
                    1.6
                } else {
                    2.6
                };
                let mut mean_z = 0.0_f32;
                let mut mean_y = 0.0_f32;
                let mut count = 0.0_f32;
                for (body_name, model_name, offset_y) in [
                    ("biped_body", "biped/armor", 0.70_f32),
                    ("hex_body", "hex/armor", 0.45_f32),
                ] {
                    let body = entity_named(args.world, body_name).unwrap();
                    let model = entity_named(args.world, model_name).unwrap();
                    let desired = Vec3::new(0.0, -4.0 * dt, -speed * dt);
                    {
                        let physics = args.resources.get_mut::<PhysicsState>().unwrap();
                        physics
                            .move_character(body, desired)
                            .map_err(|e| SystemError::from(e.named(args.world, body)))?;
                    }
                    let bp = args.world.get::<&Transform>(body).unwrap().position;
                    let mp = Vec3::new(bp.x, bp.y - offset_y, bp.z);
                    args.world.get::<&mut Transform>(model).unwrap().position = mp;
                    mean_z += mp.z;
                    mean_y += mp.y;
                    count += 1.0;
                }
                let focus = Vec3::new(0.0, mean_y / count, mean_z / count);
                update_chase_camera(args.world, focus, Vec3::new(4.8, 2.2, 3.2), 0.65);
            }
        }
        *args.world.get::<&mut VerifyDriver>(entity).unwrap() = driver;
    }

    Ok(())
}

fn update_chase_camera(world: &mut hecs::World, focus: Vec3, offset: Vec3, target_y: f32) {
    let Some(cam_e) = entity_named(world, "camera") else {
        return;
    };
    let cam_pos = focus + offset;
    let cam_target = focus + Vec3::new(0.0, target_y, -0.35);
    if let Ok(mut tr) = world.get::<&mut Transform>(cam_e) {
        tr.position = cam_pos;
    }
    if let Ok(mut cam) = world.get::<&mut Camera>(cam_e) {
        cam.target = cam_target;
    }
}

fn verify_game(assets_dir: &Path) -> Game {
    let assets_dir = assets_dir.to_path_buf();
    Game::new(
        "nleg_verify",
        || {
            let mut c = engine_cli::registry::components();
            c.register("VerifyDriver", load::<VerifyDriver>, dump::<VerifyDriver>);
            c
        },
        || {
            let mut s = engine_cli::registry::systems();
            s.register("verify_driver", verify_driver_system);
            s
        },
    )
    .with_assets_dir(assets_dir)
    .with_resolution(800, 480)
}

// ---------------------------------------------------------------------------
// Scene TOML generation helpers
// ---------------------------------------------------------------------------

fn scene_header() -> String {
    r#"[environment]
sky_color = [0.48, 0.68, 0.92]

[environment.ambient_occlusion]
strength = 1.1
radius = 0.4

[[entity]]
name = "sun"
components.Transform = {}
components.Light = { type = "directional", direction = [-0.45, -0.78, -0.42], color = [1.0, 0.96, 0.88], intensity = 7.5, casts_shadow = true }

[[entity]]
name = "camera"
components.Transform = { position = [3.5, 1.8, 2.5] }
components.Camera = { target = [0.0, 0.55, 0.0], fov_y_degrees = 46.0, near = 0.05, far = 160.0, shadow_distance = 55.0, tonemap = "aces", exposure = 0.2 }

"#
    .to_string()
}

fn flat_runway_toml(length: f32) -> String {
    let mut s = String::from(
        r#"[[entity]]
name = "ground"
components.Transform = { position = [0.0, 0.0, 0.0] }
components.RigidBody = { body_type = "fixed" }
components.Collider = { shape = { kind = "half_space" }, surface = "concrete" }

"#,
    );
    // Visual striped concrete tiles every 1.0 m along -Z so foot lock & speed read clearly!
    let count = length as i32;
    for i in -3..=count {
        let z = -(i as f32);
        let light = i % 2 == 0;
        let col = if light {
            "[0.56, 0.58, 0.60]"
        } else {
            "[0.42, 0.44, 0.47]"
        };
        s.push_str(&format!(
            "[[entity]]\nname = \"tile_{idx}\"\n\
             components.Transform = {{ position = [0.0, -0.05, {z:.2}], scale = [8.0, 0.1, 1.0] }}\n\
             components.MeshRef = {{ mesh = \"cube\", casts_shadow = false }}\n\
             components.Material = {{ color = {col}, roughness = 0.85, metallic = 0.0 }}\n\n",
            idx = i + 10
        ));
    }
    s
}

fn robot_entities_toml(
    prefix: &str,
    robot: &StoredRobot,
    pos: Vec3,
    loco_toml: &str,
    extra_on_first: &str,
) -> String {
    let mut s = String::new();
    let first_name = format!("{prefix}/{}", robot.parts[0].name);
    for (idx, p) in robot.parts.iter().enumerate() {
        let name = format!("{prefix}/{}", p.name);
        s.push_str(&format!(
            "[[entity]]\nname = \"{name}\"\n\
             components.Transform = {{ position = [{:.3}, {:.3}, {:.3}] }}\n\
             components.MeshRef = {{ mesh = {{ asset = \"{}\" }}, skin = \"{}\" }}\n\
             components.Material = {{ color = [{:.3}, {:.3}, {:.3}], roughness = {:.2}, metallic = {:.2}, emissive = [{:.2}, {:.2}, {:.2}] }}\n",
            pos.x,
            pos.y,
            pos.z,
            p.mesh,
            p.skin,
            p.color[0],
            p.color[1],
            p.color[2],
            p.roughness,
            p.metallic,
            p.emissive[0],
            p.emissive[1],
            p.emissive[2]
        ));
        if idx == 0 {
            s.push_str(&format!(
                "[entity.components.Animator]\nskeleton = \"{}\"\n\n{loco_toml}\n{extra_on_first}\n",
                robot.skeleton_hash
            ));
        } else {
            s.push_str(&format!(
                "[entity.components.PosedBy]\nanimator = \"{first_name}\"\n\n"
            ));
        }
    }
    s
}

fn loco_component_toml(loco: &LeggedLocomotion) -> String {
    let raw = toml::to_string(loco).unwrap();
    let mut out = String::from("[entity.components.LeggedLocomotion]\n");
    for line in raw.lines() {
        if let Some(rest) = line.strip_prefix("[[") {
            out.push_str("[[entity.components.LeggedLocomotion.");
            out.push_str(rest);
        } else if let Some(rest) = line.strip_prefix('[') {
            out.push_str("[entity.components.LeggedLocomotion.");
            out.push_str(rest);
        } else {
            out.push_str(line);
        }
        out.push('\n');
    }
    out
}

fn spot_loco_toml(body_exclude: Option<&str>) -> String {
    let mut loco = LeggedLocomotion::new(
        "chassis",
        ["fl", "fr", "bl", "br"]
            .into_iter()
            .map(|tag| LegDef {
                id: tag.into(),
                chain: LegChain::AbductTwoBone {
                    hip: format!("hip_{tag}").into(),
                    hip_axis: Vec3::Z,
                    upper: format!("upper_{tag}").into(),
                    lower: format!("lower_{tag}").into(),
                    foot: format!("foot_{tag}").into(),
                    toe: None,
                },
                pole: Some(Vec3::Z),
                home_offset: None,
                sole_offset: None,
                limits: Default::default(),
                state: LegState::Healthy,
            })
            .collect(),
    );
    loco.model_forward = ModelForward::MinusZ;
    loco.gaits = GaitSchedule::Preset(GaitPreset::QuadrupedSpot);
    loco.body = body_exclude.map(str::to_string);
    loco_component_toml(&loco)
}

fn biped_loco_toml(body_exclude: Option<&str>) -> String {
    let mut loco = LeggedLocomotion::new(
        "chassis",
        ["l", "r"]
            .into_iter()
            .map(|tag| LegDef {
                id: tag.into(),
                chain: LegChain::TwoBone {
                    upper: format!("upper_{tag}").into(),
                    lower: format!("lower_{tag}").into(),
                    foot: format!("foot_{tag}").into(),
                    toe: None,
                },
                pole: Some(Vec3::Z),
                home_offset: None,
                sole_offset: None,
                limits: Default::default(),
                state: LegState::Healthy,
            })
            .collect(),
    );
    loco.model_forward = ModelForward::MinusZ;
    loco.gaits = GaitSchedule::Preset(GaitPreset::Biped);
    loco.body = body_exclude.map(str::to_string);
    loco_component_toml(&loco)
}

fn hexapod_loco_toml(body_exclude: Option<&str>) -> String {
    let mut loco = LeggedLocomotion::new(
        "chassis",
        ["fl", "fr", "ml", "mr", "bl", "br"]
            .into_iter()
            .map(|tag| LegDef {
                id: tag.into(),
                chain: LegChain::AbductTwoBone {
                    hip: format!("hip_{tag}").into(),
                    hip_axis: Vec3::Y,
                    upper: format!("upper_{tag}").into(),
                    lower: format!("lower_{tag}").into(),
                    foot: format!("foot_{tag}").into(),
                    toe: None,
                },
                pole: Some(Vec3::Y),
                home_offset: None,
                sole_offset: None,
                limits: Default::default(),
                state: LegState::Healthy,
            })
            .collect(),
    );
    loco.model_forward = ModelForward::MinusZ;
    loco.gaits = GaitSchedule::Preset(GaitPreset::Hexapod);
    loco.body = body_exclude.map(str::to_string);
    loco_component_toml(&loco)
}

fn systems_toml() -> &'static str {
    r#"[[system]]
name = "verify_driver"
[[system]]
name = "physics"
[[system]]
name = "animation"
"#
}

/// Terrain course: flat runway (z: 0..-3), 16° uphill ramp (z: -3..-7.5, y: 0..1.29),
/// flat deck (z: -7.5..-9.5), 6-step staircase (0.16 m risers, 0.38 m treads, y: 1.29..2.25),
/// upper bumpy deck with low rubble slabs (z: -11.8..-16.0), and a 0.55 m drop-off step-down!
fn terrain_course_toml() -> String {
    let mut s = flat_runway_toml(24.0);

    // 16-deg uphill ramp rising along -Z from z=-3.0 to z=-7.5 (length 4.68 m, rise 1.29 m).
    let ramp_angle = 16.0_f32.to_radians();
    let ramp_rot = Quat::from_rotation_x(ramp_angle);
    let ramp_len = 4.68_f32;
    let ramp_rise = ramp_len * ramp_angle.sin();
    let ramp_run = ramp_len * ramp_angle.cos();
    let ramp_mid_z = -3.0 - ramp_run * 0.5;
    let ramp_mid_y = ramp_rise * 0.5 - 0.10 * ramp_angle.cos();
    s.push_str(&format!(
        "[[entity]]\nname = \"ramp\"\n\
         components.Transform = {{ position = [0.0, {ramp_mid_y:.4}, {ramp_mid_z:.4}], rotation = [{:.5}, {:.5}, {:.5}, {:.5}], scale = [5.6, 0.20, {ramp_len:.3}] }}\n\
         components.MeshRef = {{ mesh = \"cube\" }}\n\
         components.Material = {{ color = [0.62, 0.56, 0.48], roughness = 0.85, metallic = 0.0 }}\n\
         components.RigidBody = {{ body_type = \"fixed\" }}\n\
         components.Collider = {{ shape = {{ kind = \"box\", half_extents = [2.8, 0.10, {:.4}] }}, surface = \"concrete\" }}\n\n",
        ramp_rot.x, ramp_rot.y, ramp_rot.z, ramp_rot.w, ramp_len * 0.5
    ));

    // Flat landing deck at top of ramp (z: -7.5..-9.3, top y = ramp_rise).
    let deck_y = ramp_rise;
    let deck_z0 = -3.0 - ramp_run;
    let deck_len = 1.9_f32;
    s.push_str(&format!(
        "[[entity]]\nname = \"deck_mid\"\n\
         components.Transform = {{ position = [0.0, {:.4}, {:.4}], scale = [5.6, {:.4}, {deck_len:.3}] }}\n\
         components.MeshRef = {{ mesh = \"cube\" }}\n\
         components.Material = {{ color = [0.54, 0.54, 0.56], roughness = 0.85, metallic = 0.0 }}\n\
         components.RigidBody = {{ body_type = \"fixed\" }}\n\
         components.Collider = {{ shape = {{ kind = \"box\", half_extents = [2.8, {:.4}, {:.4}] }}, surface = \"concrete\" }}\n\n",
        deck_y * 0.5,
        deck_z0 - deck_len * 0.5,
        deck_y,
        deck_y * 0.5,
        deck_len * 0.5
    ));

    // 6-step staircase (riser = 0.15 m, tread = 0.40 m).
    let stair_start_z = deck_z0 - deck_len;
    let riser = 0.15_f32;
    let tread = 0.40_f32;
    for step in 1..=6 {
        let top_y = deck_y + step as f32 * riser;
        let z_center = stair_start_z - (step as f32 - 0.5) * tread;
        let col = if step % 2 == 0 {
            "[0.68, 0.52, 0.40]"
        } else {
            "[0.56, 0.46, 0.38]"
        };
        s.push_str(&format!(
            "[[entity]]\nname = \"stair_{step}\"\n\
             components.Transform = {{ position = [0.0, {:.4}, {z_center:.4}], scale = [5.6, {top_y:.4}, {tread:.3}] }}\n\
             components.MeshRef = {{ mesh = \"cube\" }}\n\
             components.Material = {{ color = {col}, roughness = 0.85, metallic = 0.0 }}\n\
             components.RigidBody = {{ body_type = \"fixed\" }}\n\
             components.Collider = {{ shape = {{ kind = \"box\", half_extents = [2.8, {:.4}, {:.4}] }}, surface = \"concrete\" }}\n\n",
            top_y * 0.5,
            top_y * 0.5,
            tread * 0.5
        ));
    }

    // Upper platform with uneven rubble bumps + drop-off at z = upper_end.
    let upper_y = deck_y + 6.0 * riser;
    let upper_start_z = stair_start_z - 6.0 * tread;
    let upper_len = 4.2_f32;
    s.push_str(&format!(
        "[[entity]]\nname = \"deck_upper\"\n\
         components.Transform = {{ position = [0.0, {:.4}, {:.4}], scale = [5.6, {upper_y:.4}, {upper_len:.3}] }}\n\
         components.MeshRef = {{ mesh = \"cube\" }}\n\
         components.Material = {{ color = [0.50, 0.52, 0.55], roughness = 0.85, metallic = 0.0 }}\n\
         components.RigidBody = {{ body_type = \"fixed\" }}\n\
         components.Collider = {{ shape = {{ kind = \"box\", half_extents = [2.8, {:.4}, {:.4}] }}, surface = \"concrete\" }}\n\n",
        upper_y * 0.5,
        upper_start_z - upper_len * 0.5,
        upper_y * 0.5,
        upper_len * 0.5
    ));

    // Uneven alternating left/right rubble blocks (0.11 m tall) on upper deck.
    for (idx, (x, dz, h)) in [
        (-0.35_f32, -1.0_f32, 0.11_f32),
        (0.35, -1.8, 0.12),
        (-0.30, -2.6, 0.10),
        (0.30, -3.3, 0.11),
    ]
    .into_iter()
    .enumerate()
    {
        s.push_str(&format!(
            "[[entity]]\nname = \"rubble_{idx}\"\n\
             components.Transform = {{ position = [{x:.2}, {:.4}, {:.4}], scale = [0.75, {h:.3}, 0.55] }}\n\
             components.MeshRef = {{ mesh = \"cube\" }}\n\
             components.Material = {{ color = [0.72, 0.42, 0.28], roughness = 0.85, metallic = 0.0 }}\n\
             components.RigidBody = {{ body_type = \"fixed\" }}\n\
             components.Collider = {{ shape = {{ kind = \"box\", half_extents = [0.375, {:.4}, 0.275] }}, surface = \"concrete\" }}\n\n",
            upper_y + h * 0.5,
            upper_start_z + dz,
            h * 0.5
        ));
    }

    // Lower catch platform 0.55 m below upper deck for jump/drop landing compression!
    let lower_y = (upper_y - 0.55).max(0.2);
    let lower_start_z = upper_start_z - upper_len;
    let lower_len = 6.0_f32;
    s.push_str(&format!(
        "[[entity]]\nname = \"deck_drop\"\n\
         components.Transform = {{ position = [0.0, {:.4}, {:.4}], scale = [4.0, {lower_y:.4}, {lower_len:.3}] }}\n\
         components.MeshRef = {{ mesh = \"cube\" }}\n\
         components.Material = {{ color = [0.46, 0.56, 0.50], roughness = 0.85, metallic = 0.0 }}\n\
         components.RigidBody = {{ body_type = \"fixed\" }}\n\
         components.Collider = {{ shape = {{ kind = \"box\", half_extents = [2.0, {:.4}, {:.4}] }}, surface = \"concrete\" }}\n\n",
        lower_y * 0.5,
        lower_start_z - lower_len * 0.5,
        lower_y * 0.5,
        lower_len * 0.5
    ));

    s
}

fn render_clip(game: &Game, assets_dir: &Path, scene_path: &Path, out_mp4: &Path, ticks: u64) {
    println!("Rendering {} ({ticks} ticks @ 30fps)...", out_mp4.display());
    let req = RenderRequest {
        scene: Some(scene_path.to_path_buf()),
        recording: None,
        to: out_mp4.to_path_buf(),
        from: Some(2),
        every: Some(2),
        assets_dir: Some(assets_dir.to_path_buf()),
        seed: Some(1),
        ticks: Some(ticks),
        width: Some(800),
        height: Some(480),
        frames: None,
        moving: None,
        gpu_times: Some(false),
        detail: None,
        camera: None,
    };
    let resp = game.render_op(req).unwrap_or_else(|e| {
        panic!("render failed for {}: {e:?}", out_mp4.display());
    });
    println!(
        "  -> OK: {} ({} frames, {:.1} fps)",
        out_mp4.display(),
        resp.sequence.as_ref().map_or(1, |s| s.frames),
        resp.sequence.as_ref().map_or(0.0, |s| s.fps)
    );
}

fn main() {
    let out_dir = std::env::args()
        .skip_while(|a| a != "--out-dir")
        .nth(1)
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("ORCA_CHAT_SCRATCH_DIR").map(PathBuf::from))
        .expect("pass --out-dir <path> or set ORCA_CHAT_SCRATCH_DIR");
    std::fs::create_dir_all(&out_dir).unwrap();

    let work_dir = out_dir.join("nleg_verify_assets");
    let _ = std::fs::remove_dir_all(&work_dir);
    let assets_dir = work_dir.join("assets");
    std::fs::create_dir_all(&assets_dir).unwrap();

    let store = AssetStore::new(&assets_dir);
    let spot = build_spot_quadruped(&store);
    let biped = build_biped_mech(&store);
    let hexapod = build_hexapod(&store);

    let game = verify_game(&assets_dir);

    // 1. quadruped_gaits.mp4 (540 ticks = 9.0 s)
    {
        let mut toml = scene_header();
        toml.push_str(&flat_runway_toml(28.0));
        toml.push_str(&robot_entities_toml(
            "spot",
            &spot,
            Vec3::ZERO,
            &spot_loco_toml(None),
            "[entity.components.LocomotionCommand]\n[entity.components.VerifyDriver]\nscenario = \"quadruped_gaits\"\n",
        ));
        toml.push_str(systems_toml());
        let p = work_dir.join("quadruped_gaits.toml");
        std::fs::write(&p, toml).unwrap();
        render_clip(
            &game,
            &assets_dir,
            &p,
            &out_dir.join("quadruped_gaits.mp4"),
            540,
        );
    }

    // 2. quadruped_terrain.mp4 (520 ticks = 8.67 s)
    {
        let mut toml = scene_header();
        toml.push_str(&terrain_course_toml());
        toml.push_str(
            r#"[[entity]]
name = "course_body"
components.Transform = { position = [0.0, 0.55, 0.0] }
components.RigidBody = { body_type = "kinematic_position_based" }
components.Collider = { shape = { kind = "capsule", half_height = 0.25, radius = 0.30 }, membership = 2 }
components.CharacterSettings = { step_height = 0.28, max_slope_climb = 0.85, min_slope_slide = 0.85 }

"#,
        );
        toml.push_str(&robot_entities_toml(
            "spot",
            &spot,
            Vec3::ZERO,
            &spot_loco_toml(Some("course_body")),
            "[entity.components.LocomotionCommand]\n[entity.components.VerifyDriver]\nscenario = \"quadruped_terrain\"\n",
        ));
        toml.push_str(systems_toml());
        let p = work_dir.join("quadruped_terrain.toml");
        std::fs::write(&p, toml).unwrap();
        render_clip(
            &game,
            &assets_dir,
            &p,
            &out_dir.join("quadruped_terrain.mp4"),
            520,
        );
    }

    // 3. quadruped_combat_limp.mp4 (460 ticks = 7.67 s)
    {
        let mut toml = scene_header();
        toml.push_str(&flat_runway_toml(20.0));
        toml.push_str(
            r#"[[entity]]
name = "target_orb"
components.Transform = { position = [1.8, 1.25, -2.6], scale = [0.18, 0.18, 0.18] }
components.MeshRef = { mesh = "sphere", casts_shadow = false }
components.Material = { color = [1.0, 0.15, 0.10], roughness = 0.2, metallic = 0.0, emissive = [3.5, 0.4, 0.2] }

"#,
        );
        toml.push_str(&robot_entities_toml(
            "spot",
            &spot,
            Vec3::ZERO,
            &spot_loco_toml(None),
            "[entity.components.LocomotionCommand]\n[entity.components.JointOverrides]\n[entity.components.VerifyDriver]\nscenario = \"quadruped_combat_limp\"\n",
        ));
        toml.push_str(systems_toml());
        let p = work_dir.join("quadruped_combat_limp.toml");
        std::fs::write(&p, toml).unwrap();
        render_clip(
            &game,
            &assets_dir,
            &p,
            &out_dir.join("quadruped_combat_limp.mp4"),
            460,
        );
    }

    // 4. biped_and_hexapod.mp4 (440 ticks = 7.33 s)
    {
        let mut toml = scene_header();
        toml.push_str(&terrain_course_toml());
        toml.push_str(
            r#"[[entity]]
name = "biped_body"
components.Transform = { position = [-1.05, 0.70, 0.0] }
components.RigidBody = { body_type = "kinematic_position_based" }
components.Collider = { shape = { kind = "capsule", half_height = 0.40, radius = 0.30 }, membership = 2 }
components.CharacterSettings = { step_height = 0.28, max_slope_climb = 0.85, min_slope_slide = 0.85 }

[[entity]]
name = "hex_body"
components.Transform = { position = [1.05, 0.45, 0.0] }
components.RigidBody = { body_type = "kinematic_position_based" }
components.Collider = { shape = { kind = "capsule", half_height = 0.15, radius = 0.30 }, membership = 2 }
components.CharacterSettings = { step_height = 0.28, max_slope_climb = 0.85, min_slope_slide = 0.85 }

[[entity]]
name = "coordinator_driver"
components.Transform = {}
components.VerifyDriver = { scenario = "biped_and_hexapod" }

"#,
        );
        toml.push_str(&robot_entities_toml(
            "biped",
            &biped,
            Vec3::new(-1.05, 0.0, 0.0),
            &biped_loco_toml(Some("biped_body")),
            "",
        ));
        toml.push_str(&robot_entities_toml(
            "hex",
            &hexapod,
            Vec3::new(1.05, 0.0, 0.0),
            &hexapod_loco_toml(Some("hex_body")),
            "",
        ));
        toml.push_str(systems_toml());
        let p = work_dir.join("biped_and_hexapod.toml");
        std::fs::write(&p, toml).unwrap();
        render_clip(
            &game,
            &assets_dir,
            &p,
            &out_dir.join("biped_and_hexapod.mp4"),
            440,
        );
    }

    // Silence unused-import clippy checks when example doesn't directly print events.
    let _ = (
        std::any::type_name::<LocomotionEvents>(),
        StabilityStatus::Stable,
    );
    println!(
        "\nAll 4 Phase 4 verification clips rendered to {}",
        out_dir.display()
    );
}
