//! The motion a native document's joints describe, for the motion engine.
//!
//! Positions come from the published model, so a joint at its rest value shows
//! exactly what was built. Document values are millimetres and degrees; axes
//! and frames are in model coordinates, as they are for placing occurrences.
use super::doc::{ConstraintRecord, Document, JointRecord};
use crate::{
    Inputs, Result, constraints,
    kinematics::{Definition, Frame, Joint, JointKind, Mechanism},
};
use glam::{DQuat, DVec3};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

const M_PER_MM: f64 = 1e-3;
/// Travel offered by a joint that declares no limits, either way from rest.
pub(crate) const FREE_TURN_RAD: f64 = 40. * std::f64::consts::PI;
pub(crate) const FREE_SLIDE_M: f64 = 100.;

/// The mechanism of a revision, and what its joints say that it cannot follow.
/// A mechanism defined in Cadpad replaces the joints of the document. Joints
/// that cannot move never keep a model from opening.
pub(crate) fn definition(inputs: &Inputs, model: &Value) -> Result<(Definition, Vec<String>)> {
    let explicit = crate::kinematics::decode(&inputs.mechanism)?;
    let declares_joints = inputs
        .files
        .get(&inputs.entry_point)
        .is_some_and(|source| source.contains("\"joints\""));
    if !explicit.joints.is_empty()
        || !explicit.links.is_empty()
        || explicit.constraints.is_some()
        || !declares_joints
    {
        return Ok((explicit, vec![]));
    }
    let derived = super::project::document_from_inputs(inputs).and_then(|document| {
        let Some(mut document) = document else {
            return Ok((Definition::default(), vec![]));
        };
        super::project::apply_overrides(&mut document, &inputs.parameters)?;
        let (mut definition, issues) = convert(&document, &model["parts"])?;
        definition.collision = explicit.collision.clone();
        Mechanism::new(definition.clone(), &model["parts"])?.evaluate()?;
        Ok((definition, issues))
    });
    Ok(derived.unwrap_or_else(|error| {
        (
            explicit,
            vec![format!("The model's joints cannot move: {error}")],
        )
    }))
}

/// A published instance, or the shared frame of an occurrence with several.
struct Body {
    id: String,
    position_m: DVec3,
}
struct Instance<'a> {
    id: &'a str,
    position_m: DVec3,
}

fn convert(document: &Document, parts: &Value) -> Result<(Definition, Vec<String>)> {
    let mut issues = Vec::new();
    // A pattern publishes `occ[1]` and a linked assembly `occ/child`.
    let mut instances = BTreeMap::<&str, Vec<Instance>>::new();
    for part in parts.as_array().into_iter().flatten() {
        let (Some(id), Some(occurrence), Ok(position)) = (
            part["instance_id"].as_str(),
            part["native"]["occurrence"].as_str(),
            serde_json::from_value::<[f64; 3]>(part["position"].clone()),
        ) else {
            continue;
        };
        if let Some(owner) = document.occurrences.iter().find(|candidate| {
            occurrence
                .strip_prefix(candidate.id.as_str())
                .is_some_and(|rest| rest.is_empty() || rest.starts_with(['[', '/']))
        }) {
            instances.entry(&owner.id).or_default().push(Instance {
                id,
                position_m: DVec3::from_array(position) * M_PER_MM,
            });
        }
    }

    // The rest-pose solver also takes joints by ID and one joint per child.
    let mut ordered: Vec<&JointRecord> = document.joints.iter().collect();
    ordered.sort_by(|a, b| a.id.cmp(&b.id));
    let mut driven = BTreeMap::<&str, &JointRecord>::new();
    for joint in ordered {
        let issue = if !matches!(joint.kind.as_str(), "fixed" | "prismatic" | "revolute") {
            Some(format!("its kind `{}` has no motion yet", joint.kind))
        } else if let Some(other) = driven.get(joint.child.as_str()) {
            Some(format!("`{}` already moves `{}`", other.id, joint.child))
        } else if !instances.contains_key(joint.child.as_str()) {
            Some(format!("`{}` has no built part", joint.child))
        } else {
            None
        };
        match issue {
            Some(reason) => issues.push(format!("Joint `{}` is left out: {reason}", joint.id)),
            None => {
                driven.insert(&joint.child, joint);
            }
        }
    }

    // A gear sets the rest value of a joint that declares none.
    let gears: Vec<&ConstraintRecord> = document
        .constraints
        .iter()
        .filter(|constraint| constraint.kind == "gear")
        .collect();
    let mut rest: BTreeMap<&str, f64> = driven
        .values()
        .filter_map(|joint| Some((joint.id.as_str(), joint.initial?)))
        .collect();
    for _ in 0..gears.len() {
        for gear in &gears {
            if let (Some(a), Some(b)) = (&gear.target_a, &gear.target_b)
                && let Some(value) = rest.get(a.as_str()).copied()
                && !rest.contains_key(b.as_str())
            {
                rest.insert(
                    b,
                    gear.ratio.unwrap_or(1.) * value + gear.offset.unwrap_or(0.),
                );
            }
        }
    }

    let bodies: BTreeMap<&str, Body> = driven
        .keys()
        .map(|&occurrence| {
            let own = &instances[occurrence];
            let id = match own.as_slice() {
                [only] => only.id.to_owned(),
                _ => format!("body:{occurrence}"),
            };
            let position_m = own[0].position_m;
            (occurrence, Body { id, position_m })
        })
        .collect();
    let parents: BTreeMap<&str, &str> = document
        .occurrences
        .iter()
        .filter_map(|occurrence| Some((occurrence.id.as_str(), occurrence.parent.as_deref()?)))
        .collect();
    // What moves an occurrence: its own joint, or that of one it is placed in.
    let carrier = |occurrence: &str| {
        let mut at = occurrence;
        loop {
            if let Some(body) = bodies.get(at) {
                return Some(body);
            }
            at = parents.get(at)?;
        }
    };

    let resolved = document.resolve_parameters()?;
    let mut definition = Definition::default();
    let mut units = BTreeMap::new();
    for (&occurrence, joint) in &driven {
        let body = &bodies[occurrence];
        let parent = joint.parent.as_deref().and_then(|id| {
            carrier(id)
                .map(|body| (body.id.clone(), body.position_m))
                .or_else(|| match instances.get(id)?.as_slice() {
                    [only] => Some((only.id.to_owned(), only.position_m)),
                    _ => None,
                })
        });
        let (parent, parent_position) = match parent {
            Some((id, position)) => (Some(id), position),
            None => (None, DVec3::ZERO),
        };
        let pivot = match joint.parent_frame.as_ref().or(joint.child_frame.as_ref()) {
            Some(frame) => DVec3::from_array(document.frame_origin(frame, &resolved)?) * M_PER_MM,
            None => body.position_m,
        };
        let axis = DVec3::from_array(joint.axis.unwrap_or([0., 0., 1.])).normalize();
        let slides = joint.kind == "prismatic";
        let unit = if slides { M_PER_MM } else { 1_f64.to_radians() };
        let mut parent_frame = Frame::default();
        let mut start = pivot - parent_position;
        let (mut initial, mut limits) = (0., None);
        let kind = if joint.kind == "fixed" {
            JointKind::Fixed
        } else {
            initial = rest.get(joint.id.as_str()).copied().unwrap_or(0.) * unit;
            let free = if slides { FREE_SLIDE_M } else { FREE_TURN_RAD };
            let [min, max] = joint
                .limits
                .map_or([initial - free, initial + free], |limits| {
                    limits.map(|limit| limit * unit)
                });
            // Rounding in the unit conversion must not push rest out of range.
            if initial < min - 1e-9 || initial > max + 1e-9 {
                issues.push(format!(
                    "Joint `{}` stays still: its rest value {} is outside its limits",
                    joint.id,
                    initial / unit
                ));
                initial = 0.;
                JointKind::Fixed
            } else {
                initial = initial.clamp(min, max);
                limits = Some([min, max]);
                units.insert(joint.id.as_str(), unit);
                // Undo the rest value, so that applying it gives the built pose.
                let axis = axis.to_array();
                if slides {
                    start -= DVec3::from_array(axis) * initial;
                    JointKind::Prismatic { axis }
                } else {
                    parent_frame.quaternion =
                        DQuat::from_axis_angle(DVec3::from_array(axis), -initial).to_array();
                    JointKind::Revolute { axis }
                }
            }
        };
        parent_frame.position_m = start.to_array();
        definition.joints.push(Joint {
            id: joint.id.clone(),
            parent,
            child: body.id.clone(),
            parent_frame,
            child_frame: at(pivot - body.position_m),
            kind,
            initial,
            limits,
        });
        if instances[occurrence].len() > 1 {
            definition.links.push(body.id.clone());
        }
    }
    for (&occurrence, own) in &instances {
        let Some(body) = carrier(occurrence) else {
            continue;
        };
        for instance in own.iter().filter(|instance| instance.id != body.id) {
            definition.joints.push(Joint {
                id: format!("carried:{}", instance.id),
                parent: Some(body.id.clone()),
                child: instance.id.to_owned(),
                parent_frame: at(instance.position_m - body.position_m),
                child_frame: Frame::default(),
                kind: JointKind::Fixed,
                initial: 0.,
                limits: None,
            });
        }
    }

    let mut equations = Vec::new();
    let mut passive = BTreeSet::new();
    for gear in gears {
        let mut leave_out =
            |reason: &str| issues.push(format!("Gear `{}` is left out: {reason}", gear.id));
        let (Some(a), Some(b)) = (&gear.target_a, &gear.target_b) else {
            leave_out("it needs two joints");
            continue;
        };
        let (Some(unit_a), Some(unit_b)) = (units.get(a.as_str()), units.get(b.as_str())) else {
            leave_out("both of its joints must be able to move");
            continue;
        };
        let (ratio, offset) = (gear.ratio.unwrap_or(1.), gear.offset.unwrap_or(0.));
        let value = |id: &String| rest.get(id.as_str()).copied().unwrap_or(0.);
        if (value(b) - ratio * value(a) - offset).abs() > 1e-6 {
            leave_out("the rest values of its joints do not fit its ratio and offset");
            continue;
        }
        if !passive.insert(b.clone()) {
            leave_out(&format!("another gear already turns `{b}`"));
            continue;
        }
        let name = |unit: f64| if unit == M_PER_MM { "m" } else { "rad" }.to_owned();
        equations.push(constraints::Equation::Gear {
            id: gear.id.clone(),
            joint_a: a.clone(),
            joint_b: b.clone(),
            ratio: ratio * unit_b / unit_a,
            offset: offset * unit_b,
            unit_a: name(*unit_a),
            unit_b: name(*unit_b),
            backlash: gear.backlash.unwrap_or(0.) * unit_b,
        });
    }
    if !equations.is_empty() {
        definition.constraints = Some(constraints::Definition {
            passive_joints: passive.into_iter().collect(),
            equations,
            length_tolerance_m: 1e-6,
            angle_tolerance_rad: 1e-5,
        });
    }
    Ok((definition, issues))
}
fn at(position_m: DVec3) -> Frame {
    Frame {
        position_m: position_m.to_array(),
        ..Frame::default()
    }
}

#[cfg(test)]
#[path = "../../tests/unit/native_joints.rs"]
mod tests;
