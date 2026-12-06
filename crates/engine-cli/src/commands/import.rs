use std::path::Path;
use std::process::ExitCode;

use engine_assets::AlphaMode;

use crate::commands::OutputFormat;
use crate::diagnostics::CliError;

pub fn run(
    input: &Path,
    assets_dir: &Path,
    out: Option<&Path>,
    options: &crate::ImportOptions,
    format: OutputFormat,
) -> ExitCode {
    let result = match crate::import_asset_with(input, assets_dir, options) {
        Ok(result) => result,
        Err(e) => {
            e.print(format.is_json());
            return ExitCode::FAILURE;
        }
    };
    let fragment = &result.fragment;

    if let Some(out) = out {
        if let Err(source) = std::fs::write(out, fragment) {
            CliError::import_write_failed(out, &source).print(format.is_json());
            return ExitCode::FAILURE;
        }
    }

    if format.is_json() {
        // The same object `weft_import` returns (ADR-0007), plus `out`.
        let mut json = result.to_json(input, assets_dir);
        json["out"] = serde_json::json!(out.map(|p| p.display().to_string()));
        println!("{json}");
    } else if let Some(out) = out {
        println!("imported '{}' -> '{}'", input.display(), out.display());
    } else {
        print!("{fragment}");
    }
    ExitCode::SUCCESS
}

/// How a glTF import's fragment is laid out (ADR-0057).
#[derive(Debug, Clone, Copy)]
pub(crate) enum Layout<'a> {
    /// One `[[entity]]` per part, named after it, at the origin.
    Entities,
    /// One `[prefab.<name>]`, a part per glTF part.
    Prefab(&'a str),
    /// One `[prefab.<node>]` per mesh node, its primitives as parts.
    Kit,
}

pub(crate) fn gltf_fragment(imported: &engine_assets::ImportedAsset, layout: Layout) -> String {
    let mut fragment = match layout {
        Layout::Entities => entities_fragment(imported),
        Layout::Prefab(name) => prefab_fragment(imported, name),
        Layout::Kit => kit_fragment(imported),
    };
    // Drop the fragment's trailing blank line — every previous emitter path
    // ended without one, and existing tests/fixtures assert on exact
    // fragment content.
    if fragment.ends_with("\n\n") {
        fragment.pop();
    }
    fragment
}

fn entities_fragment(imported: &engine_assets::ImportedAsset) -> String {
    let mut fragment = String::new();
    if imported.parts.len() > 1 {
        fragment.push_str(&format!(
            "# {} entities imported from one file — give them all the same\n\
             # Transform to move/place the group together, or import with\n\
             # --prefab <name> to get one prefab (ADR-0057).\n",
            imported.parts.len()
        ));
    }
    for part in &imported.parts {
        fragment.push_str(&format!("[[entity]]\nname = \"{}\"\n\n", part.name));
        fragment.push_str("[entity.components.Transform]\nposition = [0.0, 0.0, 0.0]\n\n");
        component_tables(&mut fragment, "entity.components", part, imported);
        fragment.push('\n');
    }
    fragment
}

fn prefab_fragment(imported: &engine_assets::ImportedAsset, name: &str) -> String {
    let mut fragment = format!(
        "# One prefab from {} part(s); place it with an [[entity]] that has\n\
         # prefab = \"{name}\" and a Transform (ADR-0035, ADR-0057).\n",
        imported.parts.len()
    );
    if let [part] = imported.parts.as_slice() {
        component_tables(
            &mut fragment,
            &format!("prefab.{name}.components"),
            part,
            imported,
        );
        fragment.push('\n');
        return fragment;
    }
    for part in &imported.parts {
        fragment.push_str(&format!(
            "[[prefab.{name}.part]]\nname = \"{}\"\n\n",
            part.name
        ));
        component_tables(
            &mut fragment,
            &format!("prefab.{name}.part.components"),
            part,
            imported,
        );
        fragment.push('\n');
    }
    fragment
}

fn kit_fragment(imported: &engine_assets::ImportedAsset) -> String {
    let nodes: Vec<&[engine_assets::ImportedPart]> = imported
        .parts
        .chunk_by(|a, b| a.node_index == b.node_index)
        .collect();
    let mut fragment = format!(
        "# A kit: {} prefab(s), one per glTF node, each at its own origin (the\n\
         # node's mesh in its own space; ADR-0057). Place a module with\n\
         # prefab = \"<name>\" on an [[entity]] or a prefab part (ADR-0056).\n\n",
        nodes.len()
    );
    for parts in nodes {
        let node = &parts[0].node;
        let bounds = parts
            .iter()
            .map(|p| p.bounds)
            .reduce(engine_assets::Bounds::union)
            .expect("chunk_by never yields an empty chunk");
        fragment.push_str(&format!(
            "# {node}: bounds {} to {}, at {} in the file\n",
            vec3(bounds.min),
            vec3(bounds.max),
            vec3(parts[0].node_transform.translation),
        ));
        if let [part] = parts {
            component_tables(
                &mut fragment,
                &format!("prefab.{node}.components"),
                part,
                imported,
            );
            fragment.push('\n');
            continue;
        }
        for part in parts {
            let primitive = part
                .primitive
                .as_deref()
                .expect("a node with several primitives labels each one");
            fragment.push_str(&format!(
                "[[prefab.{node}.part]]\nname = \"{primitive}\"\n\n"
            ));
            component_tables(
                &mut fragment,
                &format!("prefab.{node}.part.components"),
                part,
                imported,
            );
            fragment.push('\n');
        }
    }
    fragment
}

fn vec3(v: [f32; 3]) -> String {
    // A value that rounds to zero prints as 0, never "-0.0000".
    let f = |x: f32| {
        let s = format!("{x:.4}");
        if s == "-0.0000" {
            "0.0000".to_string()
        } else {
            s
        }
    };
    format!("[{}, {}, {}]", f(v[0]), f(v[1]), f(v[2]))
}

/// A point as a TOML array, six decimals.
fn vec3_toml(v: [f32; 3]) -> String {
    format!("[{:.6}, {:.6}, {:.6}]", v[0], v[1], v[2])
}

/// A part's `MeshRef`, `Material` and (skinned) `Animator` tables, each
/// headed `[<c>.<Component>]`.
fn component_tables(
    out: &mut String,
    c: &str,
    part: &engine_assets::ImportedPart,
    imported: &engine_assets::ImportedAsset,
) {
    out.push_str(&format!(
        "[{c}.MeshRef]\nmesh = {{ asset = \"{}\" }}\n",
        part.mesh_hash
    ));
    if let Some(skin_hash) = &part.skin_hash {
        out.push_str(&format!("skin = \"{skin_hash}\"\n"));
    }
    if let Some(tangent_hash) = &part.tangent_hash {
        out.push_str(&format!("tangent = \"{tangent_hash}\"\n"));
    }
    // Levels of detail (ADR-0068), with `--lod`: the group's sphere and
    // each level's mesh and switch size, finest first.
    if let Some(sphere) = &part.lod_sphere {
        out.push_str(&format!(
            "lod = {{ center = {}, radius = {:.6}, levels = [\n",
            vec3_toml(sphere.center),
            sphere.radius
        ));
        for level in &part.lods {
            out.push_str(&format!(
                "  {{ below = {:.6}, mesh = \"{}\"",
                level.below, level.mesh_hash
            ));
            if let Some(tangent_hash) = &level.tangent_hash {
                out.push_str(&format!(", tangent = \"{tangent_hash}\""));
            }
            out.push_str(" },\n");
        }
        // The impostor (ADR-0069): the atlases on the group's first part,
        // an empty level on the others.
        if let Some(impostor) = &part.impostor {
            out.push_str(&format!("  {{ below = {:.6}", impostor.below));
            if let Some(atlas) = &impostor.atlas {
                out.push_str(&format!(
                    ", impostor = {{ color = \"{}\", normal = \"{}\", views = {} }}",
                    atlas.color_hash, atlas.normal_hash, atlas.views
                ));
            }
            out.push_str(" },\n");
        }
        out.push_str("] }\n");
    }
    out.push('\n');
    out.push_str(&format!(
        "[{c}.Material]\ncolor = [{:.6}, {:.6}, {:.6}]\n",
        part.base_color[0], part.base_color[1], part.base_color[2]
    ));
    if let Some(texture_hash) = &part.texture_hash {
        out.push_str(&format!("texture = \"{texture_hash}\"\n"));
    }
    out.push_str(&format!(
        "roughness = {:.6}\nmetallic = {:.6}\n",
        part.roughness_factor, part.metallic_factor
    ));
    if let Some(mr_hash) = &part.metallic_roughness_texture_hash {
        out.push_str(&format!("metallic_roughness_texture = \"{mr_hash}\"\n"));
    }
    if let Some(normal_hash) = &part.normal_texture_hash {
        out.push_str(&format!(
            "normal_texture = \"{normal_hash}\"\nnormal_scale = {:.6}\n",
            part.normal_scale
        ));
    }
    // Only an emitting material gets the emissive lines, so a non-emissive
    // import's fragment is unchanged (ADR-0037).
    if part.emissive != [0.0; 3] {
        out.push_str(&format!(
            "emissive = [{:.6}, {:.6}, {:.6}]\n",
            part.emissive[0], part.emissive[1], part.emissive[2]
        ));
    }
    if let Some(emissive_hash) = &part.emissive_texture_hash {
        out.push_str(&format!("emissive_texture = \"{emissive_hash}\"\n"));
    }
    // Likewise only a material with an occlusion map gets its lines, and
    // the strength only when it isn't glTF's default of 1 (ADR-0043).
    if let Some(occlusion_hash) = &part.occlusion_texture_hash {
        out.push_str(&format!("occlusion_texture = \"{occlusion_hash}\"\n"));
        if part.occlusion_strength != 1.0 {
            out.push_str(&format!(
                "occlusion_strength = {:.6}\n",
                part.occlusion_strength
            ));
        }
    }
    // The material's UV transform (ADR-0049), from KHR_texture_transform,
    // each field only when it isn't the identity's, so imports without
    // the extension keep their fragments.
    let uv = part.uv_transform;
    if uv.scale != [1.0, 1.0] {
        out.push_str(&format!(
            "uv_scale = [{:.6}, {:.6}]\n",
            uv.scale[0], uv.scale[1]
        ));
    }
    if uv.rotation != 0.0 {
        out.push_str(&format!("uv_rotation = {:.6}\n", uv.rotation));
    }
    if uv.offset != [0.0, 0.0] {
        out.push_str(&format!(
            "uv_offset = [{:.6}, {:.6}]\n",
            uv.offset[0], uv.offset[1]
        ));
    }
    // Alpha (ADR-0048), only for a material that isn't opaque, where
    // glTF ignores it, so opaque imports' fragments are unchanged. The
    // factor only when it isn't 1, the cutoff only for a mask and only
    // when it isn't glTF's default of 0.5.
    if part.alpha_mode != AlphaMode::Opaque {
        out.push_str(&format!("alpha_mode = \"{}\"\n", part.alpha_mode.as_str()));
        if part.alpha != 1.0 {
            out.push_str(&format!("alpha = {:.6}\n", part.alpha));
        }
        if part.alpha_mode == AlphaMode::Mask && part.alpha_cutoff != 0.5 {
            out.push_str(&format!("alpha_cutoff = {:.6}\n", part.alpha_cutoff));
        }
    }
    // glTF's doubleSided (ADR-0049), only when set.
    if part.double_sided {
        out.push_str("double_sided = true\n");
    }
    if let (true, Some(skeleton_hash), Some(clip_hash)) = (
        part.skin_hash.is_some(),
        &imported.skeleton_hash,
        &imported.clip_hash,
    ) {
        out.push('\n');
        // A file with several animations lists them all (ADR-0061); the
        // Animator plays the first. One clip keeps the fragment as it was.
        if imported.clips.len() > 1 {
            out.push_str("# Clips (ADR-0061); write one's hash to `clip` to play it:\n");
            for clip in &imported.clips {
                out.push_str(&format!(
                    "#   {} ({:.3} s): \"{}\"\n",
                    clip.name, clip.duration, clip.hash
                ));
            }
        }
        out.push_str(&format!(
            "[{c}.Animator]\nskeleton = \"{skeleton_hash}\"\nclip = \"{clip_hash}\"\n"
        ));
    }
}

pub(crate) fn texture_fragment(hash: &str) -> String {
    format!(
        "# Paste into an existing entity's [entity.components.Material] block:\ntexture = \"{hash}\"\n"
    )
}

pub(crate) fn environment_map_fragment(hash: &str) -> String {
    format!(
        "# Paste into the scene's [environment] table (optionally with\n\
         # map_intensity = 1.0 and map_rotation = 0.0, in degrees):\nmap = \"{hash}\"\n"
    )
}

pub(crate) fn font_fragment(hash: &str) -> String {
    format!(
        "# Paste into an existing entity's [entity.components.Text] block:\nfont = \"{hash}\"\n"
    )
}

pub(crate) fn audio_fragment(hash: &str) -> String {
    format!(
        "# Paste as a new entity's [entity.components.AudioSource] block, \
         or use \"{hash}\" directly in a scripted engine.play_sound() call:\nclip = \"{hash}\"\n"
    )
}

/// A heightmap's fragment (ADR-0070): a terrain entity, solid, with a
/// metre between samples, a 100 m height range and one grey layer, each
/// for the author to set.
pub(crate) fn heightmap_fragment(imported: &engine_assets::ImportedHeightmap) -> String {
    format!(
        "# A terrain from a {w}x{d}-sample heightmap (ADR-0070). Set `size` (metres\n\
         # along x and z, corner sample to corner sample; here a metre a sample)\n\
         # and `height_range` (metres at black and at white), and paint it with\n\
         # `layers`. The collider makes it solid ground.\n\
         [[entity]]\n\
         name = \"terrain\"\n\
         components.Transform = {{}}\n\
         components.Terrain = {{ heightmap = \"{hash}\", size = [{sx:.1}, {sz:.1}], height_range = [0.0, 100.0], layers = [{{ color = [0.5, 0.5, 0.5] }}] }}\n\
         components.RigidBody = {{ body_type = \"fixed\" }}\n\
         components.Collider = {{ shape = {{ kind = \"terrain\" }} }}\n",
        w = imported.width,
        d = imported.depth,
        hash = imported.hash,
        sx = (imported.width - 1) as f32,
        sz = (imported.depth - 1) as f32,
    )
}
