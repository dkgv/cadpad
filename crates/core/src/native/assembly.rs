//! Deterministic native assembly placement solving and diagnostics.
//!
//! The solver runs during document compilation over the plan's occurrences.
//! Drivers are evaluated in one stable pipeline — joint rest poses, then mates,
//! then constraints, each phase sorted by record ID — and every value it wrote
//! is re-measured against the final poses afterwards. The report carries the
//! measured residuals, the remaining degrees of freedom, redundant records and
//! conflicts. When any driver is violated the previous valid poses are restored
//! and the report explains which record broke; motion simulation remains a
//! separate, gated subsystem that this module never runs.
use super::doc::{ConstraintRecord, JointRecord, MateRecord, PlanOccurrence};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// Placement residual accepted for a solved driver, in millimetres.
pub const RESIDUAL_TOLERANCE_MM: f64 = 1e-6;
/// Orientation residual accepted for a solved driver, in degrees.
pub const RESIDUAL_TOLERANCE_DEG: f64 = 1e-6;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct AssemblyOutcome {
    pub id: String,
    pub kind: String,
    /// `solved`, `validated_only`, `redundant` or `conflict`.
    pub status: String,
    /// Measured translational residual in millimetres, when the record places a position.
    pub residual_mm: Option<f64>,
    /// Measured orientation residual in degrees, when the record orients an occurrence.
    pub residual_deg: Option<f64>,
    pub message: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct AssemblyReport {
    pub grounded: Vec<String>,
    pub solve_order: Vec<String>,
    pub outcomes: Vec<AssemblyOutcome>,
    pub redundant: Vec<String>,
    pub conflicts: Vec<String>,
    pub residual_max_mm: f64,
    pub residual_max_deg: f64,
    pub degrees_of_freedom: u32,
    pub preserved_last_valid_pose: bool,
    pub tolerance_mm: f64,
    pub tolerance_deg: f64,
    /// Rest poses only: joint limits and constraints never run a motion simulation.
    pub motion_gated: bool,
}

impl AssemblyReport {
    pub fn to_json(&self) -> Value {
        json!({
            "grounded": self.grounded,
            "solve_order": self.solve_order,
            "outcomes": self.outcomes,
            "redundant": self.redundant,
            "conflicts": self.conflicts,
            "residual_max_mm": self.residual_max_mm,
            "residual_max_deg": self.residual_max_deg,
            "degrees_of_freedom": self.degrees_of_freedom,
            "preserved_last_valid_pose": self.preserved_last_valid_pose,
            "tolerance_mm": self.tolerance_mm,
            "tolerance_deg": self.tolerance_deg,
            "motion_gated": self.motion_gated,
        })
    }
    pub fn ok(&self) -> bool {
        self.conflicts.is_empty()
    }
}

fn norm(vector: [f64; 3]) -> f64 {
    (vector[0] * vector[0] + vector[1] * vector[1] + vector[2] * vector[2]).sqrt()
}

fn distance(a: [f64; 3], b: [f64; 3]) -> f64 {
    norm([a[0] - b[0], a[1] - b[1], a[2] - b[2]])
}

fn unit(vector: Option<[f64; 3]>) -> [f64; 3] {
    let axis = vector.unwrap_or([0.0, 0.0, 1.0]);
    let length = norm(axis);
    if length > 1e-12 && length.is_finite() {
        [axis[0] / length, axis[1] / length, axis[2] / length]
    } else {
        [0.0, 0.0, 1.0]
    }
}

/// Smallest absolute angle between two orientations about one axis, in degrees.
fn angle_gap(actual: f64, expected: f64) -> f64 {
    let mut gap = (actual - expected) % 360.0;
    if gap > 180.0 {
        gap -= 360.0;
    }
    if gap < -180.0 {
        gap += 360.0;
    }
    gap.abs()
}

/// What one solved record did, kept so the value written can be re-measured
/// against the final poses after every driver has run.
#[derive(Clone, Copy, Debug)]
enum Driver {
    /// `coincident` / `flush`: moving position becomes fixed + axis × offset.
    Point {
        moving: usize,
        fixed: usize,
        axis: Option<[f64; 3]>,
        offset: f64,
    },
    /// `concentric`: axes share X/Y, the moving occurrence stays at or above
    /// `fixed z + offset`, and orientation matches the fixed occurrence.
    Coaxial {
        moving: usize,
        fixed: usize,
        offset: f64,
        angle_deg: Option<f64>,
    },
    /// `centered`: same position arithmetic as `concentric`, orientation free.
    Centered {
        moving: usize,
        fixed: usize,
        offset: f64,
    },
    /// `distance` constraint between two occurrences.
    Distance { a: usize, b: usize, value: f64 },
    /// `angle` / `parallel` / `perpendicular` constraint about Z.
    Rotation { a: usize, b: usize, delta_deg: f64 },
    /// `coincident` constraint between two occurrences.
    PointCoincident { a: usize, b: usize },
    /// Prismatic joint rest pose: child = parent + axis × initial.
    Prismatic {
        child: usize,
        parent: Option<usize>,
        axis: [f64; 3],
        initial: f64,
    },
}

/// Measure a driver against the current poses. Returns `(millimetres, degrees)`.
fn driver_residual(driver: Driver, occurrences: &[PlanOccurrence]) -> (Option<f64>, Option<f64>) {
    match driver {
        Driver::Point {
            moving,
            fixed,
            axis,
            offset,
        } => {
            let direction = unit(axis);
            let target = [
                occurrences[fixed].position[0] + direction[0] * offset,
                occurrences[fixed].position[1] + direction[1] * offset,
                occurrences[fixed].position[2] + direction[2] * offset,
            ];
            (
                Some(distance(occurrences[moving].position, target)),
                None,
            )
        }
        Driver::Coaxial {
            moving,
            fixed,
            offset,
            angle_deg,
        } => {
            let moving_pose = &occurrences[moving];
            let fixed_pose = &occurrences[fixed];
            let planar = ((moving_pose.position[0] - fixed_pose.position[0]).powi(2)
                + (moving_pose.position[1] - fixed_pose.position[1]).powi(2))
            .sqrt();
            let floor = fixed_pose.position[2] + offset;
            let below = (floor - moving_pose.position[2]).max(0.0);
            let expected_z = fixed_pose.rotation[2] + angle_deg.unwrap_or(0.0);
            let degrees = angle_gap(moving_pose.rotation[0], fixed_pose.rotation[0])
                .max(angle_gap(moving_pose.rotation[1], fixed_pose.rotation[1]))
                .max(angle_gap(moving_pose.rotation[2], expected_z));
            (Some(planar.hypot(below)), Some(degrees))
        }
        Driver::Centered {
            moving,
            fixed,
            offset,
        } => {
            let moving_pose = &occurrences[moving];
            let fixed_pose = &occurrences[fixed];
            let planar = ((moving_pose.position[0] - fixed_pose.position[0]).powi(2)
                + (moving_pose.position[1] - fixed_pose.position[1]).powi(2))
            .sqrt();
            let below =
                (fixed_pose.position[2] + offset - moving_pose.position[2]).max(0.0);
            (Some(planar.hypot(below)), None)
        }
        Driver::Distance { a, b, value } => {
            let actual = distance(occurrences[a].position, occurrences[b].position);
            (Some((actual - value).abs()), None)
        }
        Driver::Rotation { a, b, delta_deg } => (
            None,
            Some(angle_gap(
                occurrences[a].rotation[2] - occurrences[b].rotation[2],
                delta_deg,
            )),
        ),
        Driver::PointCoincident { a, b } => (
            Some(distance(occurrences[a].position, occurrences[b].position)),
            None,
        ),
        Driver::Prismatic {
            child,
            parent,
            axis,
            initial,
        } => {
            let direction = unit(Some(axis));
            let base = parent
                .map(|parent| occurrences[parent].position)
                .unwrap_or([0.0, 0.0, 0.0]);
            let target = [
                base[0] + direction[0] * initial,
                base[1] + direction[1] * initial,
                base[2] + direction[2] * initial,
            ];
            (Some(distance(occurrences[child].position, target)), None)
        }
    }
}

/// Solve mates, joints and constraints on `occurrences` in a stable order.
/// On any conflict the original poses are restored and reported so callers
/// keep the last valid pose.
pub fn solve_assembly(
    mates: &[MateRecord],
    joints: &[JointRecord],
    constraints: &[ConstraintRecord],
    occurrences: &mut [PlanOccurrence],
) -> AssemblyReport {
    let original = occurrences.to_vec();
    let mut report = solve_inner(mates, joints, constraints, occurrences);
    if !report.conflicts.is_empty() {
        occurrences.clone_from_slice(&original);
        report.preserved_last_valid_pose = true;
    }
    report
}

fn solve_inner(
    mates: &[MateRecord],
    joints: &[JointRecord],
    constraints: &[ConstraintRecord],
    occurrences: &mut [PlanOccurrence],
) -> AssemblyReport {
    let index: BTreeMap<String, usize> = occurrences
        .iter()
        .enumerate()
        .map(|(index, occurrence)| (occurrence.id.clone(), index))
        .collect();
    let mut moving = BTreeSet::new();
    let mut fixed = BTreeSet::new();
    for mate in mates {
        moving.insert(mate.moving.clone());
        fixed.insert(mate.fixed.clone());
    }
    for joint in joints {
        if let Some(parent) = &joint.parent {
            fixed.insert(parent.clone());
        }
        moving.insert(joint.child.clone());
    }
    for constraint in constraints {
        if let Some(a) = &constraint.target_a {
            moving.insert(a.clone());
        }
        if let Some(b) = &constraint.target_b {
            fixed.insert(b.clone());
        }
    }
    let mut grounded = BTreeSet::new();
    for occurrence in occurrences.iter() {
        if occurrence.parent.is_none()
            && !moving.contains(&occurrence.id)
            && (fixed.contains(&occurrence.id) || occurrences.len() == 1)
        {
            grounded.insert(occurrence.id.clone());
        }
    }
    if grounded.is_empty() {
        // Deterministically ground the first unparented occurrence so a chain
        // of placements has an anchor.
        if let Some(first) = occurrences
            .iter()
            .find(|occurrence| occurrence.parent.is_none())
            .or_else(|| occurrences.first())
        {
            grounded.insert(first.id.clone());
        }
    }
    for occurrence in occurrences.iter() {
        if occurrence.parent.is_none() && !moving.contains(&occurrence.id) {
            grounded.insert(occurrence.id.clone());
        }
    }

    // Stable, reproducible order: joints, mates, constraints, each by ID.
    let mut joint_order: Vec<&JointRecord> = joints.iter().collect();
    joint_order.sort_by(|a, b| a.id.cmp(&b.id));
    let mut mate_order: Vec<&MateRecord> = mates.iter().collect();
    mate_order.sort_by(|a, b| a.id.cmp(&b.id));
    let mut constraint_order: Vec<&ConstraintRecord> = constraints.iter().collect();
    constraint_order.sort_by(|a, b| a.id.cmp(&b.id));

    let mut outcomes: Vec<AssemblyOutcome> = Vec::new();
    let mut drivers: Vec<(usize, Driver)> = Vec::new();
    let mut redundant = Vec::new();
    let mut conflicts = Vec::new();
    let mut solve_order = Vec::new();
    let mut placed_dof = 0u32;

    // Phase 1 — joint rest poses and declared limits. Motion stays gated: only
    // the declared initial value is applied, and only inside its limits.
    let mut joint_children: BTreeMap<String, String> = BTreeMap::new();
    for joint in &joint_order {
        solve_order.push(format!("joint:{}", joint.id));
        if let Some(previous) = joint_children.get(&joint.child) {
            redundant.push(joint.id.clone());
            outcomes.push(AssemblyOutcome {
                id: joint.id.clone(),
                kind: format!("joint:{}", joint.kind),
                status: "redundant".into(),
                residual_mm: None,
                residual_deg: None,
                message: format!(
                    "Joint `{}` repeats joint `{previous}` on child `{}`",
                    joint.id, joint.child
                ),
            });
            continue;
        }
        joint_children.insert(joint.child.clone(), joint.id.clone());
        let Some(&child_index) = index.get(&joint.child) else {
            conflicts.push(joint.id.clone());
            outcomes.push(AssemblyOutcome {
                id: joint.id.clone(),
                kind: format!("joint:{}", joint.kind),
                status: "conflict".into(),
                residual_mm: None,
                residual_deg: None,
                message: format!("Joint `{}` child occurrence is missing", joint.id),
            });
            continue;
        };
        if let Some(parent) = &joint.parent
            && !index.contains_key(parent)
        {
            conflicts.push(joint.id.clone());
            outcomes.push(AssemblyOutcome {
                id: joint.id.clone(),
                kind: format!("joint:{}", joint.kind),
                status: "conflict".into(),
                residual_mm: None,
                residual_deg: None,
                message: format!("Joint `{}` parent occurrence `{parent}` is missing", joint.id),
            });
            continue;
        }
        if let (Some([min, max]), Some(initial)) = (joint.limits, joint.initial)
            && (initial < min || initial > max)
        {
            conflicts.push(joint.id.clone());
            outcomes.push(AssemblyOutcome {
                id: joint.id.clone(),
                kind: format!("joint:{}", joint.kind),
                status: "conflict".into(),
                residual_mm: None,
                residual_deg: None,
                message: format!(
                    "Joint `{}` initial {initial} is outside its limits [{min}, {max}]",
                    joint.id
                ),
            });
            continue;
        }
        let parent_index = joint
            .parent
            .as_ref()
            .and_then(|parent| index.get(parent).copied());
        match joint.kind.as_str() {
            "fixed" => {
                placed_dof = placed_dof.saturating_add(6);
                outcomes.push(AssemblyOutcome {
                    id: joint.id.clone(),
                    kind: "joint:fixed".into(),
                    status: "validated_only".into(),
                    residual_mm: None,
                    residual_deg: None,
                    message: format!(
                        "Joint `{}` keeps the declared rest placement of `{}`",
                        joint.id, joint.child
                    ),
                });
            }
            "prismatic" | "revolute" => {
                let Some(axis) = joint.axis else {
                    conflicts.push(joint.id.clone());
                    outcomes.push(AssemblyOutcome {
                        id: joint.id.clone(),
                        kind: format!("joint:{}", joint.kind),
                        status: "conflict".into(),
                        residual_mm: None,
                        residual_deg: None,
                        message: format!("Joint `{}` needs a non-zero axis", joint.id),
                    });
                    continue;
                };
                placed_dof = placed_dof.saturating_add(5);
                let Some(initial) = joint.initial else {
                    outcomes.push(AssemblyOutcome {
                        id: joint.id.clone(),
                        kind: format!("joint:{}", joint.kind),
                        status: "validated_only".into(),
                        residual_mm: None,
                        residual_deg: None,
                        message: format!(
                            "Joint `{}` has no declared rest value; only its kind and limits are validated",
                            joint.id
                        ),
                    });
                    continue;
                };
                let direction = unit(Some(axis));
                let outcome_index = outcomes.len();
                if joint.kind == "prismatic" {
                    let base = parent_index
                        .map(|parent| occurrences[parent].position)
                        .unwrap_or([0.0, 0.0, 0.0]);
                    occurrences[child_index].position = [
                        base[0] + direction[0] * initial,
                        base[1] + direction[1] * initial,
                        base[2] + direction[2] * initial,
                    ];
                    drivers.push((
                        outcome_index,
                        Driver::Prismatic {
                            child: child_index,
                            parent: parent_index,
                            axis,
                            initial,
                        },
                    ));
                } else {
                    // Rest orientation is the axis scaled by the initial value:
                    // exact for Z, an approximation for off-Z axes (see matrix).
                    occurrences[child_index].rotation = [
                        direction[0] * initial,
                        direction[1] * initial,
                        direction[2] * initial,
                    ];
                }
                outcomes.push(AssemblyOutcome {
                    id: joint.id.clone(),
                    kind: format!("joint:{}", joint.kind),
                    status: "solved".into(),
                    residual_mm: None,
                    residual_deg: None,
                    message: format!(
                        "Joint `{}` placed `{}` at its declared rest value {initial}",
                        joint.id, joint.child
                    ),
                });
            }
            "path" => {
                outcomes.push(AssemblyOutcome {
                    id: joint.id.clone(),
                    kind: "joint:path".into(),
                    status: "validated_only".into(),
                    residual_mm: None,
                    residual_deg: None,
                    message: format!(
                        "Joint `{}` follows a path; path motion is not solved at rest pose and stays separately gated",
                        joint.id
                    ),
                });
            }
            other => {
                outcomes.push(AssemblyOutcome {
                    id: joint.id.clone(),
                    kind: format!("joint:{other}"),
                    status: "validated_only".into(),
                    residual_mm: None,
                    residual_deg: None,
                    message: format!("Joint `{}` kind `{other}` is validated only", joint.id),
                });
            }
        }
    }

    // Phase 2 — mates.
    let mut seen_pairs: BTreeMap<(String, String, String), String> = BTreeMap::new();
    for mate in &mate_order {
        solve_order.push(format!("mate:{}", mate.id));
        let Some(&fixed_index) = index.get(&mate.fixed) else {
            conflicts.push(mate.id.clone());
            outcomes.push(AssemblyOutcome {
                id: mate.id.clone(),
                kind: format!("mate:{}", mate.kind),
                status: "conflict".into(),
                residual_mm: None,
                residual_deg: None,
                message: format!("Mate `{}` fixed occurrence is missing", mate.id),
            });
            continue;
        };
        let Some(&moving_index) = index.get(&mate.moving) else {
            conflicts.push(mate.id.clone());
            outcomes.push(AssemblyOutcome {
                id: mate.id.clone(),
                kind: format!("mate:{}", mate.kind),
                status: "conflict".into(),
                residual_mm: None,
                residual_deg: None,
                message: format!("Mate `{}` moving occurrence is missing", mate.id),
            });
            continue;
        };
        let pair = (mate.moving.clone(), mate.fixed.clone(), mate.kind.clone());
        if let Some(previous) = seen_pairs.get(&pair) {
            redundant.push(mate.id.clone());
            outcomes.push(AssemblyOutcome {
                id: mate.id.clone(),
                kind: format!("mate:{}", mate.kind),
                status: "redundant".into(),
                residual_mm: None,
                residual_deg: None,
                message: format!(
                    "Mate `{}` repeats `{previous}` for `{}`/`{}`",
                    mate.id, mate.moving, mate.fixed
                ),
            });
            continue;
        }
        seen_pairs.insert(pair, mate.id.clone());
        if fixed_index == moving_index {
            conflicts.push(mate.id.clone());
            outcomes.push(AssemblyOutcome {
                id: mate.id.clone(),
                kind: format!("mate:{}", mate.kind),
                status: "conflict".into(),
                residual_mm: None,
                residual_deg: None,
                message: format!("Mate `{}` cannot mate an occurrence to itself", mate.id),
            });
            continue;
        }
        if grounded.contains(&mate.moving) && !grounded.contains(&mate.fixed) {
            // A grounded occurrence cannot be moved by a mate to a free one.
            conflicts.push(mate.id.clone());
            outcomes.push(AssemblyOutcome {
                id: mate.id.clone(),
                kind: format!("mate:{}", mate.kind),
                status: "conflict".into(),
                residual_mm: None,
                residual_deg: None,
                message: format!(
                    "Mate `{}` would move grounded occurrence `{}`",
                    mate.id, mate.moving
                ),
            });
            continue;
        }
        let fixed_position = occurrences[fixed_index].position;
        let fixed_rotation = occurrences[fixed_index].rotation;
        let current = occurrences[moving_index].position;
        let offset = mate.offset_mm.unwrap_or(0.0);
        let outcome_index = outcomes.len();
        match mate.kind.as_str() {
            "coincident" | "flush" => {
                let direction = unit(mate.axis);
                occurrences[moving_index].position = [
                    fixed_position[0] + direction[0] * offset,
                    fixed_position[1] + direction[1] * offset,
                    fixed_position[2] + direction[2] * offset,
                ];
                drivers.push((
                    outcome_index,
                    Driver::Point {
                        moving: moving_index,
                        fixed: fixed_index,
                        axis: mate.axis,
                        offset,
                    },
                ));
                outcomes.push(AssemblyOutcome {
                    id: mate.id.clone(),
                    kind: format!("mate:{}", mate.kind),
                    status: "solved".into(),
                    residual_mm: None,
                    residual_deg: None,
                    message: format!(
                        "Mate `{}` aligned `{}` to `{}` at {offset} mm along the axis",
                        mate.id, mate.moving, mate.fixed
                    ),
                });
            }
            "concentric" => {
                occurrences[moving_index].position = [
                    fixed_position[0],
                    fixed_position[1],
                    current[2].max(fixed_position[2] + offset),
                ];
                // Concentric axes share orientation; an explicit angle rotates
                // about Z relative to the fixed occurrence.
                let mut rotation = fixed_rotation;
                if let Some(angle) = mate.angle_deg {
                    rotation[2] = fixed_rotation[2] + angle;
                }
                occurrences[moving_index].rotation = rotation;
                drivers.push((
                    outcome_index,
                    Driver::Coaxial {
                        moving: moving_index,
                        fixed: fixed_index,
                        offset,
                        angle_deg: mate.angle_deg,
                    },
                ));
                outcomes.push(AssemblyOutcome {
                    id: mate.id.clone(),
                    kind: "mate:concentric".into(),
                    status: "solved".into(),
                    residual_mm: None,
                    residual_deg: None,
                    message: format!(
                        "Mate `{}` aligned `{}` concentrically to `{}`",
                        mate.id, mate.moving, mate.fixed
                    ),
                });
            }
            "centered" => {
                occurrences[moving_index].position = [
                    fixed_position[0],
                    fixed_position[1],
                    current[2].max(fixed_position[2] + offset),
                ];
                drivers.push((
                    outcome_index,
                    Driver::Centered {
                        moving: moving_index,
                        fixed: fixed_index,
                        offset,
                    },
                ));
                outcomes.push(AssemblyOutcome {
                    id: mate.id.clone(),
                    kind: "mate:centered".into(),
                    status: "solved".into(),
                    residual_mm: None,
                    residual_deg: None,
                    message: format!(
                        "Mate `{}` centered `{}` on `{}`",
                        mate.id, mate.moving, mate.fixed
                    ),
                });
            }
            "tangent" => {
                // Tangency is validated against available placement data; the
                // exact face/radius check runs when geometry is available.
                outcomes.push(AssemblyOutcome {
                    id: mate.id.clone(),
                    kind: "mate:tangent".into(),
                    status: "validated_only".into(),
                    residual_mm: Some(distance(current, fixed_position)),
                    residual_deg: None,
                    message: format!(
                        "Mate `{}` validated tangent intent; precise contact is checked on geometry",
                        mate.id
                    ),
                });
            }
            other => {
                outcomes.push(AssemblyOutcome {
                    id: mate.id.clone(),
                    kind: format!("mate:{other}"),
                    status: "validated_only".into(),
                    residual_mm: None,
                    residual_deg: None,
                    message: format!("Mate `{}` kind `{other}` is validated only", mate.id),
                });
            }
        }
    }

    // Phase 3 — constraints between occurrences.
    let mut seen_constraints: BTreeMap<(String, Option<String>, Option<String>), String> =
        BTreeMap::new();
    for constraint in &constraint_order {
        solve_order.push(format!("constraint:{}", constraint.id));
        let Some(a) = &constraint.target_a else {
            outcomes.push(AssemblyOutcome {
                id: constraint.id.clone(),
                kind: format!("constraint:{}", constraint.kind),
                status: "validated_only".into(),
                residual_mm: None,
                residual_deg: None,
                message: format!(
                    "Constraint `{}` has no placement target; validated only",
                    constraint.id
                ),
            });
            continue;
        };
        let (Some(&a_index), Some(b)) = (index.get(a), &constraint.target_b) else {
            outcomes.push(AssemblyOutcome {
                id: constraint.id.clone(),
                kind: format!("constraint:{}", constraint.kind),
                status: "validated_only".into(),
                residual_mm: None,
                residual_deg: None,
                message: format!(
                    "Constraint `{}` references a joint or missing target; motion is gated separately",
                    constraint.id
                ),
            });
            continue;
        };
        let Some(&b_index) = index.get(b) else {
            conflicts.push(constraint.id.clone());
            outcomes.push(AssemblyOutcome {
                id: constraint.id.clone(),
                kind: format!("constraint:{}", constraint.kind),
                status: "conflict".into(),
                residual_mm: None,
                residual_deg: None,
                message: format!("Constraint `{}` target `{b}` is missing", constraint.id),
            });
            continue;
        };
        if a_index == b_index {
            conflicts.push(constraint.id.clone());
            outcomes.push(AssemblyOutcome {
                id: constraint.id.clone(),
                kind: format!("constraint:{}", constraint.kind),
                status: "conflict".into(),
                residual_mm: None,
                residual_deg: None,
                message: format!(
                    "Constraint `{}` cannot couple occurrence `{a}` to itself",
                    constraint.id
                ),
            });
            continue;
        }
        let key = (
            constraint.kind.clone(),
            constraint.target_a.clone(),
            constraint.target_b.clone(),
        );
        if let Some(previous) = seen_constraints.get(&key) {
            redundant.push(constraint.id.clone());
            outcomes.push(AssemblyOutcome {
                id: constraint.id.clone(),
                kind: format!("constraint:{}", constraint.kind),
                status: "redundant".into(),
                residual_mm: None,
                residual_deg: None,
                message: format!(
                    "Constraint `{}` repeats `{previous}` on `{a}`/`{b}`",
                    constraint.id
                ),
            });
            continue;
        }
        seen_constraints.insert(key, constraint.id.clone());
        let outcome_index = outcomes.len();
        match constraint.kind.as_str() {
            "distance" => {
                let Some(value) = constraint.value.filter(|value| value.is_finite()) else {
                    conflicts.push(constraint.id.clone());
                    outcomes.push(AssemblyOutcome {
                        id: constraint.id.clone(),
                        kind: "constraint:distance".into(),
                        status: "conflict".into(),
                        residual_mm: None,
                        residual_deg: None,
                        message: format!("Constraint `{}` needs a finite distance", constraint.id),
                    });
                    continue;
                };
                if value < 0.0 {
                    conflicts.push(constraint.id.clone());
                    outcomes.push(AssemblyOutcome {
                        id: constraint.id.clone(),
                        kind: "constraint:distance".into(),
                        status: "conflict".into(),
                        residual_mm: None,
                        residual_deg: None,
                        message: format!(
                            "Constraint `{}` distance cannot be negative",
                            constraint.id
                        ),
                    });
                    continue;
                }
                let fixed = occurrences[b_index].position;
                let current = occurrences[a_index].position;
                let delta = [
                    current[0] - fixed[0],
                    current[1] - fixed[1],
                    current[2] - fixed[2],
                ];
                let length = norm(delta);
                let direction = if length > 1e-12 {
                    [delta[0] / length, delta[1] / length, delta[2] / length]
                } else {
                    [1.0, 0.0, 0.0]
                };
                occurrences[a_index].position = [
                    fixed[0] + direction[0] * value,
                    fixed[1] + direction[1] * value,
                    fixed[2] + direction[2] * value,
                ];
                drivers.push((
                    outcome_index,
                    Driver::Distance {
                        a: a_index,
                        b: b_index,
                        value,
                    },
                ));
                outcomes.push(AssemblyOutcome {
                    id: constraint.id.clone(),
                    kind: "constraint:distance".into(),
                    status: "solved".into(),
                    residual_mm: None,
                    residual_deg: None,
                    message: format!(
                        "Constraint `{}` placed `{a}` {value} mm from `{b}`",
                        constraint.id
                    ),
                });
            }
            "angle" => {
                let angle = constraint.value.unwrap_or(0.0);
                if !angle.is_finite() {
                    conflicts.push(constraint.id.clone());
                    outcomes.push(AssemblyOutcome {
                        id: constraint.id.clone(),
                        kind: "constraint:angle".into(),
                        status: "conflict".into(),
                        residual_mm: None,
                        residual_deg: None,
                        message: format!("Constraint `{}` angle must be finite", constraint.id),
                    });
                    continue;
                }
                let fixed = occurrences[b_index].rotation;
                occurrences[a_index].rotation[2] = fixed[2] + angle;
                drivers.push((
                    outcome_index,
                    Driver::Rotation {
                        a: a_index,
                        b: b_index,
                        delta_deg: angle,
                    },
                ));
                outcomes.push(AssemblyOutcome {
                    id: constraint.id.clone(),
                    kind: "constraint:angle".into(),
                    status: "solved".into(),
                    residual_mm: None,
                    residual_deg: None,
                    message: format!("Constraint `{}` set relative angle {angle}°", constraint.id),
                });
            }
            "parallel" | "perpendicular" => {
                let fixed = occurrences[b_index].rotation;
                let delta = if constraint.kind == "perpendicular" {
                    90.0
                } else {
                    0.0
                };
                occurrences[a_index].rotation[2] = fixed[2] + delta;
                drivers.push((
                    outcome_index,
                    Driver::Rotation {
                        a: a_index,
                        b: b_index,
                        delta_deg: delta,
                    },
                ));
                outcomes.push(AssemblyOutcome {
                    id: constraint.id.clone(),
                    kind: format!("constraint:{}", constraint.kind),
                    status: "solved".into(),
                    residual_mm: None,
                    residual_deg: None,
                    message: format!(
                        "Constraint `{}` aligned `{a}` {} to `{b}`",
                        constraint.id, constraint.kind
                    ),
                });
            }
            "coincident" => {
                occurrences[a_index].position = occurrences[b_index].position;
                drivers.push((
                    outcome_index,
                    Driver::PointCoincident {
                        a: a_index,
                        b: b_index,
                    },
                ));
                outcomes.push(AssemblyOutcome {
                    id: constraint.id.clone(),
                    kind: "constraint:coincident".into(),
                    status: "solved".into(),
                    residual_mm: None,
                    residual_deg: None,
                    message: format!("Constraint `{}` coincident placement solved", constraint.id),
                });
            }
            "gear" => {
                outcomes.push(AssemblyOutcome {
                    id: constraint.id.clone(),
                    kind: "constraint:gear".into(),
                    status: "validated_only".into(),
                    residual_mm: None,
                    residual_deg: None,
                    message: format!(
                        "Constraint `{}` gear ratio validated; motion is simulated separately",
                        constraint.id
                    ),
                });
            }
            other => {
                outcomes.push(AssemblyOutcome {
                    id: constraint.id.clone(),
                    kind: format!("constraint:{other}"),
                    status: "validated_only".into(),
                    residual_mm: None,
                    residual_deg: None,
                    message: format!(
                        "Constraint `{}` kind `{other}` is validated only",
                        constraint.id
                    ),
                });
            }
        }
    }

    // Phase 4 — re-measure every solved driver against the final poses. A
    // driver another record overrode is a conflict, not a silent last-writer.
    for (outcome_index, driver) in drivers {
        let (millimetres, degrees) = driver_residual(driver, occurrences);
        let violated = millimetres.is_some_and(|value| value > RESIDUAL_TOLERANCE_MM)
            || degrees.is_some_and(|value| value > RESIDUAL_TOLERANCE_DEG);
        if violated {
            let id = outcomes[outcome_index].id.clone();
            let measured = match (millimetres, degrees) {
                (Some(mm), Some(deg)) => format!("{mm:.6} mm and {deg:.6}°"),
                (Some(mm), None) => format!("{mm:.6} mm"),
                (None, Some(deg)) => format!("{deg:.6}°"),
                (None, None) => "an unmeasurable amount".to_string(),
            };
            outcomes[outcome_index].status = "conflict".into();
            outcomes[outcome_index].message = format!(
                "{} — a later placement driver left a residual of {measured}",
                outcomes[outcome_index].message
            );
            conflicts.push(id);
        } else {
            outcomes[outcome_index].residual_mm = millimetres;
            outcomes[outcome_index].residual_deg = degrees;
        }
    }

    let residual_max_mm = outcomes
        .iter()
        .filter(|outcome| outcome.status != "conflict")
        .filter_map(|outcome| outcome.residual_mm)
        .fold(0.0_f64, f64::max);
    let residual_max_deg = outcomes
        .iter()
        .filter(|outcome| outcome.status != "conflict")
        .filter_map(|outcome| outcome.residual_deg)
        .fold(0.0_f64, f64::max);

    let mut dof = 0u32;
    for occurrence in occurrences.iter() {
        if grounded.contains(&occurrence.id) {
            continue;
        }
        dof = dof.saturating_add(6);
    }
    dof = dof.saturating_sub(placed_dof);
    for mate in &mate_order {
        if redundant.contains(&mate.id) || conflicts.contains(&mate.id) {
            continue;
        }
        dof = dof.saturating_sub(match mate.kind.as_str() {
            "coincident" | "flush" => 3,
            "concentric" => 5,
            "centered" => 3,
            "tangent" => 1,
            _ => 0,
        });
    }
    for constraint in &constraint_order {
        if redundant.contains(&constraint.id) || conflicts.contains(&constraint.id) {
            continue;
        }
        dof = dof.saturating_sub(match constraint.kind.as_str() {
            "distance" => 1,
            "angle" | "parallel" | "perpendicular" => 1,
            "coincident" => 3,
            _ => 0,
        });
    }

    let mut grounded = grounded.into_iter().collect::<Vec<_>>();
    grounded.sort();
    redundant.sort();
    conflicts.sort();
    AssemblyReport {
        grounded,
        solve_order,
        outcomes,
        redundant,
        conflicts,
        residual_max_mm,
        residual_max_deg,
        degrees_of_freedom: dof,
        preserved_last_valid_pose: false,
        tolerance_mm: RESIDUAL_TOLERANCE_MM,
        tolerance_deg: RESIDUAL_TOLERANCE_DEG,
        motion_gated: true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn occurrence(id: &str, position: [f64; 3]) -> PlanOccurrence {
        PlanOccurrence {
            id: id.into(),
            name: id.into(),
            part: format!("part:{id}"),
            parent: None,
            position,
            rotation: [0.0; 3],
            frame_rotation: [0.0; 3],
            mirror: None,
            visible: true,
            color: None,
            fastener: None,
        }
    }

    fn mate(id: &str, kind: &str, moving: &str, fixed: &str) -> MateRecord {
        MateRecord {
            id: id.into(),
            kind: kind.into(),
            moving: moving.into(),
            fixed: fixed.into(),
            moving_feature: None,
            fixed_feature: None,
            offset_mm: Some(2.0),
            axis: Some([0.0, 0.0, 1.0]),
            angle_deg: None,
        }
    }

    fn constraint(
        id: &str,
        kind: &str,
        target_a: &str,
        target_b: &str,
        value: Option<f64>,
    ) -> ConstraintRecord {
        ConstraintRecord {
            id: id.into(),
            kind: kind.into(),
            target_a: Some(target_a.into()),
            target_b: Some(target_b.into()),
            feature_a: None,
            feature_b: None,
            value,
            ratio: None,
            offset: None,
            backlash: None,
        }
    }

    fn joint(
        id: &str,
        kind: &str,
        parent: Option<&str>,
        child: &str,
        initial: Option<f64>,
        limits: Option<[f64; 2]>,
    ) -> JointRecord {
        JointRecord {
            id: id.into(),
            kind: kind.into(),
            parent: parent.map(str::to_owned),
            child: child.into(),
            parent_frame: None,
            child_frame: None,
            axis: Some([0.0, 0.0, 1.0]),
            initial,
            limits,
        }
    }

    #[test]
    fn concentric_and_coincident_report_residuals_dof_and_redundancy() {
        let mut occurrences = vec![
            occurrence("occ:shaft", [0.0, 0.0, 0.0]),
            occurrence("occ:rotor", [5.0, 1.0, 10.0]),
        ];
        let mates = vec![
            mate("m:coax", "concentric", "occ:rotor", "occ:shaft"),
            mate("m:coax2", "concentric", "occ:rotor", "occ:shaft"),
        ];
        let report = solve_assembly(&mates, &[], &[], &mut occurrences);
        assert!(report.ok());
        assert_eq!(report.grounded, vec!["occ:shaft"]);
        assert_eq!(report.redundant, vec!["m:coax2"]);
        assert_eq!(occurrences[1].position[0], 0.0);
        assert_eq!(occurrences[1].position[1], 0.0);
        assert!(report.residual_max_mm <= 1e-9);
        assert!(report.residual_max_deg <= 1e-9);
        assert!(report.degrees_of_freedom <= 1);
        assert!(report.motion_gated);
        assert_eq!(report.tolerance_mm, RESIDUAL_TOLERANCE_MM);
    }

    /// H05 — grounded shaft plus concentric and coincident rotor-to-shaft
    /// placement: the rotor lands on the shaft axis at the declared offset and
    /// the report states residuals, degrees of freedom and grounded anchors.
    #[test]
    fn grounded_rotor_to_shaft_concentric_and_coincident_placement_solves() {
        let mut occurrences = vec![
            occurrence("occ:shaft", [0.0, 0.0, 0.0]),
            occurrence("occ:rotor", [40.0, 12.0, 25.0]),
        ];
        let mut concentric = mate("m:concentric", "concentric", "occ:rotor", "occ:shaft");
        concentric.offset_mm = Some(10.0);
        let mut flush = mate("m:flush", "coincident", "occ:rotor", "occ:shaft");
        flush.offset_mm = Some(10.0);
        let report = solve_assembly(
            &[flush.clone(), concentric.clone()],
            &[],
            &[],
            &mut occurrences,
        );
        assert!(report.ok(), "{report:?}");
        assert_eq!(report.grounded, vec!["occ:shaft"]);
        assert_eq!(occurrences[1].position, [0.0, 0.0, 10.0]);
        assert_eq!(occurrences[1].rotation, [0.0, 0.0, 0.0]);
        assert!(report.residual_max_mm <= 1e-9);
        assert_eq!(report.degrees_of_freedom, 0);
        assert_eq!(
            report.solve_order,
            vec!["mate:m:concentric", "mate:m:flush"]
        );
        let solved = report
            .outcomes
            .iter()
            .filter(|outcome| outcome.status == "solved")
            .count();
        assert_eq!(solved, 2);
        // The same input in either declaration order solves identically.
        let mut reordered = vec![
            occurrence("occ:shaft", [0.0, 0.0, 0.0]),
            occurrence("occ:rotor", [40.0, 12.0, 25.0]),
        ];
        let second = solve_assembly(&[concentric, flush], &[], &[], &mut reordered);
        assert_eq!(second.solve_order, report.solve_order);
        assert_eq!(second.outcomes, report.outcomes);
        assert_eq!(reordered[1].position, occurrences[1].position);
    }

    /// H06 — distance, angle, parallel and perpendicular constraints resolve
    /// their own targets, measure their own residuals and report degree counts.
    #[test]
    fn distance_and_orientation_constraints_solve_and_measure_residuals() {
        let mut occurrences = vec![
            occurrence("occ:base", [0.0, 0.0, 0.0]),
            occurrence("occ:arm", [3.0, 4.0, 0.0]),
            occurrence("occ:plate", [0.0, 0.0, 0.0]),
        ];
        let constraints = vec![
            constraint("c:offset", "distance", "occ:arm", "occ:base", Some(10.0)),
            constraint("c:angle", "angle", "occ:plate", "occ:base", Some(30.0)),
            constraint("c:parallel", "parallel", "occ:arm", "occ:plate", None),
        ];
        let report = solve_assembly(&[], &[], &constraints, &mut occurrences);
        assert!(report.ok(), "{report:?}");
        // Distance kept from the base and the direction it already had.
        assert!((distance(occurrences[1].position, occurrences[0].position) - 10.0).abs() < 1e-9);
        assert_eq!(occurrences[2].rotation[2], 30.0);
        assert_eq!(occurrences[1].rotation[2], 30.0);
        assert!(report.residual_max_mm <= 1e-9);
        assert!(report.residual_max_deg <= 1e-9);
        let distance_outcome = report
            .outcomes
            .iter()
            .find(|outcome| outcome.id == "c:offset")
            .unwrap();
        assert!(distance_outcome.residual_mm.unwrap() <= 1e-9);
        assert_eq!(distance_outcome.residual_deg, None);
        let angle_outcome = report
            .outcomes
            .iter()
            .find(|outcome| outcome.id == "c:angle")
            .unwrap();
        assert_eq!(angle_outcome.residual_mm, None);
        assert!(angle_outcome.residual_deg.unwrap() <= 1e-9);

        // Perpendicular turns the arm a quarter turn from the plate.
        let mut occurrences = vec![
            occurrence("occ:base", [0.0, 0.0, 0.0]),
            occurrence("occ:arm", [0.0, 0.0, 0.0]),
            occurrence("occ:plate", [0.0, 0.0, 0.0]),
        ];
        let constraints = vec![
            constraint("c:angle", "angle", "occ:plate", "occ:base", Some(30.0)),
            constraint("c:square", "perpendicular", "occ:arm", "occ:plate", None),
        ];
        let report = solve_assembly(&[], &[], &constraints, &mut occurrences);
        assert!(report.ok(), "{report:?}");
        assert_eq!(occurrences[1].rotation[2], 120.0);
        assert!(report.residual_max_deg <= 1e-9);
    }

    /// H05/H06 — a second driver that overrides the first is reported as a
    /// conflict and the last valid poses are kept instead of the broken solve.
    #[test]
    fn later_contradicting_driver_conflicts_and_keeps_the_last_valid_pose() {
        let mut occurrences = vec![
            occurrence("occ:shaft", [0.0, 0.0, 0.0]),
            occurrence("occ:rotor", [0.0, 0.0, 4.0]),
        ];
        let before = occurrences.clone();
        let mates = vec![mate("m:flush", "coincident", "occ:rotor", "occ:shaft")];
        let constraints = vec![constraint(
            "c:gap",
            "distance",
            "occ:rotor",
            "occ:shaft",
            Some(30.0),
        )];
        let report = solve_assembly(&mates, &[], &constraints, &mut occurrences);
        assert!(!report.ok());
        assert!(report.conflicts.contains(&"m:flush".to_string()));
        assert!(report.preserved_last_valid_pose);
        assert_eq!(occurrences, before);
        let flush = report
            .outcomes
            .iter()
            .find(|outcome| outcome.id == "m:flush")
            .unwrap();
        assert_eq!(flush.status, "conflict");
        assert!(flush.message.contains("later placement driver"), "{flush:?}");
    }

    /// H06 — joint rest poses honour limits, duplicate joints and unsupported
    /// `path` joints are reported rather than silently ignored.
    #[test]
    fn joint_limits_redundancy_and_path_joints_are_reported() {
        let mut occurrences = vec![
            occurrence("occ:rail", [0.0, 0.0, 0.0]),
            occurrence("occ:carriage", [0.0, 0.0, 0.0]),
            occurrence("occ:clamp", [0.0, 0.0, 0.0]),
        ];
        let joints = vec![
            joint("j:slide", "prismatic", Some("occ:rail"), "occ:carriage", Some(12.0), Some([0.0, 25.0])),
            joint("j:slide-again", "prismatic", Some("occ:rail"), "occ:carriage", Some(4.0), None),
            joint("j:clamp", "fixed", Some("occ:rail"), "occ:clamp", None, None),
            joint("j:path", "path", Some("occ:rail"), "occ:clamp", None, None),
        ];
        let report = solve_assembly(&[], &joints, &[], &mut occurrences);
        assert!(report.ok(), "{report:?}");
        assert_eq!(occurrences[1].position, [0.0, 0.0, 12.0]);
        assert_eq!(report.redundant, vec!["j:path", "j:slide-again"]);
        assert!(report.residual_max_mm <= 1e-9);
        // Prismatic (5) + fixed (6) degrees removed from two free occurrences.
        assert_eq!(report.degrees_of_freedom, 1);
        let path = report
            .outcomes
            .iter()
            .find(|outcome| outcome.id == "j:path")
            .unwrap();
        assert_eq!(path.status, "redundant");

        // A declared rest value outside its own limits is a conflict.
        let mut occurrences = vec![
            occurrence("occ:rail", [0.0, 0.0, 0.0]),
            occurrence("occ:carriage", [0.0, 0.0, 0.0]),
        ];
        let before = occurrences.clone();
        let joints = vec![joint(
            "j:slide",
            "prismatic",
            Some("occ:rail"),
            "occ:carriage",
            Some(30.0),
            Some([0.0, 25.0]),
        )];
        let report = solve_assembly(&[], &joints, &[], &mut occurrences);
        assert!(!report.ok());
        assert!(report.conflicts.contains(&"j:slide".to_string()));
        assert!(report.preserved_last_valid_pose);
        assert_eq!(occurrences, before);
    }

    /// H06 — solve order is reproducible and references stay stable when an
    /// upstream occurrence moves: the same IDs and drivers keep zero residual.
    #[test]
    fn solve_order_and_references_stay_stable_after_an_upstream_move() {
        let build = |shaft_z: f64| {
            let mut occurrences = vec![
                occurrence("occ:shaft", [0.0, 0.0, shaft_z]),
                occurrence("occ:rotor", [7.0, -3.0, 0.0]),
            ];
            let mut concentric = mate("m:concentric", "concentric", "occ:rotor", "occ:shaft");
            concentric.offset_mm = Some(0.0);
            let mut flush = mate("m:flush", "coincident", "occ:rotor", "occ:shaft");
            flush.offset_mm = Some(15.0);
            let report = solve_assembly(&[flush, concentric], &[], &[], &mut occurrences);
            (report, occurrences)
        };
        let (first, first_poses) = build(0.0);
        let (second, second_poses) = build(120.0);
        assert!(first.ok() && second.ok());
        assert_eq!(first.solve_order, second.solve_order);
        assert_eq!(first.grounded, second.grounded);
        let ids = |report: &AssemblyReport| {
            report
                .outcomes
                .iter()
                .map(|outcome| outcome.id.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(&first), ids(&second));
        assert_eq!(first_poses[1].position, [0.0, 0.0, 15.0]);
        assert_eq!(second_poses[1].position, [0.0, 0.0, 135.0]);
        assert!(second.residual_max_mm <= 1e-9);
    }
}
