//! Entities that go where another goes (ADR-0125): a rotor on a drone, a
//! lamp on a door.

use std::collections::{BTreeMap, HashMap, HashSet};

use engine_types::Transform;
use glam::{Quat, Vec3};
use serde::{Deserialize, Serialize};

use crate::name::{entity_label, SceneName};
use crate::scheduler::SystemError;

/// Keeps an entity where it is on another: [`place_children`] writes its
/// `Transform`, which is in the world as every entity's is, from its
/// parent's and `offset`. It runs at the start of every tick and after
/// every system, so no system sees a child left behind.
///
/// Move a child by writing `offset`: what's written to its `Transform` is
/// replaced. Take the component off and the child stays where it is, its
/// `Transform` its own again.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "ChildOfFields")]
pub struct ChildOf {
    /// The parent, named as `inspect` names it. In a prefab it's a part of
    /// that prefab, and the expansion makes it the whole name.
    pub parent: String,
    /// Where it is in the parent's space. `None` is where it stands
    /// relative to the parent when the two are first placed, and is then
    /// filled in.
    pub offset: Option<Transform>,
    /// Whether the parent's `Transform.scale` scales the child and its
    /// offset, as it does in a prefab. Without, the offset is in metres
    /// along the parent's turned axes.
    #[serde(skip_serializing_if = "is_true")]
    pub inherit_scale: bool,
    /// What becomes of it when its parent is despawned.
    #[serde(skip_serializing_if = "Orphan::is_despawn")]
    pub orphan: Orphan,
    /// The entity `parent` was found to name, and that name: looked up
    /// once, and what tells a parent that's gone from one that never was.
    #[serde(skip)]
    bound: Option<(hecs::Entity, String)>,
}

/// What a [`ChildOf`] does when its parent is despawned.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Orphan {
    /// It's despawned too, and so are its own children.
    #[default]
    Despawn,
    /// It stays where it was, without its `ChildOf`.
    Detach,
}

impl Orphan {
    fn is_despawn(&self) -> bool {
        *self == Self::Despawn
    }
}

fn is_true(value: &bool) -> bool {
    *value
}

fn yes() -> bool {
    true
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ChildOfFields {
    parent: String,
    #[serde(default)]
    offset: Option<Transform>,
    #[serde(default = "yes")]
    inherit_scale: bool,
    #[serde(default)]
    orphan: Orphan,
}

impl TryFrom<ChildOfFields> for ChildOf {
    type Error = String;

    fn try_from(f: ChildOfFields) -> Result<Self, String> {
        if f.parent.is_empty() {
            return Err("ChildOf parent is empty".to_string());
        }
        let offset = f.offset.map(|o| check_offset(&o)).transpose()?;
        Ok(Self {
            parent: f.parent,
            offset,
            inherit_scale: f.inherit_scale,
            orphan: f.orphan,
            bound: None,
        })
    }
}

/// `offset` with its rotation made a unit one.
fn check_offset(offset: &Transform) -> Result<Transform, String> {
    let Transform {
        position,
        rotation,
        scale,
    } = *offset;
    if !(position.is_finite() && scale.is_finite()) {
        return Err("ChildOf offset must be finite".to_string());
    }
    if !(rotation.is_finite() && rotation.length_squared() > 1e-12) {
        return Err(format!(
            "ChildOf offset's rotation must be a finite, non-zero quaternion (got {rotation})"
        ));
    }
    Ok(Transform {
        rotation: rotation.normalize(),
        ..*offset
    })
}

impl ChildOf {
    /// A child of the entity named `parent`, kept where it now stands on it.
    pub fn new(parent: impl Into<String>) -> Self {
        Self {
            parent: parent.into(),
            offset: None,
            inherit_scale: true,
            orphan: Orphan::Despawn,
            bound: None,
        }
    }

    /// A child of the entity `parent`, named or not, kept where it now
    /// stands on it.
    pub fn of(world: &hecs::World, parent: hecs::Entity) -> Self {
        let name = entity_label(world, parent);
        Self {
            bound: Some((parent, name.clone())),
            ..Self::new(name)
        }
    }

    /// At `offset` in the parent's space instead.
    pub fn at(mut self, offset: Transform) -> Self {
        self.offset = Some(offset);
        self
    }

    /// Not scaled by the parent's `Transform.scale`.
    pub fn without_scale(mut self) -> Self {
        self.inherit_scale = false;
        self
    }

    /// Staying where it is when the parent is despawned.
    pub fn detached_by_despawn(mut self) -> Self {
        self.orphan = Orphan::Detach;
        self
    }

    /// The entity `parent` names, once [`place_children`] has found it.
    pub fn parent_entity(&self) -> Option<hecs::Entity> {
        self.bound.as_ref().map(|(entity, _)| *entity)
    }

    /// The parent's scale as this child takes it.
    fn scale_of(&self, parent: &Transform) -> Vec3 {
        match self.inherit_scale {
            true => parent.scale,
            false => Vec3::ONE,
        }
    }

    /// Where a child at `offset` is, its parent at `parent`.
    fn place(&self, parent: &Transform, offset: &Transform) -> Result<Transform, String> {
        let offset = check_offset(offset)?;
        let s = self.scale_of(parent);
        // What a turned child is under a scale that isn't the same along
        // every axis, no Transform can say.
        let uneven = (s.max_element() - s.min_element()).abs() > 1e-5 * s.abs().max_element();
        let turned = offset.rotation.w.abs() < 1.0 - 1e-6;
        if uneven && turned {
            return Err(format!(
                "its parent's scale {s} isn't the same along every axis and it's turned on it, \
                 which would shear it: set inherit_scale = false"
            ));
        }
        Ok(Transform {
            position: parent.position + parent.rotation * (s * offset.position),
            rotation: (parent.rotation * offset.rotation).normalize(),
            scale: s * offset.scale,
        })
    }

    /// The offset that keeps a child at `child`, its parent at `parent`.
    fn offset_between(&self, parent: &Transform, child: &Transform) -> Result<Transform, String> {
        let s = self.scale_of(parent);
        if !(s.is_finite() && s.cmpne(Vec3::ZERO).all()) {
            return Err(format!(
                "its parent's scale is {s}, so where it stands on it can't be said: give an offset"
            ));
        }
        let back = parent.rotation.inverse();
        let mut rotation = back * child.rotation;
        if rotation.w.abs() > 1.0 - 1e-7 {
            rotation = Quat::IDENTITY;
        }
        Ok(Transform {
            position: back * (child.position - parent.position) / s,
            rotation,
            scale: child.scale / s,
        })
    }
}

/// Puts every [`ChildOf`] entity where it is on its parent, parents before
/// their children, and deals with those whose parent was despawned. The
/// scheduler runs it at the start of every tick and after every system; a
/// caller that moves a parent outside a tick can too.
///
/// Fails with `HIERARCHY_UNKNOWN_PARENT` (a name no entity has, or two
/// share), `HIERARCHY_CYCLE`, `HIERARCHY_NO_TRANSFORM` (on either of the
/// two) or `HIERARCHY_INVALID_OFFSET`, each naming the child.
pub fn place_children(world: &mut hecs::World) -> Result<(), SystemError> {
    if world.query::<&ChildOf>().iter().next().is_none() {
        return Ok(());
    }
    bind(world)?;
    part_orphans(world);

    let mut children: Vec<(hecs::Entity, hecs::Entity)> = world
        .query::<&ChildOf>()
        .iter()
        .map(|(e, c)| (e, c.bound.as_ref().expect("bound above").0))
        .collect();
    children.sort_by_key(|(e, _)| e.to_bits());
    let parents: HashMap<hecs::Entity, hecs::Entity> = children.iter().copied().collect();
    let mut placed: HashSet<hecs::Entity> = HashSet::with_capacity(children.len());
    let mut chain = Vec::new();
    for &(child, _) in &children {
        // Up to what's placed already, or is no child, and back down.
        let mut at = child;
        while !placed.contains(&at) {
            let Some(&parent) = parents.get(&at) else {
                break;
            };
            if chain.contains(&at) {
                let names: Vec<String> = chain
                    .iter()
                    .chain([&at])
                    .map(|&e| entity_label(world, e))
                    .collect();
                return Err(failed(
                    world,
                    child,
                    "HIERARCHY_CYCLE",
                    format!("is a child of itself: {}", names.join(" -> ")),
                ));
            }
            chain.push(at);
            at = parent;
        }
        while let Some(e) = chain.pop() {
            place(world, e, parents[&e])?;
            placed.insert(e);
        }
    }
    Ok(())
}

fn failed(
    world: &hecs::World,
    child: hecs::Entity,
    code: &'static str,
    why: String,
) -> SystemError {
    let label = entity_label(world, child);
    SystemError::new(code, format!("entity '{label}' {why}")).with_entity(label)
}

/// Finds the entity each `parent` names, for those new or renamed.
fn bind(world: &mut hecs::World) -> Result<(), SystemError> {
    let mut unbound: Vec<(hecs::Entity, String)> = world
        .query::<&ChildOf>()
        .iter()
        .filter(|(_, c)| c.bound.as_ref().is_none_or(|(_, name)| *name != c.parent))
        .map(|(e, c)| (e, c.parent.clone()))
        .collect();
    if unbound.is_empty() {
        return Ok(());
    }
    unbound.sort_by_key(|(e, _)| e.to_bits());
    let mut named: BTreeMap<&str, Vec<hecs::Entity>> = BTreeMap::new();
    for (_, name) in &unbound {
        named.entry(name).or_default();
    }
    for (e, name) in world.query::<&SceneName>().iter() {
        if let Some(found) = named.get_mut(name.0.as_str()) {
            found.push(e);
        }
    }
    for (child, name) in &unbound {
        let parent = match named[name.as_str()].as_slice() {
            [parent] => *parent,
            found => {
                let why = match found.len() {
                    0 => "no entity has that name".to_string(),
                    n => format!("{n} entities share that name"),
                };
                let why = format!("is a ChildOf '{name}', but {why}");
                return Err(failed(world, *child, "HIERARCHY_UNKNOWN_PARENT", why));
            }
        };
        world
            .get::<&mut ChildOf>(*child)
            .expect("just queried")
            .bound = Some((parent, name.clone()));
    }
    Ok(())
}

/// Despawns or detaches every child whose parent is gone, and the children
/// of those that go.
fn part_orphans(world: &mut hecs::World) {
    loop {
        let mut orphans: Vec<(hecs::Entity, Orphan)> = world
            .query::<&ChildOf>()
            .iter()
            .filter(|(_, c)| c.bound.as_ref().is_some_and(|(p, _)| !world.contains(*p)))
            .map(|(e, c)| (e, c.orphan))
            .collect();
        if orphans.is_empty() {
            return;
        }
        // In id order, so the ids freed are handed out again alike.
        orphans.sort_by_key(|(e, _)| e.to_bits());
        for (e, orphan) in orphans {
            match orphan {
                Orphan::Despawn => world.despawn(e).expect("just queried"),
                Orphan::Detach => drop(world.remove_one::<ChildOf>(e)),
            }
        }
    }
}

fn place(
    world: &hecs::World,
    child: hecs::Entity,
    parent: hecs::Entity,
) -> Result<(), SystemError> {
    let transform = |e: hecs::Entity| world.get::<&Transform>(e).map(|t| *t);
    let Ok(on) = transform(parent) else {
        let why = format!(
            "is a ChildOf '{}', which has no Transform",
            entity_label(world, parent)
        );
        return Err(failed(world, child, "HIERARCHY_NO_TRANSFORM", why));
    };
    let Ok(was) = transform(child) else {
        let why = "has a ChildOf but no Transform".to_string();
        return Err(failed(world, child, "HIERARCHY_NO_TRANSFORM", why));
    };
    let invalid = |why: String| {
        let why = format!("can't be placed on its parent: {why}");
        failed(world, child, "HIERARCHY_INVALID_OFFSET", why)
    };
    let given = world.get::<&ChildOf>(child).expect("just queried").offset;
    let link = world.get::<&ChildOf>(child).expect("just queried");
    let offset = match given {
        Some(offset) => offset,
        None => link.offset_between(&on, &was).map_err(invalid)?,
    };
    let now = link.place(&on, &offset).map_err(invalid)?;
    drop(link);
    if given.is_none() {
        world
            .get::<&mut ChildOf>(child)
            .expect("just queried")
            .offset = Some(offset);
    }
    // Written only when it moves: what a write touches is drawn anew.
    if now != was {
        *world.get::<&mut Transform>(child).expect("just read") = now;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scheduler::SystemArgs;
    use crate::sim::Sim;
    use std::f32::consts::FRAC_PI_2;

    fn named(name: &str, at: Transform) -> (SceneName, Transform) {
        (SceneName(name.to_string()), at)
    }

    fn at(world: &hecs::World, e: hecs::Entity) -> Transform {
        *world.get::<&Transform>(e).unwrap()
    }

    fn turned(position: Vec3, yaw: f32) -> Transform {
        Transform {
            position,
            rotation: Quat::from_rotation_y(yaw),
            ..Transform::default()
        }
    }

    #[test]
    fn a_chain_is_placed_from_the_top_whatever_order_it_was_spawned_in() {
        let mut world = hecs::World::new();
        // Blades on a rotor on a drone, the last first.
        let blades = world.spawn(named("blades", Transform::default()));
        let rotor = world.spawn(named("rotor", Transform::default()));
        let drone = world.spawn(named("drone", turned(Vec3::X * 10.0, FRAC_PI_2)));
        let offset = Transform::from_position(Vec3::X);
        world
            .insert_one(blades, ChildOf::new("rotor").at(turned(Vec3::Y, 0.5)))
            .unwrap();
        world
            .insert_one(rotor, ChildOf::of(&world, drone).at(offset))
            .unwrap();
        place_children(&mut world).unwrap();
        // The drone's x is along -z.
        let (r, b) = (at(&world, rotor), at(&world, blades));
        assert!(r.position.abs_diff_eq(Vec3::new(10.0, 0.0, -1.0), 1e-5));
        assert!(b.position.abs_diff_eq(Vec3::new(10.0, 1.0, -1.0), 1e-5));
        let yaw = Quat::from_rotation_y(FRAC_PI_2 + 0.5);
        assert!(b.rotation.abs_diff_eq(yaw, 1e-5));

        // The same again to the bit.
        place_children(&mut world).unwrap();
        assert_eq!(at(&world, blades), b);
    }

    #[test]
    fn without_an_offset_it_keeps_its_place_on_the_parent() {
        for inherit in [true, false] {
            let mut world = hecs::World::new();
            let parent = world.spawn(named(
                "p",
                Transform {
                    scale: Vec3::splat(2.0),
                    ..turned(Vec3::new(1.0, 2.0, 3.0), 0.7)
                },
            ));
            let stood = Transform {
                scale: Vec3::new(1.0, 3.0, 1.0),
                ..turned(Vec3::new(4.0, 2.5, 0.0), -0.4)
            };
            let mut link = ChildOf::new("p");
            link.inherit_scale = inherit;
            let child = world.spawn((stood, link));
            place_children(&mut world).unwrap();
            let now = at(&world, child);
            assert!(now.position.abs_diff_eq(stood.position, 1e-5));
            assert!(now.rotation.abs_diff_eq(stood.rotation, 1e-5));
            assert!(now.scale.abs_diff_eq(stood.scale, 1e-5));

            // Half the size: the child too, and nearer, if it inherits.
            world.get::<&mut Transform>(parent).unwrap().scale = Vec3::ONE;
            place_children(&mut world).unwrap();
            let apart = at(&world, child).position - Vec3::new(1.0, 2.0, 3.0);
            let before = stood.position - Vec3::new(1.0, 2.0, 3.0);
            let share = if inherit { 0.5 } else { 1.0 };
            assert!(apart.abs_diff_eq(before * share, 1e-5));
            assert!(at(&world, child)
                .scale
                .abs_diff_eq(stood.scale * share, 1e-5));
        }
    }

    #[test]
    fn taken_off_it_stays_where_it_is() {
        let mut world = hecs::World::new();
        let parent = world.spawn(named("p", Transform::default()));
        let offset = Transform::from_position(Vec3::Y);
        let child = world.spawn((Transform::default(), ChildOf::new("p").at(offset)));
        world.get::<&mut Transform>(parent).unwrap().position = Vec3::X * 5.0;
        place_children(&mut world).unwrap();
        world.remove_one::<ChildOf>(child).unwrap();
        world.get::<&mut Transform>(parent).unwrap().position = Vec3::ZERO;
        place_children(&mut world).unwrap();
        assert_eq!(at(&world, child).position, Vec3::new(5.0, 1.0, 0.0));
    }

    #[test]
    fn a_despawned_parent_takes_its_children_with_it_or_lets_go() {
        let mut world = hecs::World::new();
        let drone = world.spawn(named("drone", Transform::from_position(Vec3::X)));
        let rotor = world.spawn((SceneName("rotor".into()), Transform::default()));
        let blades = world.spawn((Transform::default(), ChildOf::new("rotor")));
        let smoke = world.spawn((
            Transform::default(),
            ChildOf::new("drone")
                .at(Transform::from_position(Vec3::Y))
                .detached_by_despawn(),
        ));
        world.insert_one(rotor, ChildOf::new("drone")).unwrap();
        place_children(&mut world).unwrap();
        world.despawn(drone).unwrap();
        // One that takes its name is another entity.
        world.spawn(named("drone", Transform::default()));
        place_children(&mut world).unwrap();
        assert!(!world.contains(rotor) && !world.contains(blades));
        assert_eq!(at(&world, smoke).position, Vec3::new(1.0, 1.0, 0.0));
        assert!(world.get::<&ChildOf>(smoke).is_err());
    }

    #[test]
    fn what_cant_be_placed_fails_naming_the_child() {
        let fails = |world: &mut hecs::World| place_children(world).unwrap_err();
        let child = |link: ChildOf| (SceneName("c".into()), Transform::default(), link);

        let mut world = hecs::World::new();
        world.spawn(child(ChildOf::new("p")));
        let error = fails(&mut world);
        assert_eq!(error.code, "HIERARCHY_UNKNOWN_PARENT");
        assert_eq!(error.entity.as_deref(), Some("c"));
        world.spawn(named("p", Transform::default()));
        world.spawn(named("p", Transform::default()));
        assert!(fails(&mut world).message.contains("2 entities"));

        let mut world = hecs::World::new();
        world.spawn(child(ChildOf::new("p")));
        world.spawn((
            SceneName("p".into()),
            Transform::default(),
            ChildOf::new("c"),
        ));
        let error = fails(&mut world);
        assert_eq!(error.code, "HIERARCHY_CYCLE");
        assert!(error.message.contains("c -> p -> c"), "{}", error.message);

        let mut world = hecs::World::new();
        world.spawn(child(ChildOf::new("p")));
        let p = world.spawn((SceneName("p".into()),));
        assert_eq!(fails(&mut world).code, "HIERARCHY_NO_TRANSFORM");
        let flat = Transform {
            scale: Vec3::new(2.0, 0.5, 2.0),
            ..Transform::default()
        };
        world.insert_one(p, flat).unwrap();
        place_children(&mut world).unwrap();
        let c = world.spawn((
            Transform::default(),
            ChildOf::new("p").at(turned(Vec3::X, 0.3)),
        ));
        let error = fails(&mut world);
        assert_eq!(error.code, "HIERARCHY_INVALID_OFFSET");
        assert!(error.message.contains("inherit_scale = false"));
        world.get::<&mut ChildOf>(c).unwrap().inherit_scale = false;
        place_children(&mut world).unwrap();
        assert_eq!(at(&world, c).position, Vec3::X);
    }

    /// Every system sees children where their parents are.
    #[test]
    fn a_child_is_in_place_for_every_system() {
        struct Seen(Vec<(f32, f32)>);
        fn xs(args: &mut SystemArgs) -> (f32, f32) {
            let x = |e: Option<hecs::Entity>| at(args.world, e.unwrap()).position.x;
            let parent = crate::entity_named(args.world, "p");
            (x(parent), x(crate::entity_named(args.world, "c")))
        }
        fn look(args: &mut SystemArgs) -> Result<(), SystemError> {
            let seen = xs(args);
            args.resources
                .get_or_insert_with(|| Seen(vec![]))
                .0
                .push(seen);
            Ok(())
        }
        fn go(args: &mut SystemArgs) -> Result<(), SystemError> {
            let p = crate::entity_named(args.world, "p").unwrap();
            args.world.get::<&mut Transform>(p).unwrap().position.x += 1.0;
            Ok(())
        }
        let mut sim = Sim::new(1, 1.0 / 60.0);
        sim.scheduler_mut()
            .add_tick_start("look", look)
            .add_system("go", go)
            .add_system("look", look);
        sim.world.spawn((
            SceneName("c".into()),
            Transform::default(),
            ChildOf::new("p").at(Transform::from_position(Vec3::X * 0.5)),
        ));
        sim.world.spawn(named("p", Transform::default()));
        sim.run(2).unwrap();
        let seen = &sim.resources.required::<Seen>().0;
        assert_eq!(seen, &[(0.0, 0.5), (1.0, 1.5), (1.0, 1.5), (2.0, 2.5)]);

        let c = crate::entity_named(&sim.world, "c").unwrap();
        sim.world.get::<&mut ChildOf>(c).unwrap().parent = "gone".into();
        assert_eq!(sim.step().unwrap_err().0, "hierarchy");
    }

    #[test]
    fn its_fields_are_checked_and_dumped_short() {
        let load = |v| serde_json::from_value::<ChildOf>(v).map_err(|e| e.to_string());
        let plain = load(serde_json::json!({"parent": "p"})).unwrap();
        assert_eq!(plain, ChildOf::new("p"));
        assert_eq!(
            serde_json::to_value(&plain).unwrap(),
            serde_json::json!({"parent": "p", "offset": null})
        );
        for (json, says) in [
            (serde_json::json!({}), "parent"),
            (serde_json::json!({"parent": ""}), "empty"),
            (serde_json::json!({"parent": "p", "at": 1}), "at"),
            (serde_json::json!({"parent": "p", "orphan": "x"}), "detach"),
            (
                serde_json::json!({"parent": "p", "offset": {"rotation": [0, 0, 0, 0]}}),
                "non-zero",
            ),
        ] {
            let error = load(json).unwrap_err();
            assert!(error.contains(says), "{error}");
        }
    }
}
