use engine_core::inspect::ComponentDumper;
use engine_core::scheduler::System;

/// Deserializes one named component's JSON representation (converted from
/// its TOML table in the scene file) and adds it to the entity under
/// construction. Mirrors `ComponentDumper` but in the opposite direction.
pub type ComponentLoader =
    fn(serde_json::Value, &mut hecs::EntityBuilder) -> Result<(), serde_json::Error>;

/// Predicate evaluated on a built entity to decide whether a conditional
/// component conflict applies (returns `true` if the combination is forbidden).
pub type ConflictPredicate = fn(&hecs::EntityBuilder) -> bool;

#[derive(Default, Clone)]
pub struct ComponentRegistry {
    entries: Vec<(&'static str, ComponentLoader, ComponentDumper)>,
    /// Component -> the components an entity with it must also have
    /// (ADR-0064), in declaration order.
    requires: Vec<(&'static str, &'static [&'static str])>,
    /// Component -> the components an entity with it must not also have
    /// (ADR-0078), in declaration order, with an optional conditional predicate.
    excludes: Vec<(
        &'static str,
        &'static [&'static str],
        Option<ConflictPredicate>,
    )>,
    /// Components a script's write replaces whole instead of merging over
    /// (ADR-0080): their dump isn't what their loader reads.
    written_whole: Vec<&'static str>,
}

impl ComponentRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Declares that a script returning `component` replaces it whole
    /// rather than merging the returned fields over its current dump
    /// (ADR-0080). Declare it for a component whose dump its loader can't
    /// read back: a summary, like `Scatter`'s.
    pub fn written_whole(&mut self, component: &'static str) -> &mut Self {
        self.written_whole.push(component);
        self
    }

    /// Whether a script's write replaces `component` whole (see
    /// [`Self::written_whole`]).
    pub fn is_written_whole(&self, component: &str) -> bool {
        self.written_whole.contains(&component)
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
    /// does nothing, silently, without its companions. A need written
    /// `"A|B"` is met by either (ADR-0090: a `MovedBy` body's controller,
    /// first- or third-person), and is reported missing as written.
    /// Calling it again for the same component adds to its list.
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
        self.excludes.push((component, others, None));
        self
    }

    /// Like [`Self::exclude`], but the conflict applies only when `predicate`
    /// returns `true` for the loaded entity.
    pub fn exclude_when(
        &mut self,
        component: &'static str,
        others: &'static [&'static str],
        predicate: ConflictPredicate,
    ) -> &mut Self {
        self.excludes.push((component, others, Some(predicate)));
        self
    }

    /// The first component `has` reports present (in declaration order)
    /// with any of its excluded components (see [`Self::exclude`]) also
    /// present, with those in declaration order.
    pub fn first_conflict(
        &self,
        has: impl Fn(&str) -> bool,
    ) -> Option<(&'static str, Vec<&'static str>)> {
        self.first_conflict_with(has, None)
    }

    /// Like [`Self::first_conflict`], also evaluating conditional predicates
    /// registered via [`Self::exclude_when`] against `builder`.
    pub fn first_conflict_in(
        &self,
        has: impl Fn(&str) -> bool,
        builder: &hecs::EntityBuilder,
    ) -> Option<(&'static str, Vec<&'static str>)> {
        self.first_conflict_with(has, Some(builder))
    }

    fn first_conflict_with(
        &self,
        has: impl Fn(&str) -> bool,
        builder: Option<&hecs::EntityBuilder>,
    ) -> Option<(&'static str, Vec<&'static str>)> {
        let mut seen: Vec<&'static str> = Vec::new();
        for &(component, _, _) in &self.excludes {
            if seen.contains(&component) || !has(component) {
                continue;
            }
            seen.push(component);
            let mut found: Vec<&'static str> = Vec::new();
            for &(_, others, pred) in self.excludes.iter().filter(|(c, _, _)| *c == component) {
                if let Some(p) = pred {
                    if let Some(b) = builder {
                        if !p(b) {
                            continue;
                        }
                    }
                }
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
    pub fn first_missing(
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
                    // `A|B`: either will do.
                    if !need.split('|').any(&has) && !missing.contains(&need) {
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

    /// Every component's dumper, in registration order.
    pub fn dumpers(&self) -> Vec<ComponentDumper> {
        self.entries.iter().map(|(_, _, d)| *d).collect()
    }
}

#[derive(Default)]
pub struct SystemRegistry {
    entries: Vec<(&'static str, System)>,
    /// System -> the hook a scene scheduling it also runs at the start of
    /// every tick (ADR-0080).
    tick_starts: Vec<(&'static str, System)>,
}

impl SystemRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, name: &'static str, system: System) -> &mut Self {
        self.entries.push((name, system));
        self
    }

    /// Declares that a scene scheduling `system` also runs `hook` at the
    /// start of every tick, before any system (ADR-0080), under the same
    /// name: physics registers new bodies there, so the systems before it
    /// can already move and query them.
    pub fn tick_start(&mut self, system: &'static str, hook: System) -> &mut Self {
        self.tick_starts.push((system, hook));
        self
    }

    pub(crate) fn find(&self, name: &str) -> Option<System> {
        self.entries
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, s)| *s)
    }

    pub(crate) fn find_tick_start(&self, name: &str) -> Option<System> {
        self.tick_starts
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
    fn a_need_with_alternatives_is_met_by_either() {
        let mut registry = ComponentRegistry::new();
        registry.require("MovedBy", &["FirstPerson|ThirdPerson"]);
        let has = |present: &'static [&'static str]| move |name: &str| present.contains(&name);
        assert_eq!(
            registry.first_missing(has(&["MovedBy", "ThirdPerson"])),
            None
        );
        assert_eq!(
            registry.first_missing(has(&["MovedBy", "FirstPerson"])),
            None
        );
        assert_eq!(
            registry.first_missing(has(&["MovedBy"])),
            Some(("MovedBy", vec!["FirstPerson|ThirdPerson"]))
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
