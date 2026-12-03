use std::path::Path;
use std::process::ExitCode;

use engine_assets::AlphaMode;

use crate::commands::OutputFormat;
use crate::diagnostics::CliError;

pub fn run(input: &Path, assets_dir: &Path, out: Option<&Path>, format: OutputFormat) -> ExitCode {
    let fragment = match crate::import_asset(input, assets_dir) {
        Ok(result) => result.fragment,
        Err(e) => {
            e.print(format.is_json());
            return ExitCode::FAILURE;
        }
    };

    if let Some(out) = out {
        if let Err(source) = std::fs::write(out, &fragment) {
            CliError::import_write_failed(out, &source).print(format.is_json());
            return ExitCode::FAILURE;
        }
    }

    if format.is_json() {
        println!(
            "{}",
            serde_json::json!({
                "status": "ok",
                "input": input.display().to_string(),
                "assets_dir": assets_dir.display().to_string(),
                "out": out.map(|p| p.display().to_string()),
                "fragment": fragment,
            })
        );
    } else if let Some(out) = out {
        println!("imported '{}' -> '{}'", input.display(), out.display());
    } else {
        print!("{fragment}");
    }
    ExitCode::SUCCESS
}

pub(crate) fn gltf_fragment(imported: &engine_assets::ImportedAsset) -> String {
    let mut fragment = String::new();
    let multi_part = imported.parts.len() > 1;
    if multi_part {
        fragment.push_str(&format!(
            "# {} entities imported from one file — give them all the same\n\
             # Transform to move/place the group together (this engine has no\n\
             # parent/child transform component yet, see ADR-0020).\n",
            imported.parts.len()
        ));
    }
    for (i, part) in imported.parts.iter().enumerate() {
        let name = if multi_part {
            format!("imported_{i}")
        } else {
            "imported".to_string()
        };
        fragment.push_str(&format!("[[entity]]\nname = \"{name}\"\n\n"));
        fragment.push_str("[entity.components.Transform]\nposition = [0.0, 0.0, 0.0]\n\n");
        fragment.push_str(&format!(
            "[entity.components.MeshRef]\nmesh = {{ asset = \"{}\" }}\n",
            part.mesh_hash
        ));
        if let Some(skin_hash) = &part.skin_hash {
            fragment.push_str(&format!("skin = \"{skin_hash}\"\n"));
        }
        if let Some(tangent_hash) = &part.tangent_hash {
            fragment.push_str(&format!("tangent = \"{tangent_hash}\"\n"));
        }
        fragment.push('\n');
        fragment.push_str(&format!(
            "[entity.components.Material]\ncolor = [{:.6}, {:.6}, {:.6}]\n",
            part.base_color[0], part.base_color[1], part.base_color[2]
        ));
        if let Some(texture_hash) = &part.texture_hash {
            fragment.push_str(&format!("texture = \"{texture_hash}\"\n"));
        }
        fragment.push_str(&format!(
            "roughness = {:.6}\nmetallic = {:.6}\n",
            part.roughness_factor, part.metallic_factor
        ));
        if let Some(mr_hash) = &part.metallic_roughness_texture_hash {
            fragment.push_str(&format!("metallic_roughness_texture = \"{mr_hash}\"\n"));
        }
        if let Some(normal_hash) = &part.normal_texture_hash {
            fragment.push_str(&format!(
                "normal_texture = \"{normal_hash}\"\nnormal_scale = {:.6}\n",
                part.normal_scale
            ));
        }
        // Only an emitting material gets the emissive lines, so a non-emissive
        // import's fragment is unchanged (ADR-0037).
        if part.emissive != [0.0; 3] {
            fragment.push_str(&format!(
                "emissive = [{:.6}, {:.6}, {:.6}]\n",
                part.emissive[0], part.emissive[1], part.emissive[2]
            ));
        }
        if let Some(emissive_hash) = &part.emissive_texture_hash {
            fragment.push_str(&format!("emissive_texture = \"{emissive_hash}\"\n"));
        }
        // Likewise only a material with an occlusion map gets its lines, and
        // the strength only when it isn't glTF's default of 1 (ADR-0043).
        if let Some(occlusion_hash) = &part.occlusion_texture_hash {
            fragment.push_str(&format!("occlusion_texture = \"{occlusion_hash}\"\n"));
            if part.occlusion_strength != 1.0 {
                fragment.push_str(&format!(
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
            fragment.push_str(&format!(
                "uv_scale = [{:.6}, {:.6}]\n",
                uv.scale[0], uv.scale[1]
            ));
        }
        if uv.rotation != 0.0 {
            fragment.push_str(&format!("uv_rotation = {:.6}\n", uv.rotation));
        }
        if uv.offset != [0.0, 0.0] {
            fragment.push_str(&format!(
                "uv_offset = [{:.6}, {:.6}]\n",
                uv.offset[0], uv.offset[1]
            ));
        }
        // Alpha (ADR-0048), only for a material that isn't opaque, where
        // glTF ignores it, so opaque imports' fragments are unchanged. The
        // factor only when it isn't 1, the cutoff only for a mask and only
        // when it isn't glTF's default of 0.5.
        if part.alpha_mode != AlphaMode::Opaque {
            fragment.push_str(&format!("alpha_mode = \"{}\"\n", part.alpha_mode.as_str()));
            if part.alpha != 1.0 {
                fragment.push_str(&format!("alpha = {:.6}\n", part.alpha));
            }
            if part.alpha_mode == AlphaMode::Mask && part.alpha_cutoff != 0.5 {
                fragment.push_str(&format!("alpha_cutoff = {:.6}\n", part.alpha_cutoff));
            }
        }
        // glTF's doubleSided (ADR-0049), only when set.
        if part.double_sided {
            fragment.push_str("double_sided = true\n");
        }
        if let (true, Some(skeleton_hash), Some(clip_hash)) = (
            part.skin_hash.is_some(),
            &imported.skeleton_hash,
            &imported.clip_hash,
        ) {
            fragment.push_str(&format!(
                "\n[entity.components.Animator]\nskeleton = \"{skeleton_hash}\"\nclip = \"{clip_hash}\"\n"
            ));
        }
        fragment.push('\n');
    }
    // Drop the fragment's trailing blank line — every previous emitter path
    // ended without one, and existing tests/fixtures assert on exact
    // fragment content.
    if fragment.ends_with("\n\n") {
        fragment.pop();
    }
    fragment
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
