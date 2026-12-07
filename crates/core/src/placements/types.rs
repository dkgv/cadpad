//! The stored record of a placement and the rules a set of them must obey.
//!
//! A placement says "this copy (instance) of a part is mated to these other
//! placed copies". It is a project-level fact. Nothing in it is identified by
//! a name: instances have random ids, parts are identified by the
//! fingerprint (hash of the bytes) of their file, features by a content
//! signature. Paths are hints that bookkeeping keeps current.
use super::geometry::PartGeometry;
use super::hint::PoseHint;
use super::signature::{FeatureSignature, signature};
use crate::mates::types::Mate;
use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

pub const FORMAT: &str = "cadpad-placement-v1";

fn invalid(message: impl Into<String>) -> Error {
    Error::domain("INVALID_REQUEST", message)
}

/// `<prefix>_` and 12 random hex characters.
fn random_id(prefix: &str) -> String {
    let hex = Uuid::new_v4().simple().to_string();
    format!("{prefix}_{}", &hex[..12])
}

pub fn new_placement_id() -> String {
    random_id("pl")
}

pub fn new_instance_id() -> String {
    random_id("inst")
}

fn valid_id(id: &str, prefix: &str) -> bool {
    id.strip_prefix(prefix)
        .and_then(|rest| rest.strip_prefix('_'))
        .is_some_and(|hex| {
            hex.len() == 12
                && hex
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
}

pub fn valid_placement_id(id: &str) -> bool {
    valid_id(id, "pl")
}

pub fn valid_instance_id(id: &str) -> bool {
    valid_id(id, "inst")
}

/// Which model file an instance is: the fingerprint is the identity, the
/// path only a hint that reconciliation keeps current.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartRef {
    /// `portable::bytes_hash` of the file the stored feature keys refer to.
    pub fingerprint: String,
    /// Project-relative path where the file was last seen.
    pub last_path: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MateKind {
    Coincident,
    Concentric,
    Tangent,
    Centered,
    Flush,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FeatureKey {
    /// Id when the key was saved; only trusted while the part's fingerprint
    /// is unchanged.
    pub id: String,
    pub signature: FeatureSignature,
    /// Persistent pose-free face identity (survives part growth where
    /// `signature`'s centroid-relative metrics break). Absent only on legacy
    /// placement records saved before face identities existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<super::identity::FaceIdentity>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StoredMate {
    pub kind: MateKind,
    /// A feature of this placement's own part.
    pub moving: FeatureKey,
    /// A feature of the partner's part.
    pub fixed: FeatureKey,
}

impl StoredMate {
    /// Store `mate`, with signatures taken from the geometries it was
    /// solved on. `None` when a feature id is not in its geometry.
    pub fn from_mate(mate: &Mate, moving: &PartGeometry, fixed: &PartGeometry) -> Option<Self> {
        let (kind, m, f) = match mate {
            Mate::Coincident { moving, fixed } => (MateKind::Coincident, moving, fixed),
            Mate::Concentric { moving, fixed } => (MateKind::Concentric, moving, fixed),
            Mate::Tangent { moving, fixed } => (MateKind::Tangent, moving, fixed),
            Mate::Centered { moving, fixed } => (MateKind::Centered, moving, fixed),
            Mate::Flush { moving, fixed } => (MateKind::Flush, moving, fixed),
        };
        Some(Self {
            kind,
            moving: key_of(moving, moving.index_of(m)?),
            fixed: key_of(fixed, fixed.index_of(f)?),
        })
    }
}

pub(crate) fn key_of(geometry: &PartGeometry, index: usize) -> FeatureKey {
    FeatureKey {
        id: geometry.features[index].id.clone(),
        signature: geometry.signatures[index].clone(),
        identity: super::identity::capture(geometry, &[index])
            .into_iter()
            .next(),
    }
}

/// Capture keys for a batch of feature indices on one part jointly, so their
/// `FaceIdentity`s carry set relations between them.
pub(crate) fn keys_of(geometry: &PartGeometry, indices: &[usize]) -> Vec<FeatureKey> {
    let identities = super::identity::capture(geometry, indices);
    indices
        .iter()
        .zip(identities)
        .map(|(&index, identity)| FeatureKey {
            id: geometry.features[index].id.clone(),
            signature: geometry.signatures[index].clone(),
            identity: Some(identity),
        })
        .collect()
}

/// Keeps a signature in step with a feature when the caller has only the
/// mesh (for tests and callers without a `PartGeometry`).
pub fn key_from_feature(
    mesh: &crate::mates::types::Mesh,
    feature: &crate::mates::types::Feature,
) -> FeatureKey {
    FeatureKey {
        id: feature.id.clone(),
        signature: signature(mesh, feature, &super::signature::PartFrame::of(mesh)),
        identity: None,
    }
}

/// An already placed instance this one is mated to.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Partner {
    pub instance: String,
    /// Fingerprint of the partner's part that the `fixed` keys refer to.
    pub part_fingerprint: String,
    /// At least one.
    pub mates: Vec<StoredMate>,
}

/// How an instance is positioned.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Anchor {
    /// Fixed at its file frame: the first placed part of an assembly. The
    /// roots of the placement forest are exactly the ground placements.
    Ground,
    /// Positioned by mating to one or more other instances, solved jointly.
    Mated { partners: Vec<Partner> },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChosenBy {
    User,
    Engine,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Status {
    Ok,
    /// The engine could not carry the placement over a change and will not
    /// guess. The stored mates are kept as the user chose them.
    NeedsReview {
        reason: String,
    },
    /// The part (or a partner's part) is missing. Restoring it brings the
    /// placement back at the next reconcile.
    Dormant {
        reason: String,
    },
}

impl Status {
    pub fn is_ok(&self) -> bool {
        matches!(self, Status::Ok)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Placement {
    pub format: String,
    /// `pl_` + 12 hex. Names the file; never changes.
    pub id: String,
    /// `inst_` + 12 hex: the placed copy. Several instances may share a file.
    pub instance: String,
    pub part: PartRef,
    pub anchor: Anchor,
    /// Reserved; per-requirement pins live in requirements.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pin: Option<serde_json::Value>,
    pub chosen_by: ChosenBy,
    pub status: Status,
    /// How the approved placement looked, to choose among the solutions of
    /// the mates and reproduce the free motion (see `hint`). Set it whenever
    /// a placement is saved from an approved candidate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<PoseHint>,
}

impl Placement {
    /// A part fixed at its own file frame.
    pub fn ground(part: PartRef, chosen_by: ChosenBy) -> Self {
        Self::new(part, Anchor::Ground, chosen_by)
    }

    /// A part mated to already placed instances. The status starts as
    /// `NeedsReview` until a reconcile (or the caller, having just solved
    /// the mates) sets it.
    pub fn mated(part: PartRef, partners: Vec<Partner>, chosen_by: ChosenBy) -> Self {
        Self::new(part, Anchor::Mated { partners }, chosen_by)
    }

    fn new(part: PartRef, anchor: Anchor, chosen_by: ChosenBy) -> Self {
        Self {
            format: FORMAT.to_string(),
            id: new_placement_id(),
            instance: new_instance_id(),
            part,
            anchor,
            pin: None,
            hint: None,
            chosen_by,
            status: Status::Ok,
        }
    }

    pub fn partners(&self) -> &[Partner] {
        match &self.anchor {
            Anchor::Ground => &[],
            Anchor::Mated { partners } => partners,
        }
    }

    /// Checks of one record on its own.
    pub fn validate(&self) -> Result<()> {
        if self.format != FORMAT {
            return Err(invalid(format!(
                "Unsupported placement format {}",
                self.format
            )));
        }
        if !valid_placement_id(&self.id) {
            return Err(invalid("Invalid placement id"));
        }
        if !valid_instance_id(&self.instance) {
            return Err(invalid("Invalid instance id"));
        }
        if let Anchor::Mated { partners } = &self.anchor {
            if partners.is_empty() {
                return Err(invalid(format!(
                    "Placement {} is mated to nothing; a part with no partner is a ground placement",
                    self.id
                )));
            }
            let mut seen = BTreeSet::new();
            for partner in partners {
                if !valid_instance_id(&partner.instance) {
                    return Err(invalid("Invalid partner instance id"));
                }
                if partner.instance == self.instance {
                    return Err(invalid(format!(
                        "Instance {} is mated to itself",
                        self.instance
                    )));
                }
                if !seen.insert(&partner.instance) {
                    return Err(invalid(format!(
                        "Instance {} lists partner {} twice",
                        self.instance, partner.instance
                    )));
                }
                if partner.mates.is_empty() {
                    return Err(invalid(format!(
                        "Partner {} of {} has no mates",
                        partner.instance, self.instance
                    )));
                }
            }
        }
        Ok(())
    }
}

/// Checks of a whole set: unique ids and instances, every partner exists,
/// and partner references form a forest rooted at ground placements (no
/// cycles).
pub fn validate(placements: &[Placement]) -> Result<()> {
    let mut ids = BTreeSet::new();
    let mut by_instance: BTreeMap<&str, &Placement> = BTreeMap::new();
    for p in placements {
        p.validate()?;
        if !ids.insert(&p.id) {
            return Err(invalid(format!("Duplicate placement id {}", p.id)));
        }
        if by_instance.insert(&p.instance, p).is_some() {
            return Err(invalid(format!("Duplicate instance {}", p.instance)));
        }
    }
    for p in placements {
        for partner in p.partners() {
            if !by_instance.contains_key(partner.instance.as_str()) {
                return Err(invalid(format!(
                    "Instance {} is mated to {}, which is not placed",
                    p.instance, partner.instance
                )));
            }
        }
    }
    // Depth-first with colours: 1 = on the current path, 2 = done.
    let mut colour: BTreeMap<&str, u8> = BTreeMap::new();
    for p in placements {
        let mut path: Vec<&str> = Vec::new();
        visit(p, &by_instance, &mut colour, &mut path)?;
    }
    Ok(())
}

fn visit<'a>(
    p: &'a Placement,
    by_instance: &BTreeMap<&'a str, &'a Placement>,
    colour: &mut BTreeMap<&'a str, u8>,
    path: &mut Vec<&'a str>,
) -> Result<()> {
    match colour.get(p.instance.as_str()) {
        Some(2) => return Ok(()),
        Some(_) => {
            let start = path.iter().position(|i| *i == p.instance).unwrap_or(0);
            let mut cycle: Vec<&str> = path[start..].to_vec();
            cycle.push(&p.instance);
            return Err(invalid(format!(
                "Placements form a cycle: {}",
                cycle.join(" -> ")
            )));
        }
        None => {}
    }
    colour.insert(&p.instance, 1);
    path.push(&p.instance);
    for partner in p.partners() {
        if let Some(next) = by_instance.get(partner.instance.as_str()) {
            visit(next, by_instance, colour, path)?;
        }
    }
    path.pop();
    colour.insert(&p.instance, 2);
    Ok(())
}
