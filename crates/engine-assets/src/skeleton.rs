use serde::{Deserialize, Serialize};

use crate::error::AssetError;
use crate::pose_codec::{
    length_exp, read_exp, read_rows, same_rotation, within_a_step, write_rows, ROTATION_EXP,
};
use crate::vertex_codec::{seal, unseal, Reader, Writer};

/// A local translation/rotation(quaternion xyzw)/scale transform, plain
/// arrays rather than `glam` types — same "renderer-agnostic plain data"
/// convention as `mesh::MeshData`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Trs {
    pub translation: [f32; 3],
    pub rotation: [f32; 4],
    pub scale: [f32; 3],
}

#[derive(Debug, Clone, PartialEq)]
pub struct Joint {
    /// Its glTF node's name, as authored (`Bip01 Spine2`), which is how a
    /// scene names it (ADR-0098). `None` when the node had none, and for a
    /// skeleton stored before names were.
    pub name: Option<String>,
    /// Index into `Skeleton.joints`, always `< self`'s own index when
    /// `Some` — see `Skeleton`'s own doc comment.
    pub parent: Option<u16>,
    pub inverse_bind_matrix: [[f32; 4]; 4],
    pub local_rest_transform: Trs,
}

/// A joint hierarchy, stored **root-first**: for every joint `i`,
/// `joints[i].parent` (if any) is `< i`. This is what lets sampling compose
/// world transforms in a single forward pass with no sorting or recursion
/// needed at sample time. Kept as its own asset type, separate from
/// `AnimationClip`, so Tier 3's multi-clip/blending work (multiple clips
/// driving one skeleton) doesn't need a second breaking asset-format
/// migration — see ADR-0015.
#[derive(Debug, Clone, PartialEq)]
pub struct Skeleton {
    pub joints: Vec<Joint>,
}

impl Skeleton {
    /// The joint named `name`, or why there isn't one to give: the message
    /// lists the names there are.
    pub fn joint_named(&self, name: &str) -> Result<usize, String> {
        let mut found = (0..self.joints.len()).filter(|&i| self.joints[i].name() == Some(name));
        match (found.next(), found.next()) {
            (Some(joint), None) => Ok(joint),
            (Some(_), Some(_)) => Err(format!("has more than one joint named '{name}'")),
            (None, _) => {
                let names: Vec<&str> = self.joints.iter().filter_map(Joint::name).collect();
                Err(if names.is_empty() {
                    format!(
                        "has no joint named '{name}': it was stored without joint names \
                         (imported before they were kept, or from a file that has none); \
                         import it again"
                    )
                } else {
                    format!("has no joint named '{name}' (joints: {})", names.join(", "))
                })
            }
        }
    }
}

impl Joint {
    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }
}

/// A skeleton as it was stored before ADR-0097: plain `bincode`, no names.
#[derive(Serialize, Deserialize)]
struct PlainSkeleton {
    joints: Vec<PlainJoint>,
}

#[derive(Serialize, Deserialize)]
struct PlainJoint {
    parent: Option<u16>,
    inverse_bind_matrix: [[f32; 4]; 4],
    local_rest_transform: Trs,
}

/// The first bytes of a skeleton stored quantized (ADR-0097). One stored
/// before it is a plain `bincode` `PlainSkeleton`, whose first eight bytes
/// are its joint count: these would be 3.5·10^18 joints.
const MAGIC: &[u8; 8] = b"weftskl1";

/// The first bytes of one with joint names (ADR-0098): `MAGIC`'s form,
/// then each joint's name. One without any is still stored as `MAGIC`'s,
/// so its bytes, and its hash, are what they were.
const NAMED_MAGIC: &[u8; 8] = b"weftskl2";

const AFFINE: [f32; 4] = [0.0, 0.0, 0.0, 1.0];

/// An inverse bind matrix (columns) as its 3×3 part, its translation and
/// its bottom row.
fn split(m: &[[f32; 4]; 4]) -> ([f32; 9], [f32; 3], [f32; 4]) {
    (
        std::array::from_fn(|i| m[i / 3][i % 3]),
        [m[3][0], m[3][1], m[3][2]],
        std::array::from_fn(|c| m[c][3]),
    )
}

/// The grids a skeleton is kept on: one for the inverse binds'
/// translations, one for the rest pose's, one for its scales, and one for
/// each joint's 3×3 part.
struct Grids {
    bind: i16,
    rest: i16,
    scale: i16,
    linear: Vec<i16>,
}

impl Grids {
    fn of(data: &Skeleton) -> Self {
        let joints = &data.joints;
        let rest = |j: &Joint| j.local_rest_transform;
        Self {
            bind: length_exp(joints.iter().flat_map(|j| split(&j.inverse_bind_matrix).1)),
            rest: length_exp(joints.iter().flat_map(|j| rest(j).translation)),
            scale: length_exp(joints.iter().flat_map(|j| rest(j).scale)),
            linear: joints
                .iter()
                .map(|j| length_exp(split(&j.inverse_bind_matrix).0.into_iter()))
                .collect(),
        }
    }
}

/// A skeleton's stored bytes: quantized and compressed (ADR-0097).
pub fn encode(data: &Skeleton) -> Result<Vec<u8>, AssetError> {
    write(data).map_err(AssetError::SkeletonEncodeFailed)
}

fn write(data: &Skeleton) -> Result<Vec<u8>, String> {
    let grids = Grids::of(data);
    let mut w = Writer::default();
    w.u32(data.joints.len() as u32);
    for exp in [grids.bind, grids.rest, grids.scale] {
        w.i16(exp);
    }
    for (joint, linear_exp) in data.joints.iter().zip(&grids.linear) {
        w.varint(joint.parent.map_or(-1, i64::from));
        let (linear, translation, bottom) = split(&joint.inverse_bind_matrix);
        w.i16(*linear_exp);
        write_rows(&mut w, &[linear], [*linear_exp; 9])?;
        write_rows(&mut w, &[translation], [grids.bind; 3])?;
        // Every real one is affine, its bottom row exactly this.
        w.u8(u8::from(bottom != AFFINE));
        if bottom != AFFINE {
            bottom.iter().for_each(|v| w.f32(*v));
        }
        let rest = &joint.local_rest_transform;
        write_rows(&mut w, &[rest.translation], [grids.rest; 3])?;
        write_rows(&mut w, &[rest.rotation], [ROTATION_EXP; 4])?;
        write_rows(&mut w, &[rest.scale], [grids.scale; 3])?;
    }
    if data.joints.iter().all(|j| j.name.is_none()) {
        return seal(MAGIC, &w.0);
    }
    for joint in &data.joints {
        w.u8(u8::from(joint.name.is_some()));
        if let Some(name) = &joint.name {
            w.block(name.as_bytes());
        }
    }
    seal(NAMED_MAGIC, &w.0)
}

/// Decodes a stored skeleton: either form `encode` writes, or one stored
/// before ADR-0097, which loads as it was.
pub fn decode(bytes: &[u8]) -> Result<Skeleton, AssetError> {
    let fail = AssetError::SkeletonDecodeFailed;
    for (magic, named) in [(NAMED_MAGIC, true), (MAGIC, false)] {
        if let Some(payload) = unseal(magic, bytes) {
            return payload.and_then(|p| read(&p, named)).map_err(fail);
        }
    }
    let plain: PlainSkeleton = bincode::deserialize(bytes).map_err(|e| fail(e.to_string()))?;
    let joints = plain.joints.into_iter().map(|j| Joint {
        name: None,
        parent: j.parent,
        inverse_bind_matrix: j.inverse_bind_matrix,
        local_rest_transform: j.local_rest_transform,
    });
    Ok(Skeleton {
        joints: joints.collect(),
    })
}

fn read(payload: &[u8], named: bool) -> Result<Skeleton, String> {
    let mut r = Reader::new(payload);
    let count = r.u32()? as usize;
    let (bind, rest, scale) = (read_exp(&mut r)?, read_exp(&mut r)?, read_exp(&mut r)?);
    // A joint is at least a byte a value.
    r.expect(count.saturating_mul(22))?;
    let mut joints = Vec::with_capacity(count);
    for _ in 0..count {
        let parent = match r.varint()? {
            -1 => None,
            p => Some(u16::try_from(p).map_err(|_| format!("a parent of {p} is out of range"))?),
        };
        let linear_exp = read_exp(&mut r)?;
        let l = read_rows(&mut r, 1, [linear_exp; 9])?[0];
        let t = read_rows(&mut r, 1, [bind; 3])?[0];
        let b = match r.u8()? {
            0 => AFFINE,
            _ => [r.f32()?, r.f32()?, r.f32()?, r.f32()?],
        };
        joints.push(Joint {
            name: None,
            parent,
            inverse_bind_matrix: [
                [l[0], l[1], l[2], b[0]],
                [l[3], l[4], l[5], b[1]],
                [l[6], l[7], l[8], b[2]],
                [t[0], t[1], t[2], b[3]],
            ],
            local_rest_transform: Trs {
                translation: read_rows(&mut r, 1, [rest; 3])?[0],
                rotation: read_rows(&mut r, 1, [ROTATION_EXP; 4])?[0],
                scale: read_rows(&mut r, 1, [scale; 3])?[0],
            },
        });
    }
    if named {
        for joint in &mut joints {
            if r.u8()? != 0 {
                let name = std::str::from_utf8(r.block()?).map_err(|e| e.to_string())?;
                joint.name = Some(name.to_string());
            }
        }
    }
    r.finish()?;
    Ok(Skeleton { joints })
}

/// Whether `new`, as read from its source file, is `kept`, as decoded from
/// the store, give or take a grid step anywhere (ADR-0097). The names are
/// part of it (ADR-0098): one stored before names were isn't kept in place
/// of one that has them.
pub(crate) fn matches(new: &Skeleton, kept: &Skeleton) -> bool {
    let grids = Grids::of(kept);
    new.joints.len() == kept.joints.len()
        && new
            .joints
            .iter()
            .zip(&kept.joints)
            .zip(&grids.linear)
            .all(|((n, k), linear_exp)| {
                let (nl, nt, nb) = split(&n.inverse_bind_matrix);
                let (kl, kt, kb) = split(&k.inverse_bind_matrix);
                let (nr, kr) = (&n.local_rest_transform, &k.local_rest_transform);
                n.name == k.name
                    && n.parent == k.parent
                    && within_a_step(&nl, &kl, *linear_exp)
                    && within_a_step(&nt, &kt, grids.bind)
                    && nb == kb
                    && within_a_step(&nr.translation, &kr.translation, grids.rest)
                    && same_rotation(nr.rotation, kr.rotation)
                    && within_a_step(&nr.scale, &kr.scale, grids.scale)
            })
}

/// Whether `bytes` are a skeleton in the current form.
pub(crate) fn is_stored(bytes: &[u8]) -> bool {
    bytes.starts_with(MAGIC) || bytes.starts_with(NAMED_MAGIC)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity_trs() -> Trs {
        Trs {
            translation: [0.0, 0.0, 0.0],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0, 1.0, 1.0],
        }
    }

    #[test]
    fn round_trips_and_is_deterministic() {
        let data = Skeleton {
            joints: vec![
                Joint {
                    name: None,
                    parent: None,
                    inverse_bind_matrix: [[1.0; 4]; 4],
                    local_rest_transform: identity_trs(),
                },
                Joint {
                    name: None,
                    parent: Some(0),
                    inverse_bind_matrix: [[2.0; 4]; 4],
                    local_rest_transform: identity_trs(),
                },
            ],
        };
        let a = encode(&data).unwrap();
        let b = encode(&data).unwrap();
        assert_eq!(a, b);
        assert_eq!(decode(&a).unwrap(), data);
    }

    #[test]
    fn a_skeleton_stored_before_quantizing_loads_as_it_was() {
        let mut data = Skeleton {
            joints: vec![Joint {
                name: None,
                parent: None,
                inverse_bind_matrix: [[0.123_456_79; 4]; 4],
                local_rest_transform: identity_trs(),
            }],
        };
        let old = bincode::serialize(&PlainSkeleton {
            joints: vec![PlainJoint {
                parent: None,
                inverse_bind_matrix: data.joints[0].inverse_bind_matrix,
                local_rest_transform: identity_trs(),
            }],
        })
        .unwrap();
        assert_eq!(decode(&old).unwrap(), data);
        data.joints[0].inverse_bind_matrix[1][1] = f32::NAN;
        let err = encode(&data).unwrap_err();
        assert_eq!(err.code(), "ASSET_ENCODE_ERROR");
    }

    fn named(names: &[Option<&str>]) -> Skeleton {
        let joints = names.iter().enumerate().map(|(i, name)| Joint {
            name: name.map(str::to_string),
            parent: i.checked_sub(1).map(|p| p as u16),
            inverse_bind_matrix: [
                [1.0, 0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
                [0.0, -0.5, 0.0, 1.0],
            ],
            local_rest_transform: identity_trs(),
        });
        Skeleton {
            joints: joints.collect(),
        }
    }

    /// Names are stored after everything else, under their own magic; a
    /// skeleton without any is stored byte for byte as before (ADR-0098).
    #[test]
    fn names_round_trip_and_none_change_nothing() {
        let data = named(&[Some("hip"), None, Some("Bip01 Spine é")]);
        let bytes = encode(&data).unwrap();
        assert!(bytes.starts_with(NAMED_MAGIC) && is_stored(&bytes));
        assert_eq!(decode(&bytes).unwrap(), data);
        for n in 8..bytes.len() {
            assert!(decode(&bytes[..n]).is_err(), "{n} bytes");
        }
        let nameless = named(&[None, None, None]);
        let bytes = encode(&nameless).unwrap();
        assert!(bytes.starts_with(MAGIC) && is_stored(&bytes));
        assert_eq!(decode(&bytes).unwrap(), nameless);
        assert!(!matches(&data, &nameless) && !matches(&nameless, &data));
        assert!(matches(&data, &data));
    }

    #[test]
    fn a_joint_is_found_by_its_one_name() {
        let data = named(&[Some("hip"), Some("arm"), None, Some("arm")]);
        assert_eq!(data.joint_named("hip"), Ok(0));
        let two = data.joint_named("arm").unwrap_err();
        assert!(two.contains("more than one"), "{two}");
        let none = data.joint_named("leg").unwrap_err();
        assert!(none.contains("(joints: hip, arm, arm)"), "{none}");
        let nameless = named(&[None]).joint_named("hip").unwrap_err();
        assert!(nameless.contains("import it again"), "{nameless}");
    }

    #[test]
    fn a_corrupt_skeleton_fails() {
        let data = Skeleton {
            joints: vec![Joint {
                name: None,
                parent: None,
                inverse_bind_matrix: [[1.0; 4]; 4],
                local_rest_transform: identity_trs(),
            }],
        };
        let good = encode(&data).unwrap();
        for n in MAGIC.len()..good.len() {
            assert!(decode(&good[..n]).is_err(), "{n} bytes");
        }
        let mut w = Writer::default();
        w.u32(u32::MAX);
        (0..3).for_each(|_| w.i16(-16));
        assert!(decode(&seal(MAGIC, &w.0).unwrap()).is_err());
    }
}
