#[derive(Debug, thiserror::Error)]
pub enum AssetError {
    #[error("failed to read '{path}': {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("no asset found for hash '{0}'")]
    NotFound(String),
    #[error("failed to parse glTF file '{path}': {source}")]
    GltfParseFailed {
        path: String,
        #[source]
        source: gltf::Error,
    },
    #[error("glTF file '{path}' is not supported: {reason}")]
    GltfUnsupported { path: String, reason: String },
    /// A material's `KHR_texture_transform`s can't become its one UV
    /// transform (ADR-0049). `textures` is each texture slot's transform,
    /// for `context()`.
    #[error("glTF file '{path}': {material}: {reason}")]
    GltfTextureTransform {
        path: String,
        material: String,
        reason: String,
        textures: Vec<(String, serde_json::Value)>,
    },
    /// A primitive with no `TEXCOORD_0` whose material has textures: they
    /// would each be sampled at one texel over the whole surface. Boxed to
    /// keep `AssetError` small.
    #[error("{0}")]
    GltfMissingUvs(Box<MissingUvs>),
    #[error("failed to decode image '{path}': {source}")]
    ImageDecodeFailed {
        path: String,
        #[source]
        source: image::ImageError,
    },
    /// A texture blob that is none of the encodings import stores textures
    /// in: PNG, JPEG (ADR-0066) and BC7 (ADR-0106).
    #[error("texture '{path}' is neither a PNG, a JPEG nor a compressed texture")]
    TextureFormatUnknown { path: String },
    #[error(
        "environment map '{path}' is {width}x{height} — at most {max}x{max} is supported",
        max = crate::environment_map::MAX_DIMENSION
    )]
    EnvironmentMapTooLarge {
        path: String,
        width: u32,
        height: u32,
    },
    #[error("failed to decode environment map data: {0}")]
    EnvironmentMapDecodeFailed(String),
    /// A heightmap that can't be one (ADR-0070): color, the wrong size, or
    /// a blob that isn't a 16-bit grayscale PNG.
    #[error("heightmap '{path}' is invalid: {reason}")]
    HeightmapInvalid { path: String, reason: String },
    #[error("failed to encode mesh data: {0}")]
    MeshEncodeFailed(String),
    #[error("failed to decode mesh data: {0}")]
    MeshDecodeFailed(String),
    #[error("failed to encode skin data: {0}")]
    SkinEncodeFailed(String),
    #[error("failed to decode skin data: {0}")]
    SkinDecodeFailed(String),
    #[error("failed to encode skeleton data: {0}")]
    SkeletonEncodeFailed(String),
    #[error("failed to decode skeleton data: {0}")]
    SkeletonDecodeFailed(String),
    #[error("failed to encode tangent data: {0}")]
    TangentEncodeFailed(String),
    #[error("failed to decode tangent data: {0}")]
    TangentDecodeFailed(String),
    #[error("failed to encode animation data: {0}")]
    AnimationEncodeFailed(String),
    #[error("failed to decode animation data: {0}")]
    AnimationDecodeFailed(String),
    #[error("failed to encode compressed texture: {0}")]
    TextureEncodeFailed(String),
    #[error("failed to decode compressed texture: {0}")]
    TextureDecodeFailed(String),
}

impl AssetError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Io { .. } => "ASSET_IO_ERROR",
            Self::NotFound(_) => "ASSET_NOT_FOUND",
            Self::GltfParseFailed { .. } => "ASSET_GLTF_PARSE_ERROR",
            Self::GltfUnsupported { .. } => "ASSET_GLTF_UNSUPPORTED",
            Self::GltfTextureTransform { .. } => "ASSET_GLTF_TEXTURE_TRANSFORM",
            Self::GltfMissingUvs(_) => "ASSET_GLTF_MISSING_UVS",
            Self::ImageDecodeFailed { .. } | Self::TextureFormatUnknown { .. } => {
                "ASSET_IMAGE_ERROR"
            }
            Self::EnvironmentMapTooLarge { .. } | Self::EnvironmentMapDecodeFailed(_) => {
                "ASSET_ENVIRONMENT_MAP_ERROR"
            }
            Self::HeightmapInvalid { .. } => "ASSET_HEIGHTMAP_ERROR",
            Self::MeshEncodeFailed(_) | Self::MeshDecodeFailed(_) => "ASSET_ENCODE_ERROR",
            Self::SkinEncodeFailed(_) | Self::SkinDecodeFailed(_) => "ASSET_ENCODE_ERROR",
            Self::SkeletonEncodeFailed(_) | Self::SkeletonDecodeFailed(_) => "ASSET_ENCODE_ERROR",
            Self::TangentEncodeFailed(_) | Self::TangentDecodeFailed(_) => "ASSET_ENCODE_ERROR",
            Self::TextureEncodeFailed(_) | Self::TextureDecodeFailed(_) => "ASSET_ENCODE_ERROR",
            Self::AnimationEncodeFailed(_) | Self::AnimationDecodeFailed(_) => "ASSET_ENCODE_ERROR",
        }
    }

    /// Structured detail for the error envelope's `context`, where there's
    /// more than the message says.
    pub fn context(&self) -> Option<serde_json::Value> {
        match self {
            Self::GltfTextureTransform {
                path,
                material,
                textures,
                ..
            } => Some(serde_json::json!({
                "path": path,
                "material": material,
                "textures": textures
                    .iter()
                    .map(|(slot, t)| (slot.clone(), t.clone()))
                    .collect::<serde_json::Map<_, _>>(),
            })),
            Self::GltfMissingUvs(m) => Some(serde_json::json!({
                "path": m.path,
                "node": m.node,
                "node_index": m.node_index,
                "mesh": m.mesh,
                "mesh_index": m.mesh_index,
                "primitive": m.primitive,
                "material": m.material,
                "textures": m.textures,
            })),
            _ => None,
        }
    }
}

/// [`AssetError::GltfMissingUvs`]'s detail: where the primitive is, its
/// material, and the texture slots that need UVs.
#[derive(Debug, thiserror::Error)]
#[error(
    "glTF file '{path}': node {node_index}{} (mesh {mesh_index}, primitive {primitive}) has no \
     TEXCOORD_0, but its {material} has textures that need it: {}",
    node.as_ref().map(|n| format!(" '{n}'")).unwrap_or_default(),
    textures.join(", ")
)]
pub struct MissingUvs {
    pub path: String,
    pub node: Option<String>,
    pub node_index: usize,
    pub mesh: Option<String>,
    pub mesh_index: usize,
    pub primitive: usize,
    pub material: String,
    pub textures: Vec<String>,
}
