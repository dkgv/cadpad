//! Candidate placements between two models, or between a model and a posed
//! assembly: what `suggest_placements` returns and what `place_model`
//! recomputes (it never
//! trusts a copy from the client).
//!
//! * A candidate's id is a stable hash of the moving part's fingerprint and
//!   the canonical list of its mates (kind, moving feature, and for each
//!   fixed feature its part's fingerprint, its instance when the fixed part
//!   is placed, and its id). The same candidate always has the same id.
//! * Candidates that put the part in the same place (the 12 equivalent faces
//!   of a hex nut, a mirrored fit) are collapsed into the first.
//! * A candidate is *valid* when its mates hold (the solver guarantees it
//!   at the reference pose) and it overlaps nothing at any position of its
//!   whole free range (sampled as described in `motion`), not only at the
//!   representative pose. When the meshes are very large, that overlap
//!   check uses a fixed sample budget and a coarse step so one search
//!   cannot allocate an overlap structure over millions of triangles.
//! * The facts that tell candidates apart are generated from the geometry
//!   (motion left free, what is seated against what, where), never named.
use super::eval::{Check, measure_interruptible};
use super::motion::{ARC_STEP_MM, Motion, mate_kind_name, screw, span_of, spin, sweep};
use super::world::PlacementWorld;
use crate::mates::compose::Posed;
use crate::mates::measure::{
    HEAVY_MESH_TRIANGLES, MeshScorer, PreparedMesh, budgeted_overlap_depth,
    surface_deviation_interruptible,
};
use crate::mates::solve::{MateSolver, Model, SuggestOptions, Unscored, par_map, suggest};
use crate::mates::types::{
    Candidate, Feature, Freedom, Mate, Mesh, Pose, PoseScorer, Side, Surface,
};
use crate::placements::assembly::{Fixed, MAX_OVERLAP, PlacedPartner};
use crate::placements::signature::{PartFrame, describe};
use crate::placements::{MateKind, PartGeometry, Placement, Status};
use crate::portable;
use crate::requirements::ir::{Claim, FaceRef, ModelRef, PlacementIntent};
use glam::{DQuat, DVec3};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex, OnceLock};

/// Two candidates whose parts' surfaces are this close (mm) everywhere are
/// the same placement.
pub const EQUIVALENT_WITHIN_MM: f64 = 0.05;

/// What the user asked of a placement beyond "somehow": how the parts go
/// together (`intent`) and faces it must use (`faces`: at most one of the
/// moving file; several of the fixed side mean the cavity they bound). The default asks nothing and offers every placement.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PlacementAsk {
    #[serde(default, skip_serializing_if = "PlacementIntent::is_any")]
    pub intent: PlacementIntent,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub faces: Vec<FaceRef>,
}

impl PlacementAsk {
    pub fn of_claim(claim: &Claim) -> Self {
        Self {
            intent: claim.placement,
            faces: claim.placement_faces.iter().map(FaceRef::current).collect(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.intent.is_any() && self.faces.is_empty()
    }
}

/// What a part is placed on.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum FixedRef {
    /// A model file with at most one placed instance (placed on its
    /// assembly; with none it is fixed at its own file frame).
    Model { model: ModelRef },
    /// A placed instance (`inst_` + 12 hex) and its assembly.
    Instance { instance: String },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MateInfo {
    /// `coincident`, `concentric`, `tangent`, `centered` or `flush`.
    pub kind: String,
    /// Feature id of the moving part (`cylinder_1`).
    pub moving_feature: String,
    /// Feature id of the fixed part.
    pub fixed_feature: String,
    /// The placed instance the fixed feature belongs to; absent when the
    /// fixed part is not placed yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fixed_instance: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FreedomInfo {
    /// Translation along `direction` (unit vector), `range` in mm from the
    /// reference pose.
    Slide {
        direction: [f64; 3],
        range: Option<[f64; 2]>,
    },
    /// Rotation about a line, `range` in degrees from the reference pose.
    Spin {
        axis_point: [f64; 3],
        axis: [f64; 3],
        range_deg: Option<[f64; 2]>,
    },
    /// Screw motion of meshed threads: turning one lead advances `lead` mm.
    /// `range` is the axial advance in mm from the reference pose.
    Helix {
        axis_point: [f64; 3],
        axis: [f64; 3],
        lead: f64,
        range: Option<[f64; 2]>,
    },
}

impl From<&Freedom> for FreedomInfo {
    fn from(f: &Freedom) -> Self {
        match f {
            Freedom::Slide { direction, range } => FreedomInfo::Slide {
                direction: *direction,
                range: *range,
            },
            Freedom::Spin {
                axis_point,
                axis,
                range,
            } => FreedomInfo::Spin {
                axis_point: *axis_point,
                axis: *axis,
                range_deg: range.map(|[a, b]| [a.to_degrees(), b.to_degrees()]),
            },
            Freedom::Helix {
                axis_point,
                axis,
                lead,
                range,
            } => FreedomInfo::Helix {
                axis_point: *axis_point,
                axis: *axis,
                lead: *lead,
                range: *range,
            },
        }
    }
}

/// One model file at a pose, for drawing a placement.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PosedPart {
    /// Project-relative model file.
    pub path: String,
    /// The file's frame in the fixed assembly's world frame.
    pub pose: Pose,
    /// The part being placed (the others are what it goes on).
    pub moving: bool,
}

fn identity_pose() -> Pose {
    Pose::IDENTITY
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CandidateInfo {
    /// Stable id (`cand_` + 12 hex); what `place_model` takes.
    pub candidate_id: String,
    /// The moving part's pose at the reference position, relative to the
    /// fixed part's world frame (`rotation` is `[x, y, z, w]`, mm).
    #[serde(default = "identity_pose")]
    pub pose: Pose,
    /// The moving part and the parts it goes on, posed together: what a
    /// picture of this candidate draws.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<PosedPart>,
    pub mates: Vec<MateInfo>,
    /// Motion the mates leave free, with ranges.
    pub free: Vec<FreedomInfo>,
    /// Higher is better; only comparable within one reply. Never a reason to
    /// choose it: the user chooses.
    pub score: f64,
    /// The solver's evidence, in plain sentences.
    pub evidence: Vec<String>,
    /// Facts that tell this candidate from the others.
    pub distinguishing: Vec<String>,
    /// Penetration at the reference pose (mm).
    pub penetration_mm: f64,
    /// Area in contact at the reference pose (mm²).
    pub contact_area_mm2: f64,
    /// Mates hold and nothing overlaps anywhere in the free range.
    pub valid: bool,
    /// Why it is not valid.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub problems: Vec<String>,
    /// How the free range was checked.
    pub checked: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SuggestOutcome {
    pub moving: ModelRef,
    pub fixed: FixedRef,
    /// The intent the candidates were found for; `place_model` needs the
    /// same one to find them again.
    #[serde(default, skip_serializing_if = "PlacementIntent::is_any")]
    pub intent: PlacementIntent,
    /// The faces the candidates were asked to use.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub faces: Vec<FaceRef>,
    pub candidates: Vec<CandidateInfo>,
    /// Candidates dropped because they put the part in the same place as an
    /// earlier one.
    pub equivalents_collapsed: usize,
    /// How many candidates are valid.
    pub valid: usize,
    /// Why a completed search produced no candidates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub no_placement_reason: Option<String>,
    /// The candidate id the engine may place by itself: set only when
    /// exactly one candidate is valid. Never the best of several.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_place: Option<String>,
}

/// A fixed partner as used for one suggestion.
#[derive(Clone)]
pub struct PartnerSetup {
    /// The placed instance, or `None` for a fixed part not placed yet.
    pub instance: Option<String>,
    pub path: String,
    pub fingerprint: String,
    pub geometry: Arc<PartGeometry>,
    pub pose: Pose,
}

/// Everything `place_model` needs about a candidate besides its pose.
#[derive(Clone)]
pub struct CandidateDetail {
    pub id: String,
    pub pose: Pose,
    pub mates: Vec<Mate>,
    pub free: Vec<Freedom>,
    pub valid: bool,
}

/// A computed suggestion, with the internals `place_model` needs.
#[derive(Clone)]
pub struct Suggestion {
    pub outcome: SuggestOutcome,
    pub details: Vec<CandidateDetail>,
    pub moving_path: String,
    pub moving_fingerprint: String,
    pub moving: Arc<PartGeometry>,
    pub partners: Vec<PartnerSetup>,
    /// The merged partners in the world frame (what the hint is taken against).
    pub fixed_mesh: Mesh,
}

fn invalid(message: impl Into<String>) -> String {
    message.into()
}

fn axis_label(v: [f64; 3]) -> String {
    let v = DVec3::from_array(v).normalize_or_zero();
    for (i, name) in ["x", "y", "z"].iter().enumerate() {
        if v[i].abs() > 0.99 {
            return format!("{}{name}", if v[i] > 0.0 { "+" } else { "-" });
        }
    }
    format!("[{:.2}, {:.2}, {:.2}]", v.x, v.y, v.z)
}

/// Resolve what the part goes on into posed partners.
pub fn partners_of(
    world: &PlacementWorld,
    fixed: &FixedRef,
) -> Result<(Vec<PartnerSetup>, FixedRef), String> {
    partners_of_excluding(world, fixed, None)
}

/// Like [`partners_of`], excluding `exclude_instance` (used when replacing an
/// existing placement in one step so it does not collide with itself).
pub fn partners_of_excluding(
    world: &PlacementWorld,
    fixed: &FixedRef,
    exclude_instance: Option<&str>,
) -> Result<(Vec<PartnerSetup>, FixedRef), String> {
    let anchor: Option<String> = match fixed {
        FixedRef::Instance { instance } => {
            world
                .find(instance)
                .ok_or_else(|| invalid(format!("{instance} is not a placed instance")))?;
            Some(instance.clone())
        }
        FixedRef::Model { model } => {
            let instances: Vec<_> = world
                .instances_of(&super::placement_key(model))
                .into_iter()
                .filter(|p| exclude_instance != Some(p.instance.as_str()))
                .collect();
            match instances.as_slice() {
                [] => None,
                [one] => Some(one.instance.clone()),
                many => {
                    return Err(invalid(format!(
                        "{} is placed more than once ({}); pass one instance id",
                        model.entry,
                        many.iter()
                            .map(|p| p.instance.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    )));
                }
            }
        }
    };
    match anchor {
        Some(id) => {
            let mut out = Vec::new();
            for inst in world.component_of(&id) {
                if exclude_instance == Some(inst.as_str()) {
                    continue;
                }
                let p = world.find(&inst).expect("component members exist");
                if let Some(problem) = world.problem(p) {
                    return Err(problem);
                }
                let geometry = world.geometry(p).ok_or_else(|| {
                    invalid(format!(
                        "the geometry of {} could not be read",
                        p.part.last_path
                    ))
                })?;
                out.push(PartnerSetup {
                    instance: Some(inst.clone()),
                    path: p.part.last_path.clone(),
                    fingerprint: p.part.fingerprint.clone(),
                    geometry,
                    pose: world.pose(&inst)?,
                });
            }
            Ok((out, FixedRef::Instance { instance: id }))
        }
        None => {
            let FixedRef::Model { model } = fixed else {
                unreachable!("an instance anchor is always set");
            };
            let fingerprint = world
                .files
                .get(&super::placement_key(model))
                .ok_or_else(|| {
                    invalid(format!(
                        "{} is not a model file of the project",
                        model.entry
                    ))
                })?
                .clone();
            let geometry = world
                .source()
                .geometry(&super::placement_key(model), &fingerprint)
                .ok_or_else(|| {
                    invalid(format!("the geometry of {} could not be read", model.entry))
                })?;
            Ok((
                vec![PartnerSetup {
                    instance: None,
                    path: super::placement_key(model),
                    fingerprint,
                    geometry,
                    pose: Pose::IDENTITY,
                }],
                fixed.clone(),
            ))
        }
    }
}

const PENDING: &str = "pending";

fn prefix_of(p: &PartnerSetup) -> String {
    p.instance.clone().unwrap_or_else(|| PENDING.to_string())
}

/// Split a merged fixed feature id `<instance>:<feature>`.
fn split_fixed(id: &str) -> (&str, &str) {
    id.split_once(':').unwrap_or(("", id))
}

fn mate_parts(m: &Mate) -> (MateKind, &str, &str) {
    match m {
        Mate::Coincident { moving, fixed } => (MateKind::Coincident, moving, fixed),
        Mate::Concentric { moving, fixed } => (MateKind::Concentric, moving, fixed),
        Mate::Tangent { moving, fixed } => (MateKind::Tangent, moving, fixed),
        Mate::Centered { moving, fixed } => (MateKind::Centered, moving, fixed),
        Mate::Flush { moving, fixed } => (MateKind::Flush, moving, fixed),
    }
}

fn candidate_id(moving_fingerprint: &str, mates: &[Mate], partners: &[PartnerSetup]) -> String {
    let mut lines: Vec<String> = mates
        .iter()
        .map(|m| {
            let (kind, moving, fixed) = mate_parts(m);
            let (inst, feature) = split_fixed(fixed);
            let owner = partners
                .iter()
                .find(|p| prefix_of(p) == inst)
                .map(|p| (p.fingerprint.as_str(), p.instance.as_deref().unwrap_or("")))
                .unwrap_or(("", ""));
            format!(
                "{}|{moving}|{}|{}|{feature}",
                mate_kind_name(kind),
                owner.0,
                owner.1
            )
        })
        .collect();
    lines.sort();
    let hash =
        portable::bytes_hash(format!("{moving_fingerprint}\n{}", lines.join("\n")).as_bytes());
    format!("cand_{}", &hash[..12])
}

fn mate_info(m: &Mate) -> MateInfo {
    let (kind, moving, fixed) = mate_parts(m);
    let (inst, feature) = split_fixed(fixed);
    MateInfo {
        kind: mate_kind_name(kind).to_string(),
        moving_feature: moving.to_string(),
        fixed_feature: feature.to_string(),
        fixed_instance: (inst != PENDING).then(|| inst.to_string()),
    }
}

/// Cheap cross-query collapse for heavy searches. `solve_all` already does
/// full free-motion equivalence within one query; across queries this removes
/// repeated representatives without building a mesh overlap tracker.
fn same_representative_family(a: &Candidate, b: &Candidate, centroid: DVec3) -> bool {
    // Ranges and axes are part of the family identity. In particular two
    // seats with the same pose but different play are useful distinct options.
    if a.free != b.free {
        return false;
    }
    if a.pose == b.pose {
        return true;
    }
    let target = b.pose.apply(centroid);
    let mut pose = a.pose;
    let mut free_spin = None;
    for freedom in &a.free {
        let here = pose.apply(centroid);
        match freedom {
            Freedom::Slide {
                direction,
                range: None,
            } => {
                let d = DVec3::from_array(*direction).normalize_or_zero();
                pose = Pose::new(DQuat::IDENTITY, d * (target - here).dot(d)).then_after(&pose);
            }
            Freedom::Helix {
                axis_point,
                axis,
                lead,
                range: None,
            } => {
                let u = DVec3::from_array(*axis).normalize_or_zero();
                let advance = (target - here).dot(u);
                pose = screw(DVec3::from_array(*axis_point), u, *lead, advance).then_after(&pose);
            }
            Freedom::Spin {
                axis_point,
                axis,
                range: None,
            } => {
                let point = DVec3::from_array(*axis_point);
                let axis = DVec3::from_array(*axis).normalize_or_zero();
                if free_spin.replace((point, axis)).is_some() {
                    return false;
                }
            }
            // Moving a bounded freedom shifts its endpoints in world space.
            _ => {}
        }
    }
    if let Some((point, axis)) = free_spin {
        let qa = DQuat::from_array(pose.rotation).normalize();
        let qb = DQuat::from_array(b.pose.rotation).normalize();
        let delta = (qb * qa.conjugate()).normalize();
        let angle = 2.0 * delta.w.clamp(-1.0, 1.0).acos();
        let vector = DVec3::new(delta.x, delta.y, delta.z);
        let signed = if vector.dot(axis) < 0.0 {
            -angle
        } else {
            angle
        };
        pose = spin(point, axis, signed).then_after(&pose);
    }
    let delta = pose.apply(centroid).distance(target);
    let qa = DQuat::from_array(pose.rotation).normalize();
    let qb = DQuat::from_array(b.pose.rotation).normalize();
    let angle = 2.0 * qa.dot(qb).abs().clamp(-1.0, 1.0).acos();
    delta <= EQUIVALENT_WITHIN_MM && angle <= 1e-4
}

/// Whether two candidates put the part in the same places: `c`'s pose is
/// reached from `k`'s by moving along `k`'s free motion (found by projecting
/// the centroids onto each slide and helix, and by search for a spin), and
/// then the two surfaces coincide.
fn same_family(
    prepared: &PreparedMesh,
    centroid: DVec3,
    k: &Candidate,
    c: &Candidate,
    cancelled: &dyn Fn() -> bool,
) -> bool {
    use super::motion::{screw, spin};
    let mut pose = k.pose;
    let target = c.pose.apply(centroid);
    for f in &k.free {
        let here = pose.apply(centroid);
        match f {
            Freedom::Helix {
                axis_point,
                axis,
                lead,
                ..
            } => {
                let (p, u) = (
                    DVec3::from_array(*axis_point),
                    DVec3::from_array(*axis).normalize(),
                );
                pose = screw(p, u, *lead, (target - here).dot(u)).then_after(&pose);
            }
            Freedom::Slide { direction, .. } => {
                let d = DVec3::from_array(*direction).normalize();
                pose =
                    Pose::new(glam::DQuat::IDENTITY, d * (target - here).dot(d)).then_after(&pose);
            }
            Freedom::Spin { .. } => {}
        }
    }
    let spins: Vec<(DVec3, DVec3)> = k
        .free
        .iter()
        .filter_map(|f| match f {
            Freedom::Spin {
                axis_point, axis, ..
            } => Some((
                DVec3::from_array(*axis_point),
                DVec3::from_array(*axis).normalize(),
            )),
            _ => None,
        })
        .collect();
    if (pose.apply(centroid) - target).length() > 0.5 {
        // A spin moves the centroid off its axis only if it is off it.
        if spins.is_empty() {
            return false;
        }
    }
    // Only comparisons are made (against the threshold, or the best angle
    // so far), so each deviation stops as soon as it exceeds what it is
    // compared with: same outcome, a few projections per clearly-off pose.
    let deviation = |p: &Pose, cap: f64| {
        surface_deviation_interruptible(prepared, p, prepared, &c.pose, cap, cancelled)
    };
    match spins.as_slice() {
        [] => deviation(&pose, EQUIVALENT_WITHIN_MM) <= EQUIVALENT_WITHIN_MM,
        [(p, u)] => {
            let at = |deg: f64| spin(*p, *u, deg.to_radians()).then_after(&pose);
            let mut best = (f64::INFINITY, 0.0);
            let mut deg = 0.0;
            while deg < 360.0 {
                if cancelled() {
                    return false;
                }
                let d = deviation(&at(deg), best.0);
                if d <= EQUIVALENT_WITHIN_MM {
                    return true;
                }
                if d < best.0 {
                    best = (d, deg);
                }
                deg += 5.0;
            }
            let mut deg = best.1 - 5.0;
            while deg <= best.1 + 5.0 {
                if cancelled() {
                    return false;
                }
                if deviation(&at(deg), EQUIVALENT_WITHIN_MM) <= EQUIVALENT_WITHIN_MM {
                    return true;
                }
                deg += 0.5;
            }
            false
        }
        _ => false,
    }
}

fn extent_along(mesh: &Mesh, direction: DVec3) -> (f64, f64) {
    mesh.vertices
        .iter()
        .map(|v| v.dot(direction))
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(l, h), x| {
            (l.min(x), h.max(x))
        })
}

/// Plain geometric facts about one candidate (see the module docs).
fn facts_of(c: &Candidate, fixed: &Fixed, partners: &[PartnerSetup]) -> Vec<String> {
    let mut out = Vec::new();
    if c.free.is_empty() {
        out.push("fully constrained: no free motion".to_string());
    }
    for f in &c.free {
        out.push(match f {
            Freedom::Helix { lead, range, .. } => match range {
                Some([lo, hi]) => format!(
                    "free along the thread {lo:.1} to {hi:.1} mm (lead {:.2} mm)",
                    lead.abs()
                ),
                None => format!("free along the thread (lead {:.2} mm)", lead.abs()),
            },
            Freedom::Slide { direction, range } => match range {
                Some([lo, hi]) => format!(
                    "free to slide {lo:.1} to {hi:.1} mm along {}",
                    axis_label(*direction)
                ),
                None => format!("free to slide along {}", axis_label(*direction)),
            },
            Freedom::Spin { axis, range, .. } => match range {
                Some([lo, hi]) => format!(
                    "free to turn {:.0} to {:.0} degrees about {}",
                    lo.to_degrees(),
                    hi.to_degrees(),
                    axis_label(*axis)
                ),
                None => format!("free to spin about {}", axis_label(*axis)),
            },
        });
    }
    for m in &c.mates {
        let (kind, _, fixed_id) = mate_parts(m);
        let (inst, feature) = split_fixed(fixed_id);
        let Some(owner) = partners.iter().find(|p| prefix_of(p) == inst) else {
            continue;
        };
        let described = owner
            .geometry
            .index_of(feature)
            .map(|i| describe(&owner.geometry.signatures[i]))
            .unwrap_or_else(|| feature.to_string());
        let merged: Option<&Feature> = fixed.features.iter().find(|f| f.id == fixed_id);
        match (kind, merged.map(|f| &f.surface)) {
            (MateKind::Coincident, Some(Surface::Plane { point, normal })) => {
                let n = DVec3::from_array(*normal).normalize_or_zero();
                let (lo, hi) = extent_along(&fixed.mesh, n);
                let at = DVec3::from_array(*point).dot(n);
                let frac = if hi - lo > 1e-9 {
                    (at - lo) / (hi - lo)
                } else {
                    0.0
                };
                out.push(format!(
                    "seated flat against a {described} facing {}, {:.0}% of the way along the fixed assembly in that direction",
                    axis_label(*normal),
                    frac * 100.0
                ));
            }
            (MateKind::Concentric, _) => out.push(format!("shares the axis of a {described}")),
            (MateKind::Coincident, _) => out.push(format!("seated against a {described}")),
            (k, _) => out.push(format!("{} with a {described}", mate_kind_name(k))),
        }
    }
    out
}

type Cell = Arc<Mutex<Option<Arc<Suggestion>>>>;

/// Keep completed searches for placement validation and share in-flight work.
fn cell_for(key: &str) -> Cell {
    static CACHE: OnceLock<Mutex<HashMap<String, Cell>>> = OnceLock::new();
    CACHE
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(key.to_string())
        .or_default()
        .clone()
}

pub(crate) const SEARCH_CANCELLED: &str = "Placement search cancelled";

/// Moving faces tried, in id order, when the ranked search misses the asked
/// fixed faces. Above this only the largest faces are tried: a tessellated
/// thread otherwise becomes one mate solve per fragment.
const MAX_DIRECT_FACES: usize = 64;
/// Direct mates kept for the overlap sweep. Each one walks its free motion
/// against the fixed mesh, which is the slow part of the search.
const MAX_DIRECT_KEPT: usize = 16;
const MAX_DIRECT_KEPT_HEAVY: usize = 48;

/// Face shortlist sizes for a heavy search without picked faces.
const MAX_HEAVY_FIXED: usize = 8;
const MAX_HEAVY_MOVING: usize = 24;
/// Probes along one play direction, and samples of one candidate's free
/// motion, on a heavy search.
const SEARCH_PLAY_CAP: usize = 24;
const SEARCH_SWEEP_CAP: usize = 32;

/// Overlap checks of real meshes. One or two cores, never every core: the
/// window thread has to keep drawing or the process is reported as not
/// responding and Cancel never arrives.
fn overlap_workers(jobs: usize) -> usize {
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
    jobs.min(cores.saturating_sub(1).max(1)).min(2)
}

pub(crate) struct SearchControl<'a> {
    pub cancelled: &'a (dyn Fn() -> bool + Sync),
    pub progress: &'a dyn Fn(&'static str),
}

impl SearchControl<'_> {
    fn check(&self) -> Result<(), String> {
        if (self.cancelled)() {
            Err(SEARCH_CANCELLED.into())
        } else {
            Ok(())
        }
    }
}

/// Candidate placements of `moving` on `fixed`. Deterministic; the result is
/// cached by the content of both sides.
pub fn suggest_between(
    world: &PlacementWorld,
    moving: &ModelRef,
    fixed: &FixedRef,
    ask: &PlacementAsk,
) -> Result<Arc<Suggestion>, String> {
    suggest_between_replacing(world, moving, fixed, ask, None)
}

/// Like [`suggest_between`], excluding `replace` (an existing instance to be
/// replaced in one step) from the fixed assembly.
pub fn suggest_between_replacing(
    world: &PlacementWorld,
    moving: &ModelRef,
    fixed: &FixedRef,
    ask: &PlacementAsk,
    replace: Option<&str>,
) -> Result<Arc<Suggestion>, String> {
    search(
        world,
        moving,
        fixed,
        ask,
        replace,
        SearchControl {
            cancelled: &|| false,
            progress: &|_| {},
        },
    )
}

pub(crate) fn search(
    world: &PlacementWorld,
    moving: &ModelRef,
    fixed: &FixedRef,
    ask: &PlacementAsk,
    replace: Option<&str>,
    control: SearchControl<'_>,
) -> Result<Arc<Suggestion>, String> {
    control.check()?;
    let fingerprint = world
        .files
        .get(&super::placement_key(moving))
        .ok_or_else(|| {
            invalid(format!(
                "{} is not a model file of the project",
                moving.entry
            ))
        })?
        .clone();
    let moving_geometry = world
        .source()
        .geometry(&super::placement_key(moving), &fingerprint)
        .ok_or_else(|| {
            invalid(format!(
                "the geometry of {} could not be read (is it an STL mesh, or a STEP file that could not be tessellated?)",
                moving.entry
            ))
        })?;
    let (partners, resolved) = partners_of_excluding(world, fixed, replace)?;
    let key = portable::bytes_hash(
        format!(
            // Paths too: the outcome names them, and two models may share
            // geometry (a copied file, a code model built like a file).
            "{fingerprint}|{}|{}|{}|{}",
            super::placement_key(moving),
            replace.unwrap_or(""),
            serde_json::to_string(ask).unwrap_or_default(),
            partners
                .iter()
                .map(|p| format!(
                    "{}:{}:{}:{}",
                    p.instance.as_deref().unwrap_or(""),
                    p.path,
                    p.fingerprint,
                    serde_json::to_string(&p.pose).unwrap_or_default()
                ))
                .collect::<Vec<_>>()
                .join(",")
        )
        .as_bytes(),
    );
    let cell = cell_for(&key);
    let mut cached = loop {
        control.check()?;
        match cell.try_lock() {
            Ok(guard) => break guard,
            Err(std::sync::TryLockError::Poisoned(err)) => break err.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        }
    };
    if let Some(result) = &*cached {
        return Ok(result.clone());
    }
    let result = compute(
        moving,
        resolved,
        ask,
        fingerprint,
        moving_geometry,
        partners,
        &control,
    );
    control.check()?;
    let result = result?;
    *cached = Some(result.clone());
    Ok(result)
}

fn mesh_bounds(mesh: &Mesh) -> Option<(DVec3, DVec3)> {
    let mut lo = DVec3::splat(f64::INFINITY);
    let mut hi = DVec3::splat(f64::NEG_INFINITY);
    for v in &mesh.vertices {
        lo = lo.min(*v);
        hi = hi.max(*v);
    }
    (lo.x <= hi.x).then_some((lo, hi))
}

fn world_bounds(mesh: &Mesh, pose: &Pose) -> Option<(DVec3, DVec3)> {
    let (lo, hi) = mesh_bounds(mesh)?;
    let mut wlo = DVec3::splat(f64::INFINITY);
    let mut whi = DVec3::splat(f64::NEG_INFINITY);
    for x in [lo.x, hi.x] {
        for y in [lo.y, hi.y] {
            for z in [lo.z, hi.z] {
                let p = pose.apply(DVec3::new(x, y, z));
                wlo = wlo.min(p);
                whi = whi.max(p);
            }
        }
    }
    Some((wlo, whi))
}

fn bounds_gap(a: (DVec3, DVec3), b: (DVec3, DVec3)) -> f64 {
    let dx = (a.0.x - b.1.x).max(b.0.x - a.1.x).max(0.0);
    let dy = (a.0.y - b.1.y).max(b.0.y - a.1.y).max(0.0);
    let dz = (a.0.z - b.1.z).max(b.0.z - a.1.z).max(0.0);
    (dx * dx + dy * dy + dz * dz).sqrt()
}

/// Partners the moving part can touch while it is seated on the named part.
///
/// A placed part brings its whole connected assembly, which would otherwise
/// be merged into one mesh. Seated on the anchor — or on a part the user
/// named a face of — the moving part extends at most one bounding-box
/// diagonal away. Partners farther than that cannot intersect the seat.
fn within_reach(
    partners: Vec<PartnerSetup>,
    resolved: &FixedRef,
    ask: &PlacementAsk,
    moving: &Mesh,
) -> Vec<PartnerSetup> {
    if partners.len() <= 1 {
        return partners;
    }
    let Some((lo, hi)) = mesh_bounds(moving) else {
        return partners;
    };
    let reach = (hi - lo).length();
    let anchor = match resolved {
        FixedRef::Instance { instance } => partners
            .iter()
            .position(|p| p.instance.as_deref() == Some(instance.as_str())),
        FixedRef::Model { model } => {
            let key = super::placement_key(model);
            partners.iter().position(|p| p.path == key)
        }
    };
    let Some(anchor) = anchor else {
        return partners;
    };
    let bounds: Vec<Option<(DVec3, DVec3)>> = partners
        .iter()
        .map(|p| world_bounds(&p.geometry.mesh, &p.pose))
        .collect();
    let mut seed = vec![false; partners.len()];
    seed[anchor] = true;
    for (i, partner) in partners.iter().enumerate() {
        if ask
            .faces
            .iter()
            .any(|face| super::placement_key(&face.model) == partner.path)
        {
            seed[i] = true;
        }
    }
    if seed
        .iter()
        .enumerate()
        .any(|(j, on)| *on && bounds[j].is_none())
    {
        return partners;
    }
    let mut keep = vec![false; partners.len()];
    for i in 0..partners.len() {
        let Some(here) = bounds[i] else {
            keep[i] = true;
            continue;
        };
        keep[i] = seed
            .iter()
            .enumerate()
            .any(|(j, on)| *on && bounds[j].is_some_and(|there| bounds_gap(here, there) <= reach));
    }
    if keep.iter().all(|on| *on) {
        return partners;
    }
    partners
        .into_iter()
        .enumerate()
        .filter(|(i, _)| keep[*i])
        .map(|(_, partner)| partner)
        .collect()
}

fn compute(
    moving: &ModelRef,
    resolved: FixedRef,
    ask: &PlacementAsk,
    fingerprint: String,
    moving_geometry: Arc<PartGeometry>,
    partners: Vec<PartnerSetup>,
    control: &SearchControl<'_>,
) -> std::result::Result<Arc<Suggestion>, String> {
    let partners = within_reach(partners, &resolved, ask, &moving_geometry.mesh);
    (control.progress)("Finding and scoring placements…");
    let prefixes: Vec<String> = partners.iter().map(prefix_of).collect();
    let placed: Vec<PlacedPartner> = partners
        .iter()
        .zip(&prefixes)
        .map(|(p, prefix)| PlacedPartner {
            instance: prefix,
            pose: p.pose,
            geometry: &p.geometry,
            mates: Vec::new(),
        })
        .collect();
    let merged = Fixed::new(&moving_geometry, &placed);
    let options = SuggestOptions::default();
    let moving_model = Model {
        name: &moving.entry,
        mesh: &moving_geometry.mesh,
        features: &moving_geometry.features,
    };
    let fixed_model = Model {
        name: "the fixed assembly",
        mesh: &merged.mesh,
        features: &merged.features,
    };
    let scorer = MeshScorer::cancellable(control.cancelled);
    let anchors = anchors_of(
        ask,
        moving,
        &moving_geometry,
        &partners,
        &merged.features,
        &merged.mesh,
    )?;
    let moving_centroid = PartFrame::of(&moving_geometry.mesh).centroid;
    let region_anchor = anchors
        .moving
        .as_deref()
        .and_then(|id| moving_geometry.index_of(id))
        .map_or(moving_centroid, |index| {
            super::faces::feature_center(&moving_geometry, index)
        });
    let qualifies = |c: &Candidate| anchors.qualifies(c, region_anchor);
    // Past this, one merged mesh plus an overlap tracker per worker is
    // enough to close the process. Ranked scoring and the exact walk both
    // build that tracker; the heavy path mates faces and samples overlap.
    let heavy = search_is_heavy(&moving_geometry.mesh, &partners);
    let unscored = Unscored(control.cancelled);
    let mut direct_collapsed = 0;
    let raw = if ask.intent.is_any() {
        let mut raw = if heavy {
            Vec::new()
        } else {
            let found = suggest(&moving_model, &fixed_model, &scorer, &options);
            control.check()?;
            found
        };
        if anchors.any() || heavy {
            raw.retain(|c| qualifies(c));
            // The user's faces mated directly, whatever the search ranked:
            // every kind of mate they can make, with each asked face of the
            // fixed side. With no moving face asked and nothing found by the
            // search (it proposes seats from the large faces, not a small
            // pocket's walls), the moving part's faces are tried against the
            // asked fixed faces, in id order (the largest, past the cap).
            // A heavy search with no fixed face asked shortlists large
            // surfaces and likely shaft/bore fits.
            let fixed_targets: Vec<String> = if !anchors.fixed.is_empty() {
                anchors.fixed.clone()
            } else if heavy && raw.is_empty() {
                heavy_feature_ids(
                    &merged.features,
                    &moving_geometry
                        .features
                        .iter()
                        .filter(|f| anchors.moving.as_ref().is_none_or(|id| f.id == *id))
                        .collect::<Vec<_>>(),
                    MAX_HEAVY_FIXED,
                )
            } else {
                Vec::new()
            };
            let movers: Vec<String> = match &anchors.moving {
                Some(m) => vec![m.clone()],
                None if raw.is_empty() && !fixed_targets.is_empty() => {
                    let mut feats: Vec<&Feature> = moving_geometry.features.iter().collect();
                    // A tessellated screw fits hundreds of fragments. Trying
                    // every one runs a mate solve per fragment per asked
                    // face; past this only the largest are tried.
                    let cap = if heavy && anchors.fixed.is_empty() {
                        MAX_HEAVY_MOVING
                    } else {
                        MAX_DIRECT_FACES
                    };
                    if feats.len() > cap {
                        if heavy && anchors.fixed.is_empty() {
                            let prioritized = heavy_feature_ids(
                                &moving_geometry.features,
                                &fixed_targets
                                    .iter()
                                    .filter_map(|id| merged.features.iter().find(|f| f.id == *id))
                                    .collect::<Vec<_>>(),
                                cap,
                            );
                            feats = prioritized
                                .iter()
                                .filter_map(|id| {
                                    moving_geometry.features.iter().find(|f| f.id == *id)
                                })
                                .collect();
                        } else {
                            feats.sort_by(|a, b| {
                                b.area.total_cmp(&a.area).then_with(|| a.id.cmp(&b.id))
                            });
                            feats.truncate(cap);
                        }
                    }
                    feats.into_iter().map(|f| f.id.clone()).collect()
                }
                None => Vec::new(),
            };
            // Pose only. The mesh overlap is the sweep below; scoring every
            // fragment against the whole fixed mesh here is what pegs the
            // process before a single candidate is shown.
            let mut direct = Vec::new();
            let solver = MateSolver::new(&moving_model, &fixed_model);
            'faces: for m in &movers {
                control.check()?;
                for f in &fixed_targets {
                    for mate in [
                        Mate::Coincident {
                            moving: m.to_string(),
                            fixed: f.clone(),
                        },
                        Mate::Concentric {
                            moving: m.to_string(),
                            fixed: f.clone(),
                        },
                        Mate::Tangent {
                            moving: m.to_string(),
                            fixed: f.clone(),
                        },
                        Mate::Centered {
                            moving: m.to_string(),
                            fixed: f.clone(),
                        },
                    ] {
                        if let Ok(found) = solver.solve_all(&[mate], &unscored, &options, 4) {
                            for candidate in found {
                                if qualifies(&candidate) {
                                    if heavy
                                        && direct.iter().any(|kept| {
                                            same_representative_family(
                                                kept,
                                                &candidate,
                                                moving_centroid,
                                            )
                                        })
                                    {
                                        direct_collapsed += 1;
                                        continue;
                                    }
                                    direct.push(candidate);
                                    // Heavy search is bounded by the face and
                                    // per-mate solve budgets, then capped after
                                    // representative overlap is known.
                                    if !heavy && direct.len() >= MAX_DIRECT_KEPT {
                                        break 'faces;
                                    }
                                }
                            }
                        }
                    }
                }
            }
            // A heavy mesh is scored later, one partner at a time, on a
            // sample budget. Scoring the merged mesh here builds the BVH
            // that the bounded check exists to avoid.
            if !heavy {
                let scored = par_map(direct.len(), overlap_workers(direct.len()), |i| {
                    scorer.score(&moving_geometry.mesh, &direct[i].pose, &merged.mesh)
                });
                control.check()?;
                for (candidate, (pen, contact)) in direct.iter_mut().zip(scored) {
                    candidate.penetration = pen.max(0.0);
                    candidate.contact_area = contact.max(0.0);
                }
            }
            // Several fixed faces bound a region: a direct mate that puts
            // the part elsewhere is no answer to the ask.
            raw.extend(direct.into_iter().filter(|c| qualifies(c)));
        }
        raw
    } else {
        // An intent takes one fixed face: the first asked. The other asked
        // faces still qualify its results (`Anchors::qualifies`).
        let scoring: &dyn PoseScorer = if heavy { &unscored } else { &scorer };
        let mut found = super::intent::intent_candidates(
            ask.intent,
            &moving_model,
            &fixed_model,
            anchors.moving.as_deref(),
            anchors.fixed.first().map(String::as_str),
            scoring,
            &options,
        )?;
        if anchors.fixed.len() > 1 {
            found.retain(|c| qualifies(c));
        }
        found
    };
    control.check()?;
    (control.progress)("Checking candidate motion and overlap…");
    let _ = Posed {
        prefix: "",
        mesh: &merged.mesh,
        features: &[],
        pose: Pose::IDENTITY,
    };

    let no_placement_reason =
        (raw.is_empty() && anchors.any()).then(|| anchors.nothing_found(&moving.entry));
    let (kept, collapsed, judged) = if heavy {
        let mut kept = raw;
        let judged = judge_heavy(
            &mut kept,
            &moving.entry,
            &moving_geometry.mesh,
            &merged.mesh,
            &partners,
            control,
        )?;
        (kept, direct_collapsed, judged)
    } else {
        // The scorer already built these while ranking. Rebuilding the BVH for
        // the sweep is the same meshes a second time.
        let moving_prepared = scorer.prepared(&moving_geometry.mesh).map_or_else(
            || {
                PreparedMesh::new(&moving_geometry.mesh)
                    .map(Arc::new)
                    .map_err(|e| {
                        format!(
                            "{CANNOT_VERIFY_PREFIX}: {} is not a usable mesh: {e}",
                            moving.entry
                        )
                    })
            },
            Ok,
        )?;
        let fixed_prepared = scorer.prepared(&merged.mesh).map_or_else(
            || {
                PreparedMesh::new(&merged.mesh).map(Arc::new).map_err(|e| {
                    format!("{CANNOT_VERIFY_PREFIX}: the fixed side is not a usable mesh: {e}")
                })
            },
            Ok,
        )?;

        // Collapse equivalents: same freedom kinds, same surface in space.
        let kinds = |c: &Candidate| -> Vec<&'static str> {
            c.free
                .iter()
                .map(|f| match f {
                    Freedom::Slide { .. } => "slide",
                    Freedom::Spin { .. } => "spin",
                    Freedom::Helix { .. } => "helix",
                })
                .collect()
        };
        let mut kept: Vec<Candidate> = Vec::new();
        let mut collapsed = 0usize;
        for mut c in raw {
            control.check()?;
            // A slide with no range is no freedom.
            c.free.retain(|f| match f {
                Freedom::Slide {
                    range: Some([lo, hi]),
                    ..
                } => (hi - lo).abs() > 1e-6,
                _ => true,
            });
            let twin = kept.iter().any(|k| {
                kinds(k) == kinds(&c)
                    && same_family(
                        moving_prepared.as_ref(),
                        moving_centroid,
                        k,
                        &c,
                        control.cancelled,
                    )
            });
            if twin {
                collapsed += 1;
            } else {
                kept.push(c);
            }
        }

        let cancelled = control.cancelled;
        let closed = moving_prepared.is_closed() && fixed_prepared.is_closed();
        // Each candidate's motion to sweep: a part held in a pocket has play,
        // judged at its centred seat (shown with the candidate's freedoms).
        let motions: Vec<Motion> = par_map(kept.len(), overlap_workers(kept.len()), |i| {
            let c = &kept[i];
            let mut motion = Motion {
                reference: c.pose,
                freedoms: c.free.clone(),
                play: Vec::new(),
            };
            if closed {
                super::motion::hold_play_until(
                    &mut motion,
                    &moving_geometry.mesh,
                    moving_prepared.as_ref(),
                    fixed_prepared.as_ref(),
                    MAX_OVERLAP,
                    cancelled,
                );
            }
            motion
        });
        control.check()?;
        if closed {
            for (c, motion) in kept.iter_mut().zip(&motions) {
                c.free = motion
                    .freedoms
                    .iter()
                    .chain(&motion.play)
                    .cloned()
                    .collect();
            }
        }
        // The sweep and overlap check per candidate are the slow part and read
        // only shared data: judge them in parallel, in candidate order.
        let judged: Vec<(Vec<String>, String)> =
            par_map(kept.len(), overlap_workers(kept.len()), |i| {
                let motion = &motions[i];
                let mut problems = Vec::new();
                let mut checked = String::new();
                if !closed {
                    problems.push(format!(
                "{CANNOT_VERIFY_PREFIX}: an open mesh has no inside, so overlap cannot be judged"
            ));
                } else {
                    let span = span_of(&moving_geometry.mesh, &merged.mesh);
                    match sweep(
                        motion,
                        &moving_geometry.mesh,
                        Some(moving_prepared.as_ref()),
                        span,
                        &[],
                    ) {
                        Ok(s) => match measure_interruptible(
                            moving_prepared.as_ref(),
                            fixed_prepared.as_ref(),
                            &s,
                            Check::Overlap,
                            Some(MAX_OVERLAP),
                            cancelled,
                        ) {
                            Ok(m) => {
                                checked = m.description.clone();
                                if m.value > MAX_OVERLAP {
                                    problems.push(format!(
                                        "overlaps the fixed side by {:.3} mm at {}",
                                        m.value,
                                        m.at.label()
                                    ));
                                }
                            }
                            Err(e) => problems.push(e),
                        },
                        Err(e) => problems.push(e),
                    }
                }
                (problems, checked)
            });
        control.check()?;
        (kept, collapsed, judged)
    };
    let mut details = Vec::new();
    let mut infos = Vec::new();
    let mut all_facts: Vec<Vec<String>> = Vec::new();
    for (c, (problems, checked)) in kept.iter().zip(judged) {
        let mut id = candidate_id(&fingerprint, &c.mates, &partners);
        // Candidates that share mates but are not the same placement get
        // a counter, in the solver's deterministic order.
        let mut n = 1;
        while details.iter().any(|d: &CandidateDetail| d.id == id) {
            n += 1;
            let hash = portable::bytes_hash(format!("{id}#{n}").as_bytes());
            id = format!("cand_{}", &hash[..12]);
        }
        let valid = problems.is_empty();
        all_facts.push(facts_of(c, &merged, &partners));
        let mut parts: Vec<PosedPart> = partners
            .iter()
            .map(|p| PosedPart {
                path: p.path.clone(),
                pose: p.pose,
                moving: false,
            })
            .collect();
        parts.push(PosedPart {
            path: super::placement_key(moving),
            pose: c.pose,
            moving: true,
        });
        infos.push(CandidateInfo {
            candidate_id: id.clone(),
            pose: c.pose,
            parts,
            mates: c.mates.iter().map(mate_info).collect(),
            free: c.free.iter().map(FreedomInfo::from).collect(),
            score: c.score,
            evidence: c.evidence.clone(),
            distinguishing: Vec::new(),
            penetration_mm: c.penetration,
            contact_area_mm2: c.contact_area,
            valid,
            problems,
            checked,
        });
        details.push(CandidateDetail {
            id,
            pose: c.pose,
            mates: c.mates.clone(),
            free: c.free.clone(),
            valid,
        });
    }
    // Facts every candidate shares do not tell them apart.
    let common: BTreeSet<&String> = match all_facts.split_first() {
        Some((first, rest)) if !rest.is_empty() => first
            .iter()
            .filter(|f| rest.iter().all(|o| o.contains(f)))
            .collect(),
        _ => BTreeSet::new(),
    };
    for (info, facts) in infos.iter_mut().zip(&all_facts) {
        info.distinguishing = facts
            .iter()
            .filter(|f| !common.contains(f))
            .cloned()
            .collect();
    }
    let valid: Vec<&CandidateInfo> = infos.iter().filter(|i| i.valid).collect();
    let outcome = SuggestOutcome {
        moving: moving.clone(),
        fixed: resolved,
        intent: ask.intent,
        faces: ask.faces.clone(),
        equivalents_collapsed: collapsed,
        valid: valid.len(),
        no_placement_reason,
        auto_place: (valid.len() == 1).then(|| valid[0].candidate_id.clone()),
        candidates: infos,
    };
    let result = Arc::new(Suggestion {
        outcome,
        details,
        moving_path: super::placement_key(moving),
        moving_fingerprint: fingerprint,
        moving: moving_geometry,
        partners,
        fixed_mesh: merged.mesh,
    });
    Ok(result)
}

fn search_is_heavy(moving: &Mesh, partners: &[PartnerSetup]) -> bool {
    let triangles = moving.triangles.len()
        + partners
            .iter()
            .map(|p| p.geometry.mesh.triangles.len())
            .sum::<usize>();
    triangles >= HEAVY_MESH_TRIANGLES
}

/// Rank likely heavy-search mate faces first. Analytic cylinder pairs with
/// complementary material sides and a small nonnegative radial clearance are
/// common shaft/bore fits and can be missed by an area-only face shortlist.
fn heavy_feature_ids(features: &[Feature], counterparts: &[&Feature], cap: usize) -> Vec<String> {
    let mut inward: Vec<f64> = counterparts
        .iter()
        .filter_map(|feature| match feature.surface {
            Surface::Cylinder {
                radius,
                side: Side::Inward,
                ..
            } => Some(radius),
            _ => None,
        })
        .collect();
    let mut outward: Vec<f64> = counterparts
        .iter()
        .filter_map(|feature| match feature.surface {
            Surface::Cylinder {
                radius,
                side: Side::Outward,
                ..
            } => Some(radius),
            _ => None,
        })
        .collect();
    inward.sort_by(f64::total_cmp);
    outward.sort_by(f64::total_cmp);
    let mut ranked: Vec<_> = features
        .iter()
        .map(|feature| {
            let fit = match &feature.surface {
                Surface::Cylinder { radius, side, .. } => {
                    let radii = match side {
                        Side::Outward => &inward,
                        Side::Inward => &outward,
                    };
                    let at = match side {
                        Side::Outward => radii.partition_point(|other| *other < radius - 0.05),
                        Side::Inward => radii
                            .partition_point(|other| *other <= radius + 0.05)
                            .saturating_sub(1),
                    };
                    radii.get(at).and_then(|other| {
                        let gap = match side {
                            Side::Outward => other - radius,
                            Side::Inward => radius - other,
                        };
                        (gap >= -0.05 && gap <= 1.0).then_some(gap.max(0.0))
                    })
                }
                _ => None,
            };
            (feature, fit)
        })
        .collect();
    ranked.sort_by(|(a, ag), (b, bg)| match (ag, bg) {
        (Some(ag), Some(bg)) => ag
            .total_cmp(bg)
            .then_with(|| b.area.total_cmp(&a.area))
            .then_with(|| a.id.cmp(&b.id)),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => b.area.total_cmp(&a.area).then_with(|| a.id.cmp(&b.id)),
    });
    let mut selected: Vec<&Feature> = ranked
        .iter()
        .take(cap.saturating_sub(2))
        .map(|(feature, _)| *feature)
        .collect();
    if cap >= 2 {
        if let Some(feature) = features.iter().max_by(|a, b| a.area.total_cmp(&b.area)) {
            if !selected.iter().any(|picked| picked.id == feature.id) {
                selected.push(feature);
            }
        }
        if let Some(feature) = features
            .iter()
            .filter(|f| !selected.iter().any(|picked| picked.id == f.id))
            .max_by(|a, b| a.area.total_cmp(&b.area))
        {
            selected.push(feature);
        }
    }
    for (feature, _) in ranked {
        if selected.len() >= cap {
            break;
        }
        if !selected.iter().any(|picked| picked.id == feature.id) {
            selected.push(feature);
        }
    }
    selected
        .into_iter()
        .map(|feature| feature.id.clone())
        .collect()
}

fn play_step(limit: f64, fine: f64) -> f64 {
    if limit <= 1e-12 {
        return fine.max(1e-6);
    }
    (limit / SEARCH_PLAY_CAP as f64).max(fine)
}

/// Last clear parameter before overlap, or `None` when the whole limit
/// stays clear. `Err` is cancellation (`INFINITY` from the probe).
fn walk_clear(
    step: f64,
    limit: f64,
    mut depth_at: impl FnMut(f64) -> f64,
) -> Result<Option<f64>, ()> {
    let mut t = 0.0;
    loop {
        let next = t + step;
        if next > limit + step * 1.5 {
            return Ok(None);
        }
        let depth = depth_at(next);
        if !depth.is_finite() {
            return Err(());
        }
        if depth > MAX_OVERLAP {
            return Ok(Some(t));
        }
        t = next;
    }
}

fn vertex_radius(mesh: &Mesh, pose: &Pose, point: DVec3, axis: DVec3) -> f64 {
    mesh.vertices
        .iter()
        .map(|v| {
            let p = pose.apply(*v) - point;
            (p - axis * p.dot(axis)).length()
        })
        .fold(0.0, f64::max)
        .max(1e-3)
}

fn samples_across(lo: f64, hi: f64, fine: f64, cap: usize) -> Vec<f64> {
    let (lo, hi) = (lo.min(hi), lo.max(hi));
    if hi - lo < 1e-12 || cap <= 1 {
        return vec![lo];
    }
    let by_fine = ((hi - lo) / fine.max(1e-9)).ceil().max(1.0) as usize;
    let n = by_fine.min(cap.saturating_sub(1)).max(1);
    (0..=n)
        .map(|i| lo + (hi - lo) * (i as f64) / (n as f64))
        .collect()
}

struct MotionDim {
    values: Vec<f64>,
    delta: Box<dyn Fn(f64) -> Pose>,
    kind: &'static str,
    lo: f64,
    hi: f64,
    /// `mm` or `deg` (spins are stored in radians and labelled in degrees).
    degrees: bool,
}

/// Poses of `motion` with at most [`SEARCH_SWEEP_CAP`] samples. Spacing
/// stays at 0.1 mm when that already fits; a long slide is coarser.
fn coarse_poses(motion: &Motion, mesh: &Mesh, span: f64) -> (Vec<(Pose, String)>, String) {
    let mut dims: Vec<MotionDim> = Vec::new();
    for free in &motion.freedoms {
        match free {
            Freedom::Slide { direction, range } => {
                let w = DVec3::from_array(*direction).normalize();
                let [lo, hi] = range.unwrap_or([-span, span]);
                let values = samples_across(lo, hi, ARC_STEP_MM, SEARCH_SWEEP_CAP);
                dims.push(MotionDim {
                    values,
                    delta: Box::new(move |t| Pose::new(DQuat::IDENTITY, w * t)),
                    kind: "slide",
                    lo,
                    hi,
                    degrees: false,
                });
            }
            Freedom::Spin {
                axis_point,
                axis,
                range,
            } => {
                let (c, u) = (
                    DVec3::from_array(*axis_point),
                    DVec3::from_array(*axis).normalize(),
                );
                let radius = vertex_radius(mesh, &motion.reference, c, u);
                let fine = ARC_STEP_MM / radius;
                let [lo, hi] = range.unwrap_or([-std::f64::consts::PI, std::f64::consts::PI]);
                let values = samples_across(lo, hi, fine, SEARCH_SWEEP_CAP);
                dims.push(MotionDim {
                    values,
                    delta: Box::new(move |a| spin(c, u, a)),
                    kind: "spin",
                    lo,
                    hi,
                    degrees: true,
                });
            }
            Freedom::Helix {
                axis_point,
                axis,
                lead,
                range,
            } => {
                let (c, u) = (
                    DVec3::from_array(*axis_point),
                    DVec3::from_array(*axis).normalize(),
                );
                let lead = *lead;
                let [lo, hi] = range.unwrap_or([-span, span]);
                let fine = (lead.abs() / 8.0).max(ARC_STEP_MM);
                let values = samples_across(lo, hi, fine, SEARCH_SWEEP_CAP);
                dims.push(MotionDim {
                    values,
                    delta: Box::new(move |d| screw(c, u, lead, d)),
                    kind: "helix",
                    lo,
                    hi,
                    degrees: false,
                });
            }
        }
    }
    let per = if dims.is_empty() {
        1
    } else {
        (SEARCH_SWEEP_CAP as f64)
            .powf(1.0 / dims.len() as f64)
            .floor()
            .max(2.0) as usize
    };
    for dim in &mut dims {
        if dim.values.len() > per {
            let lo = dim.values[0];
            let hi = *dim.values.last().unwrap_or(&lo);
            let fine = (hi - lo).abs() / per.saturating_sub(1).max(1) as f64;
            dim.values = samples_across(lo, hi, fine, per);
        }
    }
    let describes: Vec<String> = dims
        .iter()
        .map(|dim| {
            let spacing = dim
                .values
                .windows(2)
                .map(|w| (w[1] - w[0]).abs())
                .fold(0.0, f64::max);
            if dim.degrees {
                format!(
                    "spin {:.1}..{:.1} deg every {:.2} deg",
                    dim.lo.to_degrees(),
                    dim.hi.to_degrees(),
                    spacing.to_degrees()
                )
            } else {
                format!(
                    "{} {:.2}..{:.2} mm every {spacing:.3} mm",
                    dim.kind, dim.lo, dim.hi
                )
            }
        })
        .collect();
    let mut out = Vec::new();
    let product = dims
        .iter()
        .try_fold(1usize, |acc, dim| acc.checked_mul(dim.values.len().max(1)));
    if dims.is_empty() {
        out.push((
            motion.reference,
            "the placed pose (no free motion)".to_string(),
        ));
    } else if product.is_none_or(|n| n > 4_096) {
        // A handful of free axes: the ends of each, not their full combination.
        out.push((motion.reference, "the placed pose".to_string()));
        for dim in &dims {
            for v in [dim.values[0], *dim.values.last().unwrap_or(&dim.values[0])] {
                out.push((
                    (dim.delta)(v).then_after(&motion.reference),
                    format!("{v:+.3}"),
                ));
            }
        }
    } else {
        let mut index = vec![0usize; dims.len()];
        loop {
            let mut pose = motion.reference;
            let mut label = Vec::new();
            for (dim, &i) in dims.iter().zip(&index) {
                let v = dim.values[i];
                pose = (dim.delta)(v).then_after(&pose);
                label.push(format!("{v:+.3}"));
            }
            out.push((pose, label.join(", ")));
            let mut k = dims.len();
            loop {
                if k == 0 {
                    break;
                }
                k -= 1;
                index[k] += 1;
                if index[k] < dims[k].values.len() {
                    break;
                }
                index[k] = 0;
                if k == 0 {
                    break;
                }
            }
            if index.iter().all(|i| *i == 0) {
                break;
            }
        }
    }
    if out.len() > SEARCH_SWEEP_CAP {
        let last = out.len() - 1;
        let mut kept = Vec::with_capacity(SEARCH_SWEEP_CAP);
        let mut previous = usize::MAX;
        for i in 0..SEARCH_SWEEP_CAP {
            let at = i * last / (SEARCH_SWEEP_CAP - 1);
            if at != previous {
                kept.push((out[at].0, out[at].1.clone()));
                previous = at;
            }
        }
        out = kept;
    }
    let motion_text = if describes.is_empty() {
        "no free motion: the placed pose".to_string()
    } else {
        describes.join("; ")
    };
    let mut description = format!(
        "{motion_text}: {} positions, bounded overlap sampling",
        out.len()
    );
    if !motion.play.is_empty() {
        description.push_str(
            "; held with play, judged at its centred seat and along the motion that remains",
        );
    }
    (out, description)
}

/// Overlap against one partner at the mate solution's reference pose.
fn partner_reference_depth(
    candidate: &Candidate,
    moving: &PreparedMesh,
    fixed: &PreparedMesh,
    partner_pose: Pose,
    cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<f64, ()> {
    let depth = budgeted_overlap_depth(
        moving,
        &candidate.pose,
        fixed,
        &partner_pose,
        MAX_OVERLAP,
        cancelled,
    );
    depth.is_finite().then_some(depth).ok_or(())
}

fn partner_play_stops(
    candidate: &Candidate,
    moving_mesh: &Mesh,
    moving: &PreparedMesh,
    fixed: &PreparedMesh,
    partner_pose: Pose,
    cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<Vec<[Option<f64>; 2]>, ()> {
    let mut stops = vec![[None, None]; candidate.free.len()];
    for (fi, free) in candidate.free.iter().enumerate() {
        let hit = |sign: f64, step: f64, limit: f64, at: &dyn Fn(f64) -> Pose| {
            walk_clear(step, limit, |t| {
                budgeted_overlap_depth(
                    moving,
                    &at(sign * t),
                    fixed,
                    &partner_pose,
                    MAX_OVERLAP,
                    cancelled,
                )
            })
        };
        let (neg, pos) = match free {
            Freedom::Slide {
                direction,
                range: Some([lo, hi]),
            } => {
                let w = DVec3::from_array(*direction).normalize();
                let reference = candidate.pose;
                let at = |t: f64| Pose::new(DQuat::IDENTITY, w * t).then_after(&reference);
                let limits = [(-lo).max(0.0), hi.max(0.0)];
                let step = play_step(limits[0].max(limits[1]), ARC_STEP_MM);
                (
                    hit(-1.0, step, limits[0], &at)?,
                    hit(1.0, step, limits[1], &at)?,
                )
            }
            Freedom::Spin {
                axis_point,
                axis,
                range: None,
            } => {
                let (c, u) = (
                    DVec3::from_array(*axis_point),
                    DVec3::from_array(*axis).normalize(),
                );
                let radius = vertex_radius(moving_mesh, &candidate.pose, c, u);
                let fine = ARC_STEP_MM / radius;
                let step = play_step(std::f64::consts::PI, fine);
                let half = std::f64::consts::PI - step;
                let reference = candidate.pose;
                let at = |a: f64| spin(c, u, a).then_after(&reference);
                (hit(-1.0, step, half, &at)?, hit(1.0, step, half, &at)?)
            }
            _ => continue,
        };
        stops[fi] = [neg, pos];
    }
    Ok(stops)
}

fn tighten(accum: &mut [Option<f64>; 2], hit: [Option<f64>; 2]) {
    for side in 0..2 {
        if let Some(t) = hit[side] {
            accum[side] = Some(accum[side].map_or(t, |s| s.min(t)));
        }
    }
}

fn apply_play(candidate: &mut Candidate, stops: &[[Option<f64>; 2]]) -> Motion {
    let mut freedoms = Vec::new();
    let mut play = Vec::new();
    for (free, stop) in candidate.free.iter().zip(stops) {
        match (free, stop) {
            (Freedom::Slide { direction, .. }, [Some(neg), Some(pos)]) => {
                play.push(Freedom::Slide {
                    direction: *direction,
                    range: Some([-neg, *pos]),
                });
            }
            (
                Freedom::Spin {
                    axis_point, axis, ..
                },
                [Some(neg), Some(pos)],
            ) => {
                play.push(Freedom::Spin {
                    axis_point: *axis_point,
                    axis: *axis,
                    range: Some([-neg, *pos]),
                });
            }
            _ => freedoms.push(free.clone()),
        }
    }
    candidate.free = freedoms.iter().chain(&play).cloned().collect();
    Motion {
        reference: candidate.pose,
        freedoms,
        play,
    }
}

fn cannot_judge(reason: &str, n: usize) -> Vec<(Vec<String>, String)> {
    let problem = format!("{CANNOT_VERIFY_PREFIX}: {reason}");
    (0..n)
        .map(|_| (vec![problem.clone()], String::new()))
        .collect()
}

/// Overlap of each candidate against one partner at a time, on a sample
/// budget. The merged mesh is never prepared: that BVH, plus a tracker
/// per worker, is what closes the app on a tessellated assembly.
fn judge_heavy(
    kept: &mut Vec<Candidate>,
    moving_name: &str,
    moving_mesh: &Mesh,
    merged_mesh: &Mesh,
    partners: &[PartnerSetup],
    control: &SearchControl<'_>,
) -> Result<Vec<(Vec<String>, String)>, String> {
    for c in kept.iter_mut() {
        c.free.retain(|f| match f {
            Freedom::Slide {
                range: Some([lo, hi]),
                ..
            } => (hi - lo).abs() > 1e-6,
            _ => true,
        });
    }
    if kept.is_empty() {
        return Ok(Vec::new());
    }
    let moving = match PreparedMesh::new(moving_mesh) {
        Ok(mesh) => mesh,
        Err(e) => {
            return Ok(cannot_judge(
                &format!("{moving_name} is not a usable mesh: {e}"),
                kept.len(),
            ));
        }
    };
    if !moving.is_closed() {
        return Ok(cannot_judge(
            "an open mesh has no inside, so overlap cannot be judged",
            kept.len(),
        ));
    }
    let span = span_of(moving_mesh, merged_mesh);
    // Reuse a single preparation per partner for the reference, play and
    // sweep checks.
    let mut prepared: Vec<Option<PreparedMesh>> = Vec::with_capacity(partners.len());
    for partner in partners {
        control.check()?;
        if partner.geometry.mesh.triangles.is_empty() {
            prepared.push(None);
            continue;
        }
        match PreparedMesh::new(&partner.geometry.mesh) {
            Ok(mesh) if mesh.is_closed() => prepared.push(Some(mesh)),
            Ok(_) => {
                return Ok(cannot_judge(
                    "an open mesh has no inside, so overlap cannot be judged",
                    kept.len(),
                ));
            }
            Err(e) => {
                return Ok(cannot_judge(
                    &format!("the fixed side is not a usable mesh: {e}"),
                    kept.len(),
                ));
            }
        }
    }
    let mut ref_depth = vec![0.0f64; kept.len()];
    for (partner, fixed) in partners.iter().zip(&prepared) {
        control.check()?;
        let Some(fixed) = fixed else {
            continue;
        };
        let partner_pose = partner.pose;
        let hits = par_map(kept.len(), overlap_workers(kept.len()), |i| {
            partner_reference_depth(&kept[i], &moving, fixed, partner_pose, control.cancelled)
        });
        for (i, depth) in hits.into_iter().enumerate() {
            let depth = depth.map_err(|()| SEARCH_CANCELLED.to_string())?;
            ref_depth[i] = ref_depth[i].max(depth);
        }
    }
    // Keep every representative that already overlaps (so the caller can
    // explain why it is invalid), then fill the bounded sweep budget with
    // viable, distinct representatives in deterministic search order.
    let mut viable = 0usize;
    let keep: Vec<bool> = ref_depth
        .iter()
        .map(|depth| {
            if *depth > MAX_OVERLAP {
                true
            } else if viable < MAX_DIRECT_KEPT_HEAVY {
                viable += 1;
                true
            } else {
                false
            }
        })
        .collect();
    if keep.iter().any(|keep| !keep) {
        let mut index = 0usize;
        kept.retain(|_| {
            let keep = keep[index];
            index += 1;
            keep
        });
        ref_depth = ref_depth
            .into_iter()
            .zip(&keep)
            .filter_map(|(value, keep)| keep.then_some(value))
            .collect();
    }
    // Walk only the bounded viable set. Reference-overlap candidates remain
    // available for their invalid explanations but cannot constrain play.
    let mut stops: Vec<Vec<[Option<f64>; 2]>> = kept
        .iter()
        .map(|c| vec![[None, None]; c.free.len()])
        .collect();
    for (partner, fixed) in partners.iter().zip(&prepared) {
        control.check()?;
        let Some(fixed) = fixed else {
            continue;
        };
        let partner_pose = partner.pose;
        let hits = par_map(kept.len(), overlap_workers(kept.len()), |i| {
            if ref_depth[i] > MAX_OVERLAP {
                Ok(vec![[None, None]; kept[i].free.len()])
            } else {
                partner_play_stops(
                    &kept[i],
                    moving_mesh,
                    &moving,
                    fixed,
                    partner_pose,
                    control.cancelled,
                )
            }
        });
        for (i, hit) in hits.into_iter().enumerate() {
            for (accum, side) in stops[i]
                .iter_mut()
                .zip(hit.map_err(|()| SEARCH_CANCELLED.to_string())?)
            {
                tighten(accum, side);
            }
        }
    }
    let mut plans: Vec<Vec<(Pose, String)>> = Vec::with_capacity(kept.len());
    let mut descriptions = Vec::with_capacity(kept.len());
    for (i, candidate) in kept.iter_mut().enumerate() {
        if ref_depth[i] > MAX_OVERLAP {
            plans.push(Vec::new());
            descriptions.push("the placed pose".to_string());
            continue;
        }
        let motion = apply_play(candidate, &stops[i]);
        let (poses, description) = coarse_poses(&motion, moving_mesh, span);
        descriptions.push(description);
        plans.push(poses);
    }
    let mut worst = ref_depth.clone();
    let mut where_at = vec!["the placed pose".to_string(); kept.len()];
    for (partner, fixed) in partners.iter().zip(&prepared) {
        control.check()?;
        let Some(fixed) = fixed else {
            continue;
        };
        let partner_pose = partner.pose;
        let got = par_map(kept.len(), overlap_workers(kept.len()), |i| {
            let mut local = 0.0f64;
            let mut label = String::new();
            for (pose, text) in &plans[i] {
                let depth = budgeted_overlap_depth(
                    &moving,
                    pose,
                    fixed,
                    &partner_pose,
                    MAX_OVERLAP,
                    control.cancelled,
                );
                if !depth.is_finite() {
                    return (f64::INFINITY, String::new());
                }
                if depth > local {
                    local = depth;
                    label = text.clone();
                }
                if local > MAX_OVERLAP {
                    break;
                }
            }
            (local, label)
        });
        for (i, (depth, label)) in got.into_iter().enumerate() {
            if !depth.is_finite() {
                return Err(SEARCH_CANCELLED.to_string());
            }
            if depth > worst[i] {
                worst[i] = depth;
                if !label.is_empty() {
                    where_at[i] = label;
                }
            }
        }
    }
    let mut judged = Vec::with_capacity(kept.len());
    for (i, candidate) in kept.iter_mut().enumerate() {
        candidate.penetration = worst[i].max(candidate.penetration);
        let mut problems = Vec::new();
        if worst[i] > MAX_OVERLAP {
            problems.push(format!(
                "overlaps the fixed side by {:.3} mm at {}",
                worst[i], where_at[i]
            ));
        }
        judged.push((problems, descriptions[i].clone()));
    }
    Ok(judged)
}

pub const CANNOT_VERIFY_PREFIX: &str = super::eval::CANNOT_VERIFY;

/// The asked faces as feature ids of the two sides of one suggestion: the
/// moving part's own id, and the fixed one as it is named in the merged
/// fixed side (`<instance>:<id>`, `pending:<id>` for a part not placed yet).
struct Anchors {
    moving: Option<String>,
    /// Every asked face of the fixed side, in the order asked.
    fixed: Vec<String>,
    /// With two or more fixed faces: the box (min, max, in the fixed frame)
    /// of the region they bound, widened by `REGION_TOLERANCE_MM`.
    region: Option<[DVec3; 2]>,
    /// For messages: `model face` of each.
    labels: Vec<String>,
}

/// How far (mm) outside the box of the asked faces the moving part's centre
/// may be and still count as inside the region they bound: the faces' own
/// extent is exact, this absorbs tessellation and a centroid that is not
/// at the middle of a part's bounding box.
pub const REGION_TOLERANCE_MM: f64 = 0.5;

impl Anchors {
    fn any(&self) -> bool {
        self.moving.is_some() || !self.fixed.is_empty()
    }

    /// A candidate answers the ask when its mates use the asked moving face
    /// (if any) and at least one asked fixed face; and, with two or more
    /// fixed faces, the part sits in "the slot formed by these faces": its
    /// chosen moving feature (or the part if none was picked) is centred in
    /// the axis-aligned box of those faces' triangles plus tolerance.
    fn qualifies(&self, c: &Candidate, region_anchor: DVec3) -> bool {
        if !self.used_by(&c.mates) {
            return false;
        }
        match &self.region {
            Some([lo, hi]) => {
                let p = c.pose.apply(region_anchor);
                p.cmpge(*lo).all() && p.cmple(*hi).all()
            }
            None => true,
        }
    }

    fn used_by(&self, mates: &[Mate]) -> bool {
        let moving_ok = self
            .moving
            .as_ref()
            .is_none_or(|id| mates.iter().any(|m| mate_parts(m).1 == id));
        let fixed_ok = self.fixed.is_empty()
            || self
                .fixed
                .iter()
                .any(|id| mates.iter().any(|m| mate_parts(m).2 == id));
        moving_ok && fixed_ok
    }

    fn nothing_found(&self, moving: &str) -> String {
        let region = if self.region.is_some() {
            " inside the region they bound"
        } else {
            ""
        };
        format!(
            "No candidate pose for {moving} used the selected faces{region} ({})",
            self.labels.join(" and ")
        )
    }
}

fn anchors_of(
    ask: &PlacementAsk,
    moving: &ModelRef,
    moving_geometry: &PartGeometry,
    partners: &[PartnerSetup],
    merged: &[Feature],
    merged_mesh: &Mesh,
) -> Result<Anchors, String> {
    let mut anchors = Anchors {
        moving: None,
        fixed: Vec::new(),
        region: None,
        labels: Vec::new(),
    };
    for face in &ask.faces {
        let label = format!("{} {}", face.model.entry, face.face);
        if face.model == *moving {
            if moving_geometry.index_of(&face.face).is_none() {
                return Err(format!(
                    "{} has no face {}; describe_model_faces lists its faces",
                    face.model.entry, face.face
                ));
            }
            if anchors.moving.replace(face.face.clone()).is_some() {
                return Err(format!(
                    "only one face of {} can be asked for",
                    moving.entry
                ));
            }
        } else {
            let Some(partner) = partners
                .iter()
                .find(|p| p.path == super::placement_key(&face.model))
            else {
                return Err(format!(
                    "{} is not one of the files being placed together",
                    face.model.entry
                ));
            };
            let id = format!("{}:{}", prefix_of(partner), face.face);
            if !merged.iter().any(|f| f.id == id) {
                return Err(format!(
                    "{} has no face {}; describe_model_faces lists its faces",
                    face.model.entry, face.face
                ));
            }
            if !anchors.fixed.contains(&id) {
                anchors.fixed.push(id);
            }
        }
        anchors.labels.push(label);
    }
    if anchors.fixed.len() > 1 {
        let (mut lo, mut hi) = (DVec3::splat(f64::INFINITY), DVec3::splat(f64::NEG_INFINITY));
        for feature in merged.iter().filter(|f| anchors.fixed.contains(&f.id)) {
            for &t in &feature.triangles {
                for corner in merged_mesh.corners(t as usize) {
                    lo = lo.min(corner);
                    hi = hi.max(corner);
                }
            }
        }
        if lo.cmple(hi).all() {
            let pad = DVec3::splat(REGION_TOLERANCE_MM);
            anchors.region = Some([lo - pad, hi + pad]);
        }
    }
    Ok(anchors)
}

/// Which of two models the engine moves when neither is placed: the other
/// is fixed at its file frame. The one with the smaller bounding box moves
/// (a nut onto a screw), ties broken by fingerprint, so the choice is a pure
/// function of the geometry.
pub fn mover_between<'a>(
    world: &PlacementWorld,
    a: &'a ModelRef,
    b: &'a ModelRef,
) -> Option<(&'a ModelRef, &'a ModelRef)> {
    let size = |m: &ModelRef| {
        let key = super::placement_key(m);
        let fp = world.files.get(&key)?;
        let diagonal = world.source().diagonal_mm(&key, fp)?;
        Some((diagonal, fp.clone()))
    };
    let (sa, sb) = (size(a)?, size(b)?);
    let a_smaller = sa.0 < sb.0 || (sa.0 == sb.0 && sa.1 <= sb.1);
    Some(if a_smaller { (a, b) } else { (b, a) })
}

#[cfg(test)]
mod reach_tests {
    use super::*;
    use crate::requirements::ir::{FaceRef, ModelRef};

    fn block(z0: f64, z1: f64) -> Arc<PartGeometry> {
        Arc::new(PartGeometry {
            mesh: Mesh {
                vertices: vec![DVec3::new(0.0, 0.0, z0), DVec3::new(10.0, 10.0, z1)],
                triangles: vec![],
            },
            features: vec![],
            signatures: vec![],
            face_names: vec![],
        })
    }

    fn partner(instance: &str, path: &str, z0: f64, z1: f64) -> PartnerSetup {
        PartnerSetup {
            instance: Some(instance.into()),
            path: path.into(),
            fingerprint: String::new(),
            geometry: block(z0, z1),
            pose: Pose::IDENTITY,
        }
    }

    #[test]
    fn a_tower_keeps_only_what_the_moving_part_can_touch() {
        // The moving box is 10 mm on a side, so its diagonal is ~17 mm.
        let moving = block(0.0, 10.0);
        let partners = vec![
            partner("inst_body", "body.stl", 0.0, 10.0),
            partner("inst_near", "near.stl", 10.0, 20.0),
            partner("inst_mid", "mid.stl", 30.0, 40.0),
            partner("inst_far", "far.stl", 200.0, 210.0),
        ];
        let kept = within_reach(
            partners,
            &FixedRef::Instance {
                instance: "inst_body".into(),
            },
            &PlacementAsk::default(),
            &moving.mesh,
        );
        let ids: Vec<_> = kept.into_iter().filter_map(|p| p.instance).collect();
        assert_eq!(ids, vec!["inst_body".to_string(), "inst_near".to_string()]);
    }

    #[test]
    fn an_asked_face_keeps_its_part_even_when_it_is_far() {
        let moving = block(0.0, 10.0);
        let partners = vec![
            partner("inst_body", "body.stl", 0.0, 10.0),
            partner("inst_far", "far.stl", 200.0, 210.0),
        ];
        let ask = PlacementAsk {
            faces: vec![FaceRef::new(
                ModelRef {
                    entry: "far.stl".into(),
                    builder: "$file".into(),
                },
                "plane_0",
            )],
            ..PlacementAsk::default()
        };
        let kept = within_reach(
            partners,
            &FixedRef::Instance {
                instance: "inst_body".into(),
            },
            &ask,
            &moving.mesh,
        );
        let ids: Vec<_> = kept.into_iter().filter_map(|p| p.instance).collect();
        assert_eq!(ids, vec!["inst_body".to_string(), "inst_far".to_string()]);
    }

    #[test]
    fn heavy_means_the_combined_triangle_count() {
        let moving = Mesh {
            vertices: vec![DVec3::ZERO],
            triangles: vec![[0, 0, 0]; HEAVY_MESH_TRIANGLES],
        };
        assert!(search_is_heavy(&moving, &[]));
        let small = Mesh {
            vertices: vec![DVec3::ZERO],
            triangles: vec![[0, 0, 0]; 12],
        };
        assert!(!search_is_heavy(&small, &[]));
    }

    #[test]
    fn a_long_slide_stays_within_the_sample_cap() {
        let mesh = crate::mates::test_meshes::cuboid(10.0, 10.0, 10.0);
        let motion = Motion {
            reference: Pose::IDENTITY,
            freedoms: vec![Freedom::Slide {
                direction: [1.0, 0.0, 0.0],
                range: Some([-40.0, 40.0]),
            }],
            play: Vec::new(),
        };
        let (poses, description) = coarse_poses(&motion, &mesh, 100.0);
        assert!(
            poses.len() <= SEARCH_SWEEP_CAP && poses.len() >= 2,
            "{} ({description})",
            poses.len()
        );
    }

    fn solid(mesh: Mesh) -> Arc<PartGeometry> {
        Arc::new(PartGeometry {
            mesh,
            features: vec![],
            signatures: vec![],
            face_names: vec![],
        })
    }

    fn seat() -> Candidate {
        Candidate {
            pose: Pose::IDENTITY,
            mates: vec![],
            free: vec![],
            score: 0.0,
            evidence: vec![],
            penetration: 0.0,
            contact_area: 0.0,
        }
    }

    #[test]
    fn heavy_family_collapse_respects_free_range_and_axis() {
        let mut a = seat();
        a.free = vec![Freedom::Slide {
            direction: [1.0, 0.0, 0.0],
            range: None,
        }];
        let mut b = a.clone();
        b.pose = Pose::new(DQuat::IDENTITY, DVec3::new(3.0, 0.0, 0.0));
        assert!(same_representative_family(&a, &b, DVec3::ZERO));

        let mut bounded_a = a.clone();
        bounded_a.free = vec![Freedom::Slide {
            direction: [1.0, 0.0, 0.0],
            range: Some([-2.0, 2.0]),
        }];
        let mut bounded_b = bounded_a.clone();
        bounded_b.pose = Pose::new(DQuat::IDENTITY, DVec3::new(1.0, 0.0, 0.0));
        assert!(!same_representative_family(
            &bounded_a,
            &bounded_b,
            DVec3::ZERO
        ));

        let mut different_range = b.clone();
        different_range.free = vec![Freedom::Slide {
            direction: [1.0, 0.0, 0.0],
            range: Some([-4.0, 5.0]),
        }];
        assert!(!same_representative_family(
            &a,
            &different_range,
            DVec3::ZERO
        ));

        let mut different_axis = b;
        different_axis.free = vec![Freedom::Slide {
            direction: [0.0, 1.0, 0.0],
            range: Some([-5.0, 5.0]),
        }];
        assert!(!same_representative_family(
            &a,
            &different_axis,
            DVec3::ZERO
        ));
    }

    #[test]
    fn a_bounded_check_rejects_overlap_and_accepts_a_gap() {
        let moving = crate::mates::test_meshes::cuboid(10.0, 10.0, 10.0);
        let control = SearchControl {
            cancelled: &|| false,
            progress: &|_| {},
        };
        // Shifted so the boxes cut through each other. The same pose puts
        // every vertex on the other surface, which is contact, not overlap.
        let overlapping = PartnerSetup {
            instance: None,
            path: "body.stl".into(),
            fingerprint: String::new(),
            geometry: solid(moving.clone()),
            pose: Pose::new(DQuat::IDENTITY, DVec3::new(2.0, 0.0, 0.0)),
        };
        let mut buried = vec![seat()];
        let judged = judge_heavy(
            &mut buried,
            "screw.stl",
            &moving,
            &moving,
            &[overlapping],
            &control,
        )
        .unwrap();
        assert!(
            judged[0].0.iter().any(|p| p.contains("overlaps")),
            "{:?}",
            judged[0].0
        );

        let clear = PartnerSetup {
            instance: None,
            path: "body.stl".into(),
            fingerprint: String::new(),
            geometry: solid(moving.clone()),
            pose: Pose::new(DQuat::IDENTITY, DVec3::new(100.0, 0.0, 0.0)),
        };
        let mut apart = vec![seat()];
        let judged = judge_heavy(
            &mut apart,
            "screw.stl",
            &moving,
            &moving,
            &[clear],
            &control,
        )
        .unwrap();
        assert!(judged[0].0.is_empty(), "{:?}", judged[0].0);
    }
}

/// A placement's status as plain data.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum StatusInfo {
    Ok,
    NeedsReview { reason: String },
    Dormant { reason: String },
}

impl From<&Status> for StatusInfo {
    fn from(s: &Status) -> Self {
        match s {
            Status::Ok => StatusInfo::Ok,
            Status::NeedsReview { reason } => StatusInfo::NeedsReview {
                reason: reason.clone(),
            },
            Status::Dormant { reason } => StatusInfo::Dormant {
                reason: reason.clone(),
            },
        }
    }
}

/// Whether `placement` is the same part as `fingerprint` (used by commands).
pub fn is_part(placement: &Placement, fingerprint: &str) -> bool {
    placement.part.fingerprint == fingerprint
}
