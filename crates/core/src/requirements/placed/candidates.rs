//! Candidate placements between two models, or between a model and a posed
//! assembly: what the compiler attaches to `E_NEEDS_PLACEMENT`, what
//! `suggest_placements` returns and what `place_model` recomputes (it never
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
//!   representative pose.
//! * The facts that tell candidates apart are generated from the geometry
//!   (motion left free, what is seated against what, where), never named.
use super::eval::{Check, measure_until};
use super::motion::{Motion, mate_kind_name, span_of, sweep};
use super::world::PlacementWorld;
use crate::mates::compose::Posed;
use crate::mates::measure::{MeshScorer, PreparedMesh, surface_deviation_capped};
use crate::mates::solve::solve_mates_all;
use crate::mates::solve::{Model, SuggestOptions, suggest};
use crate::mates::types::{Candidate, Feature, Freedom, Mate, Mesh, Pose, Surface};
use crate::placements::assembly::{Fixed, MAX_OVERLAP, PlacedPartner};
use crate::placements::signature::{PartFrame, describe};
use crate::placements::{MateKind, PartGeometry, Placement, Status};
use crate::portable;
use crate::requirements::ir::{Claim, FaceRef, ModelRef, PlacementIntent};
use glam::DVec3;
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

/// Whether two candidates put the part in the same places: `c`'s pose is
/// reached from `k`'s by moving along `k`'s free motion (found by projecting
/// the centroids onto each slide and helix, and by search for a spin), and
/// then the two surfaces coincide.
fn same_family(prepared: &PreparedMesh, mesh: &Mesh, k: &Candidate, c: &Candidate) -> bool {
    use super::motion::{screw, spin};
    let centroid = crate::placements::signature::PartFrame::of(mesh).centroid;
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
    let deviation =
        |p: &Pose, cap: f64| surface_deviation_capped(prepared, p, prepared, &c.pose, cap);
    match spins.as_slice() {
        [] => deviation(&pose, EQUIVALENT_WITHIN_MM) <= EQUIVALENT_WITHIN_MM,
        [(p, u)] => {
            let at = |deg: f64| spin(*p, *u, deg.to_radians()).then_after(&pose);
            let mut best = (f64::INFINITY, 0.0);
            let mut deg = 0.0;
            while deg < 360.0 {
                let d = deviation(&at(deg), best.0);
                if d < best.0 {
                    best = (d, deg);
                }
                deg += 5.0;
            }
            let mut deg = best.1 - 5.0;
            while deg <= best.1 + 5.0 {
                best.0 = best.0.min(deviation(&at(deg), best.0));
                deg += 0.5;
            }
            best.0 <= EQUIVALENT_WITHIN_MM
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

type Cell = Arc<OnceLock<std::result::Result<Arc<Suggestion>, String>>>;

/// One cell per content key: concurrent callers with the same sides wait for
/// one computation instead of repeating it.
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
    cell_for(&key)
        .get_or_init(|| {
            compute(
                world,
                moving,
                resolved,
                ask,
                fingerprint,
                moving_geometry,
                partners,
            )
        })
        .clone()
}

/// `f(0..n)` collected in index order, run on a bounded set of scoped
/// threads that pull indices from a shared counter: each candidate's
/// work is independent, and the order of results never depends on timing.
fn par_map<T: Send>(n: usize, f: impl Fn(usize) -> T + Sync) -> Vec<T> {
    let workers = std::thread::available_parallelism()
        .map_or(1, |w| w.get())
        .min(n)
        .max(1);
    if workers == 1 {
        return (0..n).map(f).collect();
    }
    let next = std::sync::atomic::AtomicUsize::new(0);
    let slots: Vec<std::sync::Mutex<Option<T>>> =
        (0..n).map(|_| std::sync::Mutex::new(None)).collect();
    std::thread::scope(|s| {
        for _ in 0..workers {
            s.spawn(|| {
                loop {
                    let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if i >= n {
                        break;
                    }
                    let out = f(i);
                    *slots[i].lock().unwrap() = Some(out);
                }
            });
        }
    });
    slots
        .into_iter()
        .map(|m| m.into_inner().unwrap().expect("every index is filled"))
        .collect()
}

fn compute(
    _world: &PlacementWorld,
    moving: &ModelRef,
    resolved: FixedRef,
    ask: &PlacementAsk,
    fingerprint: String,
    moving_geometry: Arc<PartGeometry>,
    partners: Vec<PartnerSetup>,
) -> std::result::Result<Arc<Suggestion>, String> {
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
    let scorer = MeshScorer::default();
    let anchors = anchors_of(
        ask,
        moving,
        &moving_geometry,
        &partners,
        &merged.features,
        &merged.mesh,
    )?;
    let moving_centroid = PartFrame::of(&moving_geometry.mesh).centroid;
    let qualifies = |c: &Candidate| anchors.qualifies(c, moving_centroid);
    let raw = if ask.intent.is_any() {
        let mut raw = suggest(&moving_model, &fixed_model, &scorer, &options);
        if anchors.any() {
            raw.retain(|c| qualifies(c));
            // The user's faces mated directly, whatever the search ranked:
            // every kind of mate they can make, with each asked face of the
            // fixed side. With no moving face asked and nothing found by the
            // search (it proposes seats from the large faces, not a small
            // pocket's walls), every face of the moving part is tried
            // against the asked fixed faces, in id order.
            let movers: Vec<&str> = match &anchors.moving {
                Some(m) => vec![m.as_str()],
                None if raw.is_empty() && !anchors.fixed.is_empty() => moving_geometry
                    .features
                    .iter()
                    .map(|f| f.id.as_str())
                    .collect(),
                None => Vec::new(),
            };
            let mut direct = Vec::new();
            for m in movers {
                for f in &anchors.fixed {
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
                        if let Ok(found) = solve_mates_all(
                            &moving_model,
                            &fixed_model,
                            &[mate],
                            &scorer,
                            &options,
                            crate::placements::assembly::MAX_SOLUTIONS,
                        ) {
                            direct.extend(found);
                        }
                    }
                }
            }
            // Several fixed faces bound a region: a direct mate that puts
            // the part elsewhere is no answer to the ask.
            raw.extend(direct.into_iter().filter(|c| qualifies(c)));
            if raw.is_empty() {
                return Err(anchors.nothing_found(&moving.entry));
            }
        }
        raw
    } else {
        // An intent takes one fixed face: the first asked. The other asked
        // faces still qualify its results (`Anchors::qualifies`).
        let mut found = super::intent::intent_candidates(
            ask.intent,
            &moving_model,
            &fixed_model,
            anchors.moving.as_deref(),
            anchors.fixed.first().map(String::as_str),
            &scorer,
            &options,
        )?;
        if anchors.fixed.len() > 1 {
            found.retain(|c| qualifies(c));
            if found.is_empty() {
                return Err(anchors.nothing_found(&moving.entry));
            }
        }
        found
    };
    let _ = Posed {
        prefix: "",
        mesh: &merged.mesh,
        features: &[],
        pose: Pose::IDENTITY,
    };

    let moving_prepared = PreparedMesh::new(&moving_geometry.mesh).map_err(|e| {
        format!(
            "{CANNOT_VERIFY_PREFIX}: {} is not a usable mesh: {e}",
            moving.entry
        )
    })?;
    let fixed_prepared = PreparedMesh::new(&merged.mesh)
        .map_err(|e| format!("{CANNOT_VERIFY_PREFIX}: the fixed side is not a usable mesh: {e}"))?;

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
        // A slide with no range is no freedom.
        c.free.retain(|f| match f {
            Freedom::Slide {
                range: Some([lo, hi]),
                ..
            } => (hi - lo).abs() > 1e-6,
            _ => true,
        });
        let twin = kept.iter().any(|k| {
            kinds(k) == kinds(&c) && same_family(&moving_prepared, &moving_geometry.mesh, k, &c)
        });
        if twin {
            collapsed += 1;
        } else {
            kept.push(c);
        }
    }

    let closed = moving_prepared.is_closed() && fixed_prepared.is_closed();
    // Each candidate's motion to sweep: a part held in a pocket has play,
    // judged at its centred seat (shown with the candidate's freedoms).
    let motions: Vec<Motion> = par_map(kept.len(), |i| {
        let c = &kept[i];
        let mut motion = Motion {
            reference: c.pose,
            freedoms: c.free.clone(),
            play: Vec::new(),
        };
        if closed {
            super::motion::hold_play(
                &mut motion,
                &moving_geometry.mesh,
                &moving_prepared,
                &fixed_prepared,
                MAX_OVERLAP,
            );
        }
        motion
    });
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
    let judged: Vec<(Vec<String>, String)> = par_map(kept.len(), |i| {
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
                Some(&moving_prepared),
                span,
                &[],
            ) {
                Ok(s) => match measure_until(
                    &moving_prepared,
                    &fixed_prepared,
                    &s,
                    Check::Overlap,
                    Some(MAX_OVERLAP),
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
    /// posed centroid lies in the axis-aligned box of those faces' triangles
    /// (plus `REGION_TOLERANCE_MM`). A single face constrains only the mate.
    fn qualifies(&self, c: &Candidate, moving_centroid: DVec3) -> bool {
        if !self.used_by(&c.mates) {
            return false;
        }
        match &self.region {
            Some([lo, hi]) => {
                let p = c.pose.apply(moving_centroid);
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
            "no placement of {moving} uses {}{region} (they cannot be mated, or every way overlaps); check the faces with describe_model_faces",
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
        let g = world.source().geometry(&key, fp)?;
        Some((
            crate::placements::signature::PartFrame::of(&g.mesh).diagonal,
            fp.clone(),
        ))
    };
    let (sa, sb) = (size(a)?, size(b)?);
    let a_smaller = sa.0 < sb.0 || (sa.0 == sb.0 && sa.1 <= sb.1);
    Some(if a_smaller { (a, b) } else { (b, a) })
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
