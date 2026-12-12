//! Check several relationships against one snapshot of a placed assembly.
use super::{intent::plane, world::PlacementWorld};
use crate::mates::{
    measure::{PreparedMesh, min_clearance, overlap_depth},
    types::{Hand, Pose},
};
use crate::placements::{MateKind, PartGeometry, Placement};
use crate::{Core, Error, Result};
use glam::DVec3;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::{cell::OnceCell, collections::BTreeMap, sync::Arc};

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InspectAssemblyPoseArgs {
    pub workspace_id: String,
    /// One to sixteen checks, all on the same connected assembly of placed instances.
    pub checks: Vec<PoseCheck>,
}

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum PoseCheck {
    NoOverlap {
        instances: [String; 2],
        /// Maximum penetration depth in mm. Defaults to the placement tolerance.
        max_depth_mm: Option<f64>,
    },
    Clearance {
        instances: [String; 2],
        min_clearance_mm: f64,
    },
    BetweenPlanes {
        moving_instance: String,
        fixed_instance: String,
        /// Two distinct, inward-facing parallel fitted planes of the fixed instance.
        /// The check uses their infinite planes and does not check the face footprints.
        fixed_faces: [String; 2],
        /// Inspect all vertices of this fitted feature, or of the whole moving mesh if omitted.
        moving_face: Option<String>,
        /// Allowed excursion past a plane, in mm. Defaults to the placement tolerance.
        tolerance_mm: Option<f64>,
    },
    /// Report evidence from a directly mated pair of fitted thread features.
    /// The result is informational and does not verify physical engagement.
    ThreadEvidence { instances: [String; 2] },
}

impl PoseCheck {
    fn instances(&self) -> [&str; 2] {
        match self {
            Self::NoOverlap { instances, .. }
            | Self::Clearance { instances, .. }
            | Self::ThreadEvidence { instances } => [&instances[0], &instances[1]],
            Self::BetweenPlanes {
                moving_instance,
                fixed_instance,
                ..
            } => [moving_instance, fixed_instance],
        }
    }

    fn tolerance(&self) -> Option<f64> {
        match self {
            Self::NoOverlap { max_depth_mm, .. } => *max_depth_mm,
            Self::Clearance {
                min_clearance_mm, ..
            } => Some(*min_clearance_mm),
            Self::BetweenPlanes { tolerance_mm, .. } => *tolerance_mm,
            Self::ThreadEvidence { .. } => None,
        }
    }
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct AssemblyPoseReply {
    pub pose_scope: &'static str,
    /// Each check below uses these world transforms, at the assembly's stored reference pose.
    pub instances: BTreeMap<String, AssemblyInstance>,
    /// Results are in request order. The combined verdict covers only the requested checks.
    pub verdict: Verdict,
    pub checks: Vec<PoseCheckResult>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct AssemblyInstance {
    pub model: String,
    pub mesh_fingerprint: String,
    pub pose: Pose,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Pass,
    Fail,
    Inconclusive,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct PoseCheckResult {
    pub check: PoseCheck,
    pub verdict: Verdict,
    pub measurement: Option<PoseMeasurement>,
    pub reason: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PoseMeasurement {
    Penetration {
        depth_mm: f64,
        limit_mm: f64,
    },
    Clearance {
        distance_mm: f64,
        minimum_mm: f64,
    },
    PlaneMargins {
        /// Minimum inward distance of the selected vertices from each plane.
        margins_mm: [f64; 2],
        separation_mm: f64,
    },
    ThreadEvidence {
        mates: Vec<ThreadMateEvidence>,
    },
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ThreadMateEvidence {
    pub instances: [String; 2],
    pub faces: [String; 2],
    pub leads_mm: [Option<f64>; 2],
    pub hands: [Option<Hand>; 2],
}

struct PartAtPose<'a> {
    placement: &'a Placement,
    geometry: Arc<PartGeometry>,
    pose: Pose,
    prepared: OnceCell<std::result::Result<PreparedMesh, String>>,
}

impl PartAtPose<'_> {
    fn prepared(&self) -> std::result::Result<&PreparedMesh, String> {
        self.prepared
            .get_or_init(|| PreparedMesh::new(&self.geometry.mesh).map_err(|e| e.to_string()))
            .as_ref()
            .map_err(Clone::clone)
    }
}

fn invalid(message: impl Into<String>) -> Error {
    Error::domain("INVALID_PLACEMENT", message)
}

impl Core {
    pub async fn inspect_assembly_pose(
        &self,
        actor: &str,
        args: InspectAssemblyPoseArgs,
    ) -> Result<AssemblyPoseReply> {
        self.ensure_actor_active(actor)?;
        if !(1..=16).contains(&args.checks.len()) {
            return Err(invalid("Supply one to sixteen checks"));
        }
        let world = self.placement_world_of(&args.workspace_id).await?;
        let signal = self.actor_signal(actor);
        tokio::task::spawn_blocking(move || evaluate(&world, args.checks, &|| *signal.borrow()))
            .await
            .map_err(|e| Error::domain("RUN_INTERRUPTED", e.to_string()))?
    }
}

/// Informational evidence for a draft, using the same connected reference
/// pose and thread inspection as the explicit tool.
pub(in crate::requirements) fn has_thread_evidence(
    world: &PlacementWorld,
    screw: &crate::requirements::ir::PartRef,
    threaded_part: &crate::requirements::ir::PartRef,
) -> bool {
    let (Ok(screw), Ok(threaded_part)) = (
        super::eval::instance_for(world, screw),
        super::eval::instance_for(world, threaded_part),
    ) else {
        return false;
    };
    evaluate(
        world,
        vec![PoseCheck::ThreadEvidence {
            instances: [screw.instance.clone(), threaded_part.instance.clone()],
        }],
        &|| false,
    )
    .ok()
    .is_some_and(|reply| reply.checks.iter().any(|result| {
        matches!(&result.measurement, Some(PoseMeasurement::ThreadEvidence { mates }) if !mates.is_empty())
    }))
}

pub(super) fn evaluate(
    world: &PlacementWorld,
    checks: Vec<PoseCheck>,
    cancelled: &dyn Fn() -> bool,
) -> Result<AssemblyPoseReply> {
    let component = world.component_of(checks[0].instances()[0]);
    let mut parts = BTreeMap::new();
    for check in &checks {
        let [a, b] = check.instances();
        if a == b || check.tolerance().is_some_and(|t| !t.is_finite() || t < 0.0) {
            return Err(invalid(
                "Each check needs distinct instances and a finite nonnegative tolerance",
            ));
        }
        for id in [a, b] {
            if parts.contains_key(id) {
                continue;
            }
            if cancelled() {
                return Err(Error::domain("CANCELLED", "Assembly pose check cancelled"));
            }
            let placement = world
                .find(id)
                .ok_or_else(|| invalid(format!("{id} is not placed")))?;
            if !component.contains(id) {
                return Err(invalid(format!(
                    "{id} belongs to a different placement assembly"
                )));
            }
            if let Some(reason) = world.problem(placement) {
                return Err(invalid(reason));
            }
            let pose = world.pose(id).map_err(invalid)?;
            let geometry = world
                .geometry(placement)
                .ok_or_else(|| invalid(format!("Could not read the mesh of {id}")))?;
            parts.insert(
                id.to_owned(),
                PartAtPose {
                    placement,
                    geometry,
                    pose,
                    prepared: OnceCell::new(),
                },
            );
        }
    }
    let mut results = Vec::with_capacity(checks.len());
    let mut verdict = Verdict::Pass;
    for check in checks {
        if cancelled() {
            return Err(Error::domain("CANCELLED", "Assembly pose check cancelled"));
        }
        let [a, b] = check.instances();
        let result = measure(&check, &parts[a], &parts[b]);
        let (check_verdict, measurement, reason) = match result {
            Ok((v, m, reason)) => (v, Some(m), reason.map(str::to_owned)),
            Err(reason) => (Verdict::Inconclusive, None, Some(reason)),
        };
        if check_verdict == Verdict::Fail || verdict == Verdict::Pass {
            verdict = check_verdict;
        }
        results.push(PoseCheckResult {
            check,
            verdict: check_verdict,
            measurement,
            reason,
        });
    }
    let instances = parts
        .into_iter()
        .map(|(id, part)| {
            let placed = &part.placement.part;
            (
                id,
                AssemblyInstance {
                    model: placed.last_path.clone(),
                    mesh_fingerprint: placed.fingerprint.clone(),
                    pose: part.pose,
                },
            )
        })
        .collect();
    Ok(AssemblyPoseReply {
        pose_scope: "stored_reference_pose",
        instances,
        verdict,
        checks: results,
    })
}

fn measure(
    check: &PoseCheck,
    a: &PartAtPose<'_>,
    b: &PartAtPose<'_>,
) -> std::result::Result<(Verdict, PoseMeasurement, Option<&'static str>), String> {
    let (passes, measurement) = match check {
        PoseCheck::NoOverlap { max_depth_mm, .. } => {
            let limit_mm = max_depth_mm.unwrap_or(crate::placements::assembly::MAX_OVERLAP);
            let depth_mm = overlap_depth(a.prepared()?, &a.pose, b.prepared()?, &b.pose)
                .map_err(|e| e.to_string())?;
            (
                depth_mm <= limit_mm,
                PoseMeasurement::Penetration { depth_mm, limit_mm },
            )
        }
        PoseCheck::Clearance {
            min_clearance_mm, ..
        } => {
            let distance_mm = min_clearance(a.prepared()?, &a.pose, b.prepared()?, &b.pose)
                .map_err(|e| e.to_string())?
                .distance;
            (
                distance_mm >= *min_clearance_mm,
                PoseMeasurement::Clearance {
                    distance_mm,
                    minimum_mm: *min_clearance_mm,
                },
            )
        }
        PoseCheck::BetweenPlanes {
            fixed_faces,
            moving_face,
            tolerance_mm,
            ..
        } => {
            let tol = tolerance_mm.unwrap_or(crate::placements::assembly::MAX_OVERLAP);
            let (margins_mm, separation_mm) =
                plane_margins(a, b, fixed_faces, moving_face.as_deref())?;
            (
                margins_mm.iter().all(|margin| *margin >= -tol),
                PoseMeasurement::PlaneMargins {
                    margins_mm,
                    separation_mm,
                },
            )
        }
        PoseCheck::ThreadEvidence { .. } => {
            let mates = thread_mates(a, b)
                .chain(thread_mates(b, a))
                .collect::<Vec<_>>();
            let reason = if mates.is_empty() {
                "No direct concentric mate between fitted thread features was recorded for these instances."
            } else {
                "The stored mate links fitted thread features. This evidence does not establish engagement, thread phase or travel."
            };
            return Ok((
                Verdict::Inconclusive,
                PoseMeasurement::ThreadEvidence { mates },
                Some(reason),
            ));
        }
    };
    Ok((
        if passes { Verdict::Pass } else { Verdict::Fail },
        measurement,
        None,
    ))
}

fn plane_margins(
    moving: &PartAtPose<'_>,
    fixed: &PartAtPose<'_>,
    faces: &[String; 2],
    moving_face: Option<&str>,
) -> std::result::Result<([f64; 2], f64), String> {
    let resolve = |id: &str| {
        fixed
            .geometry
            .index_of(id)
            .and_then(|i| plane(&fixed.geometry.features[i]))
            .ok_or_else(|| format!("{id} is not a fitted plane of {}", fixed.placement.instance))
    };
    let (pa, na) = resolve(&faces[0])?;
    let (pb, nb) = resolve(&faces[1])?;
    let separation = (pb - pa).dot(na);
    if na.dot(nb) > -0.99999 || separation <= 1e-6 {
        return Err("The fixed faces must be distinct parallel planes facing inward".into());
    }
    let relative = fixed.pose.inverse().then_after(&moving.pose);
    let mut margins = [f64::INFINITY; 2];
    let mut include = |vertex: DVec3| {
        let point = relative.apply(vertex);
        margins[0] = margins[0].min((point - pa).dot(na));
        margins[1] = margins[1].min((point - pb).dot(nb));
    };
    if let Some(face) = moving_face {
        let i = moving.geometry.index_of(face).ok_or_else(|| {
            format!(
                "{face} is not a fitted face of {}",
                moving.placement.instance
            )
        })?;
        for &triangle in &moving.geometry.features[i].triangles {
            for vertex in moving.geometry.mesh.corners(triangle as usize) {
                include(vertex);
            }
        }
    } else {
        for &vertex in &moving.geometry.mesh.vertices {
            include(vertex);
        }
    }
    if !margins.iter().all(|m| m.is_finite()) {
        return Err("The selected moving geometry has no vertices".into());
    }
    Ok((margins, separation))
}

fn thread_mates<'a>(
    a: &'a PartAtPose<'_>,
    b: &'a PartAtPose<'_>,
) -> impl Iterator<Item = ThreadMateEvidence> + 'a {
    a.placement
        .partners()
        .iter()
        .filter(|partner| partner.instance == b.placement.instance)
        .flat_map(|partner| &partner.mates)
        .filter_map(|mate| {
            if mate.kind != MateKind::Concentric {
                return None;
            }
            let thread_a = mate.moving.signature.thread?;
            let thread_b = mate.fixed.signature.thread?;
            Some(ThreadMateEvidence {
                instances: [a.placement.instance.clone(), b.placement.instance.clone()],
                faces: [mate.moving.id.clone(), mate.fixed.id.clone()],
                leads_mm: [thread_a.pitch, thread_b.pitch],
                hands: [thread_a.hand, thread_b.hand],
            })
        })
}
