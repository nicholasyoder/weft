/// Every entity spawned from a scene file carries the name its author gave
/// it, so `inspect` output and errors can say that instead of hecs's
/// internal (and spawn-order-derived) entity id.
pub struct SceneName(pub String);

/// The entity named `name` in its scene file (ADR-0120), or by whatever
/// spawned it: `"robot_1/head"` for a prefab's part. `None` when there's
/// none. Names are meant to be unique; the one with the lowest id wins
/// when two share one. It looks through every named entity, so keep what
/// it finds rather than asking every tick.
pub fn entity_named(world: &hecs::World, name: &str) -> Option<hecs::Entity> {
    world
        .query::<&SceneName>()
        .iter()
        .filter(|(_, n)| n.0 == name)
        .map(|(entity, _)| entity)
        .min_by_key(|entity| entity.to_bits())
}

/// What an error calls `entity`: its [`SceneName`], or, for one spawned in
/// Rust or already despawned, its raw id (`3v1`).
pub fn entity_label(world: &hecs::World, entity: hecs::Entity) -> String {
    world
        .get::<&SceneName>(entity)
        .map(|name| name.0.clone())
        .unwrap_or_else(|_| format!("{entity:?}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_entity_is_found_by_its_whole_name() {
        let mut world = hecs::World::new();
        world.spawn(());
        let head = world.spawn((SceneName("robot/head".to_string()),));
        world.spawn((SceneName("robot/head".to_string()),));
        assert_eq!(entity_named(&world, "robot/head"), Some(head));
        assert_eq!(entity_named(&world, "robot"), None);
    }
}
