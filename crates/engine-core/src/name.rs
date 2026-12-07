/// Every entity spawned from a scene file carries the name its author gave
/// it, so `inspect` output and errors can say that instead of hecs's
/// internal (and spawn-order-derived) entity id.
pub struct SceneName(pub String);

/// What an error calls `entity`: its [`SceneName`], or, for one spawned in
/// Rust or already despawned, its raw id (`3v1`).
pub fn entity_label(world: &hecs::World, entity: hecs::Entity) -> String {
    world
        .get::<&SceneName>(entity)
        .map(|name| name.0.clone())
        .unwrap_or_else(|_| format!("{entity:?}"))
}
