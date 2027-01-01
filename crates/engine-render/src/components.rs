use engine_core::Anchor;
pub use engine_core::{Camera, Tonemap, DEFAULT_MSAA, DEFAULT_SHADOW_DISTANCE};
use glam::Vec3;
use serde::{Deserialize, Serialize};

/// Hardcoded cube/plane geometry, or an imported mesh referenced by its
/// content hash in the `engine-assets` store (see Phase 3 / ADR-0005).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MeshKind {
    Cube,
    Plane,
    Sphere,
    Asset(String),
}

///
/// Unknown keys are rejected (`deny_unknown_fields`, ADR-0051), so a
/// misspelled `casts_shadow` fails to load instead of being ignored.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "MeshRefFields")]
pub struct MeshRef {
    pub mesh: MeshKind,
    /// Content hash of an `engine_assets::skin::SkinData` asset (see
    /// ADR-0015) — present only for a skinned mesh, joined with `mesh`'s
    /// own vertex data at draw time to build the GPU-skinned vertex
    /// buffer. `None` for an ordinary (non-skinned) mesh, the overwhelming
    /// majority of `MeshRef`s, so this is `#[serde(default)]` to keep every
    /// existing scene file's `MeshRef` table unchanged.
    pub skin: Option<String>,
    /// Content hash of an `engine_assets::tangent::TangentData` asset (see
    /// Phase 3 / ADR-0019) — present only when a normal map is assigned to
    /// this mesh, joined with `mesh`'s own vertex data at draw time. `None`
    /// for the overwhelming majority of `MeshRef`s, so `#[serde(default)]`
    /// keeps every existing scene file's `MeshRef` table unchanged (mirrors
    /// `skin`'s own default behavior exactly).
    pub tangent: Option<String>,
    /// Whether this mesh casts shadows, from every shadow-casting light
    /// (ADR-0051). `true` by default. A lamp's glass and bulb set it to
    /// `false`, since they surround their own light, which would otherwise
    /// shadow everything it lights.
    pub casts_shadow: bool,
    /// Whether this mesh casts shadows from both sides of its triangles
    /// (ADR-0053), as a double-sided material's does, while it's still
    /// drawn and lit one-sided. `false` by default: a single-sided mesh
    /// casts only from the faces that face the light. A one-sided shell
    /// (a facade with no back, a room's inward-facing walls) sets it so a
    /// light behind it, which sees only its back faces, is still blocked.
    /// Only matters while `casts_shadow` is `true`.
    pub two_sided_shadow: bool,
    /// Whether light probes (ADR-0054) see this mesh when they capture the
    /// scene. `true` by default. A probe is recaptured whenever anything
    /// it sees changes, so a mesh that moves or animates every frame (a
    /// door swinging, a creature walking) sets it to `false` to keep the
    /// probes from recapturing every frame; it's still drawn and lit by
    /// them as usual.
    pub in_light_probes: bool,
    /// Whether decals wet this mesh (ADR-0109). `true` by default. A mesh
    /// that moves through a scene's puddles and stains sets it to `false`,
    /// since they're painted where they lie, not on what passes. A skinned
    /// mesh never takes them.
    #[serde(skip_serializing_if = "is_true")]
    pub receives_decals: bool,
    /// Whether this mesh is drawn at all (ADR-0060). `true` by default.
    /// `false` hides it from every pass: the camera's view, every shadow
    /// view and the light probes, whatever `casts_shadow` and
    /// `in_light_probes` say, while the entity keeps its `MeshRef` (a key
    /// picked up, a curtain rolled away). A system or a script shows it
    /// again by writing `true`. Hiding or showing a mesh the probes see
    /// recaptures them, as any change to it does; one they don't see
    /// (`in_light_probes = false`) never does.
    pub visible: bool,
    /// Coarser stand-ins for `mesh`, drawn as it gets small on screen
    /// (ADR-0068). `None` by default: the mesh is drawn as it is at any
    /// distance. `engine import --lod` writes it. A skinned mesh's levels
    /// each have a `skin` of their own, and no impostor (ADR-0102).
    pub lod: Option<MeshLod>,
}

/// `MeshRef` as a scene file writes it, before its checks.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MeshRefFields {
    mesh: MeshKind,
    #[serde(default)]
    skin: Option<String>,
    #[serde(default)]
    tangent: Option<String>,
    #[serde(default = "default_casts_shadow")]
    casts_shadow: bool,
    #[serde(default)]
    two_sided_shadow: bool,
    #[serde(default = "default_in_light_probes")]
    in_light_probes: bool,
    #[serde(default = "default_receives_decals")]
    receives_decals: bool,
    #[serde(default = "default_visible")]
    visible: bool,
    #[serde(default)]
    lod: Option<MeshLod>,
}

impl TryFrom<MeshRefFields> for MeshRef {
    type Error = String;

    fn try_from(f: MeshRefFields) -> Result<Self, String> {
        let mesh_ref = MeshRef {
            mesh: f.mesh,
            skin: f.skin,
            tangent: f.tangent,
            casts_shadow: f.casts_shadow,
            two_sided_shadow: f.two_sided_shadow,
            in_light_probes: f.in_light_probes,
            receives_decals: f.receives_decals,
            visible: f.visible,
            lod: f.lod,
        };
        mesh_ref.validate_lod()?;
        Ok(mesh_ref)
    }
}

impl MeshRef {
    /// Whether its levels of detail can be drawn: what loading a scene
    /// checks, and the renderer again for a world built in Rust. Besides
    /// `MeshLod::validate`, a level's vertices have joints and weights of
    /// their own exactly when the mesh's do (ADR-0102), and an impostor,
    /// baked in one pose, can't stand in for a skinned mesh.
    pub fn validate_lod(&self) -> Result<(), String> {
        let Some(lod) = &self.lod else {
            return Ok(());
        };
        lod.validate()?;
        for (i, level) in lod.levels.iter().enumerate() {
            match (&self.skin, &level.skin) {
                (None, Some(_)) => {
                    return Err(format!(
                        "lod.levels[{i}] has a skin, but the mesh isn't skinned"
                    ));
                }
                (Some(_), None) if level.mesh.is_some() => {
                    return Err(format!(
                        "lod.levels[{i}] has no skin: a skinned mesh's levels each need their own (engine import --lod writes it)"
                    ));
                }
                _ => {}
            }
            if self.skin.is_some() && level.impostor.is_some() {
                return Err(format!(
                    "lod.levels[{i}] has an impostor, which can't stand in for a skinned mesh: it's baked in one pose"
                ));
            }
        }
        Ok(())
    }
}

/// Levels of detail for a mesh (ADR-0068): coarser meshes drawn in its
/// place as its *screen size* falls. A screen size is the share of the
/// view's height the sphere at `center` (in the mesh's own space, moved
/// and scaled by the entity's `Transform`) with `radius` covers: its
/// diameter over the height of the view at its distance, so 1 fills the
/// screen top to bottom, whatever the resolution.
///
/// `levels` are finest first: the mesh itself is drawn while the screen
/// size is at least the first level's `below`, then each level until the
/// next one's. A level with no `mesh` draws nothing (another part's
/// impostor stands in, or the mesh is simply too small to matter). Near
/// each switch the two levels crossfade, dithered, over a band from
/// `below / LOD_FADE` to `below * LOD_FADE`; the sun's shadows and light
/// probes switch at `below` exactly. Parts of one object share `center`
/// and `radius` so they switch together.
///
/// Fails to load (`SCENE_COMPONENT_ERROR`) unless there are 1 to
/// `MAX_LOD_LEVELS` levels, each `below` finite and positive and at most
/// `LOD_MIN_RATIO` of the one before (so crossfades don't overlap), the
/// radius finite and positive and the center finite.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "MeshLodFields")]
pub struct MeshLod {
    pub center: [f32; 3],
    pub radius: f32,
    pub levels: Vec<LodLevel>,
}

/// One level of a [`MeshLod`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LodLevel {
    /// The screen size below which this level is drawn.
    pub below: f32,
    /// The level's mesh, a content hash like `MeshKind::Asset`'s, drawn
    /// with the entity's `Material`. `None` draws nothing.
    #[serde(default)]
    pub mesh: Option<String>,
    /// The level's tangents (`MeshRef.tangent`), when the material has a
    /// normal map.
    #[serde(default)]
    pub tangent: Option<String>,
    /// A skinned mesh's level's own joints and weights (`MeshRef.skin`,
    /// ADR-0102), its vertices being its own. Left out of the world dump
    /// without one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skin: Option<String>,
    /// An impostor (ADR-0069) drawn instead of a mesh: the object baked
    /// from many directions, on one card facing the camera. Only the last
    /// level can have one.
    #[serde(default)]
    pub impostor: Option<Impostor>,
}

/// An impostor's atlases (ADR-0069), as `engine import --lod` bakes them:
/// `views` × `views` views of the object over the upper hemisphere, on a
/// hemi-octahedral grid, each an orthographic capture of the level's
/// sphere. `color` is the sRGB base color with coverage in alpha;
/// `normal` holds the normal (hemi-octahedral in its view's frame) in red
/// and green, visibility in blue and depth toward the viewer in
/// alpha (`engine_assets::impostor` has the exact layout). Lit with the
/// entity's `Material.roughness`; its other textures and factors don't
/// apply.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Impostor {
    pub color: String,
    pub normal: String,
    pub views: u32,
}

/// An impostor's grid has 2 to this many views along each side.
pub const MAX_IMPOSTOR_VIEWS: u32 = 16;

/// At most this many levels in a [`MeshLod`].
pub const MAX_LOD_LEVELS: usize = 4;

/// Two levels crossfade over screen sizes from `below / LOD_FADE` to
/// `below * LOD_FADE` (ADR-0068).
pub const LOD_FADE: f32 = 1.1;

/// Each level's `below` is at most this ratio of the one before's: the
/// crossfade bands then never overlap (`LOD_FADE^2` is 1.21).
pub const LOD_MIN_RATIO: f32 = 0.8;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MeshLodFields {
    center: [f32; 3],
    radius: f32,
    levels: Vec<LodLevel>,
}

impl TryFrom<MeshLodFields> for MeshLod {
    type Error = String;

    fn try_from(f: MeshLodFields) -> Result<Self, String> {
        let lod = MeshLod {
            center: f.center,
            radius: f.radius,
            levels: f.levels,
        };
        lod.validate()?;
        Ok(lod)
    }
}

impl MeshLod {
    /// Whether these levels can be drawn: what loading a scene checks, and
    /// the renderer again for a world built in Rust.
    pub fn validate(&self) -> Result<(), String> {
        if !self.center.iter().all(|c| c.is_finite()) {
            return Err(format!("lod.center {:?} must be finite", self.center));
        }
        if !(self.radius.is_finite() && self.radius > 0.0) {
            return Err(format!(
                "lod.radius {} must be finite and positive",
                self.radius
            ));
        }
        if self.levels.is_empty() || self.levels.len() > MAX_LOD_LEVELS {
            return Err(format!(
                "lod.levels has {} levels; it must have 1 to {MAX_LOD_LEVELS}",
                self.levels.len()
            ));
        }
        let mut before = f32::INFINITY;
        for (i, level) in self.levels.iter().enumerate() {
            if !(level.below.is_finite() && level.below > 0.0) {
                return Err(format!(
                    "lod.levels[{i}].below {} must be finite and positive",
                    level.below
                ));
            }
            if before.is_finite() && level.below > before * LOD_MIN_RATIO {
                return Err(format!(
                    "lod.levels[{i}].below {} must be at most {LOD_MIN_RATIO} of the level before's ({before}), so the crossfades don't overlap",
                    level.below
                ));
            }
            if let Some(impostor) = &level.impostor {
                if level.mesh.is_some() {
                    return Err(format!("lod.levels[{i}] has both a mesh and an impostor"));
                }
                if i + 1 != self.levels.len() {
                    return Err(format!(
                        "lod.levels[{i}] has an impostor, but only the last level can"
                    ));
                }
                if !(2..=MAX_IMPOSTOR_VIEWS).contains(&impostor.views) {
                    return Err(format!(
                        "lod.levels[{i}].impostor.views {} must be 2 to {MAX_IMPOSTOR_VIEWS}",
                        impostor.views
                    ));
                }
            }
            if level.mesh.is_none() && level.tangent.is_some() {
                return Err(format!("lod.levels[{i}] has a tangent but no mesh"));
            }
            if level.mesh.is_none() && level.skin.is_some() {
                return Err(format!("lod.levels[{i}] has a skin but no mesh"));
            }
            before = level.below;
        }
        Ok(())
    }
}

fn default_visible() -> bool {
    true
}

fn default_receives_decals() -> bool {
    true
}

fn is_true(v: &bool) -> bool {
    *v
}

fn default_casts_shadow() -> bool {
    true
}

fn default_in_light_probes() -> bool {
    true
}

/// Base color (optionally tinting a base color texture, referenced by
/// content hash, sampled per-pixel), shaded via a metallic-roughness PBR
/// BRDF (see `visual-realism-plan.md` Phase 1 / ADR-0019). `roughness`
/// defaults to `1.0` (fully rough) and `metallic` to `0.0` (fully
/// dielectric) so an unmodified pre-PBR scene file keeps looking as close
/// to its old flat-Lambertian appearance as the BRDF change allows.
///
/// `metallic_roughness_texture` (Phase 2) optionally multiplies into those
/// two scalars per-pixel — glTF's channel convention, honored here: green
/// channel is roughness, blue is metallic (red and alpha unused, matching
/// the glTF spec's `metallicRoughnessTexture`).
///
/// `normal_texture` (Phase 3) optionally perturbs the shading normal
/// per-pixel via a tangent-space normal map (requires the mesh's own
/// `MeshRef.tangent` to be set — see its doc comment); `normal_scale`
/// (default `1.0`, glTF's own default) scales the map's tangent-space X/Y
/// before it's renormalized, matching glTF's `normalTexture.scale`.
///
/// `uv_scale` / `uv_offset` (ADR-0028) transform the mesh's UVs before any
/// of the textures above are sampled: `uv * uv_scale + uv_offset`, applied
/// once in the vertex shader so all three maps stay aligned. The material
/// sampler repeats, so `uv_scale = [10.0, 10.0]` tiles a texture ten times
/// across each axis. Defaults (`[1, 1]`, `[0, 0]`) are an exact no-op.
/// `uv_scale` must be finite and positive and `uv_offset` finite, or
/// rendering fails with `RenderError::InvalidMaterial`.
///
/// `emissive` (ADR-0037) is light the surface gives off itself: linear RGB
/// radiance, the same quantity the forward pass writes per pixel, added to
/// the shaded result after lighting and before exposure and tone mapping. Unlike `color` it isn't a reflectance,
/// so it may exceed 1 — an ember at `[4.0, 1.2, 0.2]` is brighter than any
/// lit diffuse surface and carries that energy into tone mapping (and,
/// later, bloom). It's unaffected by lights, shadows and image-based
/// lighting. `emissive_texture` (sRGB, like `texture`) multiplies it
/// per-pixel, after the UV transform. The default, `[0, 0, 0]` with no
/// texture, adds exactly nothing. Each component must be finite and
/// non-negative, or rendering fails with `RenderError::InvalidMaterial`.
///
/// `occlusion_texture` (ADR-0043) is glTF's `occlusionTexture`: its R
/// channel (linear) is how much ambient light reaches each texel, baked
/// from the mesh's own cavities. It darkens image-based lighting only —
/// diffuse by the map, and the IBL reflection by a specular occlusion
/// derived from it, roughness and the view angle — never direct light,
/// which shadows already handle. It is often the very texture
/// `metallic_roughness_texture` names (an ORM/"ARM" map: R occlusion,
/// G roughness, B metallic, as Poly Haven ships them); the renderer then
/// uploads it once. `occlusion_strength` (default `1.0`, glTF's
/// `occlusionTexture.strength`) blends from no occlusion (0) to the full
/// map (1), and must be finite and in `[0, 1]`, or rendering fails with
/// `RenderError::InvalidMaterial`. Without a texture nothing is occluded.
///
/// `alpha_mode`, `alpha` and `alpha_cutoff` (ADR-0048) are glTF's
/// `alphaMode`, `baseColorFactor`'s alpha and `alphaCutoff`. A texel's
/// alpha is the base color texture's alpha times `alpha`. `"opaque"` (the
/// default) ignores it, as glTF says. `"mask"` is a cutout: the surface is
/// there where alpha is at least `alpha_cutoff` and absent elsewhere, in
/// the shadow map too, with edges antialiased by MSAA. `"blend"` is
/// see-through (ADR-0107): drawn back to front over the finished opaque
/// scene, its whole shaded color, reflections and emission included,
/// times alpha, over what's behind it times one minus alpha. It casts
/// shadows like an opaque surface, and ambient occlusion doesn't darken
/// it. Light probes capture it over black, and not at all with a
/// `transmission`.
/// `alpha` and `alpha_cutoff` must be finite and in `[0, 1]`, or
/// rendering fails with `RenderError::InvalidMaterial`; an unknown mode is
/// a `SCENE_COMPONENT_ERROR` at load.
///
/// `uv_rotation` (ADR-0049) turns the UVs between the scale and the
/// offset, `rotate(uv * uv_scale, uv_rotation) + uv_offset`: radians,
/// counter-clockwise in UV space, which is `KHR_texture_transform`'s
/// `rotation`, so an imported glTF transform maps onto the three fields
/// one to one. The normal map's tangent frame turns with it. `0` (the
/// default) is an exact no-op. It must be finite, or rendering fails with
/// `RenderError::InvalidMaterial`.
///
/// `double_sided` (ADR-0049) is glTF's `doubleSided`: back faces are drawn
/// too, in the shadow map as well, and lit as the other side of the same
/// thin surface, with the shading normal (the normal map's included)
/// reversed. A cutout card, a fence's wire or a leaf is then seen, and
/// casts its shadow, from either side. `false` (the default) culls back
/// faces, which is right for closed meshes and halves their rasterization.
///
/// Unknown keys are rejected (`deny_unknown_fields`), so a misspelled
/// `uv_scael` is a `SCENE_COMPONENT_ERROR`, not a silently untiled floor.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Material {
    pub color: [f32; 3],
    #[serde(default)]
    pub texture: Option<String>,
    #[serde(default = "default_roughness")]
    pub roughness: f32,
    #[serde(default)]
    pub metallic: f32,
    #[serde(default)]
    pub metallic_roughness_texture: Option<String>,
    #[serde(default)]
    pub normal_texture: Option<String>,
    #[serde(default = "default_normal_scale")]
    pub normal_scale: f32,
    #[serde(default = "default_uv_scale")]
    pub uv_scale: [f32; 2],
    #[serde(default)]
    pub uv_offset: [f32; 2],
    #[serde(default)]
    pub uv_rotation: f32,
    #[serde(default)]
    pub emissive: [f32; 3],
    #[serde(default)]
    pub emissive_texture: Option<String>,
    #[serde(default)]
    pub occlusion_texture: Option<String>,
    #[serde(default = "default_occlusion_strength")]
    pub occlusion_strength: f32,
    #[serde(default)]
    pub alpha_mode: AlphaMode,
    #[serde(default = "default_alpha")]
    pub alpha: f32,
    #[serde(default = "default_alpha_cutoff")]
    pub alpha_cutoff: f32,
    #[serde(default)]
    pub double_sided: bool,
    /// How much of the surface is clear (ADR-0107): the share of its body
    /// that shows the refracted scene behind it instead of its own diffuse
    /// color. `"blend"` only, like every field below it.
    #[serde(default, skip_serializing_if = "is_default_transmission")]
    pub transmission: f32,
    /// Its index of refraction: what a `"blend"` surface reflects (4% face
    /// on at 1.5, glass; 2% at 1.33, water) and how far `transmission`
    /// bends the view.
    #[serde(default = "default_ior", skip_serializing_if = "is_default_ior")]
    pub ior: f32,
    /// How far what's seen through it is bent: 1 as `ior` says, 0 not.
    #[serde(
        default = "default_refraction",
        skip_serializing_if = "is_default_refraction"
    )]
    pub refraction: f32,
    /// Metres of it light crosses: a pane, or a solid's depth. 0, the
    /// default, is a body without a far side of its own (water): it ends
    /// at the opaque surface behind it.
    #[serde(default, skip_serializing_if = "is_default_thickness")]
    pub thickness: f32,
    /// What's left of white light after `absorption_distance` metres of it
    /// (Beer-Lambert). White, the default, absorbs nothing.
    #[serde(
        default = "default_absorption_color",
        skip_serializing_if = "is_default_absorption_color"
    )]
    pub absorption_color: [f32; 3],
    #[serde(
        default = "default_absorption_distance",
        skip_serializing_if = "is_default_absorption_distance"
    )]
    pub absorption_distance: f32,
}

/// How a `Material` uses its alpha (ADR-0048): glTF's `alphaMode`, written
/// in lower case in a scene file.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AlphaMode {
    /// Alpha is ignored; the surface is fully opaque.
    #[default]
    Opaque,
    /// A cutout at `Material.alpha_cutoff`.
    Mask,
    /// See-through (ADR-0107): drawn back to front over the finished opaque
    /// scene, writing no depth.
    Blend,
}

impl Default for Material {
    /// Plain white, fully rough, dielectric, untextured, untiled,
    /// non-emissive, unoccluded, opaque, single-sided — the same
    /// values a scene file's `Material = { color = [1, 1, 1] }` gets.
    fn default() -> Self {
        Self {
            color: [1.0, 1.0, 1.0],
            texture: None,
            roughness: default_roughness(),
            metallic: 0.0,
            metallic_roughness_texture: None,
            normal_texture: None,
            normal_scale: default_normal_scale(),
            uv_scale: default_uv_scale(),
            uv_offset: [0.0, 0.0],
            uv_rotation: 0.0,
            emissive: [0.0, 0.0, 0.0],
            emissive_texture: None,
            occlusion_texture: None,
            occlusion_strength: default_occlusion_strength(),
            alpha_mode: AlphaMode::Opaque,
            alpha: default_alpha(),
            alpha_cutoff: default_alpha_cutoff(),
            double_sided: false,
            transmission: 0.0,
            ior: default_ior(),
            refraction: default_refraction(),
            thickness: 0.0,
            absorption_color: default_absorption_color(),
            absorption_distance: default_absorption_distance(),
        }
    }
}

fn default_ior() -> f32 {
    1.5
}

fn default_refraction() -> f32 {
    1.0
}

fn default_absorption_color() -> [f32; 3] {
    [1.0, 1.0, 1.0]
}

fn default_absorption_distance() -> f32 {
    1.0
}

// Left out of a dump at their defaults, so a scene without see-through
// materials dumps as it did before they existed.
fn is_default_transmission(v: &f32) -> bool {
    *v == 0.0
}

fn is_default_ior(v: &f32) -> bool {
    *v == default_ior()
}

fn is_default_refraction(v: &f32) -> bool {
    *v == default_refraction()
}

fn is_default_thickness(v: &f32) -> bool {
    *v == 0.0
}

fn is_default_absorption_color(v: &[f32; 3]) -> bool {
    *v == default_absorption_color()
}

fn is_default_absorption_distance(v: &f32) -> bool {
    *v == default_absorption_distance()
}

fn default_alpha() -> f32 {
    1.0
}

/// glTF's default `alphaCutoff`.
fn default_alpha_cutoff() -> f32 {
    0.5
}

fn default_occlusion_strength() -> f32 {
    1.0
}

fn default_roughness() -> f32 {
    1.0
}

fn default_normal_scale() -> f32 {
    1.0
}

fn default_uv_scale() -> [f32; 2] {
    [1.0, 1.0]
}

/// A light's shape. Directional and spot lights carry an explicit
/// `direction` (the way their light travels) rather than deriving one from
/// a rotation quaternion alone — mirrors `Camera.target`'s "explicit is
/// easier to hand-author than a quaternion" reasoning. The direction is in
/// the entity's own frame: the renderer turns it by `Transform.rotation`
/// (ADR-0050), which is the identity on a hand-placed light, so there it's
/// simply world space. A light that's a prefab part then turns with its
/// prefab, as a lamp's throw turns with the lamp. Point and spot lights
/// read their position from `Transform.position`.
///
/// A spot light (ADR-0050) is a point light whose light is confined to a
/// cone around `direction`, as glTF's `KHR_lights_punctual` defines it:
/// full strength within `inner_cone_degrees` of the axis, nothing beyond
/// `outer_cone_degrees`, and a smooth falloff between. Both are half-
/// angles from the axis, in degrees: `0 <= inner <= outer`, and
/// `0 < outer <= 90`. `intensity` is the strength on the axis, in the same
/// units as a point light's (glTF's candela), so turning a point light
/// into a spot keeps its brightness where the cone points; narrowing the
/// cone doesn't concentrate it. `range` windows the distance falloff
/// exactly as a point light's does. Bad values are
/// `RenderError::InvalidLight`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum LightKind {
    Directional {
        direction: Vec3,
    },
    Point {
        range: f32,
    },
    Spot {
        direction: Vec3,
        range: f32,
        inner_cone_degrees: f32,
        outer_cone_degrees: f32,
    },
}

/// A spot's `outer_cone_degrees` when a scene leaves it out: glTF's
/// default `outerConeAngle`, π/4. (`inner_cone_degrees` defaults to 0, as
/// glTF's `innerConeAngle` does.)
pub const DEFAULT_OUTER_CONE_DEGREES: f32 = 45.0;

/// A scene-authorable light (see `visual-realism-plan.md` Phase 4 /
/// ADR-0019). Up to 1024 may exist in a scene at once, the capacity of the
/// storage-buffer light list (ADR-0030) — one more is
/// `RenderError::TooManyLights`. A scene with zero `Light` entities keeps
/// rendering under a synthesized fallback directional light matching the
/// engine's old hardcoded look, so no pre-existing scene file needs
/// updating.
///
/// `casts_shadow` (Phase 5) opts a light into casting shadows via a
/// depth-only shadow-map pass. At most one directional light may set it (a
/// second is `RenderError::MultipleShadowCasters`). Spot and point lights
/// may too (ADR-0051), each rendering perspective shadow views into a
/// shared pool: a spot with `outer_cone_degrees` up to
/// `MAX_SINGLE_VIEW_CONE_DEGREES` (60) takes one view, a wider spot one per
/// cube face its cone reaches (up to 6), a point light six. The scene's
/// local casters may take `MAX_LOCAL_SHADOW_VIEWS` (32) views in all; more
/// is `RenderError::ShadowBudgetExceeded`. Defaults to `false` so no
/// pre-existing scene file needs updating.
///
/// A `Light` table's keys are checked (ADR-0050): an unknown key, or one
/// that belongs to another kind (`range` on a directional light, a cone
/// angle on a point light), is a load error naming it, not a silently
/// ignored typo. (`#[serde(flatten)]` can't be combined with
/// `deny_unknown_fields`, so loading goes through `LightFields`.)
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "LightFields")]
pub struct Light {
    #[serde(flatten)]
    pub kind: LightKind,
    pub color: [f32; 3],
    pub intensity: f32,
    #[serde(default)]
    pub casts_shadow: bool,
}

/// Which `LightKind` a `Light` table names in `type`.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum LightType {
    Directional,
    Point,
    Spot,
}

/// Every key any `Light` may have, flat, with unknown keys rejected;
/// `TryFrom` then checks that the kind's own keys are there and no other
/// kind's are.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
struct LightFields {
    #[serde(rename = "type")]
    kind: LightType,
    #[serde(default, deserialize_with = "present")]
    direction: Option<Vec3>,
    #[serde(default, deserialize_with = "present")]
    range: Option<f32>,
    #[serde(default, deserialize_with = "present")]
    inner_cone_degrees: Option<f32>,
    #[serde(default, deserialize_with = "present")]
    outer_cone_degrees: Option<f32>,
    color: [f32; 3],
    intensity: f32,
    #[serde(default)]
    casts_shadow: bool,
}

/// A key that's there must hold a value: `None` only when it's missing.
/// A plain `Option` would read `null` as missing, and TOML's `nan`
/// reaches serde as `null`, so `outer_cone_degrees = nan` would silently
/// become the default cone.
fn present<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

impl TryFrom<LightFields> for Light {
    type Error = String;

    fn try_from(f: LightFields) -> Result<Self, Self::Error> {
        let (name, needs_direction, needs_range, cone) = match f.kind {
            LightType::Directional => ("directional", true, false, false),
            LightType::Point => ("point", false, true, false),
            LightType::Spot => ("spot", true, true, true),
        };
        let present = [
            ("direction", f.direction.is_some(), needs_direction),
            ("range", f.range.is_some(), needs_range),
            ("inner_cone_degrees", f.inner_cone_degrees.is_some(), cone),
            ("outer_cone_degrees", f.outer_cone_degrees.is_some(), cone),
        ];
        for (key, is_present, belongs) in present {
            if is_present && !belongs {
                return Err(format!("`{key}` doesn't apply to a {name} light"));
            }
        }
        let missing = |key: &str| format!("a {name} light needs `{key}`");
        let kind = match f.kind {
            LightType::Directional => LightKind::Directional {
                direction: f.direction.ok_or_else(|| missing("direction"))?,
            },
            LightType::Point => LightKind::Point {
                range: f.range.ok_or_else(|| missing("range"))?,
            },
            LightType::Spot => LightKind::Spot {
                direction: f.direction.ok_or_else(|| missing("direction"))?,
                range: f.range.ok_or_else(|| missing("range"))?,
                inner_cone_degrees: f.inner_cone_degrees.unwrap_or(0.0),
                outer_cone_degrees: f.outer_cone_degrees.unwrap_or(DEFAULT_OUTER_CONE_DEGREES),
            },
        };
        Ok(Self {
            kind,
            color: f.color,
            intensity: f.intensity,
            casts_shadow: f.casts_shadow,
        })
    }
}

/// A light probe (ADR-0054): image-based lighting captured from inside the
/// scene, at its entity's `Transform.position`, for the surfaces inside its
/// box. The probe renders the scene around it (its lights, shadows and
/// emission, and the sky where the scene doesn't hide it) into a cubemap,
/// prefiltered like the environment map, and inside its box it lights
/// surfaces instead of the open sky: a street between walls sees the walls
/// and a strip of sky. Outside every probe, the environment lights as
/// before.
///
/// The box is axis-aligned in the world and centred on the probe, `size`
/// meters along each axis, so the entity's `Transform` may only move it:
/// its rotation and scale must be the identity. Within `blend_distance` of
/// the box's faces the probe fades out toward its neighbours or the
/// environment; two boxes that overlap by their blend distance crossfade
/// evenly across the overlap. With `box_projection` (the default), a
/// reflection is looked up where its ray leaves the box rather than in
/// its direction from the probe's centre, so a room's or a street's walls
/// are reflected where they are.
///
/// At most `MAX_LIGHT_PROBES` (16) a scene. Bad values are
/// `RenderError::InvalidLightProbe`, and unknown keys fail to load.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LightProbe {
    /// The box's extent along x, y and z, in meters.
    pub size: Vec3,
    /// How far inside the box's faces, in meters, along x, y and z, its
    /// influence fades in from 0 at a face to 1: the same distance at both
    /// faces of an axis. Each is at most half the box's side along its
    /// axis; 0 (the default) is a hard edge. A box reaches this far past
    /// the surfaces it should light fully, so a street's probe blends into
    /// its neighbours along the street and ends at its walls.
    #[serde(default)]
    pub blend_distance: Vec3,
    /// Parallax-corrected reflections: each reflection ray is intersected
    /// with the box, and the probe looked up toward where it leaves.
    #[serde(default = "default_box_projection")]
    pub box_projection: bool,
}

fn default_box_projection() -> bool {
    true
}

/// Makes a mesh a view model (ADR-0122): the weapon and hands of whoever
/// the camera is. Its `Transform` is in the camera's space, +x right, +y
/// up and -z ahead, in metres, so it stays where it is on screen with
/// nothing moving it. It's drawn over the finished world, with a depth of
/// its own and `Camera.view_model_fov_y_degrees`, so no wall cuts into it.
///
/// It's lit as what stands there in the world: sun and its shadows, lights,
/// light probes, sky. It casts no shadow, and neither ambient occlusion,
/// light probes nor decals see it. `"blend"` materials are refused.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ViewModel {}

/// Screen-space HUD text — no `Transform`, since this is 2D UI, not a 3D
/// billboard (world-space text is a possible future addition, not this
/// one). `anchor` is which point of the screen it hangs from, by the same
/// point of its own, and `(x, y)` how many pixels right and down it's then
/// moved (ADR-0123): with the default, `"top_left"`, `(x, y)` is the text
/// block's top-left origin. A right or centre anchor aligns each line so.
/// `size` is its pixel height. `font` is a content hash into `engine-assets` (import any
/// `.ttf`/`.otf` via `engine import`, see ADR-0014); `None` falls back to
/// the engine's embedded default font, so text renders with zero asset
/// authoring required. Unknown keys are rejected (`deny_unknown_fields`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Text {
    pub content: String,
    #[serde(default)]
    pub x: f32,
    #[serde(default)]
    pub y: f32,
    #[serde(default = "default_text_size")]
    pub size: f32,
    #[serde(default = "default_text_color")]
    pub color: [f32; 3],
    #[serde(default)]
    pub font: Option<String>,
    #[serde(default, skip_serializing_if = "Anchor::is_top_left")]
    pub anchor: Anchor,
}

fn default_text_size() -> f32 {
    24.0
}

fn default_text_color() -> [f32; 3] {
    [1.0, 1.0, 1.0]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_rejects_unknown_keys() {
        let json = serde_json::json!({ "content": "hi", "x": 0.0, "y": 0.0, "colour": [1, 0, 0] });
        let err = serde_json::from_value::<Text>(json).unwrap_err();
        assert!(err.to_string().contains("colour"), "{err}");
    }

    /// A pre-PBR scene file's `Material` table has only `color`/`texture`
    /// keys — `roughness`/`metallic` must still deserialize to their
    /// documented fully-rough/fully-dielectric defaults, not fail to parse.
    #[test]
    fn material_without_roughness_or_metallic_fields_gets_pbr_defaults() {
        let json = serde_json::json!({ "color": [0.8, 0.2, 0.2] });
        let material: Material = serde_json::from_value(json).unwrap();
        assert_eq!(material.color, [0.8, 0.2, 0.2]);
        assert_eq!(material.texture, None);
        assert_eq!(material.roughness, 1.0);
        assert_eq!(material.metallic, 0.0);
        assert_eq!(material.metallic_roughness_texture, None);
        assert_eq!(material.normal_texture, None);
        assert_eq!(material.normal_scale, 1.0);
        assert_eq!(material.uv_scale, [1.0, 1.0]);
        assert_eq!(material.uv_offset, [0.0, 0.0]);
        assert_eq!(material.emissive, [0.0, 0.0, 0.0]);
        assert_eq!(material.emissive_texture, None);
        assert_eq!(material.occlusion_texture, None);
        assert_eq!(material.occlusion_strength, 1.0);
        assert_eq!(material.alpha_mode, AlphaMode::Opaque);
        assert_eq!(material.alpha, 1.0);
        assert_eq!(material.alpha_cutoff, 0.5);
        assert_eq!(
            material,
            Material {
                color: [0.8, 0.2, 0.2],
                ..Material::default()
            }
        );
    }

    #[test]
    fn material_uv_transform_round_trips_through_json() {
        let material = Material {
            uv_scale: [10.0, 2.5],
            uv_offset: [0.25, -0.5],
            ..Material::default()
        };
        let json = serde_json::to_value(&material).unwrap();
        assert_eq!(json["uv_scale"], serde_json::json!([10.0, 2.5]));
        assert_eq!(json["uv_offset"], serde_json::json!([0.25, -0.5]));
        let back: Material = serde_json::from_value(json).unwrap();
        assert_eq!(back, material);
    }

    #[test]
    fn material_emissive_round_trips_through_json_and_may_exceed_one() {
        let material = Material {
            emissive: [4.0, 1.25, 0.0],
            emissive_texture: Some("emissive-hash".to_string()),
            ..Material::default()
        };
        let json = serde_json::to_value(&material).unwrap();
        assert_eq!(json["emissive"], serde_json::json!([4.0, 1.25, 0.0]));
        assert_eq!(json["emissive_texture"], "emissive-hash");
        let back: Material = serde_json::from_value(json).unwrap();
        assert_eq!(back, material);

        let two_component = serde_json::json!({ "color": [1.0, 1.0, 1.0], "emissive": [1.0, 1.0] });
        assert!(serde_json::from_value::<Material>(two_component).is_err());
    }

    #[test]
    fn material_occlusion_round_trips_through_json_and_defaults_to_full_strength() {
        let material = Material {
            metallic_roughness_texture: Some("arm-hash".to_string()),
            occlusion_texture: Some("arm-hash".to_string()),
            occlusion_strength: 0.5,
            ..Material::default()
        };
        let json = serde_json::to_value(&material).unwrap();
        assert_eq!(json["occlusion_texture"], "arm-hash");
        assert_eq!(json["occlusion_strength"], 0.5);
        let back: Material = serde_json::from_value(json).unwrap();
        assert_eq!(back, material);

        let texture_only =
            serde_json::json!({ "color": [1.0, 1.0, 1.0], "occlusion_texture": "ao" });
        let parsed: Material = serde_json::from_value(texture_only).unwrap();
        assert_eq!(parsed.occlusion_strength, 1.0);
        let misspelled = serde_json::json!({ "color": [1.0, 1.0, 1.0], "occlusion": "ao" });
        assert!(serde_json::from_value::<Material>(misspelled).is_err());
    }

    #[test]
    fn material_alpha_round_trips_through_json_with_lower_case_modes() {
        for (mode, name) in [
            (AlphaMode::Opaque, "opaque"),
            (AlphaMode::Mask, "mask"),
            (AlphaMode::Blend, "blend"),
        ] {
            let material = Material {
                alpha_mode: mode,
                alpha: 0.25,
                alpha_cutoff: 0.3,
                ..Material::default()
            };
            let json = serde_json::to_value(&material).unwrap();
            assert_eq!(json["alpha_mode"], name);
            assert_eq!(json["alpha"], 0.25);
            let back: Material = serde_json::from_value(json).unwrap();
            assert_eq!(back, material);
        }
        let mask_only = serde_json::json!({ "color": [1.0, 1.0, 1.0], "alpha_mode": "mask" });
        let parsed: Material = serde_json::from_value(mask_only).unwrap();
        assert_eq!((parsed.alpha, parsed.alpha_cutoff), (1.0, 0.5));
        for bad in ["MASK", "cutout", "transparent"] {
            let json = serde_json::json!({ "color": [1.0, 1.0, 1.0], "alpha_mode": bad });
            assert!(serde_json::from_value::<Material>(json).is_err(), "{bad}");
        }
    }

    #[test]
    fn material_rejects_unknown_keys_and_malformed_uv_fields() {
        let misspelled = serde_json::json!({ "color": [1.0, 1.0, 1.0], "uv_scael": [2.0, 2.0] });
        let err = serde_json::from_value::<Material>(misspelled).unwrap_err();
        assert!(err.to_string().contains("uv_scael"), "{err}");

        let one_component = serde_json::json!({ "color": [1.0, 1.0, 1.0], "uv_scale": [2.0] });
        assert!(serde_json::from_value::<Material>(one_component).is_err());

        let scalar = serde_json::json!({ "color": [1.0, 1.0, 1.0], "uv_scale": 2.0 });
        assert!(serde_json::from_value::<Material>(scalar).is_err());
    }

    #[test]
    fn light_round_trips_through_json_for_both_kinds() {
        let directional = Light {
            kind: LightKind::Directional {
                direction: Vec3::new(-0.4, -1.0, -0.3),
            },
            color: [1.0, 1.0, 1.0],
            intensity: 1.0,
            casts_shadow: true,
        };
        let json = serde_json::to_value(directional).unwrap();
        let back: Light = serde_json::from_value(json).unwrap();
        assert_eq!(back, directional);

        let point = Light {
            kind: LightKind::Point { range: 10.0 },
            color: [1.0, 0.2, 0.2],
            intensity: 2.0,
            casts_shadow: false,
        };
        let json = serde_json::to_value(point).unwrap();
        let back: Light = serde_json::from_value(json).unwrap();
        assert_eq!(back, point);
    }

    /// A spot light (ADR-0050) round-trips, and its cone angles default to
    /// glTF's: inner 0, outer 45 degrees.
    #[test]
    fn spot_light_round_trips_through_json_with_gltf_cone_defaults() {
        let spot = Light {
            kind: LightKind::Spot {
                direction: Vec3::new(0.0, -1.0, 0.5),
                range: 12.0,
                inner_cone_degrees: 20.0,
                outer_cone_degrees: 35.0,
            },
            color: [0.9, 0.95, 1.0],
            intensity: 30.0,
            casts_shadow: false,
        };
        let json = serde_json::to_value(spot).unwrap();
        assert_eq!(json["type"], "spot");
        assert_eq!(json["inner_cone_degrees"], 20.0);
        let back: Light = serde_json::from_value(json).unwrap();
        assert_eq!(back, spot);

        let minimal = serde_json::json!({
            "type": "spot",
            "direction": [0.0, -1.0, 0.0],
            "range": 8.0,
            "color": [1.0, 1.0, 1.0],
            "intensity": 5.0,
        });
        let light: Light = serde_json::from_value(minimal).unwrap();
        assert_eq!(
            light.kind,
            LightKind::Spot {
                direction: Vec3::NEG_Y,
                range: 8.0,
                inner_cone_degrees: 0.0,
                outer_cone_degrees: DEFAULT_OUTER_CONE_DEGREES,
            }
        );
        let no_direction = serde_json::json!({
            "type": "spot", "range": 8.0, "color": [1.0, 1.0, 1.0], "intensity": 5.0,
        });
        assert!(serde_json::from_value::<Light>(no_direction).is_err());
    }

    /// A misspelled key, or one that belongs to another kind, fails to
    /// load (ADR-0050), and so does a kind missing its own key.
    #[test]
    fn light_rejects_unknown_misplaced_and_missing_keys() {
        let base = |extra: serde_json::Value| {
            let mut json = serde_json::json!({ "color": [1.0, 1.0, 1.0], "intensity": 1.0 });
            json.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            serde_json::from_value::<Light>(json)
        };
        let cases = [
            (
                serde_json::json!({ "type": "spot", "direction": [0.0, -1.0, 0.0], "range": 5.0, "outer_cone_degree": 30.0 }),
                "outer_cone_degree",
            ),
            (
                serde_json::json!({ "type": "point", "range": 5.0, "inner_cone_degrees": 10.0 }),
                "inner_cone_degrees",
            ),
            (
                serde_json::json!({ "type": "directional", "direction": [0.0, -1.0, 0.0], "range": 5.0 }),
                "range",
            ),
            (
                serde_json::json!({ "type": "point", "range": 5.0, "direction": [0.0, -1.0, 0.0] }),
                "direction",
            ),
            (
                serde_json::json!({ "type": "spot", "direction": [0.0, -1.0, 0.0] }),
                "range",
            ),
            (serde_json::json!({ "type": "directional" }), "direction"),
            (
                serde_json::json!({ "type": "spot", "direction": [0.0, -1.0, 0.0], "range": 5.0, "outer_cone_degrees": null }),
                "null",
            ),
            (serde_json::json!({ "type": "area", "range": 5.0 }), "area"),
        ];
        for (extra, key) in cases {
            let err = base(extra.clone()).unwrap_err().to_string();
            assert!(err.contains(key), "{extra}: {err}");
        }
    }

    /// A pre-Phase-5 scene file's `Light` table has no `casts_shadow` key —
    /// it must still deserialize, defaulting to `false`.
    #[test]
    fn light_without_casts_shadow_field_defaults_to_false() {
        let json = serde_json::json!({
            "type": "directional",
            "direction": [0.0, -1.0, 0.0],
            "color": [1.0, 1.0, 1.0],
            "intensity": 1.0,
        });
        let light: Light = serde_json::from_value(json).unwrap();
        assert!(!light.casts_shadow);
    }

    /// `MeshRef.casts_shadow` (ADR-0051) defaults to `true`, so every
    /// existing scene's meshes keep casting; unknown keys (a misspelled
    /// opt-out) are rejected rather than ignored.
    #[test]
    fn mesh_ref_casts_shadow_defaults_to_true_and_unknown_keys_fail() {
        let mesh: MeshRef = serde_json::from_value(serde_json::json!({ "mesh": "cube" })).unwrap();
        assert!(mesh.casts_shadow);
        let opted_out: MeshRef =
            serde_json::from_value(serde_json::json!({ "mesh": "cube", "casts_shadow": false }))
                .unwrap();
        assert!(!opted_out.casts_shadow);
        let back = serde_json::to_value(&opted_out).unwrap();
        assert_eq!(back["casts_shadow"], false);
        let typo = serde_json::json!({ "mesh": "cube", "cast_shadow": false });
        assert!(serde_json::from_value::<MeshRef>(typo).is_err());
    }

    /// `MeshRef.visible` (ADR-0060) defaults to `true`, so every existing
    /// scene's meshes keep drawing; it round-trips and shows in a dump.
    #[test]
    fn mesh_ref_visible_defaults_to_true_and_round_trips() {
        let mesh: MeshRef = serde_json::from_value(serde_json::json!({ "mesh": "cube" })).unwrap();
        assert!(mesh.visible);
        assert_eq!(serde_json::to_value(&mesh).unwrap()["visible"], true);
        let hidden: MeshRef =
            serde_json::from_value(serde_json::json!({ "mesh": "cube", "visible": false }))
                .unwrap();
        assert!(!hidden.visible);
        assert_eq!(serde_json::to_value(&hidden).unwrap()["visible"], false);
        let not_bool = serde_json::json!({ "mesh": "cube", "visible": "no" });
        assert!(serde_json::from_value::<MeshRef>(not_bool).is_err());
    }

    /// `MeshRef.two_sided_shadow` (ADR-0053) defaults to `false`, so every
    /// existing scene's meshes keep casting from their front faces only;
    /// it round-trips, and a value that isn't a bool fails.
    #[test]
    fn mesh_ref_two_sided_shadow_defaults_to_false() {
        let mesh: MeshRef = serde_json::from_value(serde_json::json!({ "mesh": "cube" })).unwrap();
        assert!(!mesh.two_sided_shadow);
        let shell: MeshRef = serde_json::from_value(
            serde_json::json!({ "mesh": "plane", "two_sided_shadow": true }),
        )
        .unwrap();
        assert!(shell.two_sided_shadow && shell.casts_shadow);
        assert_eq!(
            serde_json::to_value(&shell).unwrap()["two_sided_shadow"],
            true
        );
        let bad = serde_json::json!({ "mesh": "plane", "two_sided_shadow": "yes" });
        assert!(serde_json::from_value::<MeshRef>(bad).is_err());
    }
}
