//! Kinematic character controller mechanism: `PhysicsState::move_character`
//! wraps rapier's `control::KinematicCharacterController`, which is what
//! resolves a character's desired movement against the world — sliding
//! along walls, stepping, ground snapping — via its own internal
//! shape-casting. Not re-exported through `rapier3d::prelude`, hence its
//! own `use` below.

use rapier3d::control::{CharacterAutostep, CharacterLength, KinematicCharacterController};
use rapier3d::prelude as rp;

use crate::error::PhysicsError;
use crate::system::PhysicsState;

/// One narrow, engine-native character-move result — never leaks rapier's
/// own `EffectiveCharacterMovement`, same posture as `queries::RaycastHit`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CharacterMoveResult {
    pub translation: glam::Vec3,
    pub grounded: bool,
}

/// Per-call tuning for `PhysicsState::move_character_with`, in engine
/// terms (metres, radians) rather than rapier's. `Default` is exactly what
/// `move_character` uses: rapier's own defaults, with no stepping.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CharacterSettings {
    /// The tallest ledge the character steps up onto on its own, in
    /// metres, measured from the bottom of its shape. `None` (the
    /// default) never steps: a capsule still rides up over anything low
    /// enough for its rounded bottom to treat as a climbable slope.
    /// Rapier's autostep is reliable on a straight ledge, but a capsule
    /// sliding past a box's vertical corner can be lifted part of a step
    /// (up to ~11 cm in the campsite, P24), so turn it on with care.
    pub step_height: Option<f32>,
    /// The steepest slope the character can walk up, in radians from
    /// horizontal. Default π/4.
    pub max_slope_climb: f32,
    /// Slopes steeper than this slide the character down, in radians from
    /// horizontal. Default π/4.
    pub min_slope_slide: f32,
}

impl Default for CharacterSettings {
    fn default() -> Self {
        let rapier = KinematicCharacterController::default();
        Self {
            step_height: None,
            max_slope_climb: rapier.max_slope_climb_angle,
            min_slope_slide: rapier.min_slope_slide_angle,
        }
    }
}

impl CharacterSettings {
    fn controller(&self) -> KinematicCharacterController {
        KinematicCharacterController {
            autostep: self.step_height.map(|height| CharacterAutostep {
                max_height: CharacterLength::Absolute(height),
                ..CharacterAutostep::default()
            }),
            max_slope_climb_angle: self.max_slope_climb,
            min_slope_slide_angle: self.min_slope_slide,
            ..KinematicCharacterController::default()
        }
    }
}

impl PhysicsState {
    /// `move_character_with` with `CharacterSettings::default()`.
    pub fn move_character(
        &mut self,
        entity: hecs::Entity,
        desired_translation: glam::Vec3,
    ) -> Result<CharacterMoveResult, PhysicsError> {
        self.move_character_with(entity, desired_translation, &CharacterSettings::default())
    }

    /// Resolves `entity`'s desired movement against the world using rapier's
    /// kinematic character controller (wall sliding, step handling, ground
    /// snapping), tuned by `settings` (step height and slope limits; the
    /// rest is rapier's default), then drives the entity's body to
    /// the resulting pose via `set_next_kinematic_translation` — the same
    /// mechanism `set_kinematic_translation` uses, so `physics_step`'s pose
    /// write-back needs no changes to pick it up next tick.
    ///
    /// Fails (ADR-0080) with `PHYSICS_UNKNOWN_BODY` if `entity` has no
    /// registered body, `PHYSICS_BODY_NOT_KINEMATIC` if its body isn't
    /// `kinematic_position_based`, and `PHYSICS_POSE_CONFLICT` if it was
    /// already given a translation target this tick: a second move would
    /// start from the same pose and replace the first.
    ///
    /// **Gotcha confirmed empirically (physics-substrate-plan.md Phase 7),
    /// not documented by rapier itself**: never register a kinematic
    /// character's *first* pose in exact zero-gap contact with a surface
    /// (e.g. computing a "resting height" analytically and spawning there
    /// directly). Rapier's shape-cast TOI solver is degenerate at exactly
    /// zero distance — repeatedly calling this with a small downward
    /// `desired_translation` from such a pose does *not* reliably block at
    /// the true surface; depending on the exact magnitude it can leak a
    /// small amount through every single call (slow, unbounded sinking
    /// over many ticks) or not block at all. Spawning with even a small
    /// real gap (letting the character fall and settle on its own, the
    /// normal case for anything under gravity) sidesteps this entirely —
    /// once genuinely resolved from a real approach, repeated small
    /// downward calls are blocked cleanly and the pose is stable
    /// indefinitely.
    pub fn move_character_with(
        &mut self,
        entity: hecs::Entity,
        desired_translation: glam::Vec3,
        settings: &CharacterSettings,
    ) -> Result<CharacterMoveResult, PhysicsError> {
        let (body_handle, collider_handle) = self.kinematic_body(entity)?;
        self.stage(entity, true, false)?;
        let dt = self.world.integration_parameters.dt;

        let (next_translation, move_result) = {
            let body = &self.world.bodies[body_handle];
            let collider = &self.world.colliders[collider_handle];
            let body_pos = body.position();
            // The shape is swept from where it actually is: the body's pose
            // composed with the collider's offset (ADR-0034). The result is
            // a translation, so it applies to the body unchanged.
            let shape_pos = match collider.position_wrt_parent() {
                Some(offset) => *body_pos * *offset,
                None => *body_pos,
            };
            let shape = collider.shape();

            // `exclude_sensors()` is required, not incidental:
            // `rp::QueryFilter::default()` does NOT exclude sensors (that's
            // an opt-in flag, `QueryFilterFlags::EXCLUDE_SENSORS`), so
            // without this a sensor collider (e.g. a pickup's trigger zone)
            // is treated as a solid obstacle by the shape-cast sweep below —
            // physically blocking the character from ever walking close
            // enough to actually overlap it. Sensors are a completely
            // separate, purely-informational query (`overlapping`, via
            // rapier's intersection-pair tracking in `queries.rs`), never
            // meant to obstruct movement.
            let filter = rp::QueryFilter::default()
                .exclude_rigid_body(body_handle)
                .exclude_sensors();
            let query_pipeline = self.world.query_pipeline_with_filter(filter);

            let effective = settings.controller().move_shape(
                dt,
                &query_pipeline,
                shape,
                &shape_pos,
                desired_translation,
                |_| {},
            );

            (
                body_pos.translation + effective.translation,
                CharacterMoveResult {
                    translation: effective.translation,
                    grounded: effective.grounded,
                },
            )
        };

        self.world.bodies[body_handle].set_next_kinematic_translation(next_translation);
        Ok(move_result)
    }

    /// Drives `entity`'s kinematic body toward `rotation` via rapier's own
    /// `set_next_kinematic_rotation` — rapier interpolates smoothly toward
    /// it, the same as `set_next_kinematic_translation` already does for
    /// movement. Writing the body's `Transform.rotation` does the same
    /// (ADR-0059), but not both in one tick: that fails the step with
    /// `PHYSICS_POSE_CONFLICT`. Fails like `move_character_with` for an
    /// entity without a kinematic body or a second rotation in a tick
    /// (ADR-0080).
    pub fn set_character_rotation(
        &mut self,
        entity: hecs::Entity,
        rotation: glam::Quat,
    ) -> Result<(), PhysicsError> {
        let (body_handle, _) = self.kinematic_body(entity)?;
        self.stage(entity, false, true)?;
        self.world.bodies[body_handle].set_next_kinematic_rotation(rotation);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::{BodyType, Collider, ColliderShape, RigidBody};
    use engine_core::sim::Sim;
    use engine_core::Transform;
    use glam::Vec3;

    fn spawn_floor(sim: &mut Sim) {
        sim.world.spawn((
            RigidBody {
                body_type: BodyType::Fixed,
                linear_damping: 0.0,
                angular_damping: 0.0,
            },
            Collider {
                shape: ColliderShape::Box {
                    half_extents: Vec3::new(50.0, 0.1, 50.0),
                },
                restitution: 0.0,
                friction: 0.5,
                sensor: false,
                membership: 1,
                filter: u32::MAX,
                offset: Vec3::ZERO,
            },
            Transform::from_position(Vec3::ZERO),
        ));
    }

    fn spawn_wall(sim: &mut Sim, x: f32) {
        sim.world.spawn((
            RigidBody {
                body_type: BodyType::Fixed,
                linear_damping: 0.0,
                angular_damping: 0.0,
            },
            Collider {
                shape: ColliderShape::Box {
                    half_extents: Vec3::new(0.1, 5.0, 5.0),
                },
                restitution: 0.0,
                friction: 0.5,
                sensor: false,
                membership: 1,
                filter: u32::MAX,
                offset: Vec3::ZERO,
            },
            Transform::from_position(Vec3::new(x, 0.0, 0.0)),
        ));
    }

    fn spawn_sensor_wall(sim: &mut Sim, x: f32) -> hecs::Entity {
        sim.world.spawn((
            RigidBody {
                body_type: BodyType::Fixed,
                linear_damping: 0.0,
                angular_damping: 0.0,
            },
            Collider {
                shape: ColliderShape::Box {
                    half_extents: Vec3::new(0.1, 5.0, 5.0),
                },
                restitution: 0.0,
                friction: 0.5,
                sensor: true,
                membership: 1,
                filter: u32::MAX,
                offset: Vec3::ZERO,
            },
            Transform::from_position(Vec3::new(x, 0.0, 0.0)),
        ))
    }

    fn spawn_character(sim: &mut Sim, position: Vec3) -> hecs::Entity {
        sim.world.spawn((
            RigidBody {
                body_type: BodyType::KinematicPositionBased,
                linear_damping: 0.0,
                angular_damping: 0.0,
            },
            Collider {
                shape: ColliderShape::Capsule {
                    half_height: 0.5,
                    radius: 0.3,
                },
                restitution: 0.0,
                friction: 0.5,
                sensor: false,
                membership: 1,
                filter: u32::MAX,
                offset: Vec3::ZERO,
            },
            Transform::from_position(position),
        ))
    }

    #[test]
    fn move_character_reports_grounded_and_blocks_a_move_into_a_wall() {
        let mut sim = Sim::new(0, 1.0 / 60.0);
        sim.scheduler_mut()
            .add_system("physics", crate::system::physics_step);

        spawn_floor(&mut sim);
        // Capsule half-extent along up = half_height + radius = 0.8; floor
        // top is at y=0.1, so resting center is y=0.9.
        let character = spawn_character(&mut sim, Vec3::new(0.0, 0.9, 0.0));
        spawn_wall(&mut sim, 1.5);

        sim.step().unwrap(); // registers all three bodies/colliders

        let result = sim
            .resources
            .get_mut::<PhysicsState>()
            .unwrap()
            .move_character(character, Vec3::new(10.0, 0.0, 0.0))
            .expect("expected move_character to find the registered character");

        assert!(
            result.grounded,
            "expected the character resting on the floor to report grounded"
        );
        assert!(
            result.translation.x < 5.0,
            "expected the wall to block most of a desired 10.0-unit move, got translation.x={}",
            result.translation.x
        );
        assert!(
            result.translation.x > 0.0,
            "expected the character to still move some distance toward the wall, got translation.x={}",
            result.translation.x
        );
    }

    fn move_once(sim: &mut Sim, character: hecs::Entity, desired: Vec3) -> CharacterMoveResult {
        sim.resources
            .get_mut::<PhysicsState>()
            .unwrap()
            .move_character(character, desired)
            .expect("expected move_character to find the registered character")
    }

    /// A fixed box on the floor (top y=0.1) whose top is `height` above
    /// it, with its near face at x=0.6.
    fn spawn_ledge(sim: &mut Sim, height: f32) {
        let mut ledge = Collider::new(ColliderShape::Box {
            half_extents: Vec3::new(2.0, height / 2.0, 2.0),
        });
        ledge.offset = Vec3::new(0.0, height / 2.0, 0.0);
        sim.world.spawn((
            RigidBody {
                body_type: BodyType::Fixed,
                linear_damping: 0.0,
                angular_damping: 0.0,
            },
            ledge,
            Transform::from_position(Vec3::new(2.6, 0.1, 0.0)),
        ));
    }

    /// Walks a settled character toward +X for two seconds at 1.5 m/s
    /// under `settings` and returns where it ends up.
    fn walk_at_ledge(height: f32, settings: CharacterSettings) -> Vec3 {
        let mut sim = Sim::new(0, 1.0 / 60.0);
        sim.scheduler_mut()
            .add_system("physics", crate::system::physics_step);
        spawn_floor(&mut sim);
        spawn_ledge(&mut sim, height);
        let character = spawn_character(&mut sim, Vec3::new(0.0, 1.0, 0.0));
        sim.step().unwrap();
        for _ in 0..30 {
            sim.resources
                .get_mut::<PhysicsState>()
                .unwrap()
                .move_character_with(character, Vec3::new(0.0, -0.05, 0.0), &settings)
                .unwrap();
            sim.step().unwrap();
        }
        // A grounded character asks for one tick of gravity, g·dt² down,
        // with its horizontal move. A much larger downward request cancels
        // the step: rapier takes the step height back out of what's left
        // to move vertically, so a fast fall lands it back on the floor.
        for _ in 0..120 {
            sim.resources
                .get_mut::<PhysicsState>()
                .unwrap()
                .move_character_with(character, Vec3::new(0.025, -0.0027, 0.0), &settings)
                .unwrap();
            sim.step().unwrap();
        }
        let position = sim.world.get::<&Transform>(character).unwrap().position;
        position
    }

    /// Regression test for campsite P23: a character walking on a box
    /// hundreds of metres across bobs by centimetres and stutters, because
    /// shape casts against a box that large lose precision. On a
    /// half-space it holds its height to a fraction of a millimetre and
    /// never loses speed.
    #[test]
    fn a_character_walks_smoothly_on_a_half_space() {
        let mut sim = Sim::new(0, 1.0 / 60.0);
        sim.scheduler_mut()
            .add_system("physics", crate::system::physics_step);
        sim.world.spawn((
            RigidBody {
                body_type: BodyType::Fixed,
                linear_damping: 0.0,
                angular_damping: 0.0,
            },
            Collider::new(ColliderShape::HalfSpace {}),
            Transform::default(),
        ));
        let character = spawn_character(&mut sim, Vec3::new(0.0, 1.0, 5.0));
        sim.step().unwrap();

        let (mut low, mut high, mut slow_ticks) = (f32::MAX, f32::MIN, 0);
        let mut vertical = 0.0_f32;
        let mut last = Vec3::ZERO;
        for tick in 0..400 {
            vertical -= 9.81 / 60.0;
            let result = move_once(
                &mut sim,
                character,
                Vec3::new(0.0, vertical / 60.0, 3.5 / 60.0),
            );
            if result.grounded && vertical < 0.0 {
                vertical = 0.0;
            }
            sim.step().unwrap();
            let p = sim.world.get::<&Transform>(character).unwrap().position;
            if tick > 60 {
                low = low.min(p.y);
                high = high.max(p.y);
                if (p.z - last.z) * 60.0 < 3.49 {
                    slow_ticks += 1;
                }
            }
            last = p;
        }
        assert!(high - low < 1e-3, "height wandered over {low}..{high}");
        assert_eq!(slow_ticks, 0);
    }

    #[test]
    fn default_settings_are_rapiers_defaults() {
        let ours = CharacterSettings::default().controller();
        let rapier = KinematicCharacterController::default();
        assert!(ours.autostep.is_none());
        assert_eq!(ours.max_slope_climb_angle, rapier.max_slope_climb_angle);
        assert_eq!(ours.min_slope_slide_angle, rapier.min_slope_slide_angle);
        assert_eq!(ours.snap_to_ground, rapier.snap_to_ground);
        assert_eq!(ours.offset, rapier.offset);
    }

    /// A 20 cm ledge: too tall for the capsule (radius 0.3) to ride up as
    /// a slope, so it blocks by default and is stepped onto with a 25 cm
    /// step height. A 40 cm ledge blocks either way. The capsule rests
    /// with its center 0.8 above whatever it stands on.
    #[test]
    fn step_height_steps_onto_low_ledges_only() {
        let stepping = CharacterSettings {
            step_height: Some(0.25),
            ..CharacterSettings::default()
        };

        let blocked = walk_at_ledge(0.2, CharacterSettings::default());
        assert!(
            blocked.x < 0.35 && (blocked.y - 0.9).abs() < 0.05,
            "expected the 20 cm ledge to block without stepping, got {blocked}"
        );

        let stepped = walk_at_ledge(0.2, stepping);
        assert!(
            stepped.x > 1.5 && (stepped.y - 1.1).abs() < 0.05,
            "expected to step onto the 20 cm ledge, got {stepped}"
        );

        let too_tall = walk_at_ledge(0.4, stepping);
        assert!(
            too_tall.x < 0.35 && (too_tall.y - 0.9).abs() < 0.05,
            "expected the 40 cm ledge to block a 25 cm step, got {too_tall}"
        );
    }

    #[test]
    fn move_character_is_blocked_by_an_upright_base_origin_cylinder() {
        let mut sim = Sim::new(0, 1.0 / 60.0);
        sim.scheduler_mut()
            .add_system("physics", crate::system::physics_step);
        spawn_floor(&mut sim);
        let character = spawn_character(&mut sim, Vec3::new(0.0, 0.9, 0.0));
        // A barrel: origin at its base on the floor, 2 m tall, 0.5 m radius,
        // its axis at x=2.
        let mut barrel = Collider::new(ColliderShape::Cylinder {
            half_height: 1.0,
            radius: 0.5,
        });
        barrel.offset = Vec3::new(0.0, 1.0, 0.0);
        sim.world.spawn((
            RigidBody {
                body_type: BodyType::Fixed,
                linear_damping: 0.0,
                angular_damping: 0.0,
            },
            barrel,
            Transform::from_position(Vec3::new(2.0, 0.1, 0.0)),
        ));
        sim.step().unwrap();

        let result = move_once(&mut sim, character, Vec3::new(10.0, 0.0, 0.0));

        // Contact at x = 2 - 0.5 (barrel radius) - 0.3 (capsule radius) =
        // 1.2, less rapier's small skin offset.
        assert!(
            result.translation.x > 1.0 && result.translation.x <= 1.2,
            "expected the cylinder to stop the character around x=1.2, got {}",
            result.translation
        );
    }

    #[test]
    fn an_offset_wall_blocks_where_its_offset_puts_it_not_at_its_origin() {
        let mut sim = Sim::new(0, 1.0 / 60.0);
        sim.scheduler_mut()
            .add_system("physics", crate::system::physics_step);
        spawn_floor(&mut sim);
        let character = spawn_character(&mut sim, Vec3::new(0.0, 0.9, 0.0));
        // Origin at x=10, shape pulled back to x=1.5: the same wall as
        // `spawn_wall(&mut sim, 1.5)`.
        let mut wall = Collider::new(ColliderShape::Box {
            half_extents: Vec3::new(0.1, 5.0, 5.0),
        });
        wall.offset = Vec3::new(-8.5, 0.0, 0.0);
        sim.world.spawn((
            RigidBody {
                body_type: BodyType::Fixed,
                linear_damping: 0.0,
                angular_damping: 0.0,
            },
            wall,
            Transform::from_position(Vec3::new(10.0, 0.0, 0.0)),
        ));
        sim.step().unwrap();

        let result = move_once(&mut sim, character, Vec3::new(10.0, 0.0, 0.0));

        // Wall face at 1.4, capsule radius 0.3: contact at x=1.1.
        assert!(
            result.translation.x > 0.9 && result.translation.x <= 1.1,
            "expected the offset wall to stop the character around x=1.1, got {}",
            result.translation
        );
    }

    /// The character's own collider can be offset too: an origin at the
    /// feet is swept from where the capsule actually is. Sweeping from the
    /// body's origin instead (the shape centered on the feet) would start
    /// the capsule half inside the floor.
    #[test]
    fn a_feet_origin_character_lands_on_the_floor_and_walks_into_a_wall() {
        let mut sim = Sim::new(0, 1.0 / 60.0);
        sim.scheduler_mut()
            .add_system("physics", crate::system::physics_step);
        spawn_floor(&mut sim);
        spawn_wall(&mut sim, 1.5);
        let mut capsule = Collider::new(ColliderShape::Capsule {
            half_height: 0.5,
            radius: 0.3,
        });
        capsule.offset = Vec3::new(0.0, 0.8, 0.0);
        // Feet 0.2 above the floor top (y=0.1): a real gap, per the
        // zero-gap gotcha on `move_character`.
        let character = sim.world.spawn((
            RigidBody {
                body_type: BodyType::KinematicPositionBased,
                linear_damping: 0.0,
                angular_damping: 0.0,
            },
            capsule,
            Transform::from_position(Vec3::new(0.0, 0.3, 0.0)),
        ));
        sim.step().unwrap();

        let fall = move_once(&mut sim, character, Vec3::new(0.0, -1.0, 0.0));
        assert!(
            fall.translation.y < -0.15 && fall.translation.y > -0.2,
            "expected the feet to stop on the floor top, 0.2 below, got {}",
            fall.translation
        );
        sim.step().unwrap();
        let feet = sim.world.get::<&Transform>(character).unwrap().position;
        assert!((feet.y - 0.1).abs() < 0.05, "feet at {feet}");

        let walk = move_once(&mut sim, character, Vec3::new(10.0, 0.0, 0.0));
        assert!(
            walk.translation.x > 0.9 && walk.translation.x <= 1.1,
            "expected the wall to stop the offset capsule around x=1.1, got {}",
            walk.translation
        );
    }

    /// Regression test for a real bug: `move_character`'s shape-cast used
    /// `rp::QueryFilter::default()`, which does NOT exclude sensors —
    /// `games/sandbox`'s pickups (fixed, `sensor = true`) were being
    /// treated as solid obstacles, physically blocking the player from
    /// ever walking close enough to actually trigger `overlapping()`.
    /// Confirmed via a real walk-up simulation (not the existing
    /// `games/sandbox/tests/pickup.rs`, which sidesteps this entirely by
    /// teleporting onto an already-overlapping position pre-registration).
    #[test]
    fn move_character_passes_through_a_sensor_collider_without_blocking() {
        let mut sim = Sim::new(0, 1.0 / 60.0);
        sim.scheduler_mut()
            .add_system("physics", crate::system::physics_step);

        spawn_floor(&mut sim);
        let character = spawn_character(&mut sim, Vec3::new(0.0, 0.9, 0.0));
        spawn_sensor_wall(&mut sim, 1.5);

        sim.step().unwrap(); // registers all bodies/colliders

        let result = sim
            .resources
            .get_mut::<PhysicsState>()
            .unwrap()
            .move_character(character, Vec3::new(10.0, 0.0, 0.0))
            .expect("expected move_character to find the registered character");

        assert!(
            result.translation.x > 5.0,
            "expected a sensor collider to NOT block movement, got translation.x={}",
            result.translation.x
        );
    }

    #[test]
    fn move_character_on_an_unregistered_entity_fails() {
        let mut sim = Sim::new(0, 1.0 / 60.0);
        let character = sim.world.spawn((Transform::from_position(Vec3::ZERO),));

        // No `physics_step` has run, so nothing is registered yet.
        let mut state = PhysicsState::default();
        let error = state
            .move_character(character, Vec3::new(1.0, 0.0, 0.0))
            .unwrap_err();
        assert_eq!(error.code(), "PHYSICS_UNKNOWN_BODY");
    }

    /// A second move would start from the same pose and silently replace
    /// the first (ADR-0080); a rotation alongside one move is fine.
    #[test]
    fn a_second_move_or_rotation_in_one_tick_conflicts() {
        let mut sim = Sim::new(0, 1.0 / 60.0);
        sim.scheduler_mut()
            .add_system("physics", crate::system::physics_step);
        spawn_floor(&mut sim);
        let character = spawn_character(&mut sim, Vec3::new(0.0, 0.9, 0.0));
        sim.step().unwrap();

        let state = sim.resources.get_mut::<PhysicsState>().unwrap();
        state.move_character(character, Vec3::X * 0.1).unwrap();
        state
            .set_character_rotation(character, glam::Quat::IDENTITY)
            .unwrap();
        let again = state.move_character(character, Vec3::X * 0.1).unwrap_err();
        assert_eq!(again.code(), "PHYSICS_POSE_CONFLICT");
        assert!(again.to_string().contains("second translation"), "{again}");
        let turn = state
            .set_character_rotation(character, glam::Quat::IDENTITY)
            .unwrap_err();
        assert!(turn.to_string().contains("second rotation"), "{turn}");
        // The next tick starts clean.
        sim.step().unwrap();
        let state = sim.resources.get_mut::<PhysicsState>().unwrap();
        state.move_character(character, Vec3::X * 0.1).unwrap();
    }

    #[test]
    fn set_character_rotation_drives_the_body_toward_the_target_rotation() {
        let mut sim = Sim::new(0, 1.0 / 60.0);
        sim.scheduler_mut()
            .add_system("physics", crate::system::physics_step);

        let character = spawn_character(&mut sim, Vec3::new(0.0, 5.0, 0.0));
        sim.step().unwrap(); // registers the body

        let target = glam::Quat::from_rotation_y(std::f32::consts::FRAC_PI_2);
        sim.resources
            .get_mut::<PhysicsState>()
            .unwrap()
            .set_character_rotation(character, target)
            .unwrap();

        // A kinematic body's next-frame rotation target is only actually
        // applied to its pose once `physics_step` runs again.
        sim.step().unwrap();

        let transform = sim.world.get::<&Transform>(character).unwrap();
        let facing = transform.rotation * Vec3::NEG_Z;
        let expected_facing = target * Vec3::NEG_Z;
        assert!(
            facing.dot(expected_facing) > 0.99,
            "expected the body's rotation to have reached the commanded target, got facing={facing:?}, expected={expected_facing:?}"
        );
    }

    #[test]
    fn set_character_rotation_on_an_unregistered_entity_fails() {
        let mut sim = Sim::new(0, 1.0 / 60.0);
        let character = sim.world.spawn((Transform::from_position(Vec3::ZERO),));

        let mut state = PhysicsState::default();
        let error = state.set_character_rotation(character, glam::Quat::IDENTITY);
        assert_eq!(error.unwrap_err().code(), "PHYSICS_UNKNOWN_BODY");
    }

    /// A kinematic slab 0.1 m thick and 2 m tall, standing on the floor
    /// with its centre at `x` (ADR-0059: moved by writing its `Transform`).
    fn spawn_slab(sim: &mut Sim, x: f32) -> hecs::Entity {
        let mut slab = Collider::new(ColliderShape::Box {
            half_extents: Vec3::new(0.05, 1.0, 2.0),
        });
        slab.offset = Vec3::new(0.0, 1.0, 0.0);
        sim.world.spawn((
            RigidBody {
                body_type: BodyType::KinematicPositionBased,
                linear_damping: 0.0,
                angular_damping: 0.0,
            },
            slab,
            Transform::from_position(Vec3::new(x, 0.1, 0.0)),
        ))
    }

    /// One tick as a first-person controller drives it: the character's
    /// move under a little gravity (it's never zero), the slab written
    /// `dx` along X, then physics.
    fn tick_with_slab(
        sim: &mut Sim,
        character: hecs::Entity,
        walk: Vec3,
        slab: hecs::Entity,
        dx: f32,
    ) {
        move_once(sim, character, walk + Vec3::new(0.0, -0.01, 0.0));
        sim.world.get::<&mut Transform>(slab).unwrap().position.x += dx;
        sim.step().unwrap();
    }

    fn settled_beside_a_slab(slab_x: f32) -> (Sim, hecs::Entity, hecs::Entity) {
        let mut sim = Sim::new(0, 1.0 / 60.0);
        sim.scheduler_mut()
            .add_system("physics", crate::system::physics_step);
        spawn_floor(&mut sim);
        let character = spawn_character(&mut sim, Vec3::new(0.0, 1.0, 0.0));
        let slab = spawn_slab(&mut sim, slab_x);
        sim.step().unwrap();
        for _ in 0..30 {
            tick_with_slab(&mut sim, character, Vec3::ZERO, slab, 0.0);
        }
        (sim, character, slab)
    }

    fn x_of(sim: &Sim, entity: hecs::Entity) -> f32 {
        sim.world.get::<&Transform>(entity).unwrap().position.x
    }

    #[test]
    fn a_mover_pushes_a_standing_character_ahead_of_it() {
        let (mut sim, character, slab) = settled_beside_a_slab(1.0);
        // 2 cm a tick (1.2 m/s) toward the character, then 1.5 m past it.
        for _ in 0..100 {
            tick_with_slab(&mut sim, character, Vec3::ZERO, slab, -0.02);
        }
        let (body, mover) = (x_of(&sim, character), x_of(&sim, slab));
        assert!((mover + 1.0).abs() < 1e-4, "{mover}");
        // Ahead of the slab's face by the radius, give or take a tick's move.
        let gap = (mover - 0.05) - (body + 0.3);
        assert!(
            (-0.025..0.045).contains(&gap),
            "body {body}, slab {mover}, gap {gap}"
        );
        let y = sim.world.get::<&Transform>(character).unwrap().position.y;
        assert!(
            (y - 0.9).abs() < 0.03,
            "still standing on the floor, at {y}"
        );
    }

    #[test]
    fn a_mover_cant_push_a_character_through_a_wall() {
        let (mut sim, character, slab) = settled_beside_a_slab(1.0);
        spawn_wall(&mut sim, -1.0);
        sim.step().unwrap();
        for _ in 0..150 {
            tick_with_slab(&mut sim, character, Vec3::ZERO, slab, -0.02);
        }
        // The wall's face is at -0.9; the slab has passed into the body.
        let body = x_of(&sim, character);
        assert!(body > -0.9 + 0.3 - 0.02, "pushed into the wall, at {body}");
    }

    #[test]
    fn walking_into_a_receding_mover_and_an_approaching_one_both_stop_at_its_face() {
        for dx in [0.005, -0.005] {
            let (mut sim, character, slab) = settled_beside_a_slab(1.5);
            for _ in 0..90 {
                tick_with_slab(&mut sim, character, Vec3::new(0.025, 0.0, 0.0), slab, dx);
            }
            let (body, mover) = (x_of(&sim, character), x_of(&sim, slab));
            let gap = (mover - 0.05) - (body + 0.3);
            assert!(
                (-0.03..0.045).contains(&gap),
                "dx {dx}: body {body}, slab {mover}, gap {gap}"
            );
        }
    }

    #[test]
    fn a_door_swung_into_a_standing_character_sweeps_it_aside() {
        let (mut sim, character, _) = settled_beside_a_slab(30.0);
        // A 2 m leaf hinged at x=-1, lying along +X, swung 90° about +Y in
        // a second: its face sweeps toward -Z through where the body is.
        let mut leaf = Collider::new(ColliderShape::Box {
            half_extents: Vec3::new(1.0, 1.0, 0.05),
        });
        leaf.offset = Vec3::new(1.0, 1.0, 0.0);
        let hinge = Vec3::new(-1.0, 0.1, 0.6);
        let door = sim.world.spawn((
            RigidBody {
                body_type: BodyType::KinematicPositionBased,
                linear_damping: 0.0,
                angular_damping: 0.0,
            },
            leaf,
            Transform::from_position(hinge),
        ));
        sim.step().unwrap();
        for _ in 0..60 {
            move_once(&mut sim, character, Vec3::new(0.0, -0.01, 0.0));
            let mut transform = sim.world.get::<&mut Transform>(door).unwrap();
            transform.rotation = glam::Quat::from_rotation_y(std::f32::consts::FRAC_PI_2 / 60.0)
                * transform.rotation;
            drop(transform);
            sim.step().unwrap();
        }
        let rotation = sim.world.get::<&Transform>(door).unwrap().rotation;
        let body = sim.world.get::<&Transform>(character).unwrap().position;
        let local = rotation.inverse() * (body - hinge);
        assert!(
            !(0.0..2.0).contains(&local.x) || local.z.abs() > 0.05 + 0.3 - 0.02,
            "the body ended up inside the leaf: {body}, {local} in its frame"
        );
        assert!(body.z < -0.3, "swept toward -Z, at {body}");
    }
}
