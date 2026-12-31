//! The errand, M3's game: a small key lies somewhere in the alley; it
//! unlocks the roller shutter, whose curtain rolls up on the gate's key;
//! that opens the iron gate onto the yard.
//!
//! - A key ([`ErrandKey`]) is a prefab whose parts all carry the same
//!   `name`: its meshes and a sensor collider the view's ray finds.
//!   Picking it up hides its meshes (`MeshRef.visible = false`, ADR-0060;
//!   they're out of the light probes, so hiding them recaptures nothing)
//!   and despawns its sensor, so the ray passes where it was.
//! - A door ([`Door`]) is the parts of a prefab that move, each with the
//!   same `name` and `key`. Clicked with its key carried it opens: each
//!   part slides or swings from where the scene put it, over `seconds`,
//!   eased in and out. The moving parts are kinematic bodies (or meshes
//!   with no body), so writing their `Transform` moves their colliders
//!   too (ADR-0059), and they're out of the light probes. Opening plays
//!   its `open_sound` at the click (the shutter's roll, the gate's
//!   creak). Clicked without its key it rattles (a one-shot at the
//!   click) and says it's locked.
//! - The player's side is the [`Errand`] on the `FirstPerson` body: what
//!   it reaches, the keys it carries and the doors it has opened, in
//!   order, so `inspect` shows how far the errand has got.
//!
//! A click is the left mouse button (ADR-0063), held-only like a key, so
//! a pickup or a door needs a fresh press: holding it does one thing, not
//! everything the view sweeps across. A batch command holds nothing but
//! what a recording holds (ADR-0091), so without one nothing happens in
//! it but the prompt following the view.
//!
//! Everything is a pure function of the ticks and the input: a door's
//! progress is `seconds` of ticks counted from its click, and a notice
//! lasts a fixed number of ticks.

use engine_controller::{FirstPerson, FirstPersonCamera};
use engine_core::scheduler::{SystemArgs, SystemError};
use engine_core::{Input, MouseButton, Resources, SoundEvent, SoundEventQueue, Transform};
use engine_physics::{Collider, PhysicsState};
use engine_render::{Camera, MeshRef, Text};
use glam::{Quat, Vec3};
use serde::{Deserialize, Serialize};

/// How long a notice ("It's locked.") shows, in seconds.
pub const NOTICE_SECONDS: f32 = 2.0;

/// The player's errand. Sits on the `FirstPerson` body.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Errand {
    /// Metres from the eye to the nearest point of a key or a door the
    /// player can use: about arm's length plus a step.
    #[serde(default = "default_reach")]
    pub reach: f32,
    /// The keys picked up, in order (their `ErrandKey::name`s).
    #[serde(default)]
    pub keys: Vec<String>,
    /// The doors opened, in order (their `Door::name`s).
    #[serde(default)]
    pub opened: Vec<String>,
    /// Every door in the scene is open (written every tick).
    #[serde(default)]
    pub done: bool,
    /// What the view rests on within reach: `"key:<name>"`,
    /// `"door:<name>"`, or empty (written every tick).
    #[serde(default)]
    pub target: String,
    /// The last notice, shown instead of the prompt while
    /// `notice_ticks` lasts.
    #[serde(default)]
    pub notice: String,
    /// Ticks the notice still shows.
    #[serde(default)]
    pub notice_ticks: u32,
    /// Whether the left button was held last tick: a click needs a fresh
    /// press.
    #[serde(default)]
    pub click_held: bool,
}

fn default_reach() -> f32 {
    2.0
}

impl Default for Errand {
    fn default() -> Self {
        Self {
            reach: default_reach(),
            keys: Vec::new(),
            opened: Vec::new(),
            done: false,
            target: String::new(),
            notice: String::new(),
            notice_ticks: 0,
            click_held: false,
        }
    }
}

impl engine_cli::registry::Named for Errand {
    const NAME: &'static str = "Errand";
}

impl Errand {
    /// Whether the key `name` has been picked up.
    pub fn has_key(&self, name: &str) -> bool {
        self.keys.iter().any(|k| k == name)
    }

    /// Whether the door `name` has been opened.
    pub fn has_opened(&self, name: &str) -> bool {
        self.opened.iter().any(|d| d == name)
    }
}

/// A part of a key that can be picked up. Every part of one key carries
/// the same `name`; the one with a `Collider` (a sensor, so it doesn't
/// block the walk) is what the view's ray finds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ErrandKey {
    /// Which key: a `Door`'s `key` names it.
    pub name: String,
    /// What the prompt calls it ("small key").
    pub label: String,
    /// Picked up (written when it is).
    #[serde(default)]
    pub taken: bool,
}

impl engine_cli::registry::Named for ErrandKey {
    const NAME: &'static str = "ErrandKey";
}

/// How a door part swings: about a vertical axis through `hinge`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Swing {
    /// The hinge, in metres from the part's origin along its own axes
    /// (rotated with it, unscaled, as a `Collider.offset` is).
    pub hinge: [f32; 3],
    /// How far it opens, degrees about the part's +Y (positive turns +X
    /// toward -Z).
    pub degrees: f32,
}

/// Where a door part was when the scene put it there: what it opens
/// from (written the first tick).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pose {
    pub position: [f32; 3],
    pub rotation: [f32; 4],
}

/// A moving part of a locked door. Every part of one door carries the
/// same `name`, `key`, `label` and `seconds`; each says how it moves,
/// with `slide` or `swing` (one of them). A part with a `Collider` is
/// what the view's ray finds, and needs a kinematic body to move it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "DoorFields")]
pub struct Door {
    /// Which door.
    pub name: String,
    /// The `ErrandKey` that unlocks it.
    pub key: String,
    /// What the prompt calls it ("shutter").
    pub label: String,
    /// Seconds from closed to open.
    pub seconds: f32,
    /// How far it slides when open, metres along its own axes (unscaled).
    pub slide: Option<[f32; 3]>,
    /// How it swings open.
    pub swing: Option<Swing>,
    /// Hide its mesh once it's fully open (a curtain rolled away).
    pub hide_open: bool,
    /// The one-shot a click plays while it's locked (a store hash), and
    /// its volume.
    pub locked_sound: Option<String>,
    pub locked_volume: f32,
    /// The one-shot a click plays when it unlocks and opens (a store
    /// hash), and its volume.
    pub open_sound: Option<String>,
    pub open_volume: f32,
    /// Unlocked and opening (or open).
    pub open: bool,
    /// How far open, `0..=1`, linear in time (written every tick it moves).
    pub progress: f32,
    /// Where it was closed (written the first tick).
    pub closed: Option<Pose>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DoorFields {
    name: String,
    key: String,
    label: String,
    seconds: f32,
    #[serde(default)]
    slide: Option<[f32; 3]>,
    #[serde(default)]
    swing: Option<Swing>,
    #[serde(default)]
    hide_open: bool,
    #[serde(default)]
    locked_sound: Option<String>,
    #[serde(default = "default_volume")]
    locked_volume: f32,
    #[serde(default)]
    open_sound: Option<String>,
    #[serde(default = "default_volume")]
    open_volume: f32,
    #[serde(default)]
    open: bool,
    #[serde(default)]
    progress: f32,
    #[serde(default)]
    closed: Option<Pose>,
}

fn default_volume() -> f32 {
    1.0
}

impl TryFrom<DoorFields> for Door {
    type Error = String;

    fn try_from(f: DoorFields) -> Result<Self, String> {
        if !(f.seconds.is_finite() && f.seconds > 0.0) {
            return Err(format!(
                "Door {:?}: seconds must be positive (got {})",
                f.name, f.seconds
            ));
        }
        if f.slide.is_some() == f.swing.is_some() {
            return Err(format!(
                "Door {:?}: give exactly one of slide and swing",
                f.name
            ));
        }
        let finite = |v: &[f32]| v.iter().all(|x| x.is_finite());
        if f.slide.is_some_and(|s| !finite(&s))
            || f.swing
                .is_some_and(|s| !finite(&s.hinge) || !s.degrees.is_finite())
        {
            return Err(format!("Door {:?}: slide and swing must be finite", f.name));
        }
        if !(0.0..=1.0).contains(&f.progress) {
            return Err(format!(
                "Door {:?}: progress must be in 0..=1 (got {})",
                f.name, f.progress
            ));
        }
        for (what, volume) in [
            ("locked_volume", f.locked_volume),
            ("open_volume", f.open_volume),
        ] {
            if !(volume.is_finite() && volume >= 0.0) {
                return Err(format!(
                    "Door {:?}: {what} must be finite and non-negative (got {volume})",
                    f.name
                ));
            }
        }
        Ok(Self {
            name: f.name,
            key: f.key,
            label: f.label,
            seconds: f.seconds,
            slide: f.slide,
            swing: f.swing,
            hide_open: f.hide_open,
            locked_sound: f.locked_sound,
            locked_volume: f.locked_volume,
            open_sound: f.open_sound,
            open_volume: f.open_volume,
            open: f.open,
            progress: f.progress,
            closed: f.closed,
        })
    }
}

impl engine_cli::registry::Named for Door {
    const NAME: &'static str = "Door";
}

/// Eased in and out: slow to start, slow to stop.
fn ease(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

impl Door {
    /// The part's pose at `progress` (`0..=1`) from `closed`.
    pub fn pose_at(&self, closed: &Pose, progress: f32) -> (Vec3, Quat) {
        let position = Vec3::from_array(closed.position);
        let rotation = Quat::from_array(closed.rotation);
        let e = ease(progress);
        if let Some(slide) = self.slide {
            return (
                position + rotation * (Vec3::from_array(slide) * e),
                rotation,
            );
        }
        let Some(swing) = self.swing else {
            return (position, rotation);
        };
        let hinge = position + rotation * Vec3::from_array(swing.hinge);
        let turn = Quat::from_axis_angle(rotation * Vec3::Y, swing.degrees.to_radians() * e);
        (
            hinge + turn * (position - hinge),
            (turn * rotation).normalize(),
        )
    }
}

/// Marks the `Text` that says what a click does (or the last notice).
/// It's centred on `centre`, in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ErrandPrompt {
    pub centre: f32,
}

impl engine_cli::registry::Named for ErrandPrompt {
    const NAME: &'static str = "ErrandPrompt";
}

/// The prompt for picking up a key. The HUD font is ASCII-only.
pub fn take_prompt(label: &str) -> String {
    format!("[Click] Take the {label}")
}

/// The prompt for a closed door.
pub fn open_prompt(label: &str) -> String {
    format!("[Click] Open the {label}")
}

/// The notice for a door clicked without its key.
pub fn locked_notice(label: &str) -> String {
    format!("The {label} is locked.")
}

/// The notice for a key picked up.
pub fn taken_notice(label: &str) -> String {
    format!("You take the {label}.")
}

/// The notice for a door unlocked.
pub fn unlocked_notice(label: &str) -> String {
    format!("The key turns. The {label} opens.")
}

/// The player (the first `FirstPerson` body with an `Errand`, by entity
/// order) and its `Errand`.
fn player(world: &hecs::World) -> Option<(hecs::Entity, Errand)> {
    world
        .query::<(&FirstPerson, &Errand)>()
        .iter()
        .map(|(e, (_, errand))| (e, errand.clone()))
        .min_by_key(|(e, _)| e.to_bits())
}

/// The first-person camera's eye and unit view direction, this tick.
fn view_ray(world: &hecs::World) -> Option<(Vec3, Vec3)> {
    world
        .query::<(&FirstPersonCamera, &Transform, &Camera)>()
        .iter()
        .map(|(e, (_, t, c))| (e, t.position, c.target))
        .min_by_key(|(e, ..)| e.to_bits())
        .map(|(_, position, target)| (position, (target - position).normalize_or_zero()))
}

/// The first thing the view's ray hits within `reach` (sensors too),
/// skipping the player's own body: the entity and the point hit. Fails if
/// the player has no physics body (ADR-0080).
fn looked_at(
    world: &hecs::World,
    resources: &Resources,
    player: hecs::Entity,
    reach: f32,
) -> Result<Option<(hecs::Entity, Vec3)>, SystemError> {
    let Some((origin, direction)) = view_ray(world) else {
        return Ok(None);
    };
    if direction == Vec3::ZERO {
        return Ok(None);
    }
    let Some(physics) = resources.get::<PhysicsState>() else {
        return Ok(None);
    };
    let named = |e: engine_physics::PhysicsError| SystemError::from(e.named(world, player));
    let hit = physics
        .cast_ray(origin, direction, reach, Some(player))
        .map_err(named)?
        .map(|hit| (hit.entity, hit.point));
    if hit.is_some_and(|(entity, _)| is_usable(world, entity)) {
        return Ok(hit);
    }
    Ok(near_key(world, physics, player, origin, direction, reach)
        .map_err(named)?
        .or(hit))
}

/// Whether the view can use `entity`: a key not yet taken, or a door.
fn is_usable(world: &hecs::World, entity: hecs::Entity) -> bool {
    world.get::<&ErrandKey>(entity).is_ok_and(|k| !k.taken) || world.get::<&Door>(entity).is_ok()
}

/// How far off the view's centre a key still counts as looked at, in
/// radians (8 degrees). The keys are a hand's width across and lie low
/// in dark corners, so aiming dead on them is fiddly.
pub const KEY_AIM_SLACK: f32 = 8.0 * std::f32::consts::PI / 180.0;

/// The key nearest the view's centre within [`KEY_AIM_SLACK`] whose
/// sensor's centre is in reach and in sight (a ray to it finds it
/// first): the entity and the point hit.
fn near_key(
    world: &hecs::World,
    physics: &PhysicsState,
    player: hecs::Entity,
    origin: Vec3,
    direction: Vec3,
    reach: f32,
) -> Result<Option<(hecs::Entity, Vec3)>, engine_physics::PhysicsError> {
    let mut keys: Vec<(f32, hecs::Entity, Vec3)> = world
        .query::<(&ErrandKey, &Transform, &Collider)>()
        .iter()
        .filter(|(_, (key, ..))| !key.taken)
        .filter_map(|(entity, (_, t, collider))| {
            let centre = t.position + t.rotation * collider.offset;
            let to = centre - origin;
            let angle = to.normalize_or_zero().angle_between(direction);
            (to.length() <= reach && angle <= KEY_AIM_SLACK).then_some((angle, entity, centre))
        })
        .collect();
    keys.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.to_bits().cmp(&b.1.to_bits())));
    for (_, entity, centre) in keys {
        let hit = physics.cast_ray(origin, (centre - origin).normalize(), reach, Some(player))?;
        if let Some(hit) = hit.filter(|hit| hit.entity == entity) {
            return Ok(Some((hit.entity, hit.point)));
        }
    }
    Ok(None)
}

/// Whether the left button is held this tick: never in a batch command
/// without a recording (ADR-0091).
fn click_held(resources: &Resources) -> bool {
    resources
        .get::<Input>()
        .is_some_and(|input| input.is_button_held(MouseButton::Left))
}

/// What the view rests on.
#[derive(Clone)]
enum Target {
    Key { name: String, label: String },
    Door { door: Door, at: Vec3 },
}

fn target(world: &hecs::World, hit: Option<(hecs::Entity, Vec3)>) -> Option<Target> {
    let (entity, at) = hit?;
    if let Ok(key) = world.get::<&ErrandKey>(entity) {
        return (!key.taken).then(|| Target::Key {
            name: key.name.clone(),
            label: key.label.clone(),
        });
    }
    if let Ok(door) = world.get::<&Door>(entity) {
        return Some(Target::Door {
            door: (*door).clone(),
            at,
        });
    }
    None
}

fn err(code: &'static str, e: impl ToString) -> SystemError {
    SystemError::new(code, e.to_string())
}

/// Picks up the key `name`: hides every part's mesh, despawns its sensor.
fn take_key(world: &mut hecs::World, name: &str) -> Result<(), SystemError> {
    let mut parts: Vec<(hecs::Entity, bool)> = world
        .query::<(&ErrandKey, Option<&Collider>)>()
        .iter()
        .filter(|(_, (k, _))| k.name == name)
        .map(|(e, (_, collider))| (e, collider.is_some()))
        .collect();
    parts.sort_by_key(|(e, _)| e.to_bits());
    for (entity, sensor) in parts {
        if sensor {
            world
                .despawn(entity)
                .map_err(|e| err("ERRAND_DESPAWN", e))?;
            continue;
        }
        if let Ok(mut key) = world.get::<&mut ErrandKey>(entity) {
            key.taken = true;
        }
        if let Ok(mut mesh) = world.get::<&mut MeshRef>(entity) {
            mesh.visible = false;
        }
    }
    Ok(())
}

/// Queues a one-shot at `at`, attenuated by the player's `AudioSpatial`
/// (or the default; ADR-0062).
fn play_at(resources: &mut Resources, player: hecs::Entity, clip: &str, volume: f32, at: Vec3) {
    resources
        .get_or_insert_with(SoundEventQueue::default)
        .0
        .push(SoundEvent {
            entity: player,
            clip: clip.to_owned(),
            volume,
            position: Some(at),
            speed: 1.0,
        });
}

/// Takes a key, tries a door, or does nothing, on a fresh click at
/// `target`, and writes the notice and any one-shot.
fn click(
    world: &mut hecs::World,
    resources: &mut Resources,
    player: hecs::Entity,
    errand: &mut Errand,
    target: Target,
    notice_ticks: u32,
) -> Result<(), SystemError> {
    match target {
        Target::Key { name, label } => {
            take_key(world, &name)?;
            if !errand.has_key(&name) {
                errand.keys.push(name);
            }
            errand.notice = taken_notice(&label);
            errand.notice_ticks = notice_ticks;
        }
        Target::Door { door, .. } if door.open => {}
        Target::Door { door, at } if errand.has_key(&door.key) => {
            for (_, d) in world.query::<&mut Door>().iter() {
                if d.name == door.name {
                    d.open = true;
                }
            }
            if let Some(clip) = &door.open_sound {
                play_at(resources, player, clip, door.open_volume, at);
            }
            if !errand.has_opened(&door.name) {
                errand.opened.push(door.name.clone());
            }
            errand.notice = unlocked_notice(&door.label);
            errand.notice_ticks = notice_ticks;
        }
        Target::Door { door, at } => {
            if let Some(clip) = &door.locked_sound {
                play_at(resources, player, clip, door.locked_volume, at);
            }
            errand.notice = locked_notice(&door.label);
            errand.notice_ticks = notice_ticks;
        }
    }
    Ok(())
}

/// Moves every opening door's parts one tick on, and records where each
/// was closed the first tick it's seen.
fn move_doors(world: &mut hecs::World, dt: f32) {
    for (_, (door, transform, mesh)) in world
        .query::<(&mut Door, &mut Transform, Option<&mut MeshRef>)>()
        .iter()
    {
        let closed = *door.closed.get_or_insert(Pose {
            position: transform.position.to_array(),
            rotation: transform.rotation.to_array(),
        });
        if !door.open || door.progress >= 1.0 {
            continue;
        }
        door.progress = (door.progress + dt / door.seconds).min(1.0);
        let (position, rotation) = door.pose_at(&closed, door.progress);
        transform.position = position;
        transform.rotation = rotation;
        if door.progress >= 1.0 && door.hide_open {
            if let Some(mesh) = mesh {
                mesh.visible = false;
            }
        }
    }
}

/// The errand, one tick: finds what the view rests on, acts on a fresh
/// click, moves the doors that are opening and writes the prompt. Must
/// run after "first_person_camera", so the ray leaves this tick's eye
/// along this tick's view, and after "physics", whose query state it
/// casts against; and before "audio", which plays the rattle. The doors'
/// colliders take their new poses at the next physics step (ADR-0059).
pub fn errand_system(args: &mut SystemArgs) -> Result<(), SystemError> {
    let dt = args.dt;
    move_doors(args.world, dt);
    let Some((player, mut errand)) = player(args.world) else {
        return Ok(());
    };
    let hit = looked_at(args.world, args.resources, player, errand.reach)?;
    let in_view = target(args.world, hit);
    let pressed = click_held(args.resources);
    let fresh = pressed && !errand.click_held;
    errand.click_held = pressed;
    errand.notice_ticks = errand.notice_ticks.saturating_sub(1);

    let notice_ticks = (NOTICE_SECONDS / dt).round() as u32;
    let mut clicked = false;
    if let (true, Some(t)) = (fresh, in_view.clone()) {
        click(
            args.world,
            args.resources,
            player,
            &mut errand,
            t,
            notice_ticks,
        )?;
        clicked = true;
    }

    // What's in view after the click: a key just taken is gone, a door
    // just unlocked is opening.
    let (target_name, prompt) = match (&in_view, clicked) {
        (Some(Target::Key { name, .. }), true) => (format!("key:{name}"), String::new()),
        (Some(Target::Key { name, label }), false) => (format!("key:{name}"), take_prompt(label)),
        (Some(Target::Door { door, .. }), _) => {
            let opening = door.open || errand.has_opened(&door.name);
            let prompt = if opening {
                String::new()
            } else {
                open_prompt(&door.label)
            };
            (format!("door:{}", door.name), prompt)
        }
        (None, _) => (String::new(), String::new()),
    };
    errand.target = target_name;

    let mut names: Vec<String> = args
        .world
        .query::<&Door>()
        .iter()
        .map(|(_, d)| d.name.clone())
        .collect();
    names.sort();
    names.dedup();
    errand.done = !names.is_empty() && names.iter().all(|n| errand.has_opened(n));

    let shown = if errand.notice_ticks > 0 {
        errand.notice.clone()
    } else {
        prompt
    };
    for (_, (p, text)) in args.world.query::<(&ErrandPrompt, &mut Text)>().iter() {
        if text.content != shown {
            text.content.clone_from(&shown);
        }
        let x = p.centre - shown.len() as f32 * 0.25 * text.size;
        if text.x != x {
            text.x = x;
        }
    }
    if let Ok(mut e) = args.world.get::<&mut Errand>(player) {
        *e = errand;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn door(slide: Option<[f32; 3]>, swing: Option<Swing>) -> Door {
        Door {
            name: "d".into(),
            key: "k".into(),
            label: "door".into(),
            seconds: 1.0,
            slide,
            swing,
            hide_open: false,
            locked_sound: None,
            locked_volume: 1.0,
            open_sound: None,
            open_volume: 1.0,
            open: false,
            progress: 0.0,
            closed: None,
        }
    }

    #[test]
    fn a_slide_moves_along_the_parts_own_axes() {
        let d = door(Some([0.0, 2.0, 0.0]), None);
        let closed = Pose {
            position: [3.0, 0.0, -7.5],
            rotation: Quat::from_rotation_y(-std::f32::consts::FRAC_PI_2).to_array(),
        };
        let (p, _) = d.pose_at(&closed, 1.0);
        assert!((p - Vec3::new(3.0, 2.0, -7.5)).length() < 1e-5, "{p}");
        let (half, _) = d.pose_at(&closed, 0.5);
        assert!((half.y - 1.0).abs() < 1e-5, "eased symmetrically: {half}");
    }

    #[test]
    fn a_swing_turns_about_its_hinge() {
        let d = door(
            None,
            Some(Swing {
                hinge: [1.43, 0.0, 0.0],
                degrees: -90.0,
            }),
        );
        let closed = Pose {
            position: [0.0, 0.0, -20.95],
            rotation: Quat::IDENTITY.to_array(),
        };
        let (p, r) = d.pose_at(&closed, 1.0);
        // The origin (the free edge) has swung round the hinge to -Z.
        assert!(
            (p - Vec3::new(1.43, 0.0, -20.95 - 1.43)).length() < 1e-4,
            "{p}"
        );
        // The hinge itself stays put.
        let hinge = p + r * Vec3::new(1.43, 0.0, 0.0);
        assert!(
            (hinge - Vec3::new(1.43, 0.0, -20.95)).length() < 1e-4,
            "{hinge}"
        );
    }

    #[test]
    fn a_door_needs_exactly_one_motion() {
        let fields = |extra: &str| {
            format!(r#"{{"name":"d","key":"k","label":"door","seconds":1.0{extra}}}"#)
        };
        assert!(serde_json::from_str::<Door>(&fields("")).is_err());
        assert!(serde_json::from_str::<Door>(&fields(
            r#","slide":[0,1,0],"swing":{"hinge":[0,0,0],"degrees":90}"#
        ))
        .is_err());
        assert!(serde_json::from_str::<Door>(&fields(r#","slide":[0,1,0]"#)).is_ok());
    }
}
