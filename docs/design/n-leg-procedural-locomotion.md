# General N-Legged Procedural Locomotion

Design for a first-class, data-driven procedural locomotion system in Weft supporting arbitrary leg counts ($N \ge 1$: bipeds/mechs, quadrupeds, hexapods, arachnids, and asymmetric/crippled rigs). Built to serve ground-based robotic enemies in *Apex Lost* (starting with a heavy armored quadruped bruiser and a light Spot-style tactical scout) without game-side hacks, while staying completely general for any future game or morphology.

---

## 1. Codebase Audit: What Weft Already Has vs. Engine Gaps

Auditing Weft's workspace crates (`engine-core`, `engine-types`, `engine-assets`, `engine-physics`, `engine-anim`, `engine-controller`, `engine-render`, `engine-scene`, `engine-cli`) and *Apex Lost* (`/workspaces/apex-lost`) shows a strong foundation alongside six concrete engine gaps.

### Existing Capabilities We Can Build On

| Area | Existing Weft Surface | Relevance to N-Legged Locomotion |
|---|---|---|
| **Skeleton & Skinning** | `engine-assets::skeleton::{Skeleton, Joint, Trs}` (root-first order, `weftskl2` named joints via ADR-0098, `joint_named()`), `SkinData` (`u16` joints, 4 weights/vert), `engine-types::JointPalette` | GPU skinning uses an unbounded `storage` buffer (`var<storage, read> joint_matrices: array<mat4x4<f32>>`) across main, shadow, and cutout passes with per-joint `SkinBounds` culling. No 64/128-bone uniform cap. |
| **Multi-Part Posing & Attachments** | `PosedBy` (ADR-0087), `AttachedTo` (ADR-0098), `ChildOf` (ADR-0125) | `PosedBy` shares one `JointPalette` across multi-mesh/multi-material characters. `ChildOf` propagates world `Transform`s automatically after every system, moves kinematic child bodies in the same physics step (`lead_children`), and auto-excludes children in `QueryFilter::exclude` and `move_character`. |
| **Existing Animation & Foot IK** | `engine-anim`: `Animator`, `StateMachine`, `AnimationLayer` (`Replace`/`Additive` + subtree mask), `FootIk` (ADR-0095), `AnimCache` | `FootIk` already proves deterministic inside-`animation_step` terrain probing (3-point sphere casts), reach-ceiling pelvis clamping, bit-identical idle settling (ADR-0092), and zero extra `[[system]]` boilerplate. |
| **Physics Queries & Ground** | `engine-physics`: `PhysicsState::{cast_shape_filtered, cast_ray_filtered, move_character}`, `QueryFilter { mask, membership, sensors, exclude }`, `CharacterSettings` (ADR-0094/0131), `surface_of`, `ground_at` | Corner-safe stair stepping (`try_step_up`), collision-group filtering (critical for *Apex Lost* where `WORLD=1`, `PLAYER=2`, `ARMOR=4`, `WEAK_POINT=8`, `DEBRIS=16`, `WIRE=64`), and unified surface resolution across both `Collider.surface` tags (town concrete/metal/asphalt) and painted `Terrain` layers. |
| **Spatial Footstep Audio** | `engine-anim::Footsteps` (ADR-0101), `engine-types::SoundEventQueue` | Surface-aware random non-repeating clip selection, speed-mapped volume/pitch, deterministic sim RNG, offline `engine mix` + live `play`. |
| **Headless Video Verification** | `engine render --to out.mp4 --ticks N --every K` (ADR-0129) | Single-sim, single-GPU-context sequence rendering via `ffmpeg` (`libx264`). Local workstation has Quadro RTX 5000 + `/usr/bin/ffmpeg`. |

### Engine Gaps That Must Be Addressed

1. **No Clip-Free / Procedural-Only Skeleton Posing:**
   - `AnimatorFields::try_from` (`crates/engine-anim/src/components.rs`) rejects `clips.is_empty()`.
   - `engine-cli/src/import/fragment.rs` (`animated()`) omits `Animator` when a skinned glTF has 0 animations, even though `skeleton_hash` and `skin_hash` are imported and stored.
   - Procedural robots exported with a skeleton and skin weights but **zero** authored clips currently cannot run through `animation_step` without a dummy clip workaround.
2. **No 3-DOF Abduction/Yaw or Multi-Bone IK (`FootIk` is strictly clip-corrective 2-bone):**
   - `FootIk` (`crates/engine-anim/src/foot_ik.rs`) hardcodes `MAX_LEGS = 8`, takes raw `u16` indices (no joint names), requires direct `parent(knee) == hip` and `parent(ankle) == knee`, has no explicit pole vector (falling back to `+Z`, which flips backward-bending Spot knees and outward-splayed hexapods), has no soft anti-hyperextension clamping, applies vertical-only pelvis shift (no pitch/roll/recoil), and uses unfiltered `cast_shape` (no `QueryFilter::mask`).
   - Crucially, robotics legs like Spot and the parallel *Apex Lost* quadrupeds have a **4-joint chain** `hip_* -> upper_* -> lower_* -> foot_*` (abduction/yaw actuator + 2-bone planar leg).
3. **No Procedural Gait, Stepping, Body Suspension, or Leg-Damage State:**
   - Weft has no procedural footstep planner, velocity/angular lead prediction, support-polygon constraints, stair-clearing swing arcs, spring-damper chassis suspension, or disabled-leg limping/collapse.
4. **No Procedural Joint Overrides (Aiming / Head-Tracking / Recoil):**
   - `AnimationLayer` only accepts authored `AnimationClip`s. There is no first-class way for AI/gameplay systems to drive procedural head look-at, turret yaw/pitch, or weapon recoil over a skeleton pose.
5. **`AttachedTo` Excludes `RigidBody` / `Collider` (ADR-0098):**
   - `crates/engine-cli/src/registry.rs` forbids `AttachedTo` alongside `RigidBody`/`Collider` because `animation_step` runs after `physics_step`.
   - *Apex Lost*'s limb-targeting combat relies on query-only kinematic hitboxes (`RigidBody { body_type = "kinematic_position_based" }`, `Collider { membership = ARMOR | WEAK_POINT, filter = 0 }`, matching `scenes/drones.toml`) following moving legs, joints, and heads. ADR-0098 explicitly noted *"Revisit when: Something attached needs to collide, or to be let go into physics."*
6. **`Footsteps` Only Listens to Clip `AnimationEvents`:**
   - `footsteps_step` reads `AnimationEvents::fired` (clip timestamps) and requires `Animator` with clips. Procedural stepping needs first-class per-foot touchdown/liftoff events that both `Footsteps` and game VFX systems can consume.

---

## 2. Crate Placement & ECS / API Boundary

### Crate Placement: Inside `engine-anim` (No New Workspace Crate Needed)

`engine-anim` already has the exact dependency set required (`engine-core`, `engine-assets`, `engine-physics`, `hecs`, `glam`, `serde`, `rand`). Putting the IK solvers and procedural locomotion engine inside `engine-anim` mirrors ADR-0095's rationale for `FootIk`:

- **Single shared `model_matrices` pass:** Base clips (or rest pose), clip layers, procedural body suspension, N-leg IK, procedural joint overrides, `AttachedTo`, `with_inverse_binds`, `JointPalette`, and `PosedBy` execute in one deterministic pipeline per tick without lossy inverse-bind round-trips.
- **Zero extra `[[system]]` boilerplate:** Scenes that already list `"animation"` (and optionally `"footsteps"`) get procedural locomotion automatically.
- **Clean internal module layout:**
  ```
  crates/engine-anim/src/
    ik/
      mod.rs            # JointChain, IkLimits, SoftClamp, PoleConfig
      two_bone.rs       # Analytical 2-bone IK (shared by FootIk & LeggedLocomotion)
      abduct_two_bone.rs# Closed-form 1-DOF hip abduction/yaw + 2-bone planar IK
      fabrik.rs         # Constrained pole-guided FABRIK for 3+ bone chains
    locomotion/
      mod.rs            # Public exports & validation
      rig.rs            # LeggedLocomotion component, LegDef, LegChain, RigBackend
      gait.rs           # GaitDef, presets (2/4/6/8-leg), phase scheduler, support checks
      step.rs           # Raibert lead prediction, swing-arc trajectories, stair clearance
      suspension.rs     # Spring-damper height/pitch/roll, banking, landing, recoil
      damage.rs         # LegHealth/LegState (Healthy/Damaged/Disabled), limp, collapse
      events.rs         # LocomotionEvents, FootEvent, FootEventKind
      command.rs        # LocomotionCommand (velocity, yaw_rate, crouch, airborne, impulses)
      solver.rs         # Tick driver for both Skinned and ArticulatedNodes backends
    overrides.rs        # JointOverrides component (procedural head aim, turret, recoil)
  ```

### Clean Game Opt-In & Tick Lifecycle

Games never hack transforms or re-implement IK. A game AI system (e.g., *Apex Lost*'s `robots` system) or player controller simply:
1. Moves the robot's kinematic chassis body via `physics.move_character(chassis, desired_delta)` (reusing Rapier + `CharacterSettings` for walls, slopes, and stairs).
2. Writes intent to `LocomotionCommand` on the robot entity (or lets `LeggedLocomotion` infer velocity and yaw rate directly from `Transform` deltas if no `LocomotionCommand` is present!).
3. Optionally calls `locomotion.apply_impulse(world_impulse, local_hit_point)` on bullet impact, or mutates `locomotion.set_leg_state("fl", LegState::Disabled { ... })` when a limb is destroyed.
4. Optionally writes world-space look/aim targets to `JointOverrides` (e.g., aiming `head` at the player).

```
Tick Order:
  [tick_start] physics_sync (registers new bodies)
  1. game_ai / controller  ──► moves chassis via move_character; writes LocomotionCommand / JointOverrides
  2. physics               ──► resolves chassis collisions, stairs, slopes, dynamic debris
  3. animation             ──► unified pose pipeline:
                                 (a) Base pose (Animator clips/StateMachine OR Skeleton rest pose)
                                 (b) AnimationLayers (Replace / Additive)
                                 (c) LeggedLocomotion (ground probes → gait → suspension → N-leg IK)
                                 (d) JointOverrides (head-tracking / turret aim / recoil)
                                 (e) AttachedTo propagation (lights, particles, kinematic hitboxes)
                                 (f) JointPalette + PosedBy (or ChildOf.offset for ArticulatedNodes)
                                 (g) LocomotionEvents written (Touchdown / Liftoff / Collapsed)
     [post-system] place_children (auto-run by Scheduler)
  4. footsteps             ──► consumes AnimationEvents AND LocomotionEvents → SoundEventQueue
  5. game_vfx              ──► reads LocomotionEvents (dust bursts, sparks, heavy-step screen shake)
  6. audio / particles     ──► plays spatial sounds & particles
```

### Component Registration & Validation Rules (`engine-cli::registry`)

- Register `LeggedLocomotion`, `LocomotionCommand`, `LocomotionEvents`, `JointOverrides`.
- `registry.require("LeggedLocomotion", &["Transform"])`.
- `registry.exclude("LeggedLocomotion", &["FootIk", "PosedBy", "Scatter", "ViewModel"])`.
- **Clip-less `Animator` support:** Allow `Animator` with `clips: {}` and `clip: None` (default when `clips` is empty). When `clip` is `None`, `animation_step` initializes `model_matrices` from `sampling::rest_model_poses(&skeleton)`. Existing scenes with non-empty `clips` validate identically to today; `engine import` emits `[...Animator] skeleton = "<hash>"` even when a skinned glTF has 0 clips.

---

## 3. Data-Driven N-Leg Rig Definition (`LeggedLocomotion` / `LegDef`)

Designed for arbitrary $N \ge 1$ legs with zero hardcoded leg counts or morphology assumptions.

### Core Schema

```rust
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LeggedLocomotion {
    /// Body/chassis joint driven by suspension (height, pitch, roll, recoil).
    /// Must be an ancestor of every leg's root joint (e.g. "chassis" or "pelvis").
    pub chassis: JointRef,
    /// Arbitrary list of legs (N >= 1).
    pub legs: Vec<LegDef>,
    /// Skinned skeleton (default, uses Animator's skeleton) or ChildOf entity tree.
    #[serde(default)]
    pub backend: RigBackend,
    /// Model forward direction in rest pose ("+z" glTF default, or "-z").
    #[serde(default)]
    pub model_forward: ModelForward,
    /// Optional carrying physics body entity name to exclude from ground probes
    /// (same semantics as FootIk.body). Defaults to self if self has a body.
    #[serde(default)]
    pub body: Option<String>,
    /// Physics collision-group bitmask for walkable ground probes (QueryFilter::mask).
    /// Default u32::MAX; Apex Lost sets WORLD (1) or SOLID (65).
    #[serde(default = "default_ground_mask")]
    pub ground_mask: u32,
    /// Gait schedule (explicit list or named preset: "biped", "quadruped_spot",
    /// "quadruped_mammal", "hexapod", "arachnid").
    pub gaits: GaitSchedule,
    /// Body suspension spring-damper tuning.
    #[serde(default)]
    pub suspension: SuspensionConfig,
    /// Ground probing & stair/slope clearance parameters.
    #[serde(default)]
    pub grounding: GroundingConfig,
    /// Minimum healthy legs before entering Collapsed state (default: auto by N).
    #[serde(default)]
    pub min_viable_legs: Option<usize>,

    // --- Runtime deterministic state (serialized in inspect dumps) ---
    #[serde(default)]
    pub runtime: LocomotionRuntime,
}
```

### Joint References & Per-Leg Chain Definitions

```rust
/// Identifies a skeleton joint by name (preferred, ADR-0098) or root-first index,
/// or a ChildOf part name when using RigBackend::ArticulatedNodes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum JointRef {
    Name(String),
    Index(u16),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LegDef {
    /// Stable leg identifier ("fl", "fr", "bl", "br", "mid_l", ...).
    /// Used in gait phase overrides, damage API, and LocomotionEvents.
    pub id: String,
    /// Kinematic chain topology for this leg.
    pub chain: LegChain,
    /// Preferred knee/elbow bend direction in chassis-local space (unit vector).
    /// Optional if the rest pose has a clear non-colinear bend (>= 2 deg);
    /// required if rest pose is straight.
    /// Examples (assuming -Z forward, +Y up, +X right):
    ///   - Humanoid knee forward:          [0, 0, -1]
    ///   - Spot / bird-mech knee backward: [0, 0, +1]
    ///   - Splayed hexapod / arachnid:     [0, +1, 0] (arch upward)
    #[serde(default)]
    pub pole: Option<Vec3>,
    /// Neutral stance foot offset in chassis-local XZ (metres).
    /// Extracted automatically from rest pose if omitted; override to widen/narrow stance.
    #[serde(default)]
    pub home_offset: Option<Vec2>,
    /// Vertical distance from foot joint down to bottom of foot pad (metres).
    /// Extracted from rest pose foot.y if omitted.
    #[serde(default)]
    pub sole_offset: Option<f32>,
    /// Joint angle limits and soft reach clamping.
    #[serde(default)]
    pub limits: LegLimits,
    /// Initial/current combat health state (default Healthy).
    #[serde(default)]
    pub state: LegState,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LegChain {
    /// Classic 2-bone chain: 3-DOF ball hip + 1-DOF knee hinge.
    TwoBone {
        upper: JointRef,
        lower: JointRef,
        foot: JointRef,
        #[serde(default)]
        toe: Option<JointRef>,
    },
    /// Robotics 3-DOF leg: 1-DOF hip abduction/yaw actuator + 2-bone planar leg.
    /// Matches Spot-style quadrupeds (hip_axis = forward roll), hexapods/arachnids
    /// (hip_axis = up yaw), and the Apex Lost quadruped rig (hip_* -> upper_* -> lower_* -> foot_*).
    AbductTwoBone {
        hip: JointRef,
        /// Actuator hinge axis in hip-local space (e.g. [0, 0, 1] roll or [0, 1, 0] yaw).
        hip_axis: Vec3,
        upper: JointRef,
        lower: JointRef,
        foot: JointRef,
        #[serde(default)]
        toe: Option<JointRef>,
    },
    /// Generalized K-segment chain (K >= 2): 3-bone digitigrade, 4-segment arachnid, etc.
    MultiBone {
        joints: Vec<MultiBoneJoint>,
        foot: JointRef,
        #[serde(default)]
        toe: Option<JointRef>,
    },
}
```

### Dual Rig Backend: Skinned Skeletons vs. Articulated `ChildOf` Hierarchies

| Mode | How Posing Works | Best Used For |
|---|---|---|
| **`RigBackend::Skinned` (Primary)** | Mutates `model_matrices` directly inside `animation_step` before `with_inverse_binds` and `PosedBy`. Rigid mechanical parts are authored with weight `1.0` to a single bone (zero mesh deformation). | Primary visual rendering for all robots: minimal entity count, single GPU skinning & shadow path, automatic skinned LODs (ADR-0102) & per-joint culling bounds, and seamless composition with authored clips/layers. |
| **`RigBackend::ArticulatedNodes`** | Each `JointRef::Name` names a `ChildOf` entity (`<root>/chassis`, `<root>/hip_fl`, `<root>/upper_fl`, ...). Solver writes local rotations to `ChildOf.offset.rotation`; `Scheduler` immediately propagates world `Transform`s via `place_children`. | Modular/kit-assembled robots built from separate unskinned rigid meshes, or rapid test harnesses constructed purely from primitives without Blender skinning. |
| **Hybrid (Recommended for *Apex Lost*)** | Visual mesh is **`Skinned`**, while shootable armor/weak-point hitboxes (`Collider { membership = WEAK_POINT | ARMOR, filter = 0 }`) attach to `head`, `upper_*`, `lower_*` via upgraded `AttachedTo`. When a leg breaks (`Disabled { mode: Detached }`), its bone scales to `0` and the game spawns a `Dynamic` debris prefab at the joint's last world `Transform`. | Combines crisp single-skeleton rendering with per-limb weak-point raycast hit detection and physical limb destruction. |

### Rest-Pose Extraction & Validation

On the first tick (cached per skeleton hash in `AnimCache`), the solver extracts from `rest_model_poses` (or initial `ChildOf` offsets):
- Segment lengths $L_1, L_2, \dots$ and hip-to-upper lateral abduction offset $\vec{o}_{\text{hip}}$.
- Neutral foot home position $\text{home}_i$ in chassis space and `sole_offset`.
- Default bend plane normal if `pole` is omitted.
- **Strict startup validation** (structured `LOCOMOTION_INVALID_RIG` / `LOCOMOTION_UNKNOWN_JOINT` errors): verifies every joint exists, `chassis` is an ancestor of every leg root, parent-child chain links are valid (allowing optional non-deforming intermediate joints for `MultiBone`), segment lengths $> 10^{-4}\text{ m}$, distinct foot joints, and non-zero pole direction.

---

## 4. Inverse Kinematics (IK) Solver (`crates/engine-anim/src/ik/`)

All solvers operate in **model space** (deterministic, zero heap allocations per tick) and apply rigid subtree rotations so descendant joints (toes, hydraulic pistons, attached sensors) move cleanly.

### 4.1 Soft Anti-Hyperextension Reach Clamping

Hard-clamping leg extension at `0.999 * (L1 + L2)` produces a visible "knee snap" whenever the hip pulls away from a planted foot. Instead, given max geometric reach $L_{\max} = (L_1 + L_2) \cdot r_{\max}$ (default $r_{\max} = 0.995$) and soft-clamp onset $L_{\text{soft}} = L_{\max} \cdot r_{\text{soft}}$ (default $r_{\text{soft}} = 0.92$):

$$d_{\text{eff}} = \begin{cases} d & d \le L_{\text{soft}} \\ L_{\text{soft}} + (L_{\max} - L_{\text{soft}}) \tanh\!\left(\dfrac{d - L_{\text{soft}}}{L_{\max} - L_{\text{soft}}}\right) & d > L_{\text{soft}} \end{cases}$$

$d_{\text{eff}}$ is $C^1$-continuous, strictly bounded below $L_{\max}$, and keeps a realistic hydraulic cushion on heavy legs. Minimum reach is clamped to $d_{\min} = \max(|L_1 - L_2| + \epsilon, \sqrt{L_1^2 + L_2^2 - 2 L_1 L_2 \cos\theta_{\text{knee,min}}})$.

### 4.2 Analytical 2-Bone IK (`solve_two_bone`)

Upgrades `foot_ik.rs`'s law-of-cosines solver:
1. Compute $\vec{v} = T_{\text{foot}} - P_{\text{upper}}$, clamp distance via soft reach clamp to $c = d_{\text{eff}}$.
2. Project the explicit (or rest-extracted) pole vector $\vec{p}$ orthogonal to $\hat{v} = \vec{v}/\|\vec{v}\|$ to get bend direction $\hat{b}$.
3. Solve knee position in the $(\hat{v}, \hat{b})$ plane:
   $$x = \frac{L_1^2 + c^2 - L_2^2}{2c}, \qquad y = \sqrt{\max(0, L_1^2 - x^2)}, \qquad P_{\text{knee}}' = P_{\text{upper}} + x\hat{v} + y\hat{b}$$
4. Rotate `upper` subtree so `lower` lands on $P_{\text{knee}}'$ **and twist-align** `upper` so its local bend-plane normal matches $\hat{v} \times \hat{b}$ (preventing femur twist accumulation across frames).
5. Rotate `lower` subtree so `foot` lands on $P_{\text{upper}} + c\hat{v}$.

### 4.3 Closed-Form Abduction/Yaw + 2-Bone IK (`solve_abduct_two_bone`)

Handles Spot-style hip-roll abduction, hexapod/arachnid coxa yaw, and the *Apex Lost* `hip_* -> upper_* -> lower_* -> foot_*` rig in closed form:

1. Transform foot target $T$ into the `hip` joint's parent-aligned rest frame (origin at $P_{\text{hip}}$, actuator axis $\hat{u}$).
2. Let $\vec{o} = P_{\text{upper,rest}} - P_{\text{hip,rest}}$ be the fixed hip-to-upper offset, with component $o_{\text{lat}}$ perpendicular to the leg's swing plane (e.g., Spot's lateral hip-roll spacing).
3. Project $\vec{w} = T - P_{\text{hip}}$ onto the plane orthogonal to $\hat{u}$: $\vec{w}_\perp = \vec{w} - (\vec{w}\cdot\hat{u})\hat{u}$.
4. Compute exact actuator angle $\theta_{\text{hip}}$ so the rotated leg swing plane passes through $T$:
   $$\theta_{\text{hip}} = \operatorname{atan2}(w_{\perp,y}, w_{\perp,x}) - \arcsin\!\left(\operatorname{clamp}\!\left(\frac{o_{\text{lat}}}{\|\vec{w}_\perp\|}, -1, 1\right)\right)$$
   (When $o_{\text{lat}} = 0$, this reduces cleanly to $\operatorname{atan2}(w_{\perp,y}, w_{\perp,x})$.)
5. Clamp $\theta_{\text{hip}} \in [\text{hip\_min}, \text{hip\_max}]$ and rotate the `hip` subtree about $\hat{u}$ by $\theta_{\text{hip}}$.
6. Transform `pole` by the same $\theta_{\text{hip}}$ rotation and invoke `solve_two_bone` on `upper -> lower -> foot`.

### 4.4 Generalized Multi-Bone IK (`solve_fabrik_constrained`)

For `LegChain::MultiBone` (3-bone digitigrade legs, 4+ segment arachnid legs):
- Pole-projected FABRIK with fixed iteration budget (default 6 iterations, early-out at $< 10^{-4}\text{ m}$ error).
- Each iteration runs a backward pass (from soft-clamped $T$ to root) and forward pass (from root to tip), projecting intermediate joints onto per-joint hinge planes / cone limits and applying a gentle pole-plane bias so chains never fold laterally.
- Reconstructs exact parent-to-child joint rotations from solved joint positions in a single root-down pass.

### 4.5 Foot Ground-Normal Alignment

After limb positioning, compute the shortest-arc slope rotation $q_{\text{slope}}$ from model-up to probed ground normal $\hat{n}$ (clamped to `max_foot_angle`). Blend `Quat::IDENTITY.slerp(q_slope, plant_weight)` where `plant_weight` is `1.0` during stance and smoothsteps to `0.0` during swing (plus optional slight toe-off/heel-strike pitch driven by swing phase). Apply rigidly to `foot` (and `toe` descendants).

---

## 5. General N-Legged Gait & Stepping System

We use a **Hybrid Phase-Guided + Error-Driven Stepping Controller**: phase schedules produce authentic, recognizable gaits (walk, trot, gallop, tripod, wave), while velocity lead, error thresholds, and support constraints keep footfalls reactive on turns, stairs, and sudden stops.

### 5.1 Data-Driven Gait Profiles & Built-In Presets

A `GaitDef` works for **any** leg count $N$:
- `name: String` (e.g., `"walk"`, `"trot"`, `"gallop"`)
- `speed_range: [f32; 2]` (m/s, with `transition_hysteresis` e.g. `0.25 m/s` to prevent chatter)
- `duty_factor: f32` $\in (0.15, 0.95)$ — fraction of cycle spent grounded ($< 0.5$ enables aerial/gallop flight phase)
- `cycle_freq_range: [f32; 2]` (Hz, scaled smoothly with ground speed / stride length)
- `phase_offsets: Vec<f32>` (length $N$, values in $[0, 1)$)
- `step_height: f32`, `lead_gain: f32`, `min_grounded: usize`
- `body_bob: f32`, `body_pitch_amp: f32`, `body_roll_amp: f32`

**Built-in presets** (selected by name or customized per robot):

| Preset | $N$ | Mode | `duty_factor` | `phase_offsets` | `min_grounded` |
|---|---|---|---|---|---|
| `biped` | 2 | Walk / Run | `0.62` / `0.38` | `[0.0, 0.5]` | `1` / `0` |
| `quadruped_spot` | 4 | Slow Walk (lateral) | `0.75` | `[fl: 0.0, br: 0.25, fr: 0.5, bl: 0.75]` | `3` |
| `quadruped_spot` | 4 | Trot / Cruise (diagonal) | `0.55` | `[fl: 0.0, br: 0.0, fr: 0.5, bl: 0.5]` | `2` |
| `quadruped_spot` | 4 | Bound / Rotary Gallop | `0.36` | `[fl: 0.0, fr: 0.12, br: 0.55, bl: 0.67]` | `0` |
| `hexapod` | 6 | Wave (heavy crawl) | `0.83` | `[0.0, 0.17, 0.33, 0.50, 0.67, 0.83]` | `5` |
| `hexapod` | 6 | Alternating Tripod | `0.55` | `[0.0, 0.5, 0.0, 0.5, 0.0, 0.5]` | `3` |
| `arachnid` | 8 | Tetrapod | `0.55` | `[0.0, 0.5, 0.5, 0.0, 0.0, 0.5, 0.5, 0.0]` | `4` |

**Smooth Gait Transitions:** When effective speed $v_{\text{eff}} = \|\vec{v}\| + |\omega_y| \cdot R_{\text{stance}}$ crosses a gait threshold (beyond hysteresis), `duty_factor`, `step_height`, `body_bob`, and circular `phase_offsets` interpolate over `blend_time` (~0.3 s). Legs currently mid-swing finish their step cleanly before adopting the new timing.

### 5.2 Unified Velocity + Angular-Velocity Foot Target Prediction

For each leg $i$, let $H_i^{\text{xz}} = P_{\text{chassis}}^{\text{xz}} + R_{\text{yaw}} \cdot \text{home}_i$ be its neutral stance spot. Accounting for both linear velocity $\vec{v}$ and chassis yaw angular velocity $\omega_y$:

$$\vec{v}_i = \vec{v} + (0, \omega_y, 0) \times (R_{\text{yaw}} \cdot \text{home}_i)$$
$$T_i^{\text{xz}} = H_i^{\text{xz}} + \vec{v}_i \cdot \left(\frac{T_{\text{stance}}}{2} \cdot \text{lead\_gain}\right) + \vec{a} \cdot k_{\text{accel}}$$

$T_i^{\text{xz}}$ is clamped to the leg's horizontal reach radius around the hip, then projected vertically onto the physics world via a filtered sphere cast. This single formulation handles **forward walking, reverse backing, lateral strafing, curved sprints, and turning-in-place ($\vec{v} = 0, \omega_y \neq 0$)** with zero special cases.

### 5.3 Step Triggering, Hysteresis & Support-Polygon Safety

A grounded healthy leg $i$ requests liftoff when **any** of three conditions hold:
1. **Scheduled gait step:** Its phase $p_i = (\phi - \text{phase\_offset}_i) \bmod 1$ enters the swing window $[0, 1 - \text{duty\_factor})$ **and** foot error $\|F_i^{\text{xz}} - T_i^{\text{xz}}\| > \epsilon_{\text{step}}$ (or yaw error $> \theta_{\text{step}}$).
2. **Idle / Turn-in-place settle:** Chassis speed $< v_{\text{idle}}$ and $\|F_i^{\text{xz}} - H_i^{\text{xz}}\| > \epsilon_{\text{settle}}$.
3. **Emergency workspace clamp:** $\|F_i^{\text{xz}} - H_i^{\text{xz}}\| > d_{\text{emergency}}$ (e.g., sudden knockback or sharp turn), preventing leg over-stretch.

**Permission gate before liftoff:**
- `grounded_healthy_count - 1 >= active_min_grounded` (except emergency clamp when `grounded_healthy_count > 1`).
- **Support-polygon check (static/walk gaits where `duty_factor >= 0.6` and $N_{\text{active}} \ge 3$):** Verify that the remaining grounded feet's 2D convex hull (or centroid distance to chassis CoM projection) retains stability margin $m_{\text{support}}$; if not, defer liftoff until a contralateral leg touches down.

### 5.4 Obstacle-Clearance Swing-Arc Trajectory

During a swing of duration $T_{\text{swing}} = (1 - \text{duty\_factor}) / f_{\text{cycle}}$ (normalized $u \in [0, 1]$):
- **Target tracking:** Re-probe $P_{\text{end}}$ during $u \in [0, 0.6]$ so rapid turns and stair approaches stay accurate; lock $P_{\text{end}}$ for $u \in (0.6, 1.0]$ for a crisp, jitter-free plant.
- **Horizontal interpolation:** Minimum-jerk quintic $s(u) = 10u^3 - 15u^4 + 6u^5$ (zero start/end velocity and acceleration).
- **Vertical clearance arc:** Probe midpoint obstacle height $y_{\text{mid}}$ between $P_{\text{start}}$ and $P_{\text{end}}$ (1 cheap filtered cast at liftoff):
  $$y_{\text{apex}} = \max(P_{\text{start}}.y, P_{\text{end}}.y, y_{\text{mid}}) + h_{\text{step}}$$
  $$y(u) = \operatorname{lerp}(P_{\text{start}}.y, P_{\text{end}}.y, s(u)) + (y_{\text{apex}} - \operatorname{lerp}(P_{\text{start}}.y, P_{\text{end}}.y, 0.5)) \cdot \sin(\pi u)^{1.2}$$
  Feet cleanly vault over stair risers, curbs, and rubble rather than clipping through them.

### 5.5 Jump & Landing Compression

- When `command.airborne` is true (or all leg probes miss beyond `airborne_gap`):
  - Active swings cancel smoothly; legs retract toward `home_offset + air_tuck_offset`.
  - Track downward speed $v_{\text{fall}}$.
- On landing transition:
  - Inject downward velocity impulse $-\text{clamp}(|v_{\text{fall}}| \cdot k_{\text{land}}, 0, v_{\max})$ into the body suspension vertical spring.
  - Snap feet onto probed landing targets and emit `FootEventKind::Touchdown` with full `impact_speed`.

### 5.6 Damaged / Disabled Leg Handling (Combat Limb Targeting)

Each leg carries runtime state:
```rust
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LegState {
    #[default]
    Healthy,
    /// Crippled actuator: slower swing, reduced lift, stiffer/limping cadence.
    Damaged { speed_scale: f32, stiffness: f32 },
    /// Non-load-bearing leg: excluded from support polygon & stepping.
    Disabled { mode: DisabledLegMode },
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DisabledLegMode {
    #[default]
    Fold,     // Tucks broken leg up toward hip
    Drag,     // Trails behind hip near ground with low stiffness
    Detached, // Scales leg subtree to Vec3::ZERO (game spawns Dynamic debris copy)
}
```
When legs are damaged or disabled:
1. **Dynamic Gait Adaptation:** Active healthy legs $N_{\text{active}}$ automatically lower `min_grounded` to $\min(\text{min\_grounded}, N_{\text{active}} - 1)$ so the robot keeps moving on remaining legs, while capping `recommended_speed_scale` (exposed to AI) proportionally to $N_{\text{active}} / N$.
2. **Asymmetric Limp & Body Sag:** Missing legs shift the suspension equilibrium pitch/roll toward the unsupported corner (scaled by `limp_sag_angle`) and drop `ride_height` slightly; remaining legs on the damaged side shorten their stance duration, producing a visibly uneven mechanical limp.
3. **Collapse Transition:** Expose `runtime.stability: StabilityStatus` (`Stable | Limping | Collapsed`). Trigger `Collapsed` when $N_{\text{active}} < \text{min\_viable\_legs}$ (default: `< 2` for $N \le 4$, `< 3` for $N \ge 5$) or when remaining legs are strictly collinear on one side of CoM for $> 0.3\text{ s}$. On `Collapsed`, emit a `Collapsed` event and drop chassis suspension to ground (letting the game transition to wreck/destruction or ragdoll).

---

## 6. Terrain Grounding & Body Suspension

### 6.1 Filtered Physics Ground Probes

Each leg probes ground using `PhysicsState::cast_shape_filtered` with `CastShape::Sphere { radius: grounding.probe_radius }` (avoiding heightfield triangle-edge seams per ADR-0095) and:
```rust
let filter = QueryFilter::new()
    .mask(loco.ground_mask)
    .exclude(exclude_body.as_slice());
```
- Because `QueryFilter::exclude` uses `PhysicsState::is_on`, all `ChildOf` descendants (armor, weak points, mounted guns) are excluded automatically.
- Reject penetration starts (`distance <= 1e-4`), steep walls (`normal.y < cos(max_walkable_slope)`), and cliffs deeper than `max_drop`.
- On touchdown, call `engine_physics::surface_of(world, resources, hit.entity, hit.point)` to attach exact surface material (`"concrete"`, `"asphalt"`, `"metal"`, `"grass"`, etc.) to `FootEvent`.

### 6.2 Spring-Damper Body Suspension & Secondary Motion

Body chassis offset $(\Delta y, \theta_{\text{pitch}}, \theta_{\text{roll}})$ and lateral recoil $\Delta \vec{p}_{\text{recoil}}$ are driven by deterministic semi-implicit Euler 2nd-order spring-dampers (`stiffness` $k$, `damping` $c = 2\zeta\sqrt{k}$):

- **Target height $\Delta y^*$:**
  - Mean grounded foot height relative to chassis origin + `crouch_offset` + gait vertical bob + limp sag.
  - **Reach-ceiling clamp:** Across all grounded legs, ensure no leg's hip-to-foot distance exceeds $L_{\text{soft}}$; if a leg reaches down a stair or drop, lower $\Delta y^*$ immediately (extending ADR-0095's reach clamp to 3D foot positions).
- **Target pitch & roll $(\theta_{\text{pitch}}^*, \theta_{\text{roll}}^*)$:**
  - Fit a plane to grounded foot world positions (least-squares normal for $\ge 3$ feet; forward-axis slope for 2 feet), scaled by `terrain_align_weight` (e.g., `0.7`).
  - Add **acceleration pitch** ($-\vec{a}_{\text{fwd}} \cdot k_{\text{accel\_pitch}}$), **turn banking** ($v_{\text{fwd}} \cdot \omega_y \cdot k_{\text{bank}}$), gait sway, and asymmetric limp sag.
- **Hit-impulse recoil / stagger:**
  - `LocomotionCommand.impulses: Vec<BodyImpulse>` (world impulse + local hit offset) adds instantaneous velocity deltas to the linear sway and pitch/roll springs, rocking the chassis convincingly on its legs when struck by gunfire without moving planted feet!
- **Bit-identical idle settling:** When stationary and all spring offsets/velocities are $< 10^{-4}$, snap to exact targets so standing robots keep bit-identical `JointPalette` matrices (preserving ADR-0077 change stamps and ADR-0092 shadow caching).

---

## 7. Composition & Events

### 7.1 Pose Composition with Clips & Procedural Upper-Body Aiming

Inside `animation_step`, every stage operates on the same `model_matrices: Vec<Mat4>` buffer:

1. **Base Pose:** Sample `Animator` (`StateMachine` / clip crossfade) if clips exist, else initialize from `rest_model_poses(&skeleton)`.
2. **Authored `AnimationLayer`s:** Apply `Replace` / `Additive` clip layers (e.g., chassis breathing, damaged twitch, weapon charge animation).
3. **Procedural Locomotion (`LeggedLocomotion`):**
   - Apply chassis suspension translation + pitch/roll rotation rigidly to the `chassis` joint subtree.
   - Solve each leg's IK chain (`AbductTwoBone` / `TwoBone` / `MultiBone`) in model space.
4. **Procedural `JointOverrides`:**
   - New lightweight component on the skeleton entity:
     ```rust
     pub struct JointOverrides {
         pub entries: Vec<JointOverride>,
     }
     pub enum OverrideMode {
         /// Additive local rotation on top of current joint pose (e.g. recoil kick).
         AdditiveLocal { rotation: Quat, weight: f32 },
         /// Aim a joint's local forward axis toward a world-space point with yaw/pitch limits
         /// (e.g. robot head sensor / turret tracking the player across body pitch/roll).
         LookAtWorld {
             target: Vec3,
             local_forward: Vec3,
             local_up: Vec3,
             max_yaw: f32,
             max_pitch: f32,
             weight: f32,
         },
     }
     ```
   - Because `JointOverrides` runs **after** body suspension, a robot's head/gun stabilizes automatically while the chassis pitches and rolls over stairs and rubble!
5. **`AttachedTo` Propagation & Kinematic Hitboxes:**
   - Update every `AttachedTo` entity's world `Transform` from the final `model_matrices`.
   - **Lifting ADR-0098's hitbox restriction (Phase 3):** Allow `AttachedTo` with `RigidBody { body_type = KinematicPositionBased }` + `Collider { filter = 0 }` (query-only hitboxes that never push the robot or world). Sync their Rapier collider poses immediately via a `PhysicsState::sync_attached_hitboxes` helper (or right before the next tick's raycasts) so weapon hitscans in *Apex Lost* strike moving legs and heads with zero lag!
6. **`JointPalette` & `PosedBy`:** Multiply by `inverse_bind_matrix`, write `JointPalette` (change-checked), and copy to `PosedBy` followers.

### 7.2 Footstep & Contact Events (`LocomotionEvents`)

Written each tick on the robot entity (cleared at start of tick, mirroring `AnimationEvents`):
```rust
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LocomotionEvents {
    pub foot_events: Vec<FootEvent>,
    pub collapsed: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FootEvent {
    pub tick: u64,
    pub leg_id: String,
    pub kind: FootEventKind, // Touchdown | Liftoff | DragScrape
    pub position: Vec3,      // world-space contact point
    pub normal: Vec3,        // surface normal
    pub surface: Option<String>, // resolved via engine_physics::surface_of
    pub impact_speed: f32,   // m/s downward contact speed
}
```
- **`Footsteps` integration:** Extend `footsteps_step` to also consume `LocomotionEvents` (`FootEventKind::Touchdown`), mapping `impact_speed` onto the existing `pace`/`volume`/`pitch` curves and `surfaces` clip table, queuing `SoundEvent`s into `SoundEventQueue`.
- **Game VFX:** *Apex Lost* reads `LocomotionEvents` in its effects system to spawn dust puffs, sparks on metal, and distance-attenuated camera shake for heavy bruiser stomps.

---

## 8. Recommended glTF Rig Contract (Actionable for Parallel Blender Work)

> [!IMPORTANT]
> The parallel Blender quadrupeds (`root -> chassis -> head`, `hip_* -> upper_* -> lower_* -> foot_*`) map **directly** to our `LegChain::AbductTwoBone` schema. Follow the rules below so both models import and animate cleanly on the first try with zero re-rigging.

1. **One Armature / One glTF Skin per File:**
   - `weft`'s `gltf_import` rejects files with `> 1` skin. Multiple mesh objects (chassis armor, leg housings, head optics, glowing sensors) are fully supported and should all bind to the **single** armature.
   - Weight every rigid mechanical segment **1.0 to its single bone** (no soft weight bleed across robotic hinges).
2. **Exact Bone Hierarchy & Naming:**
   - Unique, non-empty bone names (duplicates fail `Skeleton::joint_named`).
   - Recommended tree (works for 4 legs and generalizes to any $N$):
     ```
     root                        # (0, 0, 0) on ground plane, identity rot/scale
       └─ chassis                # (0, ride_height, 0) at CoM
            ├─ head              # (optional child: turret / weapon_mount)
            ├─ hip_fl  ─► upper_fl ─► lower_fl ─► foot_fl  (optional ─► toe_fl)
            ├─ hip_fr  ─► upper_fr ─► lower_fr ─► foot_fr  (optional ─► toe_fr)
            ├─ hip_bl  ─► upper_bl ─► lower_bl ─► foot_bl  (optional ─► toe_bl)
            └─ hip_br  ─► upper_br ─► lower_br ─► foot_br  (optional ─► toe_br)
     ```
   - `hip_*` is the 1-DOF abduction/roll (Spot) or yaw (hexapod/arachnid) actuator; `upper_*` is the femur pitch pivot (may be co-located with `hip_*` or laterally offset along `±X`); `lower_*` is the knee/elbow hinge; `foot_*` is the ankle/contact pad.
3. **Origin, Ground Plane & Transforms:**
   - Place model origin `(0, 0, 0)` on the **ground plane (`Y = 0`) directly below the chassis center of mass**, with the bottoms of all foot pads resting at `Y = 0`.
   - **Apply Scale & Rotation (`Ctrl+A`)** to the Armature and every mesh before export. Non-uniform scale, shear, or negative scale on armature ancestors is rejected by `gltf_import` (`RootOffset::of`).
   - Ensure every textured primitive has `TEXCOORD_0` (otherwise `ASSET_GLTF_MISSING_UVS`).
4. **CRITICAL — Rest-Pose Pre-Bend & Reach Margin:**
   - Author the standing rest pose with a **deliberate knee/elbow bend of 25°–45°** (never colinear/straight!), so the standing hip-to-foot distance is roughly **75%–85% of $L_{\text{upper}} + L_{\text{lower}}$**. This gives the suspension and IK room to both extend down into stairs/slopes and compress upward over curbs.
   - Align each `hip_*` bone's local axes cleanly with its mechanical hinge axis (e.g., local `+Z` along body forward for Spot roll abduction, or `+Y` vertical for hexapod yaw) with zero arbitrary bone roll.
5. **Forward Axis Convention:**
   - Pick **one** forward axis across all *Apex Lost* robots (`-Z` matches `Apex Lost`'s `drones.toml` and `Camera`; `+Z` matches glTF standard and `games/hiker`). `LeggedLocomotion.model_forward` will support both, so this will not block import, but keeping all *Apex Lost* assets consistent avoids confusion in offsets/sockets.
6. **Zero-Clip Export Compatibility:**
   - Exporting **zero** animation clips is the long-term target (enabled in Phase 1). If importing for static visual inspection *before* Phase 1 lands, include a 1-frame rest-pose `"idle"` action (or import as static skinned mesh; `engine import` already stores `skeleton_hash` and `skin_hash`).
7. **Weak-Point & Weapon Sockets:**
   - Place muzzle/sensor/weak-point attachment points either as child bones of `head`/`chassis`/`upper_*` (tracked live via `AttachedTo`) or document their offsets in the bone's local frame.

---

## 9. Phased Implementation & Verification Plan

### Phase 1: Foundation — Clip-Less Posing, General IK Solvers & Joint Overrides
- **Changes:**
  - Make `Animator.clips` / `Animator.clip` optional (rest-pose base when empty) and update `engine-cli/src/import/fragment.rs` to emit clip-less `Animator` for 0-clip skinned glTFs.
  - Add `crates/engine-anim/src/ik/` (`two_bone.rs`, `abduct_two_bone.rs`, `fabrik.rs`) with explicit pole vectors, soft reach clamping, and joint limits; refactor `FootIk` to share the core 2-bone math (preserving 100% bit-identity on `games/hiker`).
  - Add `JointOverrides` component (`AdditiveLocal`, `LookAtWorld`) into `animation_step` and `engine-cli::registry`.
- **Verification:** Pure unit tests for 2-bone, abduction+2-bone (with and without lateral hip offset), 3-bone/4-bone FABRIK, soft-clamp $C^1$ continuity, knee-flip prevention, and `games/hiker` regression tests.

### Phase 2: N-Legged Gait Scheduler, Grounding, Suspension & Footstep Events
- **Changes:**
  - Implement `crates/engine-anim/src/locomotion/` (`rig.rs`, `gait.rs`, `step.rs`, `suspension.rs`, `events.rs`, `command.rs`, `solver.rs`).
  - Integrate into `animation_step` for `RigBackend::Skinned`.
  - Wire `LocomotionEvents` into `footsteps_step` so procedural touchdown events drive spatial surface-aware audio automatically.
  - Register `LeggedLocomotion`, `LocomotionCommand`, `LocomotionEvents` in `engine-cli::registry` with full scene-load validation (`SCENE_COMPONENT_ERROR` / `LOCOMOTION_INVALID_RIG`).
- **Verification:** Deterministic sim unit tests + integration tests asserting zero foot-slide during stance, smooth speed transitions (walk → trot → gallop), support-polygon invariants, and bit-identical idle settling.

### Phase 3: Combat Limb Damage, Articulated `ChildOf` Backend & Joint Hitboxes
- **Changes:**
  - Implement `LegState::{Healthy, Damaged, Disabled { Fold, Drag, Detached }}`, asymmetric limp sag, dynamic phase adaptation, and `StabilityStatus::Collapsed`.
  - Implement `RigBackend::ArticulatedNodes` (writing `ChildOf.offset.rotation`).
  - Lift `AttachedTo` + kinematic `filter = 0` hitbox restriction (ADR-0098 revisit) and sync attached hitboxes into `PhysicsState` so raycasts hit moving limbs and heads on the same tick.
- **Verification:** Unit & physics integration tests verifying hitscan raycasts against moving leg/head hitboxes, leg disabling/limping, collapse threshold, and `ChildOf` articulated chain posing.

### Phase 4: Headless Vulkan Motion Verification Harness (RTX 5000 `.mp4` Suite)
- **Harness:** An integration test / verification scene suite in `tests/` (or `crates/engine-anim/examples` + fixture scenes) containing three minimal, clean test rigs:
  1. **2-Leg Biped / Digitigrade Mech** (reverse-knee `TwoBone` / `MultiBone`)
  2. **4-Leg Spot-Style Quadruped** (`AbductTwoBone`: `root -> chassis -> head` + 4x `hip -> upper -> lower -> foot`)
  3. **6-Leg Hexapod** (`AbductTwoBone` with vertical coxa yaw + upward-arched pole)
- **Course Geometry:** Flat runway → 20° uphill ramp → flat platform → 0.18 m staircase (6 steps) → uneven bumpy rubble field → 20° side-slope → 0.8 m drop-off (jump/landing test).
- **Rendered `.mp4` Suite (Quadro RTX 5000 + `ffmpeg` via `engine render --to <clip>.mp4 --ticks <N> --every 2`):**
  1. `quadruped_gaits.mp4`: Idle → slow walk → diagonal trot → fast gallop → hard brake → turn-in-place → lateral strafe.
  2. `quadruped_terrain.mp4`: Uphill slope, stairs, uneven bumps, side-slope, and drop landing compression.
  3. `quadruped_combat_limp.mp4`: Walking quadruped struck by lateral hit impulses (recoil stagger), then front-left leg disabled (`Fold` / `Detached`, asymmetric limp), then second leg disabled (`Collapsed`).
  4. `biped_and_hexapod.mp4`: Side-by-side 2-leg mech + 6-leg hexapod (wave → tripod gait) traversing the same ramp + stairs course, proving full N-leg generality.
- **Automated Quantitative Checks alongside Video:** Assert zero NaNs, bone lengths preserved within $10^{-4}\text{ m}$, stance foot horizontal slip $< 1\text{ cm}$, grounded foot terrain penetration $< 1.5\text{ cm}$, and deterministic replay byte-equality across runs.

---

## 10. Open Design Decisions for Review / Sign-Off

1. **Clip-Less Skinned Rigs (`Animator` vs. Dedicated `SkeletonRig`):**
   - *Recommendation:* Make `Animator.clips` and `Animator.clip` optional (rest pose when empty). Reuses `PosedBy`, `AttachedTo`, `Footsteps`, and prefab expansion with zero new wiring and full backward compatibility.
2. **Forward Axis for Parallel *Apex Lost* Quadrupeds:**
   - Confirm whether the Blender quadrupeds will face **`-Z`** (matching `Apex Lost`'s `drones.toml`) or **`+Z`** (glTF standard). The engine will support both via `model_forward`, so we just need agreement with the modeling work.
3. **Kinematic Query-Only Hitboxes on `AttachedTo`:**
   - Confirm lifting ADR-0098's `AttachedTo` + `RigidBody`/`Collider` conflict specifically for `KinematicPositionBased` colliders with `filter = 0`, enabling accurate limb/head shooting on skinned robots.
4. **Execution Inside `animation_step`:**
   - Confirm running `LeggedLocomotion` and `JointOverrides` inside `animation_step` (matching ADR-0095's `FootIk` precedent) rather than requiring a new `[[system]]` entry in every scene.
5. **Keeping Legacy `FootIk` Intact:**
   - Confirm keeping `FootIk` untouched for clip-driven characters (`games/hiker`), sharing internal 2-bone IK helpers while `LeggedLocomotion` handles procedural N-legged locomotion.
