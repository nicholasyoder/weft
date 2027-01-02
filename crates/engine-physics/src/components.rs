use engine_assets::AssetHash;
use glam::Vec3;
use serde::{Deserialize, Serialize};

/// How a rigid body behaves under simulation.
///
/// `KinematicPositionBased` is driven externally: some other system or a
/// script (not physics itself) decides an entity's next pose, either by
/// writing its `Transform` (ADR-0059: a door, a curtain, a platform) or
/// through `PhysicsState` (`set_kinematic_translation`, `move_character`)
/// before "physics" runs; not both in one tick. Rapier moves the body to
/// that pose exactly over the step, pushing dynamic bodies and carrying a
/// character controller touching it — gravity/forces never touch a
/// non-dynamic body (see `RigidBody::add_force`'s dynamic-only guard) — and
/// `physics_step`'s pose write-back copies it into `Transform` every tick,
/// so other systems (camera follow, rendering, …) see the current pose.
///
/// A `Fixed` or `Dynamic` body's `Transform` is physics' own: moving one
/// after its first step fails with `PHYSICS_BODY_NOT_KINEMATIC`.
///
/// Only position-based kinematics are offered. Rapier also has a
/// velocity-based kinematic mode, but every concrete consumer here (moving
/// platforms, a character controller) wants "I decide the exact next
/// pose," not "I set a velocity and let rapier integrate it" — add
/// velocity-based kinematics if a real need shows up.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BodyType {
    Dynamic,
    Fixed,
    KinematicPositionBased,
}

/// Marks an entity as physics-simulated. Requires an accompanying
/// [`Collider`] and `engine_core::Transform` (the physics system's initial
/// pose comes from `Transform`, and — for `Dynamic` bodies — is written
/// back to it every tick).
///
/// `linear_damping`/`angular_damping` both default to `0.0` (rapier's own
/// default — a body coasts at constant velocity once moving, since a
/// rolling/sliding contact loses very little speed to simple Coulomb
/// friction). Force-driven gameplay (e.g. a player-controlled ball, see
/// `games/sandbox`) generally wants nonzero damping so releasing input
/// actually decelerates the body instead of letting it coast indefinitely —
/// that's a per-entity, scene-authored tuning choice, not an engine default,
/// since a body that's *supposed* to coast (Phase 6's falling-ball demo)
/// shouldn't quietly change behavior.
///
/// Both dampings must be finite and non-negative ([`RigidBody::validate`]):
/// a scene file fails to load otherwise (`SCENE_COMPONENT_ERROR`), and
/// `physics_step` re-checks a body built in Rust (`PHYSICS_INVALID_BODY`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "RigidBodyFields")]
pub struct RigidBody {
    pub body_type: BodyType,
    pub linear_damping: f32,
    pub angular_damping: f32,
}

/// [`RigidBody`]'s fields exactly as a scene file spells them, before
/// [`RigidBody::validate`].
#[derive(Deserialize)]
struct RigidBodyFields {
    body_type: BodyType,
    #[serde(default)]
    linear_damping: f32,
    #[serde(default)]
    angular_damping: f32,
}

impl TryFrom<RigidBodyFields> for RigidBody {
    type Error = String;

    fn try_from(f: RigidBodyFields) -> Result<Self, String> {
        let body = RigidBody {
            body_type: f.body_type,
            linear_damping: f.linear_damping,
            angular_damping: f.angular_damping,
        };
        body.validate()?;
        Ok(body)
    }
}

impl RigidBody {
    /// Checks the dampings, which rapier would take unchecked: each must be
    /// finite and non-negative. The error is a sentence naming the field.
    pub fn validate(&self) -> Result<(), String> {
        for (name, value) in [
            ("linear_damping", self.linear_damping),
            ("angular_damping", self.angular_damping),
        ] {
            if !(value.is_finite() && value >= 0.0) {
                return Err(format!(
                    "rigid body {name} must be a finite, non-negative number (got {value})"
                ));
            }
        }
        Ok(())
    }
}

/// How fast a dynamic body is going when physics takes it (ADR-0119):
/// `linear` in metres a second and `angular` in radians a second about
/// each axis, both in the world's axes. For what starts already moving: a
/// grenade, a slug, a part blown off.
///
/// Physics takes it up when it registers the body, before the body's first
/// step, and removes it, so a dump after the first tick doesn't have it.
/// Added to a body already registered, it replaces that body's velocity
/// the same way. Only a `dynamic` body can have one
/// (`PHYSICS_BODY_NOT_DYNAMIC`).
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(try_from = "InitialVelocityFields")]
pub struct InitialVelocity {
    pub linear: Vec3,
    pub angular: Vec3,
}

/// [`InitialVelocity`]'s fields as a scene file spells them, before
/// [`InitialVelocity::validate`].
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InitialVelocityFields {
    #[serde(default)]
    linear: Vec3,
    #[serde(default)]
    angular: Vec3,
}

impl TryFrom<InitialVelocityFields> for InitialVelocity {
    type Error = String;

    fn try_from(f: InitialVelocityFields) -> Result<Self, String> {
        let velocity = InitialVelocity {
            linear: f.linear,
            angular: f.angular,
        };
        velocity.validate()?;
        Ok(velocity)
    }
}

impl InitialVelocity {
    /// Moving at `linear` metres a second, not turning.
    pub fn linear(linear: Vec3) -> Self {
        Self {
            linear,
            angular: Vec3::ZERO,
        }
    }

    /// Checks that both are finite. The error names the field.
    pub fn validate(&self) -> Result<(), String> {
        for (name, value) in [("linear", self.linear), ("angular", self.angular)] {
            if !value.is_finite() {
                return Err(format!(
                    "initial velocity {name} must be three finite numbers (got {value})"
                ));
            }
        }
        Ok(())
    }
}

/// A collider's shape, in engine-native terms — never a raw rapier type in
/// a scene file (see ADR-0008). An unrecognized `kind` fails scene load
/// with a normal, structured serde/TOML error, the same as any other
/// malformed component field. `Capsule` and `Cylinder` map to rapier's
/// Y-axis-aligned `ColliderBuilder::capsule_y`/`cylinder` — the upright
/// orientation characters, barrels and fire pits all want; no separate
/// axis field, matching `Box`/`Sphere`'s own "no orientation knob"
/// simplicity. A shape lying on its side follows its entity's rotation
/// (see ADR-0034).
///
/// Every dimension is in world units (meters) and must be finite and
/// positive (`Capsule.half_height` may be `0`, which is a sphere); see
/// [`Collider::validate`]. `Transform.scale` scales no collider but a mesh.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ColliderShape {
    Box {
        half_extents: Vec3,
    },
    Sphere {
        radius: f32,
    },
    Capsule {
        half_height: f32,
        radius: f32,
    },
    /// An upright cylinder: flat caps `half_height` above and below its
    /// center, `radius` around the Y axis.
    Cylinder {
        half_height: f32,
        radius: f32,
    },
    /// Everything below the entity's local XZ plane (`kind =
    /// "half_space"`): its surface passes through the collider's position
    /// with the entity's +Y as its outward normal. Infinite, so it fits
    /// only a `Fixed` body (`physics_step` rejects any other). Use it for
    /// flat ground: a box many times larger than the character standing on
    /// it loses precision in rapier's shape casts, and the character
    /// controller jitters by centimetres on it (campsite P23).
    HalfSpace {},
    /// The entity's `Terrain` as ground (`kind = "terrain"`, ADR-0070): a
    /// heightfield from the same heightmap, `size` and `height_range`,
    /// triangulated exactly as the terrain is drawn at its finest level.
    /// The entity must have a `Terrain`, a `fixed` body and a `Transform`
    /// with a scale of 1, or the tick that registers it fails with
    /// `PHYSICS_INVALID_COLLIDER`. Its `offset` must be zero.
    Terrain {},
    /// A stored mesh's own triangles (`kind = "mesh"`, ADR-0121), for
    /// fixed geometry no simpler shape fits: a ramp, a stair, a hull to
    /// walk through. It's the surface a `MeshRef` of the same hash draws,
    /// `Transform.scale` included, and only a surface: it has no inside.
    /// It needs a `fixed` body. A mesh without a triangle to stand on is
    /// `PHYSICS_INVALID_COLLIDER` on the tick that registers it, and one
    /// that isn't in the store `ASSET_NOT_FOUND`.
    Mesh {
        mesh: AssetHash,
    },
}

impl ColliderShape {
    /// Whether this shape is unbounded, and so only valid on a `Fixed`
    /// body.
    pub fn is_infinite(&self) -> bool {
        matches!(self, ColliderShape::HalfSpace {})
    }

    /// Whether this shape is only valid on a `Fixed` body: an infinite
    /// one, a terrain's or a mesh's.
    pub fn needs_fixed_body(&self) -> bool {
        matches!(
            self,
            ColliderShape::HalfSpace {} | ColliderShape::Terrain {} | ColliderShape::Mesh { .. }
        )
    }
}

/// A rigid body's collision shape and surface properties.
///
/// Deserialized through [`ColliderFields`] so a scene file can't load an
/// invalid collider (`SCENE_COMPONENT_ERROR`), and with unknown keys
/// denied, so a misspelled `ofset` fails loudly instead of leaving the
/// collider at the origin. `physics_step` re-checks [`Collider::validate`]
/// when it registers a body, which covers colliders built in Rust
/// (`PHYSICS_INVALID_COLLIDER`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "ColliderFields")]
pub struct Collider {
    pub shape: ColliderShape,
    /// Where the shape's center sits relative to the entity's origin, in
    /// the entity's local frame: it turns with `Transform.rotation` but
    /// ignores `Transform.scale`, as every shape but a mesh does. Defaults to
    /// zero (the shape is centered on the origin). Scanned props usually
    /// have their origin at the base, so an upright collider wants
    /// `offset = [0, half_height, 0]` to stand on the ground instead of
    /// sinking halfway into it (ADR-0034).
    pub offset: Vec3,
    pub restitution: f32,
    pub friction: f32,
    /// Marks this collider a sensor ("trigger zone"): rapier reports
    /// overlaps against it (see `PhysicsState::overlapping`) but never
    /// resolves a physical collision for it — a sensor never pushes
    /// anything and nothing pushes it. Rapier itself only tracks an
    /// "intersection pair" (what `overlapping` reads) when at least one of
    /// the two colliders involved is a sensor; two non-sensor colliders
    /// always get an ordinary contact pair instead.
    pub sensor: bool,
    /// Which collision group(s) this collider is a member of — a raw
    /// bitmask (bit 0 = rapier's `Group::GROUP_1`), not a named-layer
    /// registry (see the Phase 2 design decision in
    /// docs/roadmap/physics-substrate-plan.md; ADR-0008's "never leak a
    /// raw rapier type into a scene file" rule). Defaults to `1`
    /// (`Group::GROUP_1`), matching rapier's own
    /// `InteractionGroups::default()`.
    pub membership: u32,
    /// Which collision group(s) this collider interacts with — tested
    /// bidirectionally against the *other* collider's `membership`, and
    /// vice versa (both directions must match; rapier's
    /// `InteractionTestMode::And`). Defaults to `u32::MAX` (`Group::ALL`),
    /// matching rapier's own `InteractionGroups::default()` — an untouched
    /// `Collider` interacts with everything, identical to pre-Phase-2
    /// behavior.
    pub filter: u32,
    /// Optional free-text material/surface tag (e.g. `"wood"`, `"concrete"`,
    /// `"metal"`), matching `TerrainLayer.surface` (ADR-0101). Read by
    /// `surface_of` for footsteps, impacts, and surface-aware foley.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub surface: Option<String>,
}

/// [`Collider`]'s fields exactly as a scene file spells them, before
/// [`Collider::validate`]. Every field but `shape` is optional.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ColliderFields {
    shape: ColliderShape,
    #[serde(default)]
    offset: Vec3,
    #[serde(default)]
    restitution: f32,
    #[serde(default = "default_friction")]
    friction: f32,
    #[serde(default)]
    sensor: bool,
    #[serde(default = "default_membership")]
    membership: u32,
    #[serde(default = "default_filter")]
    filter: u32,
    #[serde(default)]
    surface: Option<String>,
}

impl TryFrom<ColliderFields> for Collider {
    type Error = String;

    fn try_from(f: ColliderFields) -> Result<Self, String> {
        let collider = Collider {
            shape: f.shape,
            offset: f.offset,
            restitution: f.restitution,
            friction: f.friction,
            sensor: f.sensor,
            membership: f.membership,
            filter: f.filter,
            surface: f.surface,
        };
        collider.validate()?;
        Ok(collider)
    }
}

impl Collider {
    /// A collider with `shape` centered on its entity's origin and every
    /// other field at its scene-file default (friction 0.5, no
    /// restitution, solid, group 1, collides with everything, no surface tag).
    pub fn new(shape: ColliderShape) -> Self {
        Self {
            shape,
            offset: Vec3::ZERO,
            restitution: 0.0,
            friction: default_friction(),
            sensor: false,
            membership: default_membership(),
            filter: default_filter(),
            surface: None,
        }
    }

    /// Tags this collider with a surface material name (e.g. `"wood"`).
    pub fn with_surface(mut self, surface: impl Into<String>) -> Self {
        self.surface = Some(surface.into());
        self
    }

    /// Checks every value rapier would otherwise accept silently and then
    /// misbehave on: shape dimensions must be finite and positive
    /// (`Capsule.half_height` may be zero), `offset` finite, and
    /// `friction`/`restitution` finite and non-negative. The error is a
    /// sentence naming the field and the value it got.
    pub fn validate(&self) -> Result<(), String> {
        let positive = |name: &str, value: f32| {
            if value.is_finite() && value > 0.0 {
                Ok(())
            } else {
                Err(format!(
                    "collider {name} must be a finite, positive number of meters (got {value})"
                ))
            }
        };
        match self.shape {
            ColliderShape::Box { half_extents } => {
                if !(half_extents.is_finite() && half_extents.min_element() > 0.0) {
                    return Err(format!(
                        "box collider half_extents must be three finite, positive numbers of \
                         meters (got {:?})",
                        half_extents.to_array()
                    ));
                }
            }
            ColliderShape::Sphere { radius } => positive("radius", radius)?,
            ColliderShape::Capsule {
                half_height,
                radius,
            } => {
                positive("radius", radius)?;
                if !(half_height.is_finite() && half_height >= 0.0) {
                    return Err(format!(
                        "capsule collider half_height must be a finite, non-negative number of \
                         meters (got {half_height})"
                    ));
                }
            }
            ColliderShape::Cylinder {
                half_height,
                radius,
            } => {
                positive("half_height", half_height)?;
                positive("radius", radius)?;
            }
            ColliderShape::HalfSpace {} | ColliderShape::Mesh { .. } => {}
            ColliderShape::Terrain {} => {
                if self.offset != Vec3::ZERO {
                    return Err(format!(
                        "a terrain collider sits where its Terrain is drawn, so its offset must be zero (got {:?})",
                        self.offset.to_array()
                    ));
                }
            }
        }
        if !self.offset.is_finite() {
            return Err(format!(
                "collider offset must be three finite numbers (got {:?})",
                self.offset.to_array()
            ));
        }
        for (name, value) in [
            ("friction", self.friction),
            ("restitution", self.restitution),
        ] {
            if !(value.is_finite() && value >= 0.0) {
                return Err(format!(
                    "collider {name} must be a finite, non-negative number (got {value})"
                ));
            }
        }
        if let Some(surface) = &self.surface {
            if surface.trim().is_empty() {
                return Err("collider surface must be a non-empty name".to_string());
            }
        }
        Ok(())
    }
}

fn default_friction() -> f32 {
    0.5
}

fn default_membership() -> u32 {
    1
}

fn default_filter() -> u32 {
    u32::MAX
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collider_shape_round_trips_through_json() {
        let shape = ColliderShape::Box {
            half_extents: Vec3::new(1.0, 2.0, 3.0),
        };
        let json = serde_json::to_value(shape).unwrap();
        let back: ColliderShape = serde_json::from_value(json).unwrap();
        match back {
            ColliderShape::Box { half_extents } => {
                assert_eq!(half_extents, Vec3::new(1.0, 2.0, 3.0))
            }
            _ => panic!("expected Box"),
        }
    }

    #[test]
    fn collider_shape_capsule_round_trips_through_json() {
        let shape = ColliderShape::Capsule {
            half_height: 1.0,
            radius: 0.3,
        };
        let json = serde_json::to_value(shape).unwrap();
        let back: ColliderShape = serde_json::from_value(json).unwrap();
        match back {
            ColliderShape::Capsule {
                half_height,
                radius,
            } => {
                assert_eq!(half_height, 1.0);
                assert_eq!(radius, 0.3);
            }
            _ => panic!("expected Capsule"),
        }
    }

    fn parse(json: serde_json::Value) -> Result<Collider, String> {
        serde_json::from_value(json).map_err(|e| e.to_string())
    }

    #[test]
    fn collider_shape_cylinder_round_trips_through_json() {
        let shape = ColliderShape::Cylinder {
            half_height: 0.45,
            radius: 0.28,
        };
        let json = serde_json::to_value(shape).unwrap();
        assert_eq!(json["kind"], "cylinder");
        let back: ColliderShape = serde_json::from_value(json).unwrap();
        match back {
            ColliderShape::Cylinder {
                half_height,
                radius,
            } => {
                assert_eq!(half_height, 0.45);
                assert_eq!(radius, 0.28);
            }
            _ => panic!("expected Cylinder"),
        }
    }

    #[test]
    fn a_half_space_has_no_dimensions_and_denies_unknown_keys() {
        let collider = parse(serde_json::json!({ "shape": { "kind": "half_space" } })).unwrap();
        assert!(matches!(collider.shape, ColliderShape::HalfSpace {}));
        assert!(collider.shape.is_infinite());
        assert_eq!(
            serde_json::to_value(collider.shape).unwrap(),
            serde_json::json!({ "kind": "half_space" })
        );
        let err = parse(serde_json::json!({
            "shape": { "kind": "half_space", "normal": [0.0, 1.0, 0.0] }
        }))
        .unwrap_err();
        assert!(err.contains("normal"), "{err}");
        assert!(!ColliderShape::Sphere { radius: 1.0 }.is_infinite());
    }

    #[test]
    fn collider_offset_round_trips_and_defaults_to_zero() {
        let collider = parse(serde_json::json!({
            "shape": { "kind": "box", "half_extents": [0.5, 0.5, 0.5] },
            "offset": [0.0, 0.5, -0.25],
        }))
        .unwrap();
        assert_eq!(collider.offset, Vec3::new(0.0, 0.5, -0.25));
        let dumped = serde_json::to_value(&collider).unwrap();
        assert_eq!(dumped["offset"], serde_json::json!([0.0, 0.5, -0.25]));
        assert_eq!(parse(dumped).unwrap().offset, collider.offset);

        let centered =
            parse(serde_json::json!({ "shape": { "kind": "sphere", "radius": 0.5 } })).unwrap();
        assert_eq!(centered.offset, Vec3::ZERO);
    }

    #[test]
    fn invalid_shape_dimensions_fail_to_deserialize_naming_the_field() {
        let cases = [
            (
                serde_json::json!({ "kind": "sphere", "radius": 0.0 }),
                "radius",
            ),
            (
                serde_json::json!({ "kind": "sphere", "radius": -1.0 }),
                "radius",
            ),
            (
                serde_json::json!({ "kind": "box", "half_extents": [1.0, 0.0, 1.0] }),
                "half_extents",
            ),
            (
                serde_json::json!({ "kind": "capsule", "half_height": -0.1, "radius": 0.3 }),
                "half_height",
            ),
            (
                serde_json::json!({ "kind": "capsule", "half_height": 0.5, "radius": 0.0 }),
                "radius",
            ),
            (
                serde_json::json!({ "kind": "cylinder", "half_height": 0.0, "radius": 0.3 }),
                "half_height",
            ),
            (
                serde_json::json!({ "kind": "cylinder", "half_height": 0.5, "radius": -0.3 }),
                "radius",
            ),
        ];
        for (shape, field) in cases {
            let error = parse(serde_json::json!({ "shape": shape.clone() })).unwrap_err();
            assert!(error.contains(field), "{shape}: {error}");
        }
    }

    #[test]
    fn a_zero_height_capsule_is_a_valid_sphere() {
        let shape = serde_json::json!({ "kind": "capsule", "half_height": 0.0, "radius": 0.3 });
        assert!(parse(serde_json::json!({ "shape": shape })).is_ok());
    }

    #[test]
    fn non_finite_values_are_rejected_by_validate() {
        // JSON (and TOML-via-JSON) can't spell NaN/inf, so these come from Rust.
        let mut collider = Collider::new(ColliderShape::Sphere { radius: 0.5 });
        collider.offset = Vec3::new(0.0, f32::NAN, 0.0);
        assert!(collider.validate().unwrap_err().contains("offset"));
        collider.offset = Vec3::ZERO;
        collider.friction = f32::INFINITY;
        assert!(collider.validate().unwrap_err().contains("friction"));
        collider.friction = 0.5;
        collider.restitution = -0.1;
        assert!(collider.validate().unwrap_err().contains("restitution"));
        collider.restitution = 0.0;
        collider.shape = ColliderShape::Cylinder {
            half_height: f32::INFINITY,
            radius: 0.5,
        };
        assert!(collider.validate().unwrap_err().contains("half_height"));
    }

    #[test]
    fn unknown_collider_and_shape_keys_are_rejected() {
        let misspelled_offset = parse(serde_json::json!({
            "shape": { "kind": "sphere", "radius": 0.5 },
            "ofset": [0.0, 1.0, 0.0],
        }))
        .unwrap_err();
        assert!(misspelled_offset.contains("ofset"), "{misspelled_offset}");
        let misspelled_radius = parse(serde_json::json!({
            "shape": { "kind": "cylinder", "half_height": 0.5, "raduis": 0.3 },
        }))
        .unwrap_err();
        assert!(misspelled_radius.contains("raduis"), "{misspelled_radius}");
    }

    #[test]
    fn collider_defaults_friction_when_omitted() {
        let json = serde_json::json!({ "shape": { "kind": "sphere", "radius": 0.5 } });
        let collider: Collider = serde_json::from_value(json).unwrap();
        assert_eq!(collider.friction, 0.5);
        assert_eq!(collider.restitution, 0.0);
        assert!(!collider.sensor);
        assert_eq!(collider.membership, 1);
        assert_eq!(collider.filter, u32::MAX);
        assert_eq!(collider.offset, Vec3::ZERO);
    }

    #[test]
    fn rigid_body_dampings_must_be_finite_and_non_negative() {
        let parsed: RigidBody =
            serde_json::from_value(serde_json::json!({ "body_type": "dynamic" })).unwrap();
        assert_eq!((parsed.linear_damping, parsed.angular_damping), (0.0, 0.0));
        let err = serde_json::from_value::<RigidBody>(serde_json::json!({
            "body_type": "dynamic", "linear_damping": -1.0
        }))
        .unwrap_err()
        .to_string();
        assert!(err.contains("linear_damping"), "{err}");
        let body = RigidBody {
            body_type: BodyType::Dynamic,
            linear_damping: 0.0,
            angular_damping: f32::NAN,
        };
        assert!(body.validate().unwrap_err().contains("angular_damping"));
    }

    #[test]
    fn collider_new_matches_the_scene_file_defaults() {
        let json = serde_json::json!({ "shape": { "kind": "sphere", "radius": 0.5 } });
        let parsed: Collider = serde_json::from_value(json).unwrap();
        let built = Collider::new(ColliderShape::Sphere { radius: 0.5 });
        assert_eq!(
            serde_json::to_value(parsed).unwrap(),
            serde_json::to_value(built).unwrap()
        );
    }

    #[test]
    fn collider_surface_tag_round_trips_omits_when_none_and_rejects_empty() {
        let plain = Collider::new(ColliderShape::Sphere { radius: 0.5 });
        let plain_json = serde_json::to_value(&plain).unwrap();
        assert!(plain_json.get("surface").is_none());

        let wood = Collider::new(ColliderShape::Sphere { radius: 0.5 }).with_surface("wood");
        let wood_json = serde_json::to_value(&wood).unwrap();
        assert_eq!(wood_json["surface"], "wood");
        let back: Collider = serde_json::from_value(wood_json).unwrap();
        assert_eq!(back.surface.as_deref(), Some("wood"));

        let err = parse(serde_json::json!({
            "shape": { "kind": "sphere", "radius": 0.5 },
            "surface": "   ",
        }))
        .unwrap_err();
        assert!(err.contains("surface"), "{err}");
    }
}
