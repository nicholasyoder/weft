//! Names for imported glTF parts (ADR-0057): each part is named after its
//! node, so a kit's modules can be found by name. Deterministic: the names
//! depend only on the file's names and the order the importer walks it in.

use std::collections::HashSet;

use crate::gltf_import::ImportedPart;

/// Fills in every part's `node`, `primitive` and `name`. `primitive_counts`
/// holds, per part, how many primitives its node's mesh has. Parts of one
/// node are adjacent, in primitive order (the importer's walk).
pub(crate) fn name_parts(parts: &mut [ImportedPart], primitive_counts: &[usize]) {
    // One label per mesh node, in walk order.
    let mut node_starts = Vec::new();
    for (i, part) in parts.iter().enumerate() {
        if i == 0 || parts[i - 1].node_index != part.node_index {
            node_starts.push(i);
        }
    }
    let node_bases: Vec<String> = node_starts
        .iter()
        .map(|&i| {
            let part = &parts[i];
            [part.node_name.as_deref(), part.mesh_name.as_deref()]
                .into_iter()
                .flatten()
                .map(sanitize)
                .find(|s| !s.is_empty())
                .unwrap_or_else(|| format!("node_{}", part.node_index))
        })
        .collect();
    let node_labels = dedupe(&node_bases);

    let prefix = shared_material_prefix(parts);

    for (n, &start) in node_starts.iter().enumerate() {
        let count = primitive_counts[start];
        let end = start + count;
        let primitive_labels = (count > 1).then(|| {
            let bases: Vec<String> = parts[start..end]
                .iter()
                .enumerate()
                .map(|(k, part)| {
                    part.material_name
                        .as_deref()
                        .map(|m| sanitize(m)[prefix..].to_string())
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| format!("primitive_{k}"))
                })
                .collect();
            dedupe(&bases)
        });
        for (k, part) in parts[start..end].iter_mut().enumerate() {
            part.node = node_labels[n].clone();
            part.primitive = primitive_labels.as_ref().map(|labels| labels[k].clone());
        }
    }

    let flat: Vec<String> = parts
        .iter()
        .map(|part| match &part.primitive {
            Some(primitive) => format!("{}_{primitive}", part.node),
            None => part.node.clone(),
        })
        .collect();
    for (part, name) in parts.iter_mut().zip(dedupe(&flat)) {
        part.name = name;
    }
}

/// Each of a file's animations' clip names (ADR-0061), in the file's
/// order: its name sanitized, else `clip_<index>`, made unique like a
/// part's.
pub(crate) fn clip_names(document: &gltf::Document) -> Vec<String> {
    let bases: Vec<String> = document
        .animations()
        .map(|a| {
            a.name()
                .map(sanitize)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| format!("clip_{}", a.index()))
        })
        .collect();
    dedupe(&bases)
}

/// Sanitizes and deduplicates socket names in walk order, matching parts.
pub(crate) fn socket_names(raw: &[String]) -> Vec<String> {
    let bases: Vec<String> = raw
        .iter()
        .enumerate()
        .map(|(i, n)| {
            let s = sanitize(n);
            if s.is_empty() {
                format!("socket_{i}")
            } else {
                s
            }
        })
        .collect();
    dedupe(&bases)
}

/// Every character outside `[A-Za-z0-9_-]` becomes `_`, so a name is a
/// bare TOML key and a valid prefab path segment (no `/`).
pub(crate) fn sanitize(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// The first occurrence of a name keeps it; each later one gets the
/// first free `_2`, `_3`, ... A suffixed name never equals any name in
/// `bases`, so a later bare name can't collide with it.
fn dedupe(bases: &[String]) -> Vec<String> {
    let mut taken: HashSet<String> = bases.iter().cloned().collect();
    let mut used = HashSet::new();
    bases
        .iter()
        .map(|base| {
            if used.insert(base.clone()) {
                return base.clone();
            }
            (2..)
                .map(|k| format!("{base}_{k}"))
                .find(|candidate| taken.insert(candidate.clone()))
                .expect("an unbounded range always finds a free name")
        })
        .collect()
}

/// The length of the prefix, ending in `_` or `-`, that every distinct
/// (sanitized) material name in the file starts with and that leaves each
/// of them non-empty: Poly Haven names a kit's materials
/// `<asset>_<suffix>`, and the suffix is what tells a module's primitives
/// apart. 0 with fewer than two distinct names.
fn shared_material_prefix(parts: &[ImportedPart]) -> usize {
    let names: Vec<String> = {
        let mut seen = HashSet::new();
        parts
            .iter()
            .filter_map(|p| p.material_name.as_deref())
            .map(sanitize)
            .filter(|n| seen.insert(n.clone()))
            .collect()
    };
    if names.len() < 2 {
        return 0;
    }
    let first = names[0].as_bytes();
    let common = names[1..].iter().fold(first.len(), |len, name| {
        first[..len]
            .iter()
            .zip(name.as_bytes())
            .take_while(|(a, b)| a == b)
            .count()
    });
    let cut = first[..common]
        .iter()
        .rposition(|&c| c == b'_' || c == b'-')
        .map_or(0, |i| i + 1);
    if names.iter().all(|n| n.len() > cut) {
        cut
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_keeps_bare_key_characters_only() {
        assert_eq!(sanitize("Cube.598"), "Cube_598");
        assert_eq!(sanitize("a/b c-d_e"), "a_b_c-d_e");
        assert_eq!(sanitize("café"), "caf_");
    }

    #[test]
    fn dedupe_suffixes_later_copies_without_colliding() {
        let names = ["a", "a_2", "a", "b", "a"].map(String::from);
        assert_eq!(dedupe(&names), ["a", "a_2", "a_3", "b", "a_4"]);
    }
}
