//! Prefab expansion (ADR-0035): turns the scene's `[[entity]]` list, some of
//! which instantiate a `[prefab.<name>]`, into the flat list of entities to
//! spawn, before any component is deserialized. Everything here is plain
//! data in, plain data out, so expansion is deterministic by construction:
//! entities come out in file order, and an instance's parts in the order
//! the prefab lists them.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use engine_core::Transform;
use glam::Quat;
use serde_json::Value;

use crate::error::SceneError;
use crate::format::{EntityDef, PrefabDef, PrefabFileDef, SceneDef};

/// The engine's placement component. Unlike every other component, it's
/// composed through the prefab layers rather than merged.
const TRANSFORM: &str = "Transform";

/// One entity to spawn, after expansion.
pub(crate) struct Expanded {
    pub name: String,
    /// The prefab it came from, if any. Dumped as `ScenePrefab`.
    pub prefab: Option<String>,
    pub components: BTreeMap<String, Value>,
}

/// Every prefab a scene can see, with where each was defined.
pub(crate) struct Library {
    prefabs: BTreeMap<String, (PrefabDef, String)>,
}

impl Library {
    /// Collects the scene's own `[prefab.*]` tables, then each
    /// `prefab_files` entry in order, resolved against the scene file's
    /// directory. Returns the library and the resolved file paths (for
    /// `--watch`). Every prefab is validated here, used or not, so a broken
    /// library fails on load rather than on the first scene that uses the
    /// broken entry.
    pub(crate) fn gather(
        scene_path: &Path,
        path_str: &str,
        scene: &mut SceneDef,
    ) -> Result<(Self, Vec<PathBuf>), SceneError> {
        let mut library = Self {
            prefabs: BTreeMap::new(),
        };
        for (name, def) in std::mem::take(&mut scene.prefabs) {
            library.insert(path_str, name, def, path_str)?;
        }

        let dir = scene_path.parent().unwrap_or(Path::new(""));
        let mut files = Vec::new();
        for entry in &scene.prefab_files {
            let file = dir.join(entry);
            let file_str = file.display().to_string();
            let text =
                std::fs::read_to_string(&file).map_err(|e| SceneError::PrefabReadFailed {
                    path: path_str.to_string(),
                    file: file_str.clone(),
                    source: e,
                })?;
            let parsed: PrefabFileDef =
                toml::from_str(&text).map_err(|e| SceneError::PrefabParseFailed {
                    path: path_str.to_string(),
                    file: file_str.clone(),
                    source: Box::new(e),
                })?;
            for (name, def) in parsed.prefabs {
                library.insert(path_str, name, def, &file_str)?;
            }
            files.push(file);
        }

        for (name, (def, _)) in &library.prefabs {
            validate(path_str, name, def)?;
        }
        Ok((library, files))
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

    /// Expands one `[[entity]]` into the entities it spawns: itself, if it
    /// isn't a prefab instance; one entity named after it, for a prefab
    /// without parts; or one `<entity>/<part>` per part.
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
                components: entity
                    .components
                    .iter()
                    .map(|(name, value)| (name.clone(), to_json(value)))
                    .collect(),
            }]);
        };

        let (prefab, _) =
            self.prefabs
                .get(prefab_name)
                .ok_or_else(|| SceneError::UnknownPrefab {
                    path: path_str.to_string(),
                    entity: entity.name.clone(),
                    prefab: prefab_name.clone(),
                    available: self.prefabs.keys().cloned().collect(),
                })?;

        let layered = |name: String,
                       layers: &[&BTreeMap<String, toml::Value>],
                       frames: &[&BTreeMap<String, toml::Value>]| {
            let components = layer(layers, frames).map_err(|reason| match reason {
                LayerError::Transform(source) => SceneError::ComponentDeserializeFailed {
                    path: path_str.to_string(),
                    entity: name.clone(),
                    prefab: Some(prefab_name.clone()),
                    component: TRANSFORM.to_string(),
                    source,
                },
                LayerError::Shear => instance_error(
                    None,
                    format!(
                        "places prefab '{prefab_name}' with a non-uniform scale, and the prefab \
                         rotates a part ('{name}'); the composed Transform would shear, which a \
                         Transform can't represent. Use a uniform scale, or drop the part's rotation"
                    ),
                ),
            })?;
            Ok(Expanded {
                name,
                prefab: Some(prefab_name.clone()),
                components,
            })
        };

        if prefab.parts.is_empty() {
            if let Some(part) = entity.parts.keys().next() {
                return Err(instance_error(
                    Some(part),
                    format!(
                        "overrides part '{part}', but prefab '{prefab_name}' has no parts; \
                         override its components with [entity.components.<Component>]"
                    ),
                ));
            }
            return Ok(vec![layered(
                entity.name.clone(),
                &[&entity.components, &prefab.components],
                &[&entity.components, &prefab.components],
            )?]);
        }

        let part_names = || {
            prefab
                .parts
                .iter()
                .map(|p| p.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        };
        if let Some(component) = entity.components.keys().find(|c| *c != TRANSFORM) {
            return Err(instance_error(
                None,
                format!(
                    "overrides `{component}` on multi-part prefab '{prefab_name}'; say which \
                     part with [entity.parts.<part>.components.{component}] (parts: {})",
                    part_names()
                ),
            ));
        }
        for (part, overrides) in &entity.parts {
            if !prefab.parts.iter().any(|p| &p.name == part) {
                return Err(instance_error(
                    Some(part),
                    format!(
                        "overrides unknown part '{part}' of prefab '{prefab_name}' (parts: {})",
                        part_names()
                    ),
                ));
            }
            if overrides.components.contains_key(TRANSFORM) {
                return Err(instance_error(
                    Some(part),
                    format!(
                        "overrides `Transform` on part '{part}'; a part's placement comes from \
                         the prefab, and the instance's own Transform moves every part"
                    ),
                ));
            }
        }

        let empty = BTreeMap::new();
        prefab
            .parts
            .iter()
            .map(|part| {
                let overrides = entity
                    .parts
                    .get(&part.name)
                    .map_or(&empty, |o| &o.components);
                layered(
                    format!("{}/{}", entity.name, part.name),
                    &[
                        &entity.components,
                        overrides,
                        &part.components,
                        &prefab.components,
                    ],
                    &[&entity.components, &prefab.components, &part.components],
                )
            })
            .collect()
    }
}

/// A prefab that couldn't expand into anything sensible. Checked for every
/// prefab in the library, used or not.
fn validate(path_str: &str, name: &str, def: &PrefabDef) -> Result<(), SceneError> {
    let invalid = |reason: String| SceneError::InvalidPrefab {
        path: path_str.to_string(),
        prefab: name.to_string(),
        reason,
    };
    if def.components.is_empty() && def.parts.is_empty() {
        return Err(invalid(
            "defines no components and no parts, so an instance of it would be empty".to_string(),
        ));
    }
    let mut seen = std::collections::BTreeSet::new();
    for part in &def.parts {
        if part.name.is_empty() || part.name.contains('/') {
            return Err(invalid(format!(
                "has a part named '{}'; part names must be non-empty and contain no '/' (an \
                 instance's parts are named '<entity>/<part>')",
                part.name
            )));
        }
        if !seen.insert(part.name.as_str()) {
            return Err(invalid(format!(
                "has two parts named '{}'; part names must be unique",
                part.name
            )));
        }
    }
    Ok(())
}

enum LayerError {
    Transform(serde_json::Error),
    Shear,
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
fn layer(
    layers: &[&BTreeMap<String, toml::Value>],
    frames: &[&BTreeMap<String, toml::Value>],
) -> Result<BTreeMap<String, Value>, LayerError> {
    let mut components: BTreeMap<String, Value> = BTreeMap::new();
    for layer in layers.iter().rev() {
        for (name, value) in layer.iter() {
            if name == TRANSFORM {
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
            let parse = |v: &toml::Value| {
                serde_json::from_value::<Transform>(to_json(v)).map_err(LayerError::Transform)
            };
            let mut composed = parse(outer)?;
            for inner in inner {
                composed = compose(&composed, &parse(inner)?).ok_or(LayerError::Shear)?;
            }
            components.insert(
                TRANSFORM.to_string(),
                serde_json::to_value(composed).expect("Transform always serializes"),
            );
        }
    }
    Ok(components)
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
