//! Automatic bookkeeping: carry placements over changes to model files.
//!
//! [`reconcile`] is pure: stored records and the project's current files in,
//! updated records and a list of changes out. Per part (by fingerprint, never
//! by name):
//!
//! 1. Its fingerprint is found at `last_path`: unchanged.
//! 2. Its fingerprint is found under another path: moved or renamed; the
//!    path is updated, nothing else is touched (the geometry is not even
//!    loaded). Several paths with the same bytes: the first in path order
//!    (the geometry is identical, so the hint is harmless).
//! 3. `last_path` holds other bytes: edited. Every stored feature key is
//!    remapped by signature, the mates are re-solved (every solution family,
//!    chosen by the pose hint, see `hint`; ambiguous only if the
//!    alternatives place the part in the same place), and the result must
//!    not overlap its partners (< 0.01 mm). If everything holds, the
//!    fingerprint and feature keys are updated and the status stays `Ok`.
//!    Otherwise the placement becomes `NeedsReview` with the specific reason
//!    and the record is left exactly as the user chose it (the old
//!    fingerprint stays, so putting the old file back recovers it).
//! 4. Neither: deleted, or renamed and edited at once. `Dormant`; the record
//!    is kept, and restoring the file brings it back at the next reconcile.
//! 5. Propagation: an instance whose partner is `NeedsReview`, `Dormant`,
//!    missing or in a cycle becomes `NeedsReview`. With several partners the
//!    engine never solves against the rest alone.
//! 6. Idempotent: the status is recomputed from the records and files each
//!    time, so reconciling the result again changes nothing.
//!
//! A placement is re-solved only when its part was edited, a partner's part
//! was edited, or it is not `Ok`; the rest are trusted and posed lazily when
//! a dependent needs their pose.
use super::assembly::{Fixed, PlacedPartner, Verifier, holds_at, solutions};
use super::geometry::{FeatureSource, PartGeometry};
use super::hint::{HintFrame, PoseHint, context_digest, nearest_to_hint};
use super::signature::{PartFrame, Resolved, describe, matches, resolve};
use super::types::{Anchor, FeatureKey, PartRef, Partner, Placement, Status, keys_of};
use crate::mates::types::Pose;
use glam::DVec3;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;
use std::sync::Arc;

/// The project's model files: path to fingerprint (`portable::bytes_hash`).
pub type CurrentFiles = BTreeMap<String, String>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChangeKind {
    /// The part's file moved or was renamed; only the path hint changed.
    PathUpdated,
    /// The part's file was edited and the placement carried over: new
    /// fingerprint, feature keys remapped.
    Refitted,
    NeedsReview,
    Dormant,
    /// A placement that was not `Ok` is `Ok` again.
    Recovered,
    /// Several features or solutions fitted; they were provably the same
    /// placement, so the first was taken.
    SymmetricAlternatives,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    /// Placement record id.
    pub placement: String,
    pub instance: String,
    pub kind: ChangeKind,
    /// A plain sentence for the UI and logs.
    pub reason: String,
}

#[derive(Clone, Debug)]
pub struct Reconciled {
    /// Every input record, in input order, updated.
    pub placements: Vec<Placement>,
    pub changes: Vec<Change>,
    /// World poses (ground frame) of the instances that were solved during
    /// this call, by instance id. Not stored: derived.
    pub poses: BTreeMap<String, Pose>,
}

enum PartState {
    Unchanged,
    Moved(String),
    Edited { fingerprint: String },
    Missing,
}

fn part_state(part: &PartRef, files: &CurrentFiles) -> PartState {
    let mut same = files
        .iter()
        .filter(|(_, fingerprint)| **fingerprint == part.fingerprint)
        .map(|(path, _)| path);
    let first = same.next();
    if first == Some(&part.last_path) || same.any(|p| *p == part.last_path) {
        return PartState::Unchanged;
    }
    if let Some(path) = first {
        return PartState::Moved(path.clone());
    }
    match files.get(&part.last_path) {
        Some(fingerprint) => PartState::Edited {
            fingerprint: fingerprint.clone(),
        },
        None => PartState::Missing,
    }
}

struct Outcome {
    record: Placement,
    pose: Cell<Option<Pose>>,
    /// Set when a choice among alternatives was made because they were equivalent.
    note: Option<String>,
}

impl Outcome {
    fn ok(&self) -> bool {
        self.record.status.is_ok()
    }
}

struct Engine<'a> {
    inputs: &'a [Placement],
    by_instance: HashMap<&'a str, usize>,
    files: &'a CurrentFiles,
    source: &'a dyn FeatureSource,
    memo: RefCell<HashMap<usize, Rc<Outcome>>>,
    visiting: RefCell<BTreeSet<usize>>,
}

impl<'a> Engine<'a> {
    fn new(
        inputs: &'a [Placement],
        files: &'a CurrentFiles,
        source: &'a dyn FeatureSource,
    ) -> Self {
        Self {
            inputs,
            by_instance: inputs
                .iter()
                .enumerate()
                .map(|(i, p)| (p.instance.as_str(), i))
                .collect(),
            files,
            source,
            memo: RefCell::new(HashMap::new()),
            visiting: RefCell::new(BTreeSet::new()),
        }
    }

    fn outcome(&self, idx: usize) -> Rc<Outcome> {
        if let Some(done) = self.memo.borrow().get(&idx) {
            return done.clone();
        }
        if !self.visiting.borrow_mut().insert(idx) {
            let mut record = self.inputs[idx].clone();
            record.status = Status::NeedsReview {
                reason: "its partners form a cycle".to_string(),
            };
            return Rc::new(Outcome {
                record,
                pose: Cell::new(None),
                note: None,
            });
        }
        let outcome = Rc::new(self.compute(idx));
        self.visiting.borrow_mut().remove(&idx);
        self.memo.borrow_mut().insert(idx, outcome.clone());
        outcome
    }

    fn compute(&self, idx: usize) -> Outcome {
        let input = &self.inputs[idx];
        let mut record = input.clone();
        let outcome = |record: Placement, pose: Option<Pose>| Outcome {
            record,
            pose: Cell::new(pose),
            note: None,
        };
        let edited_to = match part_state(&input.part, self.files) {
            PartState::Missing => {
                record.status = Status::Dormant {
                    reason: format!("its file {} is missing", input.part.last_path),
                };
                return outcome(record, None);
            }
            PartState::Unchanged => None,
            PartState::Moved(path) => {
                record.part.last_path = path;
                None
            }
            PartState::Edited { fingerprint } => Some(fingerprint),
        };
        let fingerprint = edited_to
            .clone()
            .unwrap_or_else(|| input.part.fingerprint.clone());
        let partners = match &input.anchor {
            Anchor::Ground => {
                record.status = Status::Ok;
                if edited_to.is_some() {
                    // A ground part has no mates to carry over.
                    record.part.fingerprint = fingerprint;
                }
                return outcome(record, Some(Pose::IDENTITY));
            }
            Anchor::Mated { partners } => partners,
        };

        // Propagation: every partner must be placed and Ok.
        let mut blockers = Vec::new();
        let mut partner_outcomes = Vec::new();
        for partner in partners {
            let Some(&p) = self.by_instance.get(partner.instance.as_str()) else {
                blockers.push(format!("{}, which is not placed", partner.instance));
                continue;
            };
            let o = self.outcome(p);
            match &o.record.status {
                Status::Ok => {}
                Status::NeedsReview { .. } => {
                    blockers.push(format!("{}, which needs review", partner.instance));
                }
                Status::Dormant { .. } => {
                    blockers.push(format!(
                        "{}, which is dormant (its file is missing)",
                        partner.instance
                    ));
                }
            }
            partner_outcomes.push(o);
        }
        if !blockers.is_empty() {
            record.status = Status::NeedsReview {
                reason: format!("depends on {}", blockers.join("; ")),
            };
            return outcome(record, None);
        }

        let partners_edited = partners
            .iter()
            .zip(&partner_outcomes)
            .any(|(p, o)| p.part_fingerprint != o.record.part.fingerprint);
        if edited_to.is_none() && !partners_edited && input.status.is_ok() {
            return outcome(record, None);
        }
        match self.solve(&record, &fingerprint) {
            Ok(solved) => {
                record.anchor = solved.anchor;
                if solved.hint.is_some() {
                    record.hint = solved.hint;
                }
                record.part.fingerprint = fingerprint;
                record.status = Status::Ok;
                Outcome {
                    record,
                    pose: Cell::new(Some(solved.pose)),
                    note: solved.note,
                }
            }
            Err(reason) => {
                record.status = Status::NeedsReview { reason };
                outcome(record, None)
            }
        }
    }

    /// The pose of `idx` in the world frame, solving it when needed.
    fn pose_of(&self, idx: usize) -> Result<Pose, String> {
        let o = self.outcome(idx);
        if !o.ok() {
            return Err(match &o.record.status {
                Status::NeedsReview { reason } | Status::Dormant { reason } => reason.clone(),
                Status::Ok => String::new(),
            });
        }
        if let Some(pose) = o.pose.get() {
            return Ok(pose);
        }
        let pose = self.solve(&o.record, &o.record.part.fingerprint)?.pose;
        o.pose.set(Some(pose));
        Ok(pose)
    }

    /// The digest of the fingerprints `instance` depends on, with its own
    /// current fingerprint (see `hint::context_digest`).
    fn context(&self, instance: &str, fingerprint: &str) -> String {
        context_digest(instance, fingerprint, |i| {
            self.by_instance.get(i).map(|&k| {
                let o = self.outcome(k);
                (
                    o.record.part.fingerprint.clone(),
                    o.record
                        .partners()
                        .iter()
                        .map(|p| p.instance.clone())
                        .collect(),
                )
            })
        })
    }

    /// Remap the keys of `record` onto the current geometry and solve.
    /// `fingerprint` is the current fingerprint of the record's part (it
    /// differs from `record.part.fingerprint` after an edit).
    ///
    /// 1. If the record's exact pose is still valid (nothing upstream
    ///    changed) and the mates hold there, that is the pose.
    /// 2. Otherwise every satisfying solution family of every alternative
    ///    key assignment is enumerated, each moved along its free motion to
    ///    the point nearest the hint, and overlapping ones dropped.
    /// 3. The solution nearest the hint is taken when it is clearly nearest;
    ///    when several are within `HINT_MARGIN` they are accepted only if
    ///    they put the part in the same place (symmetric alternatives).
    fn solve(&self, record: &Placement, fingerprint: &str) -> Result<Solved, String> {
        let Anchor::Mated { partners } = &record.anchor else {
            return Ok(Solved {
                pose: Pose::IDENTITY,
                anchor: record.anchor.clone(),
                hint: None,
                note: None,
            });
        };
        let moving = self
            .source
            .geometry(&record.part.last_path, fingerprint)
            .ok_or_else(|| {
                format!(
                    "the geometry of {} could not be read",
                    record.part.last_path
                )
            })?;
        let mut infos: Vec<PartnerInfo> = Vec::new();
        for partner in partners {
            let &p = self
                .by_instance
                .get(partner.instance.as_str())
                .ok_or_else(|| format!("{} is not placed", partner.instance))?;
            let outcome = self.outcome(p);
            let pose = self
                .pose_of(p)
                .map_err(|e| format!("cannot pose {}: {e}", partner.instance))?;
            let geometry = self
                .source
                .geometry(
                    &outcome.record.part.last_path,
                    &outcome.record.part.fingerprint,
                )
                .ok_or_else(|| {
                    format!(
                        "the geometry of {} ({}) could not be read",
                        partner.instance, outcome.record.part.last_path
                    )
                })?;
            let moving_keys: Vec<&FeatureKey> = partner.mates.iter().map(|m| &m.moving).collect();
            let fixed_keys: Vec<&FeatureKey> = partner.mates.iter().map(|m| &m.fixed).collect();
            let moving_opts = resolve_keys(
                &moving_keys,
                &moving,
                &record.part.fingerprint,
                fingerprint,
            )
            .map_err(|e| format!("in the part: {e}"))?;
            let fixed_opts = resolve_keys(
                &fixed_keys,
                &geometry,
                &partner.part_fingerprint,
                &outcome.record.part.fingerprint,
            )
            .map_err(|e| format!("in {}: {e}", partner.instance))?;
            let options: Vec<(Vec<usize>, Vec<usize>)> =
                moving_opts.into_iter().zip(fixed_opts).collect();
            infos.push(PartnerInfo {
                fingerprint: outcome.record.part.fingerprint.clone(),
                geometry,
                pose,
                options,
            });
        }
        let context = self.context(&record.instance, fingerprint);

        // Every combination of the alternative features (usually exactly one).
        let slots: Vec<usize> = infos
            .iter()
            .flat_map(|i| i.options.iter().flat_map(|(m, f)| [m.len(), f.len()]))
            .collect();
        let total: usize = slots.iter().product();
        if total > MAX_COMBINATIONS {
            return Err(format!(
                "{total} combinations of equally matching features; the engine will not try them all"
            ));
        }
        let combos: Vec<Vec<usize>> = (0..total)
            .map(|mut n| {
                slots
                    .iter()
                    .map(|len| {
                        let pick = n % len;
                        n /= len;
                        pick
                    })
                    .collect()
            })
            .collect();
        let placed_for = |combo: &[usize]| -> Vec<PlacedPartner> {
            let mut slot = 0;
            partners
                .iter()
                .zip(&infos)
                .map(|(partner, info)| PlacedPartner {
                    instance: &partner.instance,
                    pose: info.pose,
                    geometry: &info.geometry,
                    mates: partner
                        .mates
                        .iter()
                        .zip(&info.options)
                        .map(|(mate, (m, f))| {
                            let pair = (m[combo[slot]], f[combo[slot + 1]]);
                            slot += 2;
                            (mate.kind, pair.0, pair.1)
                        })
                        .collect(),
                })
                .collect()
        };
        let anchor_for = |combo: &[usize]| -> Anchor {
            let mut slot = 0;
            Anchor::Mated {
                partners: partners
                    .iter()
                    .zip(&infos)
                    .map(|(partner, info)| {
                        let mut m_indices = Vec::with_capacity(partner.mates.len());
                        let mut f_indices = Vec::with_capacity(partner.mates.len());
                        for (m, f) in &info.options {
                            m_indices.push(m[combo[slot]]);
                            f_indices.push(f[combo[slot + 1]]);
                            slot += 2;
                        }
                        let m_keys = keys_of(&moving, &m_indices);
                        let f_keys = keys_of(&info.geometry, &f_indices);
                        Partner {
                            instance: partner.instance.clone(),
                            part_fingerprint: info.fingerprint.clone(),
                            mates: partner
                                .mates
                                .iter()
                                .zip(m_keys.into_iter().zip(f_keys))
                                .map(|(mate, (mk, fk))| {
                                    let mut stored = mate.clone();
                                    stored.moving = mk;
                                    stored.fixed = fk;
                                    stored
                                })
                                .collect(),
                        }
                    })
                    .collect(),
            }
        };

        let first = placed_for(&combos[0]);
        let first_fixed = Fixed::new(&moving, &first);
        let verifier = Verifier::new(&moving, &first_fixed)?;

        // 1. The exact pose, while the file frames are the ones it was saved in.
        if total == 1
            && let Some(hint) = &record.hint
            && let Some(exact) = &hint.exact
            && exact.context == context
            && holds_at(&moving, &first_fixed, &first, &exact.pose).is_ok()
            && verifier.check(&exact.pose).is_ok()
        {
            return Ok(Solved {
                pose: exact.pose,
                anchor: anchor_for(&combos[0]),
                hint: record.hint.clone(),
                note: None,
            });
        }

        // 2. Enumerate.
        let diagonal = PartFrame::of(&moving.mesh).diagonal;
        let local = HintFrame::of(&moving.mesh);
        // The hint lives in the world: use it only while the partners still
        // sit where they sat when it was captured.
        let trusted = record.hint.as_ref().filter(|h| {
            let upstream: Vec<DVec3> = h.upstream.iter().map(|p| DVec3::from_array(*p)).collect();
            verifier.partner_miss(&upstream) <= WORLD_TOLERANCE + WORLD_TOLERANCE_REL * diagonal
        });
        let hint = trusted.map(|h| h.frame);
        let samples: Vec<DVec3> = trusted
            .map(|h| h.samples.iter().map(|p| DVec3::from_array(*p)).collect())
            .unwrap_or_default();
        let mut first_error: Option<String> = None;
        let mut entries: Vec<Entry> = Vec::new();
        for (index, combo) in combos.iter().enumerate() {
            let placed = placed_for(combo);
            let fixed = Fixed::new(&moving, &placed);
            match solutions(&moving, &fixed, &placed) {
                Ok(candidates) => {
                    for candidate in candidates {
                        let (pose, distance) = match &hint {
                            Some(h) => nearest_to_hint(&candidate, &local, h, diagonal, &|pose| {
                                verifier.surface_miss(pose, &samples)
                            }),
                            None => (candidate.pose, 0.0),
                        };
                        match verifier.check(&pose) {
                            Ok(()) => entries.push(Entry {
                                combo: index,
                                pose,
                                distance,
                            }),
                            Err(e) => {
                                first_error.get_or_insert(e);
                            }
                        }
                    }
                }
                Err(e) => {
                    first_error.get_or_insert(e);
                }
            }
        }
        if entries.is_empty() {
            return Err(
                first_error.unwrap_or_else(|| "no placement satisfies the mates".to_string())
            );
        }
        entries.sort_by(|a, b| a.distance.total_cmp(&b.distance));

        // 3. Clearly nearest, or all equivalent.
        let best = &entries[0];
        let limit = if hint.is_some() {
            HINT_RATIO * best.distance + HINT_MARGIN
        } else {
            f64::INFINITY
        };
        let group: Vec<&Entry> = entries.iter().filter(|e| e.distance <= limit).collect();
        let mut note = None;
        if group.len() > 1 {
            let tolerance = (EQUIVALENT_REL * diagonal).min(EQUIVALENT_MAX);
            let worst = group[1..]
                .iter()
                .map(|e| verifier.deviation(&best.pose, &e.pose))
                .fold(0.0_f64, f64::max);
            if worst > tolerance {
                let known = if hint.is_some() {
                    "the placement the user approved"
                } else if record.hint.is_some() {
                    "(the approved placement was recorded against partners that have since moved)"
                } else {
                    "(no approved placement is recorded)"
                };
                return Err(format!(
                    "{} placements satisfy the mates and {known} cannot tell them apart; they place the part differently (by up to {worst:.2} mm)",
                    group.len()
                ));
            }
            note = Some("symmetric alternatives were equivalent".to_string());
        }
        Ok(Solved {
            pose: best.pose,
            anchor: anchor_for(&combos[best.combo]),
            hint: Some(PoseHint::capture(
                &moving.mesh,
                &best.pose,
                Some(context),
                &first_fixed.mesh,
            )),
            note,
        })
    }
}

/// How alternatives are told apart (see `solve`).
///
/// A solution is only taken for being nearest the hint when every other one
/// costs more than `3 x best + 0.05 mm` (cost: the hint's frame distance plus
/// how far its surface points are from the posed surface). The best cost is
/// itself the noise of this re-export: measured here, a nut re-exported with
/// 72 instead of 48 facets in another frame costs 0.010 mm and a washer
/// 0.016 mm, and the same file again costs 0. Its flipped alternative on the
/// thread costs 0.13 mm (12 times the noise). So three times the noise
/// plus 0.05 mm separates real alternatives from re-export noise, and anything
/// inside the limit is not picked by closeness: the alternatives must coincide.
/// The world is unchanged when the current partners' surface passes within
/// `0.1 mm + 0.2%` of the part's diagonal of the recorded points: another
/// tessellation of the same partner is within a few hundredths of a mm of
/// them, a partner moved to another frame is millimetres off.
pub const WORLD_TOLERANCE: f64 = 0.1;
pub const WORLD_TOLERANCE_REL: f64 = 0.002;
pub const HINT_RATIO: f64 = 3.0;
pub const HINT_MARGIN: f64 = 0.05;
/// Two placements are the same place when the surfaces of the part posed
/// both ways are within `0.1%` of the diagonal of each other, capped at
/// 0.02 mm. The same triangles posed by two solves of the same mates agree
/// to about 1e-3 mm (solver tolerance and the 1-D refinement), while a part
/// rotated or shifted into another position of a thread, a hole pattern or
/// any real alternative differs by more than the cap even for a small part.
pub const EQUIVALENT_REL: f64 = 1e-3;
pub const EQUIVALENT_MAX: f64 = 0.02;
const MAX_COMBINATIONS: usize = 16;

struct PartnerInfo {
    fingerprint: String,
    geometry: Arc<PartGeometry>,
    pose: Pose,
    /// Per mate: the alternative features `(moving, partner)`.
    options: Vec<(Vec<usize>, Vec<usize>)>,
}

struct Entry {
    combo: usize,
    pose: Pose,
    distance: f64,
}

struct Solved {
    pose: Pose,
    anchor: Anchor,
    hint: Option<PoseHint>,
    note: Option<String>,
}

/// Find the current features for a batch of stored keys on one part.
/// Uses the fast id+signature check while the part fingerprint is unchanged;
/// otherwise re-identifies stored [`FaceIdentity`]s jointly with the pose-free
/// matcher (falling back to legacy `signature::resolve` for old records).
fn resolve_keys(
    keys: &[&FeatureKey],
    geometry: &PartGeometry,
    stored_fingerprint: &str,
    current_fingerprint: &str,
) -> Result<Vec<Vec<usize>>, String> {
    if stored_fingerprint != current_fingerprint
        && !keys.is_empty()
        && keys.iter().all(|k| k.identity.is_some())
    {
        let identities: Vec<_> = keys
            .iter()
            .filter_map(|k| k.identity.clone())
            .collect();
        let results = super::identity::reidentify(&identities, geometry);
        let mut out = Vec::with_capacity(keys.len());
        for r in results {
            match r {
                super::identity::Reidentified::Unique { index } => out.push(vec![index]),
                super::identity::Reidentified::Ambiguous { candidates, .. } => out.push(candidates),
                super::identity::Reidentified::Missing { reason } => {
                    return Err(format!("no feature matches: {reason}"));
                }
            }
        }
        return Ok(out);
    }
    keys.iter()
        .map(|key| resolve_key(key, geometry, stored_fingerprint, current_fingerprint))
        .collect()
}

/// Find the current feature for a stored key. While the geometry is the one
/// the key was saved against (`stored_fingerprint == current_fingerprint`)
/// the saved id is used if it still carries the stored signature; otherwise
/// the pose-free [`FaceIdentity`] matcher is used (falling back to legacy
/// centroid-relative signatures for older placement records).
fn resolve_key(
    key: &FeatureKey,
    geometry: &PartGeometry,
    stored_fingerprint: &str,
    current_fingerprint: &str,
) -> Result<Vec<usize>, String> {
    if stored_fingerprint == current_fingerprint
        && let Some(i) = geometry.index_of(&key.id)
        && matches(&key.signature, &geometry.signatures[i])
    {
        return Ok(vec![i]);
    }
    if let Some(id) = &key.identity {
        return match &super::identity::reidentify(&[id.clone()], geometry)[0] {
            super::identity::Reidentified::Unique { index } => Ok(vec![*index]),
            super::identity::Reidentified::Ambiguous { candidates, .. } => Ok(candidates.clone()),
            super::identity::Reidentified::Missing { reason } => {
                Err(format!("no feature matches: {reason}"))
            }
        };
    }
    match resolve(&key.signature, &geometry.signatures) {
        Resolved::Unique(i) => Ok(vec![i]),
        Resolved::Missing => Err(format!(
            "no feature matches the stored {}",
            describe(&key.signature)
        )),
        Resolved::Ambiguous(hits) => Ok(hits),
    }
}

fn status_text(status: &Status) -> &str {
    match status {
        Status::Ok => "",
        Status::NeedsReview { reason } | Status::Dormant { reason } => reason,
    }
}

fn changes_between(old: &Placement, new: &Placement) -> Vec<Change> {
    let change = |kind, reason: String| Change {
        placement: new.id.clone(),
        instance: new.instance.clone(),
        kind,
        reason,
    };
    let mut out = Vec::new();
    if old.part.last_path != new.part.last_path {
        out.push(change(
            ChangeKind::PathUpdated,
            format!(
                "file moved from {} to {}",
                old.part.last_path, new.part.last_path
            ),
        ));
    }
    if old.part.fingerprint != new.part.fingerprint || old.anchor != new.anchor {
        out.push(change(
            ChangeKind::Refitted,
            format!(
                "{} was edited; its features were remapped by signature and the placement re-solved without overlap",
                new.part.last_path
            ),
        ));
    }
    if old.status != new.status {
        out.push(match &new.status {
            Status::Ok => change(
                ChangeKind::Recovered,
                format!("{} is placed again", new.part.last_path),
            ),
            Status::NeedsReview { .. } => change(
                ChangeKind::NeedsReview,
                status_text(&new.status).to_string(),
            ),
            Status::Dormant { .. } => {
                change(ChangeKind::Dormant, status_text(&new.status).to_string())
            }
        });
    }
    out
}

/// See the module documentation. Never fails: whatever cannot be carried
/// over is reported as `NeedsReview` or `Dormant`, never dropped or guessed.
pub fn reconcile(
    placements: &[Placement],
    files: &CurrentFiles,
    source: &dyn FeatureSource,
) -> Reconciled {
    let engine = Engine::new(placements, files, source);
    let mut updated = Vec::with_capacity(placements.len());
    let mut changes = Vec::new();
    let mut poses = BTreeMap::new();
    for (i, old) in placements.iter().enumerate() {
        let o = engine.outcome(i);
        changes.extend(changes_between(old, &o.record));
        if let Some(note) = &o.note {
            changes.push(Change {
                placement: o.record.id.clone(),
                instance: o.record.instance.clone(),
                kind: ChangeKind::SymmetricAlternatives,
                reason: note.clone(),
            });
        }
        if let Some(pose) = o.pose.get() {
            poses.insert(o.record.instance.clone(), pose);
        }
        updated.push(o.record.clone());
    }
    Reconciled {
        placements: updated,
        changes,
        poses,
    }
}

/// The world pose of every instance, solving those not yet solved. `Err`
/// carries why an instance has none (its status reason). Does not change
/// records.
pub fn world_poses(
    placements: &[Placement],
    files: &CurrentFiles,
    source: &dyn FeatureSource,
) -> BTreeMap<String, Result<Pose, String>> {
    let engine = Engine::new(placements, files, source);
    placements
        .iter()
        .enumerate()
        .map(|(i, p)| (p.instance.clone(), engine.pose_of(i)))
        .collect()
}
