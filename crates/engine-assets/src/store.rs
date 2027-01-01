use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use sha2::{Digest, Sha256};

use crate::error::AssetError;

/// A content-addressed blob store, laid out like git's own object store
/// (`root/<hash[0:2]>/<hash>`, no file extensions — the component that
/// references a hash already knows how to interpret it). Identical content
/// always lands at the same path, which is the whole mechanism behind
/// re-importing an unchanged file producing zero new/changed files.
pub struct AssetStore {
    root: PathBuf,
}

impl AssetStore {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// Where the blob for `hash` lives, or `None` when `hash` isn't one
    /// (see [`is_hash`]): a string from a scene file can't name a path
    /// outside the store.
    pub fn path_for(&self, hash: &str) -> Option<PathBuf> {
        is_hash(hash).then(|| self.root.join(&hash[0..2]).join(hash))
    }

    /// Writes `bytes` under their sha256 digest, returning the hex digest.
    /// A no-op if the content is already present. The bytes go to a
    /// temporary file beside the final one first and are renamed into
    /// place, so a reader (or a concurrent `put`) never sees half a blob.
    pub fn put(&self, bytes: &[u8]) -> Result<String, AssetError> {
        let hash = hex_digest(bytes);
        let path = self.path_for(&hash).expect("a sha256 hex digest is a hash");
        if !path.exists() {
            let dir = path.parent().expect("path_for always has a parent");
            let io = |path: &Path| {
                let path = path.display().to_string();
                move |source| AssetError::Io { path, source }
            };
            std::fs::create_dir_all(dir).map_err(io(dir))?;
            let temp = dir.join(format!(
                ".{hash}.{}.{}.tmp",
                std::process::id(),
                TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
            ));
            let written = std::fs::write(&temp, bytes)
                .map_err(io(&temp))
                .and_then(|()| std::fs::rename(&temp, &path).map_err(io(&path)));
            if written.is_err() {
                let _ = std::fs::remove_file(&temp);
            }
            written?;
        }
        Ok(hash)
    }

    /// The blob stored under `hash`. Anything that isn't a hash
    /// ([`is_hash`]) is `ASSET_NOT_FOUND`, like a hash that isn't stored.
    pub fn get(&self, hash: &str) -> Result<Vec<u8>, AssetError> {
        let path = self
            .path_for(hash)
            .ok_or_else(|| AssetError::NotFound(hash.to_string()))?;
        std::fs::read(&path).map_err(|source| {
            if source.kind() == std::io::ErrorKind::NotFound {
                AssetError::NotFound(hash.to_string())
            } else {
                AssetError::Io {
                    path: path.display().to_string(),
                    source,
                }
            }
        })
    }
}

/// Makes concurrent `put`s from one process use distinct temporary files.
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// An asset hash: 64 lowercase hex digits (a sha256), the store's file
/// names.
pub fn is_hash(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// An asset hash as its 32 bytes, for a component that is `Copy`. It's the
/// 64 digits everywhere it's written: a scene file, a dump, an error.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AssetHash([u8; 32]);

impl std::str::FromStr for AssetHash {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, String> {
        if !is_hash(s) {
            return Err(format!(
                "'{s}' isn't an asset hash (64 lowercase hex digits)"
            ));
        }
        let mut bytes = [0; 32];
        for (byte, digits) in bytes.iter_mut().zip(s.as_bytes().chunks(2)) {
            let digit = |d: u8| (d as char).to_digit(16).expect("checked") as u8;
            *byte = digit(digits[0]) << 4 | digit(digits[1]);
        }
        Ok(Self(bytes))
    }
}

impl std::fmt::Display for AssetHash {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.iter().try_for_each(|b| write!(f, "{b:02x}"))
    }
}

impl std::fmt::Debug for AssetHash {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self}")
    }
}

impl serde::Serialize for AssetHash {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> serde::Deserialize<'de> for AssetHash {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let digits = <String as serde::Deserialize>::deserialize(deserializer)?;
        digits.parse().map_err(serde::de::Error::custom)
    }
}

fn hex_digest(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

pub(crate) fn read_file(path: &Path) -> Result<Vec<u8>, AssetError> {
    std::fs::read(path).map_err(|source| AssetError::Io {
        path: path.display().to_string(),
        source,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("weft-store-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn get_treats_anything_but_a_hash_as_not_found() {
        let dir = temp_dir("get");
        let store = AssetStore::new(dir.join("store"));
        std::fs::write(dir.join("secret"), b"outside").unwrap();
        for bad in [
            "",
            "a",
            "é",
            "../secret",
            "../../secret",
            "ab/../../secret",
            &"A".repeat(64),
        ] {
            let err = store.get(bad).unwrap_err();
            assert_eq!(err.code(), "ASSET_NOT_FOUND", "{bad:?}");
        }
    }

    #[test]
    fn a_hash_is_its_digits_in_and_out() {
        let digits = hex_digest(b"hello");
        let hash: AssetHash = digits.parse().unwrap();
        assert_eq!(hash.to_string(), digits);
        for bad in ["", "abc", &"A".repeat(64), &digits[1..]] {
            assert!(bad.parse::<AssetHash>().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn put_stores_the_bytes_and_leaves_no_temporary_file() {
        let dir = temp_dir("put");
        let store = AssetStore::new(&dir);
        let hash = store.put(b"hello").unwrap();
        assert_eq!(store.put(b"hello").unwrap(), hash);
        assert_eq!(store.get(&hash).unwrap(), b"hello");
        let files: Vec<_> = std::fs::read_dir(dir.join(&hash[0..2]))
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(files, [std::ffi::OsString::from(&hash)]);
    }
}
