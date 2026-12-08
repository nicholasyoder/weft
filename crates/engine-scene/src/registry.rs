use engine_core::inspect::ComponentDumper;
use engine_core::scheduler::System;

/// Deserializes one named component's JSON representation (converted from
/// its TOML table in the scene file) and adds it to the entity under
/// construction. Mirrors `ComponentDumper` but in the opposite direction.
pub type ComponentLoader =
    fn(serde_json::Value, &mut hecs::EntityBuilder) -> Result<(), serde_json::Error>;

#[derive(Default)]
pub struct ComponentRegistry {
    entries: Vec<(&'static str, ComponentLoader, ComponentDumper)>,
    /// Component -> the components an entity with it must also have
    /// (ADR-0064), in declaration order.
    requires: Vec<(&'static str, &'static [&'static str])>,
    /// Component -> the components an entity with it must not also have
    /// (ADR-0078), in declaration order.
    excludes: Vec<(&'static str, &'static [&'static str])>,
}

impl ComponentRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(
        &mut self,
        name: &'static str,
        loader: ComponentLoader,
        dumper: ComponentDumper,
    ) -> &mut Self {
        self.entries.push((name, loader, dumper));
        self
    }

    /// Looks up a component's loader by the name scene files (and, per
    /// ADR-0006, Lua scripts writing values back) reference it by.
    pub fn loader(&self, name: &str) -> Option<ComponentLoader> {
        self.entries
            .iter()
            .find(|(n, _, _)| *n == name)
            .map(|(_, l, _)| *l)
    }

    /// Declares that an entity with `component` must also have every one
    /// of `needs` (ADR-0064): a scene entity that has it without them fails
    /// to load with `SCENE_MISSING_COMPONENT`, instead of being skipped by
    /// whichever system needed the pair (a `RigidBody` without a
    /// `Transform`, left out of physics). Declare it for a component that
    /// does nothing, silently, without its companions. Calling it again for
    /// the same component adds to its list.
    pub fn require(
        &mut self,
        component: &'static str,
        needs: &'static [&'static str],
    ) -> &mut Self {
        self.requires.push((component, needs));
        self
    }

    /// Declares that an entity with `component` must not also have any of
    /// `others` (ADR-0078): a scene entity with both fails to load with
    /// `SCENE_COMPONENT_CONFLICT`. Declare it for pairs that would load
    /// and run but do something other than the scene says (a collider on
    /// a `Scatter`, which collides once, at the entity, not at every
    /// placement). Calling it again for the same component adds to its
    /// list.
    pub fn exclude(
        &mut self,
        component: &'static str,
        others: &'static [&'static str],
    ) -> &mut Self {
        self.excludes.push((component, others));
        self
    }

    /// The first component `has` reports present (in declaration order)
    /// with any of its excluded components (see [`Self::exclude`]) also
    /// present, with those in declaration order.
    pub(crate) fn first_conflict(
        &self,
        has: impl Fn(&str) -> bool,
    ) -> Option<(&'static str, Vec<&'static str>)> {
        let mut seen: Vec<&'static str> = Vec::new();
        for &(component, _) in &self.excludes {
            if seen.contains(&component) || !has(component) {
                continue;
            }
            seen.push(component);
            let mut found: Vec<&'static str> = Vec::new();
            for &(_, others) in self.excludes.iter().filter(|(c, _)| *c == component) {
                for &other in others {
                    if has(other) && !found.contains(&other) {
                        found.push(other);
                    }
                }
            }
            if !found.is_empty() {
                return Some((component, found));
            }
        }
        None
    }

    /// The first component `has` reports present whose declared companions
    /// (see [`Self::require`]) aren't all present, with the missing ones in
    /// declaration order. Components are checked in declaration order, so
    /// the result is deterministic.
    pub(crate) fn first_missing(
        &self,
        has: impl Fn(&str) -> bool,
    ) -> Option<(&'static str, Vec<&'static str>)> {
        let mut seen: Vec<&'static str> = Vec::new();
        for &(component, _) in &self.requires {
            if seen.contains(&component) || !has(component) {
                continue;
            }
            seen.push(component);
            let mut missing: Vec<&'static str> = Vec::new();
            for &(_, needs) in self.requires.iter().filter(|(c, _)| *c == component) {
                for &need in needs {
                    if !has(need) && !missing.contains(&need) {
                        missing.push(need);
                    }
                }
            }
            if !missing.is_empty() {
                return Some((component, missing));
            }
        }
        None
    }

    pub(crate) fn dumpers(&self) -> Vec<ComponentDumper> {
        self.entries.iter().map(|(_, _, d)| *d).collect()
    }
}

#[derive(Default)]
pub struct SystemRegistry {
    entries: Vec<(&'static str, System)>,
}

impl SystemRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, name: &'static str, system: System) -> &mut Self {
        self.entries.push((name, system));
        self
    }

    pub(crate) fn find(&self, name: &str) -> Option<System> {
        self.entries
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, s)| *s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_missing_follows_declaration_order_and_merges_repeats() {
        let mut registry = ComponentRegistry::new();
        registry
            .require("Door", &["Transform"])
            .require("Body", &["Transform", "Shape"])
            .require("Door", &["Body", "Transform"]);
        let has = |present: &'static [&'static str]| move |name: &str| present.contains(&name);

        assert_eq!(registry.first_missing(has(&["Transform"])), None);
        assert_eq!(
            registry.first_missing(has(&["Door"])),
            Some(("Door", vec!["Transform", "Body"]))
        );
        assert_eq!(
            registry.first_missing(has(&["Door", "Body"])),
            Some(("Door", vec!["Transform"]))
        );
        assert_eq!(
            registry.first_missing(has(&["Door", "Transform"])),
            Some(("Door", vec!["Body"]))
        );
        assert_eq!(
            registry.first_missing(has(&["Body", "Door", "Transform"])),
            Some(("Body", vec!["Shape"]))
        );
    }

    #[test]
    fn first_conflict_names_every_excluded_component_present() {
        let mut registry = ComponentRegistry::new();
        registry
            .exclude("Spread", &["Body", "Light"])
            .exclude("Spread", &["Sound", "Body"]);
        let has = |present: &'static [&'static str]| move |name: &str| present.contains(&name);
        assert_eq!(registry.first_conflict(has(&["Spread", "Mesh"])), None);
        assert_eq!(registry.first_conflict(has(&["Body", "Light"])), None);
        assert_eq!(
            registry.first_conflict(has(&["Sound", "Body", "Spread"])),
            Some(("Spread", vec!["Body", "Sound"]))
        );
    }
}
