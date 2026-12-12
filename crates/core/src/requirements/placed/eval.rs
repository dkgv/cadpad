//! `placed_overlap` and `placed_clearance`: claims between placed instances,
//! measured in Rust on the meshes (`crate::mates::measure`), never by the
//! Python worker and never by BRep interference (which reads a false 0 on
//! STL shells).
//!
//! Each instance is posed from the reconciled placements' world poses. Both
//! sides may move: the relative position of two instances depends on the free
//! motion of every placement on the chain between them (see [`relative_sweep`]),
//! and the claim is judged over the product of those parameters (see `motion`
//! for the sampling density), or at the values its pins fix. Overlap fails on
//! depth beyond the comparator's length tolerance (0.01 mm by default), never
//! on volume. Open meshes cannot be judged (an open mesh has no inside, so
//! "no overlap" could be false): the job reports `cannot_verify`, never a
//! pass. So does a motion too large to check densely (the claim then asks
//! for a pin). For dense meshes a bounded sweep can confirm a failure by
//! finding an overlap above tolerance. Verifying one pinned pose is exact.
use super::motion::{MoverInput, Sample, Sweep, grid, motion_of, span_of};
use super::world::PlacementWorld;
use crate::mates::measure::{
    HEAVY_MESH_TRIANGLES, OverlapTracker, PreparedMesh, budgeted_overlap_depth, min_clearance,
    overlap_depth,
};
use crate::mates::types::Pose;
use crate::placements::Placement;
use crate::requirements::ir::{Arg, PartRef, Pin};
use crate::requirements::plan::{ClaimPlan, Plan};
use crate::requirements::worker_plan::{JobOutcome, MeasStatus, RawResults};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// Prefix of the reason of a job that could not be judged.
pub const CANNOT_VERIFY: &str = "cannot_verify";

/// Deepest overlap (mm) a claim tolerates when it names no tolerance.
pub const DEFAULT_OVERLAP_TOLERANCE_MM: f64 = 0.01;

fn error(reason: String) -> JobOutcome {
    JobOutcome {
        status: MeasStatus::Error,
        value: None,
        max: None,
        witness: None,
        reason: Some(reason),
        slow: Vec::new(),
        scene: None,
    }
}

/// The placed instance a reference means: the one it names, else the only
/// placed instance of its file.
pub fn instance_for<'a>(
    world: &'a PlacementWorld,
    reference: &PartRef,
) -> Result<&'a Placement, String> {
    let entry = &super::placement_key(&reference.model);
    let all = world.instances_of(entry);
    match &reference.instance {
        Some(id) => all
            .into_iter()
            .find(|p| &p.instance == id)
            .ok_or_else(|| format!("{id} is not a placed instance of {entry}")),
        None => match all.as_slice() {
            [one] => Ok(one),
            [] => Err(format!("{entry} is not placed")),
            _ => Err(format!(
                "{entry} is placed more than once; name an instance"
            )),
        },
    }
}

/// One side's geometry, posed.
pub struct Side {
    pub placement: Placement,
    pub prepared: PreparedMesh,
    pub mesh: crate::mates::types::Mesh,
    pub pose: Pose,
}

fn side(world: &PlacementWorld, reference: &PartRef) -> Result<Side, String> {
    let placement = instance_for(world, reference)?;
    if let Some(problem) = world.problem(placement) {
        return Err(problem);
    }
    let geometry = world.geometry(placement).ok_or_else(|| {
        format!(
            "the geometry of {} could not be read",
            placement.part.last_path
        )
    })?;
    let prepared =
        PreparedMesh::new(&geometry.mesh).map_err(|e| format!("{CANNOT_VERIFY}: {e}"))?;
    // An open mesh has no inside: say so before anything that would fail on it.
    if !prepared.is_closed() {
        return Err(format!(
            "{CANNOT_VERIFY}: {} ({}) is an open mesh (not a closed, orientable surface): it has no inside, so overlap and clearance cannot be judged",
            placement.instance, placement.part.last_path
        ));
    }
    let pose = world.pose(&placement.instance)?;
    Ok(Side {
        placement: placement.clone(),
        prepared,
        mesh: geometry.mesh.clone(),
        pose,
    })
}

fn ancestors(world: &PlacementWorld, instance: &str) -> BTreeSet<String> {
    let mut seen = BTreeSet::new();
    let mut queue = vec![instance.to_string()];
    while let Some(i) = queue.pop() {
        if !seen.insert(i.clone()) {
            continue;
        }
        if let Some(p) = world.find(&i) {
            queue.extend(p.partners().iter().map(|q| q.instance.clone()));
        }
    }
    seen
}

/// How a chain of placements carries poses when some of them move.
struct Chain<'a> {
    world: &'a PlacementWorld,
    /// Mover instance to its index in the grid's movers.
    active: BTreeMap<String, usize>,
    references: Vec<Pose>,
}

impl Chain<'_> {
    fn pose_of(
        &self,
        id: &str,
        deltas: &[Pose],
        memo: &mut BTreeMap<String, Pose>,
    ) -> Result<Pose, String> {
        if let Some(p) = memo.get(id) {
            return Ok(*p);
        }
        let placement = self
            .world
            .find(id)
            .ok_or_else(|| format!("{id} is not placed"))?;
        let current = self.world.pose(id)?;
        // What the partners' movement does to this placement: partners
        // carry their free axes with them.
        let mut carried: Option<Pose> = None;
        for q in placement.partners() {
            let moved = self.pose_of(&q.instance, deltas, memo)?;
            let was = self.world.pose(&q.instance)?;
            let c = moved.then_after(&was.inverse());
            match &carried {
                None => carried = Some(c),
                Some(first) => {
                    if !same_pose(first, &c) {
                        return Err(format!(
                            "{id} is mated to partners that move differently; its position over their free motion cannot be derived"
                        ));
                    }
                }
            }
        }
        let carried = carried.unwrap_or(Pose::IDENTITY);
        let pose = match self.active.get(id) {
            Some(&k) => carried.then_after(&deltas[k].then_after(&self.references[k])),
            None => carried.then_after(&current),
        };
        memo.insert(id.to_string(), pose);
        Ok(pose)
    }
}

fn same_pose(a: &Pose, b: &Pose) -> bool {
    let probe = [
        glam::DVec3::new(1.0, 0.0, 0.0),
        glam::DVec3::new(0.0, 1.0, 0.0),
        glam::DVec3::new(0.0, 0.0, 1.0),
        glam::DVec3::ZERO,
    ];
    probe
        .iter()
        .all(|p| (a.apply(*p) - b.apply(*p)).length() < 1e-6)
}

/// The positions of two placed instances over everything that can change how
/// they sit relative to each other: the free motion of every placement on the
/// chain between them (a placement they both depend on moves them together
/// and does not count). The first sample's `pose` is the first instance's,
/// `other` the second's.
pub fn relative_sweep(
    world: &PlacementWorld,
    sides: [&Side; 2],
    pins: &[Pin],
) -> Result<Sweep, String> {
    let (x, y) = (&sides[0].placement, &sides[1].placement);
    let (ax, ay) = (ancestors(world, &x.instance), ancestors(world, &y.instance));
    let mut movers: Vec<&Placement> = ax
        .symmetric_difference(&ay)
        .filter_map(|i| world.find(i))
        .filter(|p| matches!(p.anchor, crate::placements::Anchor::Mated { .. }))
        .collect();
    // Partners before dependents.
    movers.sort_by_key(|p| (ancestors(world, &p.instance).len(), p.instance.clone()));
    let mut geometries: Vec<Arc<crate::placements::PartGeometry>> = Vec::new();
    let mut motions = Vec::new();
    let mut ids = Vec::new();
    for p in movers {
        let Some(m) = motion_of(world, p)? else {
            continue;
        };
        // A part with only play is judged at its seat but still reported.
        if m.freedoms.is_empty() && m.play.is_empty() {
            continue;
        }
        geometries.push(
            world
                .geometry(p)
                .ok_or_else(|| format!("the geometry of {} could not be read", p.part.last_path))?,
        );
        motions.push(m);
        ids.push(p.instance.clone());
    }
    let inputs: Vec<MoverInput> = ids
        .iter()
        .zip(&motions)
        .zip(&geometries)
        .map(|((id, m), g)| {
            // A spin of one of the two parts changes nothing when that part
            // is symmetric about it, unless the other part rides on it.
            let side = sides.iter().position(|s| &s.placement.instance == id);
            let rides = side
                .is_some_and(|k| ancestors(world, &sides[1 - k].placement.instance).contains(id));
            MoverInput {
                instance: id.clone(),
                motion: m.clone(),
                mesh: &g.mesh,
                symmetry: side.filter(|_| !rides).map(|k| &sides[k].prepared),
            }
        })
        .collect();
    let span = span_of(&sides[0].mesh, &sides[1].mesh);
    let grid = grid(&inputs, span, pins)?;
    let chain = Chain {
        world,
        active: ids
            .iter()
            .cloned()
            .enumerate()
            .map(|(k, i)| (i, k))
            .collect(),
        references: motions.iter().map(|m| m.reference).collect(),
    };
    let mut samples = Vec::with_capacity(grid.positions());
    for (deltas, coordinates) in grid.combinations() {
        let mut memo = BTreeMap::new();
        samples.push(Sample {
            pose: chain.pose_of(&x.instance, &deltas, &mut memo)?,
            other: chain.pose_of(&y.instance, &deltas, &mut memo)?,
            coordinates,
        });
    }
    Ok(Sweep {
        samples,
        description: grid.description,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Check {
    Overlap,
    Clearance,
}

/// The worst of a sweep.
#[derive(Clone, Debug)]
pub struct Measured {
    /// Deepest overlap, or smallest distance (mm).
    pub value: f64,
    pub at: Sample,
    pub positions: usize,
    pub description: String,
}

const HEAVY_SWEEP_SAMPLE_BUDGET: usize = 32;

fn bounded_sweep_indices(sweep: &Sweep) -> Vec<usize> {
    let total = sweep.samples.len();
    if total <= HEAVY_SWEEP_SAMPLE_BUDGET {
        return (0..total).collect();
    }
    let mut indices: Vec<_> = (0..HEAVY_SWEEP_SAMPLE_BUDGET)
        .map(|i| i * (total - 1) / (HEAVY_SWEEP_SAMPLE_BUDGET - 1))
        .collect();
    // Keep both endpoints and include the reference when the grid has one.
    if let Some(reference) = sweep
        .samples
        .iter()
        .position(|s| s.coordinates.iter().all(|c| c.value.abs() <= 1e-12))
        && let Err(insert) = indices.binary_search(&reference)
    {
        let last = indices.len() - 1;
        indices[insert.min(last - 1)] = reference;
    }
    indices
}

/// Measure the two meshes at every sample of `sweep`.
pub fn measure(
    moving: &PreparedMesh,
    fixed: &PreparedMesh,
    sweep: &Sweep,
    check: Check,
) -> Result<Measured, String> {
    measure_until(moving, fixed, sweep, check, None)
}

/// Like [`measure`], stopping at the first position whose overlap depth
/// exceeds `stop_above` (enough to know a candidate is not valid).
pub fn measure_until(
    moving: &PreparedMesh,
    fixed: &PreparedMesh,
    sweep: &Sweep,
    check: Check,
    stop_above: Option<f64>,
) -> Result<Measured, String> {
    measure_interruptible(moving, fixed, sweep, check, stop_above, &|| false)
}

pub(crate) fn measure_interruptible(
    moving: &PreparedMesh,
    fixed: &PreparedMesh,
    sweep: &Sweep,
    check: Check,
    stop_above: Option<f64>,
    cancelled: &dyn Fn() -> bool,
) -> Result<Measured, String> {
    measure_impl(
        moving, fixed, sweep, check, stop_above, stop_above, cancelled,
    )
}

fn measure_impl(
    moving: &PreparedMesh,
    fixed: &PreparedMesh,
    sweep: &Sweep,
    check: Check,
    stop_above: Option<f64>,
    bounded_limit: Option<f64>,
    cancelled: &dyn Fn() -> bool,
) -> Result<Measured, String> {
    let mut worst: Option<(f64, &Sample)> = None;
    let heavy = check == Check::Overlap
        && moving
            .triangle_count()
            .saturating_add(fixed.triangle_count())
            >= HEAVY_MESH_TRIANGLES;
    // At one pose we can afford the exact non-caching probe. A motion sweep
    // over heavy meshes uses the bounded sampler; below tolerance its result
    // is inconclusive, never a pass.
    let bounded = if heavy && sweep.samples.len() > 1 {
        if !moving.is_closed() || !fixed.is_closed() {
            return Err(format!(
                "{CANNOT_VERIFY}: overlap requires two closed meshes"
            ));
        }
        Some(bounded_limit.ok_or_else(|| {
            format!("{CANNOT_VERIFY}: an exact overlap sweep on meshes this large requires a pinned pose")
        })?)
    } else {
        None
    };
    let sample_indices = if bounded.is_some() {
        bounded_sweep_indices(sweep)
    } else {
        (0..sweep.samples.len()).collect()
    };
    // Consecutive samples are close: the tracker reuses what earlier ones
    // proved and gives `overlap_depth` exactly. Open meshes have none and
    // get `overlap_depth`'s error.
    let mut tracker = match check {
        Check::Overlap if !heavy => OverlapTracker::new(moving, fixed),
        Check::Clearance => None,
        Check::Overlap => None,
    };
    let mut positions = 0;
    for index in &sample_indices {
        let s = &sweep.samples[*index];
        if cancelled() {
            return Err(super::candidates::SEARCH_CANCELLED.into());
        }
        positions += 1;
        let v = match check {
            Check::Overlap => match &mut tracker {
                Some(tracker) => match stop_above {
                    // Exact while the depth stays under the limit. The first
                    // pose past it stops without measuring how deep it is;
                    // that pose is already enough to reject the candidate.
                    Some(limit) => tracker.depth_up_to(&s.pose, &s.other, limit, cancelled),
                    None => tracker.depth(&s.pose, &s.other),
                },
                None => match bounded {
                    Some(limit) => {
                        budgeted_overlap_depth(moving, &s.pose, fixed, &s.other, limit, cancelled)
                    }
                    None => overlap_depth(moving, &s.pose, fixed, &s.other)
                        .map_err(|e| format!("{CANNOT_VERIFY}: {e}"))?,
                },
            },
            Check::Clearance => {
                min_clearance(moving, &s.pose, fixed, &s.other)
                    .map_err(|e| format!("{CANNOT_VERIFY}: {e}"))?
                    .distance
            }
        };
        let better = match (check, worst) {
            (_, None) => true,
            (Check::Overlap, Some((w, _))) => v > w,
            (Check::Clearance, Some((w, _))) => v < w,
        };
        if better {
            worst = Some((v, s));
        }
        if cancelled() {
            return Err(super::candidates::SEARCH_CANCELLED.into());
        }
        if bounded.is_some_and(|limit| v > limit) {
            // One sampled depth above the comparator tolerance proves the
            // claim fails; do not spend the remaining sweep budget.
            break;
        }
        if check == Check::Overlap && stop_above.is_some_and(|limit| v > limit) {
            break;
        }
    }
    let (value, at) = worst.ok_or_else(|| "no position to evaluate".to_string())?;
    if bounded.is_some_and(|limit| value <= limit) {
        return Err(format!(
            "{CANNOT_VERIFY}: bounded overlap sampling checked {positions} of {} positions and found no depth above the tolerance; a deeper overlap may have been missed",
            sweep.samples.len()
        ));
    }
    Ok(Measured {
        value,
        at: at.clone(),
        positions,
        description: if bounded.is_some() {
            format!(
                "{}; bounded sampling checked {positions} of {} positions (reported depth is a measured lower bound)",
                sweep.description,
                sweep.samples.len()
            )
        } else {
            sweep.description.clone()
        },
    })
}

fn tolerance_mm(claim: &ClaimPlan) -> f64 {
    use crate::requirements::ir::Comparator;
    match &claim.cmp {
        Comparator::Le { value } => value.quantity().internal_value(),
        _ => DEFAULT_OVERLAP_TOLERANCE_MM,
    }
}

/// Both posed sides of a placed claim and its worst position over their
/// free motion.
pub struct Worst {
    pub check: Check,
    pub sides: [Side; 2],
    pub measured: Measured,
}

/// Measure a `placed_overlap` / `placed_clearance` claim and keep what it
/// was measured on (for the evaluator's verdict and for replay).
pub fn worst_of(world: &PlacementWorld, claim: &ClaimPlan) -> Result<Worst, String> {
    let check = if claim.primitive == "placed_overlap" {
        Check::Overlap
    } else {
        Check::Clearance
    };
    let reference = |name: &str| match claim.args.get(name) {
        Some(Arg::Part(p)) => Ok(p),
        _ => Err(format!("{} needs the part {name:?}", claim.primitive)),
    };
    let (ra, rb) = (reference("a")?, reference("b")?);
    let sides = [side(world, ra)?, side(world, rb)?];
    let component = world.component_of(&sides[0].placement.instance);
    if !component.contains(&sides[1].placement.instance) {
        return Err(format!(
            "{} and {} are placed in separate assemblies",
            sides[0].placement.instance, sides[1].placement.instance
        ));
    }
    let swept = relative_sweep(world, [&sides[0], &sides[1]], &claim.pins)?;
    let measured = if check == Check::Overlap {
        measure_impl(
            &sides[0].prepared,
            &sides[1].prepared,
            &swept,
            check,
            None,
            Some(tolerance_mm(claim)),
            &|| false,
        )?
    } else {
        measure(&sides[0].prepared, &sides[1].prepared, &swept, check)?
    };
    Ok(Worst {
        check,
        sides,
        measured,
    })
}

fn evaluate_claim(world: &PlacementWorld, claim: &ClaimPlan) -> JobOutcome {
    let Worst {
        check,
        sides,
        measured,
    } = match worst_of(world, claim) {
        Ok(worst) => worst,
        Err(e) => return error(e),
    };
    let (m, f) = (&sides[0], &sides[1]);
    let who = format!(
        "{} ({}) against {} ({})",
        m.placement.instance,
        m.placement.part.last_path,
        f.placement.instance,
        f.placement.part.last_path
    );
    let reason = match check {
        Check::Overlap => {
            let tol = tolerance_mm(claim);
            let verdict = if measured.value > tol {
                format!("overlap {:.3} mm", measured.value)
            } else {
                format!(
                    "no overlap deeper than {tol} mm (deepest {:.3} mm)",
                    measured.value
                )
            };
            format!(
                "{who}: {verdict}, worst at {}; {}",
                measured.at.label(),
                measured.description
            )
        }
        Check::Clearance => format!(
            "{who}: smallest clearance {:.3} mm at {}; {}",
            measured.value,
            measured.at.label(),
            measured.description
        ),
    };
    JobOutcome {
        status: MeasStatus::Ok,
        value: Some(measured.value),
        max: None,
        witness: None,
        reason: Some(reason),
        slow: Vec::new(),
        scene: None,
    }
}

/// Answer every job of the plan's `placed_*` claims. Jobs of other claims
/// are left alone.
pub fn fill_placed_results(plan: &Plan, world: Option<&PlacementWorld>, raw: &mut RawResults) {
    for (ci, claim) in plan.claims.iter().enumerate() {
        if !super::is_placed_primitive(&claim.primitive) {
            continue;
        }
        for ji in 0..claim.jobs.len() {
            let outcome = match world {
                Some(world) => evaluate_claim(world, claim),
                None => error("the project has no placements to evaluate against".to_string()),
            };
            raw.jobs.insert((ci, ji), outcome);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mates::test_meshes::cuboid;
    use crate::mates::types::Mesh;
    use glam::{DQuat, DVec3};

    #[test]
    fn heavy_overlap_sweep_requires_a_witness_and_single_pose_stays_exact() {
        let cube = cuboid(2.0, 2.0, 2.0);
        let moving = PreparedMesh::new(&cube).unwrap();
        let mut heavy = Mesh::default();
        for i in 0..HEAVY_MESH_TRIANGLES.div_ceil(cube.triangles.len()) {
            let base = heavy.vertices.len() as u32;
            let offset = DVec3::new(4.0 * i as f64, 0.0, 0.0);
            heavy
                .vertices
                .extend(cube.vertices.iter().map(|v| *v + offset));
            heavy
                .triangles
                .extend(cube.triangles.iter().map(|t| t.map(|v| v + base)));
        }
        let fixed = PreparedMesh::new(&heavy).unwrap();
        let at = |x| Sample {
            pose: Pose::new(DQuat::IDENTITY, DVec3::new(x, 0.0, 0.0)),
            other: Pose::IDENTITY,
            coordinates: Vec::new(),
        };
        let mut sweep = Sweep {
            samples: (0..64).map(|i| at(-100.0 - i as f64)).collect(),
            description: String::new(),
        };
        let run = |sweep: &Sweep| {
            measure_impl(
                &moving,
                &fixed,
                sweep,
                Check::Overlap,
                None,
                Some(0.01),
                &|| false,
            )
        };
        let reason = run(&sweep).unwrap_err();
        assert!(
            reason.starts_with(CANNOT_VERIFY) && reason.contains("32 of 64"),
            "{reason}"
        );

        *sweep.samples.last_mut().unwrap() = at(0.5);
        let witness = run(&sweep).unwrap();
        assert_eq!(witness.positions, 32);
        assert!(witness.value > 0.01);
        assert_eq!(witness.at.pose.translation[0], 0.5);

        sweep.samples = vec![at(-100.0)];
        assert_eq!(run(&sweep).unwrap().value, 0.0);
    }
}
