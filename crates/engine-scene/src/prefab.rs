//! Prefab expansion (ADR-0035, ADR-0056): turns the scene's `[[entity]]`
//! list, some of which instantiate a `[prefab.<name>]`, into the flat list
//! of entities to spawn, before any component is deserialized. A prefab's
//! part can itself place another prefab, to any depth, so a kit is a
//! library of module prefabs and a wall is a prefab placing them.
//! Everything here is plain data in, plain data out, so expansion is
//! deterministic by construction: entities come out in file order, and an
//! instance's parts (and their nested parts) in the order the prefabs list
//! them.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

use engine_core::Transform;
use glam::Quat;
use serde_json::Value;

use crate::error::{PrefabUser, SceneError};
use crate::format::{EntityDef, PartOverrideDef, PrefabDef, PrefabFileDef, SceneDef};

/// The engine's placement component. Unlike every other component, it's
/// composed through the prefab layers rather than merged.
const TRANSFORM: &str = "Transform";

/// Settles a placement on the terrain (ADR-0075). Like `Transform`, it
/// belongs to a placement, so a multi-part instance can set it, and it
/// layers through the placement frames rather than the part overrides.
const GROUNDED: &str = "Grounded";

/// Draws a placement at many placements (ADR-0078). Like `Grounded`, it
/// belongs to a placement, so a multi-part instance (or a part placing a
/// prefab) can set it and every entity it spawns is scattered alike.
const SCATTER: &str = "Scatter";

/// Bends a placement in the wind (ADR-0082). Like `Scatter`, it belongs to
/// a placement: the meshes of one thing sway alike, so a multi-part
/// instance (or a part placing a kit's module) sets it for every entity
/// it spawns.
const SWAY: &str = "Sway";

/// Animates a placement (ADR-0087). Like `Sway`, it belongs to a
/// placement: one character's skinned meshes share one skeleton, so a
/// multi-part instance sets it once. The expansion puts it on the
/// placement's first skinned entity and a `PosedBy` naming that entity on
/// each other skinned one.
const ANIMATOR: &str = "Animator";

/// What a placement's other skinned entities get in place of its
/// `Animator`: the entity whose animator poses them.
const POSED_BY: &str = "PosedBy";

/// Holds an entity to a joint of an animator's skeleton (ADR-0098). In an
/// animated placement it can leave out `animator`: the expansion names the
/// entity it gave the placement's `Animator`.
const ATTACHED_TO: &str = "AttachedTo";

/// Keeps an entity on another (ADR-0125). It belongs to a placement: on a
/// part that places a prefab, it holds what that prefab leaves free. In a
/// prefab it names one of its parts, which the expansion makes the whole
/// name.
const CHILD_OF: &str = "ChildOf";

/// The components that belong to a placement rather than to one entity.
fn placement(component: &str) -> bool {
    component == TRANSFORM
        || component == GROUNDED
        || component == SCATTER
        || component == SWAY
        || component == ANIMATOR
        || component == CHILD_OF
}

type Components = BTreeMap<String, toml::Value>;
type PartOverrides = BTreeMap<String, PartOverrideDef>;

/// One entity to spawn, after expansion.
pub(crate) struct Expanded {
    pub name: String,
    /// The prefab that defines it (the innermost one, for a nested part),
    /// if any. Dumped as `ScenePrefab`.
    pub prefab: Option<String>,
    pub components: BTreeMap<String, Value>,
    /// For a `Grounded` entity expanded from a prefab, the composed
    /// `Transform` of the placement that set it (ADR-0075), which every
    /// entity of that placement settles with.
    pub anchor: Option<Transform>,
}

/// Every prefab a scene can see, with where each was defined.
pub(crate) struct Library {
    prefabs: BTreeMap<String, (PrefabDef, String)>,
    /// Every prefab's leaves: the part paths of the entities an instance of
    /// it spawns (`""` for a prefab without parts), in spawn order.
    leaves: BTreeMap<String, Vec<String>>,
    empty: Components,
}

/// One entity an instance spawns, before its layers are flattened.
struct Leaf<'a> {
    /// Its path below the instance: `""` for a prefab without parts,
    /// `lid`, or `wall_3/glass` through a nested prefab.
    path: String,
    /// The innermost prefab, whose part (or body) this is.
    prefab: &'a str,
    /// Every prefab from the instance's down to `prefab`.
    chain: Vec<&'a str>,
    /// Component layers, highest precedence first.
    layers: Vec<&'a Components>,
    /// `Transform` frames, outermost first.
    frames: Vec<&'a Components>,
}

/// `path` with `.` dropped and `..` folded into the component before it,
/// without touching the filesystem, so one library reached by two relative
/// routes (`kit/../shared.toml` and `shared.toml`) is one file.
pub fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => match out.components().next_back() {
                Some(Component::Normal(_)) => {
                    out.pop();
                }
                Some(Component::RootDir | Component::Prefix(_)) => {}
                _ => out.push(".."),
            },
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Reads library files, following their own `prefab_files`.
struct Includes<'p> {
    path_str: &'p str,
    /// Every file read, in first-read order (each once).
    files: Vec<PathBuf>,
    /// The scene, then the libraries being read, outermost first.
    stack: Vec<PathBuf>,
}

impl Includes<'_> {
    fn include(
        &mut self,
        library: &mut Library,
        from_dir: &Path,
        entry: &str,
    ) -> Result<(), SceneError> {
        let file = normalize(&from_dir.join(entry));
        let file_str = file.display().to_string();
        if self.stack.contains(&file) {
            let start = self.stack.iter().position(|f| f == &file).unwrap_or(0);
            let mut chain: Vec<String> = self.stack[start..]
                .iter()
                .map(|f| f.display().to_string())
                .collect();
            chain.push(file_str);
            return Err(SceneError::PrefabIncludeCycle {
                path: self.path_str.to_string(),
                chain,
            });
        }
        if self.files.contains(&file) {
            return Ok(()); // a diamond: already read through another library
        }
        let included_from: Vec<String> = self.stack[1..]
            .iter()
            .map(|f| f.display().to_string())
            .collect();
        // Reached, even if it fails to read or parse below: `--watch`
        // watches it either way.
        self.files.push(file.clone());
        let text = std::fs::read_to_string(&file).map_err(|e| SceneError::PrefabReadFailed {
            path: self.path_str.to_string(),
            file: file_str.clone(),
            included_from: included_from.clone(),
            source: e,
        })?;
        let parsed: PrefabFileDef =
            toml::from_str(&text).map_err(|e| SceneError::PrefabParseFailed {
                path: self.path_str.to_string(),
                file: file_str.clone(),
                included_from,
                source: Box::new(e),
            })?;
        for (name, def) in parsed.prefabs {
            library.insert(self.path_str, name, def, &file_str)?;
        }

        let dir = file.parent().map(Path::to_path_buf).unwrap_or_default();
        self.stack.push(file);
        for entry in &parsed.prefab_files {
            self.include(library, &dir, entry)?;
        }
        self.stack.pop();
        Ok(())
    }
}

impl Library {
    /// Collects the scene's own `[prefab.*]` tables, then each
    /// `prefab_files` entry in order, resolved against the scene file's
    /// directory, and each library's own `prefab_files`, resolved against
    /// that library's directory. Returns the library, and adds every file
    /// reached to `reached`, once each, even on failure (for `--watch` and
    /// packaging). Every prefab is validated
    /// here, used or not, so a broken library fails on load rather than on
    /// the first scene that uses the broken entry.
    pub(crate) fn gather(
        scene_path: &Path,
        path_str: &str,
        scene: &mut SceneDef,
        reached: &mut Vec<PathBuf>,
    ) -> Result<Self, SceneError> {
        let mut library = Self {
            prefabs: BTreeMap::new(),
            leaves: BTreeMap::new(),
            empty: Components::new(),
        };
        for (name, def) in std::mem::take(&mut scene.prefabs) {
            library.insert(path_str, name, def, path_str)?;
        }

        let scene_file = normalize(scene_path);
        let dir = scene_file
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_default();
        let mut includes = Includes {
            path_str,
            files: Vec::new(),
            stack: vec![scene_file],
        };
        let included = scene
            .prefab_files
            .iter()
            .try_for_each(|entry| includes.include(&mut library, &dir, entry));
        reached.extend(includes.files);
        included?;

        for (name, (def, _)) in &library.prefabs {
            validate(path_str, name, def)?;
        }
        library.check_references(path_str)?;
        library.check_cycles(path_str)?;
        let names: Vec<String> = library.prefabs.keys().cloned().collect();
        for name in &names {
            library.compute_leaves(name);
        }
        library.check_nested_overrides(path_str)?;
        Ok(library)
    }

    pub(crate) fn contains(&self, prefab: &str) -> bool {
        self.prefabs.contains_key(prefab)
    }

    fn insert(
        &mut self,
        path_str: &str,
        name: String,
        def: PrefabDef,
        defined_in: &str,
    ) -> Result<(), SceneError> {
        if let Some((_, first)) = self.prefabs.get(&name) {
            return Err(SceneError::DuplicatePrefab {
                path: path_str.to_string(),
                prefab: name,
                defined_in: [first.clone(), defined_in.to_string()],
            });
        }
        self.prefabs.insert(name, (def, defined_in.to_string()));
        Ok(())
    }

    /// Every part's `prefab` names a prefab that exists.
    fn check_references(&self, path_str: &str) -> Result<(), SceneError> {
        for (name, (def, _)) in &self.prefabs {
            for part in &def.parts {
                if let Some(target) = &part.prefab {
                    if !self.prefabs.contains_key(target) {
                        return Err(SceneError::UnknownPrefab {
                            path: path_str.to_string(),
                            used_by: PrefabUser::Part {
                                prefab: name.clone(),
                                part: part.name.clone(),
                            },
                            prefab: target.clone(),
                            available: self.prefabs.keys().cloned().collect(),
                        });
                    }
                }
            }
        }
        Ok(())
    }

    /// No prefab places itself, directly or through others. A depth-first
    /// walk in name order, so the cycle reported is always the same one.
    fn check_cycles(&self, path_str: &str) -> Result<(), SceneError> {
        fn visit<'a>(
            library: &'a Library,
            name: &'a str,
            stack: &mut Vec<&'a str>,
            done: &mut BTreeSet<&'a str>,
        ) -> Result<(), Vec<String>> {
            if done.contains(name) {
                return Ok(());
            }
            if let Some(start) = stack.iter().position(|n| *n == name) {
                let mut chain: Vec<String> = stack[start..].iter().map(|n| n.to_string()).collect();
                chain.push(name.to_string());
                return Err(chain);
            }
            stack.push(name);
            for part in &library.prefabs[name].0.parts {
                if let Some(target) = &part.prefab {
                    visit(library, target, stack, done)?;
                }
            }
            stack.pop();
            done.insert(name);
            Ok(())
        }
        let mut done = BTreeSet::new();
        for name in self.prefabs.keys() {
            visit(self, name, &mut Vec::new(), &mut done).map_err(|chain| {
                SceneError::PrefabCycle {
                    path: path_str.to_string(),
                    chain,
                }
            })?;
        }
        Ok(())
    }

    /// Fills `leaves` for `name` and everything it places. Only called
    /// once cycles are ruled out.
    fn compute_leaves(&mut self, name: &str) -> Vec<String> {
        if let Some(leaves) = self.leaves.get(name) {
            return leaves.clone();
        }
        let parts: Vec<(String, Option<String>)> = self.prefabs[name]
            .0
            .parts
            .iter()
            .map(|p| (p.name.clone(), p.prefab.clone()))
            .collect();
        let leaves = if parts.is_empty() {
            vec![String::new()]
        } else {
            let mut leaves = Vec::new();
            for (part, target) in parts {
                match target {
                    None => leaves.push(part),
                    Some(target) => {
                        for sub in self.compute_leaves(&target) {
                            leaves.push(join(&part, &sub));
                        }
                    }
                }
            }
            leaves
        };
        self.leaves.insert(name.to_string(), leaves.clone());
        leaves
    }

    /// A part that places another prefab overrides it only the ways an
    /// `[[entity]]` instance could.
    fn check_nested_overrides(&self, path_str: &str) -> Result<(), SceneError> {
        for (name, (def, _)) in &self.prefabs {
            for part in &def.parts {
                let Some(target) = &part.prefab else {
                    continue;
                };
                self.check_overrides(
                    target,
                    &part.components,
                    &part.parts,
                    &format!("[prefab.{name}.part.parts.<part>.components.<Component>]"),
                )
                .map_err(|(sub, reason)| SceneError::InvalidPrefab {
                    path: path_str.to_string(),
                    prefab: name.clone(),
                    part: Some(match &sub {
                        Some(sub) => join(&part.name, sub),
                        None => part.name.clone(),
                    }),
                    reason: format!("part '{}' {reason}", part.name),
                })?;
            }
        }
        Ok(())
    }

    /// Checks one instance's overrides against the prefab it places: an
    /// `[[entity]]`'s, or a nested part's. On failure, the part path the
    /// problem is at (if any) and why, phrased after the instance's name.
    /// `hint` is the table that would override one part.
    fn check_overrides(
        &self,
        prefab_name: &str,
        components: &Components,
        parts: &PartOverrides,
        hint: &str,
    ) -> Result<(), (Option<String>, String)> {
        let (prefab, _) = &self.prefabs[prefab_name];
        let leaves = &self.leaves[prefab_name];
        if prefab.parts.is_empty() {
            if let Some(part) = parts.keys().next() {
                return Err((
                    Some(part.clone()),
                    format!(
                        "overrides part '{part}', but prefab '{prefab_name}' has no parts; \
                         override its components with [entity.components.<Component>]"
                    ),
                ));
            }
            return Ok(());
        }
        let part_names = || leaves.join(", ");
        if let Some(component) = components.keys().find(|c| !placement(c)) {
            return Err((
                None,
                format!(
                    "overrides `{component}` on multi-part prefab '{prefab_name}'; say which \
                     part with {} (parts: {})",
                    hint.replace("<Component>", component),
                    part_names()
                ),
            ));
        }
        for (part, overrides) in parts {
            if !leaves.contains(part) {
                return Err((
                    Some(part.clone()),
                    format!(
                        "overrides unknown part '{part}' of prefab '{prefab_name}' (parts: {})",
                        part_names()
                    ),
                ));
            }
            if let Some(component) = overrides.components.keys().find(|c| placement(c)) {
                return Err((
                    Some(part.clone()),
                    format!(
                        "overrides `{component}` on part '{part}'; a part's placement comes from \
                         the prefab, and the instance's own {component} applies to every part"
                    ),
                ));
            }
        }
        Ok(())
    }

    /// The entities one instance of `prefab_name` spawns, with the
    /// instance's own `components` and `parts` overrides layered on, in
    /// part order. A part that places another prefab contributes that
    /// prefab's leaves, each under `<part>/`, with this prefab's per-path
    /// overrides above them and its shared components below them.
    fn instantiate<'a>(
        &'a self,
        prefab_name: &'a str,
        components: &'a Components,
        parts: &'a PartOverrides,
    ) -> Vec<Leaf<'a>> {
        let (prefab, _) = &self.prefabs[prefab_name];
        if prefab.parts.is_empty() {
            return vec![Leaf {
                path: String::new(),
                prefab: prefab_name,
                chain: vec![prefab_name],
                layers: vec![components, &prefab.components],
                frames: vec![components, &prefab.components],
            }];
        }
        let overrides = |path: &str| parts.get(path).map_or(&self.empty, |o| &o.components);
        let mut leaves = Vec::new();
        for part in &prefab.parts {
            match &part.prefab {
                None => leaves.push(Leaf {
                    path: part.name.clone(),
                    prefab: prefab_name,
                    chain: vec![prefab_name],
                    layers: vec![
                        components,
                        overrides(&part.name),
                        &part.components,
                        &prefab.components,
                    ],
                    frames: vec![components, &prefab.components, &part.components],
                }),
                Some(target) => {
                    for sub in self.instantiate(target, &part.components, &part.parts) {
                        let path = join(&part.name, &sub.path);
                        let mut layers = vec![components, overrides(&path)];
                        layers.extend(sub.layers);
                        layers.push(&prefab.components);
                        let mut frames = vec![components, &prefab.components];
                        frames.extend(sub.frames);
                        let mut chain = vec![prefab_name];
                        chain.extend(sub.chain);
                        leaves.push(Leaf {
                            path,
                            prefab: sub.prefab,
                            chain,
                            layers,
                            frames,
                        });
                    }
                }
            }
        }
        leaves
    }

    /// Expands one `[[entity]]` into the entities it spawns: itself, if it
    /// isn't a prefab instance; one entity named after it, for a prefab
    /// without parts; or one `<entity>/<part path>` per leaf.
    pub(crate) fn expand(
        &self,
        path_str: &str,
        entity: &EntityDef,
    ) -> Result<Vec<Expanded>, SceneError> {
        let instance_error = |part: Option<&str>, reason: String| SceneError::InvalidInstance {
            path: path_str.to_string(),
            entity: entity.name.clone(),
            prefab: entity.prefab.clone(),
            part: part.map(str::to_string),
            reason,
        };

        let Some(prefab_name) = &entity.prefab else {
            if let Some(part) = entity.parts.keys().next() {
                return Err(instance_error(
                    Some(part),
                    "sets `parts` overrides without a `prefab` to apply them to".to_string(),
                ));
            }
            return Ok(vec![Expanded {
                name: entity.name.clone(),
                prefab: None,
                anchor: None,
                components: entity
                    .components
                    .iter()
                    .map(|(name, value)| (name.clone(), to_json(value)))
                    .collect(),
            }]);
        };

        if !self.prefabs.contains_key(prefab_name) {
            return Err(SceneError::UnknownPrefab {
                path: path_str.to_string(),
                used_by: PrefabUser::Entity(entity.name.clone()),
                prefab: prefab_name.clone(),
                available: self.prefabs.keys().cloned().collect(),
            });
        }
        self.check_overrides(
            prefab_name,
            &entity.components,
            &entity.parts,
            "[entity.parts.<part>.components.<Component>]",
        )
        .map_err(|(part, reason)| instance_error(part.as_deref(), reason))?;

        let mut expanded = Vec::new();
        // Per entity: the placement its `Animator` belongs to (ADR-0087),
        // as the part path of the frame that set it.
        let mut animated = Vec::new();
        for leaf in self.instantiate(prefab_name, &entity.components, &entity.parts) {
            let name = join(&entity.name, &leaf.path);
            let mut layered = layer(&leaf.layers, &leaf.frames).map_err(|reason| match reason {
                LayerError::Transform(source) => SceneError::ComponentDeserializeFailed {
                    path: path_str.to_string(),
                    entity: name.clone(),
                    prefab: Some(leaf.prefab.to_string()),
                    component: TRANSFORM.to_string(),
                    source,
                },
                LayerError::Shear => instance_error(
                    (!leaf.path.is_empty()).then_some(leaf.path.as_str()),
                    format!(
                        "places prefab '{prefab_name}' with a non-uniform scale over a \
                         rotated part ('{name}', through {}); the composed Transform would \
                         shear, which a Transform can't represent. Use a uniform scale, or \
                         drop the part's rotation",
                        leaf.chain.join(" -> ")
                    ),
                ),
            })?;
            if let Some(link) = self
                .child_of(&entity.name, &leaf)
                .map_err(|reason| instance_error(Some(&leaf.path), reason))?
            {
                layered.components.insert(CHILD_OF.to_string(), link);
            }
            animated.push(
                layered
                    .animator_frame
                    .map(|frame| frame_placement(&leaf.path, frame)),
            );
            expanded.push(Expanded {
                name,
                prefab: Some(leaf.prefab.to_string()),
                components: layered.components,
                anchor: layered.anchor,
            });
        }
        one_animator_per_placement(&mut expanded, &animated);
        Ok(expanded)
    }

    /// `leaf`'s `ChildOf` (ADR-0125), in an instance named `instance`: the
    /// innermost frame's that gives it one, so a module's own parts stay on
    /// each other and what it leaves free goes on what the module is put
    /// on. Its `parent` is a part of the prefab whose file the frame is in,
    /// or a whole name in the scene's own. A prefab's shared `ChildOf`
    /// doesn't put the part it names on itself.
    fn child_of(&self, instance: &str, leaf: &Leaf) -> Result<Option<Value>, String> {
        for (i, frame) in leaf.frames.iter().enumerate().rev() {
            let Some(link) = frame.get(CHILD_OF) else {
                continue;
            };
            let mut link = to_json(link);
            // The instance's own is the scene's; the rest come two to a
            // level (see `frame_placement`): a prefab's shared components,
            // then its part's.
            let Some(level) = i.checked_sub(1).map(|i| i / 2) else {
                return Ok(Some(link));
            };
            // One that isn't a string is the loader's to refuse.
            let Some(parent) = link.get("parent").and_then(Value::as_str) else {
                return Ok(Some(link));
            };
            let prefab = leaf.chain[level];
            let parts = &self.leaves[prefab];
            if !parts.iter().any(|p| p == parent && !p.is_empty()) {
                return Err(match parts.as_slice() {
                    [only] if only.is_empty() => format!(
                        "is a ChildOf '{parent}', but prefab '{prefab}' has no parts: put the \
                         ChildOf on the instance, or on the part that places it"
                    ),
                    _ => format!(
                        "is a ChildOf '{parent}', which isn't a part of prefab '{prefab}' \
                         (parts: {})",
                        parts.join(", ")
                    ),
                });
            }
            let scope: Vec<&str> = leaf.path.split('/').take(level).collect();
            let path = join(&scope.join("/"), parent);
            let path = path.trim_start_matches('/');
            if path == leaf.path {
                continue;
            }
            link["parent"] = join(instance, path).into();
            return Ok(Some(link));
        }
        Ok(None)
    }
}

/// The part path of the placement a frame at `frame` (an index into a
/// leaf's frames) belongs to, for the leaf at `path`. A leaf's frames come
/// two to a level, the placing part's (or the instance's) components and
/// its prefab's, outermost first, then a plain part's own: so a frame's
/// level is `frame / 2`, and its placement the first that many segments of
/// the path (`""` for the whole instance).
fn frame_placement(path: &str, frame: usize) -> String {
    path.split('/')
        .take(frame / 2)
        .collect::<Vec<_>>()
        .join("/")
}

/// One `Animator` per animated placement (ADR-0087): of the entities whose
/// `Animator` came from one placement (`animated`, per entity), the first
/// with a skinned `MeshRef` (else the first) keeps it, and every other
/// skinned one gets a `PosedBy` naming it instead (unless it names one
/// itself). The rest just lose it. An `AttachedTo` that doesn't name an
/// animator gets that entity's name too (ADR-0098).
fn one_animator_per_placement(expanded: &mut [Expanded], animated: &[Option<String>]) {
    let skinned = |e: &Expanded| {
        e.components
            .get("MeshRef")
            .and_then(|m| m.get("skin"))
            .is_some_and(|skin| !skin.is_null())
    };
    let mut placements: Vec<&String> = Vec::new();
    for placement in animated.iter().flatten() {
        if !placements.contains(&placement) {
            placements.push(placement);
        }
    }
    for placement in placements {
        let members: Vec<usize> = (0..expanded.len())
            .filter(|&i| animated[i].as_ref() == Some(placement))
            .collect();
        let leader = members
            .iter()
            .copied()
            .find(|&i| skinned(&expanded[i]))
            .unwrap_or(members[0]);
        let leader_name = expanded[leader].name.clone();
        for &i in &members {
            if i == leader {
                continue;
            }
            let posed = skinned(&expanded[i]);
            let components = &mut expanded[i].components;
            components.remove(ANIMATOR);
            if let Some(Value::Object(attached)) = components.get_mut(ATTACHED_TO) {
                attached
                    .entry("animator")
                    .or_insert_with(|| leader_name.clone().into());
            }
            if posed && !components.contains_key(POSED_BY) {
                components.insert(
                    POSED_BY.to_string(),
                    serde_json::json!({ "animator": leader_name }),
                );
            }
        }
    }
}

/// `<parent>/<child>`, or `parent` alone when `child` is empty (a nested
/// prefab without parts is one entity, named after the part placing it).
fn join(parent: &str, child: &str) -> String {
    if child.is_empty() {
        parent.to_string()
    } else {
        format!("{parent}/{child}")
    }
}

/// A prefab that couldn't expand into anything sensible. Checked for every
/// prefab in the library, used or not.
fn validate(path_str: &str, name: &str, def: &PrefabDef) -> Result<(), SceneError> {
    let invalid = |part: Option<&str>, reason: String| SceneError::InvalidPrefab {
        path: path_str.to_string(),
        prefab: name.to_string(),
        part: part.map(str::to_string),
        reason,
    };
    if def.components.is_empty() && def.parts.is_empty() {
        return Err(invalid(
            None,
            "defines no components and no parts, so an instance of it would be empty".to_string(),
        ));
    }
    let mut seen = BTreeSet::new();
    for part in &def.parts {
        if part.name.is_empty() || part.name.contains('/') {
            return Err(invalid(
                None,
                format!(
                    "has a part named '{}'; part names must be non-empty and contain no '/' (an \
                     instance's parts are named '<entity>/<part>')",
                    part.name
                ),
            ));
        }
        if !seen.insert(part.name.as_str()) {
            return Err(invalid(
                None,
                format!(
                    "has two parts named '{}'; part names must be unique",
                    part.name
                ),
            ));
        }
        if part.prefab.is_none() {
            if let Some(sub) = part.parts.keys().next() {
                return Err(invalid(
                    Some(&part.name),
                    format!(
                        "part '{}' sets `parts` overrides ('{sub}') without a `prefab` to apply \
                         them to",
                        part.name
                    ),
                ));
            }
        }
    }
    Ok(())
}

enum LayerError {
    Transform(serde_json::Error),
    Shear,
}

/// One entity's components, flattened from its layers and frames.
struct Layered {
    components: BTreeMap<String, Value>,
    /// For a `Grounded` entity, the composed `Transform` of the placement
    /// that set it (ADR-0075).
    anchor: Option<Transform>,
    /// For an animated entity, the index of the innermost frame that set
    /// its `Animator` (ADR-0087): the placement it animates.
    animator_frame: Option<usize>,
}

/// Flattens component `layers`, ordered by precedence: the instance's
/// overrides first (they win), the prefab's shared components last. Every
/// component but `Transform` merges field by field: a field set in a
/// higher layer replaces the lower one whole, and a component only one
/// layer has is taken as is.
///
/// `Transform`s compose instead, through `frames`, ordered outermost first:
/// the instance's placement, then the prefab's shared frame, then the
/// part's. A single `Transform` is passed through untouched, so a placement
/// with nothing to compose is byte-identical to writing it out by hand.
///
/// `Grounded` (ADR-0075) also goes through the frames: field by field, an
/// outer frame's fields winning, and anchored at the innermost frame that
/// sets it. That frame's composed `Transform` is returned with the
/// components: the placement every entity it spawns settles with.
///
/// `Animator` (ADR-0087) merges through the frames too, and the innermost
/// frame that sets it is returned: the placement it animates, which
/// `one_animator_per_placement` gives one animator.
fn layer(
    layers: &[&BTreeMap<String, toml::Value>],
    frames: &[&BTreeMap<String, toml::Value>],
) -> Result<Layered, LayerError> {
    let mut components: BTreeMap<String, Value> = BTreeMap::new();
    for layer in layers.iter().rev() {
        for (name, value) in layer.iter() {
            if placement(name) {
                continue;
            }
            match (components.get_mut(name), to_json(value)) {
                (Some(Value::Object(inner)), Value::Object(outer)) => inner.extend(outer),
                (_, value) => {
                    components.insert(name.clone(), value);
                }
            }
        }
    }

    let transforms: Vec<&toml::Value> = frames.iter().filter_map(|l| l.get(TRANSFORM)).collect();
    match transforms.as_slice() {
        [] => {}
        [only] => {
            components.insert(TRANSFORM.to_string(), to_json(only));
        }
        [outer, inner @ ..] => {
            let mut composed = parse_transform(outer)?;
            for inner in inner {
                composed = compose(&composed, &parse_transform(inner)?).ok_or(LayerError::Shear)?;
            }
            components.insert(
                TRANSFORM.to_string(),
                serde_json::to_value(composed).expect("Transform always serializes"),
            );
        }
    }

    // `Scatter` (ADR-0078) merges through the frames as `Grounded` does,
    // an outer frame's fields winning; it has no anchor.
    if let Some(scatter) = merge_frames(frames, SCATTER) {
        components.insert(SCATTER.to_string(), scatter);
    }
    // So does `Sway` (ADR-0082), anchored like `Grounded` at the innermost
    // frame that sets it: that's the placement it bends, and an entity
    // placed elsewhere in it carries where (`Sway.frame`, ADR-0083), so
    // every part measures heights in the placement.
    if let Some(mut sway) = merge_frames(frames, SWAY) {
        let innermost = frames
            .iter()
            .rposition(|f| f.contains_key(SWAY))
            .expect("a frame sets it");
        let mut within = Transform::default();
        for frame in &frames[innermost + 1..] {
            if let Some(t) = frame.get(TRANSFORM) {
                within = compose(&within, &parse_transform(t)?).ok_or(LayerError::Shear)?;
            }
        }
        if within != Transform::default() {
            if let Value::Object(fields) = &mut sway {
                let frame = match fields.get("frame") {
                    Some(given) => {
                        let given: Transform =
                            serde_json::from_value(given.clone()).map_err(LayerError::Transform)?;
                        compose(&given, &within).ok_or(LayerError::Shear)?
                    }
                    None => within,
                };
                fields.insert(
                    "frame".to_string(),
                    serde_json::to_value(frame).expect("Transform always serializes"),
                );
            }
        }
        components.insert(SWAY.to_string(), sway);
    }
    let animator_frame = frames.iter().rposition(|f| f.contains_key(ANIMATOR));
    if let Some(animator) = merge_frames(frames, ANIMATOR) {
        components.insert(ANIMATOR.to_string(), animator);
    }
    let Some(innermost) = frames.iter().rposition(|f| f.contains_key(GROUNDED)) else {
        return Ok(Layered {
            components,
            anchor: None,
            animator_frame,
        });
    };
    let grounded = merge_frames(frames, GROUNDED).expect("a frame sets it");
    components.insert(GROUNDED.to_string(), grounded);
    let mut anchor = Transform::default();
    for frame in &frames[..=innermost] {
        if let Some(t) = frame.get(TRANSFORM) {
            anchor = compose(&anchor, &parse_transform(t)?).ok_or(LayerError::Shear)?;
        }
    }
    Ok(Layered {
        components,
        anchor: Some(anchor),
        animator_frame,
    })
}

/// `component` merged field by field through `frames` (outermost first),
/// an outer frame's fields winning; `None` when no frame sets it.
fn merge_frames(frames: &[&BTreeMap<String, toml::Value>], component: &str) -> Option<Value> {
    let mut merged: Option<Value> = None;
    for frame in frames.iter().rev() {
        let Some(value) = frame.get(component) else {
            continue;
        };
        match (&mut merged, to_json(value)) {
            (Some(Value::Object(inner)), Value::Object(outer)) => inner.extend(outer),
            (_, value) => merged = Some(value),
        }
    }
    merged
}

fn parse_transform(v: &toml::Value) -> Result<Transform, LayerError> {
    serde_json::from_value::<Transform>(to_json(v)).map_err(LayerError::Transform)
}

/// `parent` applied to `child`: the child's frame placed in the parent's.
/// `None` when the result would shear (a non-uniform parent scale with a
/// rotated child), which a translation-rotation-scale `Transform` can't
/// represent.
fn compose(parent: &Transform, child: &Transform) -> Option<Transform> {
    let s = parent.scale;
    let uniform = s.x == s.y && s.y == s.z;
    if !uniform && child.rotation != Quat::IDENTITY {
        return None;
    }
    Some(Transform {
        position: parent.position + parent.rotation * (s * child.position),
        rotation: parent.rotation * child.rotation,
        scale: s * child.scale,
    })
}

fn to_json(value: &toml::Value) -> Value {
    serde_json::to_value(value).expect("toml::Value always serializes")
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Vec3;

    #[test]
    fn compose_places_the_child_in_the_parents_frame() {
        let parent = Transform {
            position: Vec3::new(10.0, 0.0, 0.0),
            rotation: Quat::from_rotation_y(std::f32::consts::FRAC_PI_2),
            scale: Vec3::splat(2.0),
        };
        let child = Transform {
            position: Vec3::new(1.0, 0.0, 0.0),
            rotation: Quat::from_rotation_y(std::f32::consts::FRAC_PI_2),
            scale: Vec3::new(1.0, 3.0, 1.0),
        };
        let c = compose(&parent, &child).unwrap();
        // +X, doubled, turned 90 degrees about Y, is -Z.
        assert!((c.position - Vec3::new(10.0, 0.0, -2.0)).length() < 1e-5);
        assert!(c
            .rotation
            .abs_diff_eq(Quat::from_rotation_y(std::f32::consts::PI), 1e-6));
        assert_eq!(c.scale, Vec3::new(2.0, 6.0, 2.0));
    }

    #[test]
    fn compose_with_identity_is_the_parent() {
        let parent = Transform {
            position: Vec3::new(1.0, 2.0, 3.0),
            rotation: Quat::from_rotation_x(0.3),
            scale: Vec3::new(1.0, 2.0, 3.0),
        };
        assert_eq!(compose(&parent, &Transform::default()), Some(parent));
    }

    #[test]
    fn compose_refuses_to_shear() {
        let parent = Transform {
            scale: Vec3::new(1.0, 2.0, 1.0),
            ..Default::default()
        };
        let child = Transform {
            rotation: Quat::from_rotation_z(0.5),
            ..Default::default()
        };
        assert_eq!(compose(&parent, &child), None);
    }
}
