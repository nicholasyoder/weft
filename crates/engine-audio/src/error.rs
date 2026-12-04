#[derive(Debug, thiserror::Error)]
pub enum AudioError {
    #[error("failed to write mixdown WAV file '{path}': {source}")]
    MixWriteFailed {
        path: String,
        #[source]
        source: hound::Error,
    },
    #[error("failed to decode audio clip '{hash}': {source}")]
    ClipDecodeFailed {
        hash: String,
        #[source]
        source: kira::sound::FromFileError,
    },
    #[error("a placed sound needs a listener, the scene's Camera, and the scene has none")]
    NoListener,
    #[error("a placed sound is heard from the scene's one Camera, but the scene has {0}")]
    MultipleListeners(usize),
    #[error("entity '{entity}' has an AudioSpatial but no Transform to place its sound at")]
    SpatialWithoutTransform { entity: String },
}

impl AudioError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::MixWriteFailed { .. } => "AUDIO_MIX_WRITE_ERROR",
            Self::ClipDecodeFailed { .. } => "AUDIO_CLIP_DECODE_ERROR",
            Self::NoListener => "AUDIO_NO_LISTENER",
            Self::MultipleListeners(_) => "AUDIO_MULTIPLE_LISTENERS",
            Self::SpatialWithoutTransform { .. } => "AUDIO_SPATIAL_WITHOUT_TRANSFORM",
        }
    }
}
