//! The simulation-state runner requirement `simulate` states evaluate
//! through: fixed-step Rust dynamics over a model revision, with optional
//! driver-disabled baselines for push claims.
use crate::{Error, Result, dynamics, kinematics};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

fn invalid(message: impl Into<String>) -> Error {
    Error::domain("INVALID_REQUIREMENT", message)
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Action {
    /// 1/120 s ticks. Motor targets persist between actions; loads replace.
    pub ticks: u32,
    pub motors: Vec<dynamics::Motor>,
    pub loads: BTreeMap<String, dynamics::Load>,
}

/// Inputs of a requirement simulation state: starting joint coordinates, the
/// dynamics definition and the timed motor/load actions.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SimulationState {
    pub initial_coordinates: BTreeMap<String, f64>,
    pub simulation: dynamics::Definition,
    pub actions: Vec<Action>,
}

/// One captured sample for requirements proxy evaluation. Pose positions use
/// the existing kinematics convention (mm); contact impulses are N s.
#[derive(Clone, Debug)]
pub(crate) struct RequirementSimulationSample {
    pub evaluation: kinematics::Evaluation,
    pub contact_impulses: BTreeMap<(String, String), [f64; 3]>,
    pub baseline_poses: BTreeMap<String, BTreeMap<String, kinematics::Pose>>,
}

/// Run a requirement simulation, capturing every fixed tick. Push baselines
/// omit only their selected driver motor while retaining all loads and other
/// motors.
pub(crate) fn simulate_requirement_state(
    revision: &crate::Revision,
    state: &SimulationState,
    contact_pairs: &[(String, String)],
    driver_joints: &[String],
    cancel: &tokio::sync::watch::Receiver<bool>,
) -> Result<Vec<RequirementSimulationSample>> {
    let (mut definition, _) = crate::native::joints::definition(&revision.inputs, &revision.model)?;
    let moving: std::collections::BTreeSet<_> = definition
        .joints
        .iter()
        .filter(|joint| !matches!(joint.kind, kinematics::JointKind::Fixed))
        .map(|joint| joint.id.clone())
        .collect();
    if state
        .initial_coordinates
        .keys()
        .cloned()
        .collect::<std::collections::BTreeSet<_>>()
        != moving
    {
        return Err(invalid(
            "Specify every moving joint's initial coordinate exactly once",
        ));
    }
    for joint in &mut definition.joints {
        if let Some(value) = state.initial_coordinates.get(&joint.id) {
            joint.initial = *value;
        }
    }
    let mechanism = kinematics::Mechanism::new(definition, &revision.model["parts"])?;
    mechanism.evaluate()?;
    let mut simulation =
        dynamics::Simulation::new(state.simulation.clone(), &mechanism, &revision.model)?;
    // Validate every action before the bounded simulation spends any ticks.
    for action in &state.actions {
        let mut candidate = simulation.clone();
        candidate.set_loads(action.loads.clone())?;
        for motor in &action.motors {
            if candidate.motor(motor)? != motor.target {
                return Err(invalid(
                    "Motor targets must lie inside declared joint limits",
                ));
            }
        }
    }
    let mut baselines: BTreeMap<String, dynamics::Simulation> = driver_joints
        .iter()
        .cloned()
        .map(|joint| (joint, simulation.clone()))
        .collect();
    let capture = |simulation: &dynamics::Simulation,
                   baselines: &BTreeMap<String, dynamics::Simulation>,
                   mechanism: &kinematics::Mechanism|
     -> Result<RequirementSimulationSample> {
        let evaluation = simulation.evaluation(mechanism)?;
        let mut contact_impulses = BTreeMap::new();
        for (a, b) in contact_pairs {
            contact_impulses.insert((a.clone(), b.clone()), simulation.contact_impulse(a, b)?);
        }
        let mut baseline_poses = BTreeMap::new();
        for (driver, baseline) in baselines {
            baseline_poses.insert(driver.clone(), baseline.evaluation(mechanism)?.poses);
        }
        Ok(RequirementSimulationSample {
            evaluation,
            contact_impulses,
            baseline_poses,
        })
    };
    let mut samples = vec![capture(&simulation, &baselines, &mechanism)?];
    for action in &state.actions {
        simulation.set_loads(action.loads.clone())?;
        for motor in &action.motors {
            simulation.motor(motor)?;
        }
        for (driver, baseline) in &mut baselines {
            baseline.set_loads(action.loads.clone())?;
            for motor in &action.motors {
                if motor.joint_id != *driver {
                    baseline.motor(motor)?;
                }
            }
        }
        for _ in 0..action.ticks {
            simulation.step(1, Some(cancel))?;
            for baseline in baselines.values_mut() {
                baseline.step(1, Some(cancel))?;
            }
            samples.push(capture(&simulation, &baselines, &mechanism)?);
        }
    }
    Ok(samples)
}
#[cfg(test)]
mod tests {
    //! Engine-level golden coverage for the simulation-state runner: push
    //! baselines, repeatability and cancellation.
    use super::*;
    use serde_json::json;

    fn fixture() -> (crate::Revision, SimulationState) {
        // Engine-only synthetic coverage. Packaged CAD coverage is a separate check.
        let mechanism = json!({"joints":[
            {"id":"lever_hinge","parent":null,"child":"lever","parent_frame":{"position_m":[0,0,0]},"child_frame":{"position_m":[-0.04,0,0]},"kind":{"type":"revolute","axis":[0,0,1]},"initial":0,"limits":[0,1]},
            {"id":"shoe_slide","parent":null,"child":"shoe","parent_frame":{"position_m":[0.075,0.012,0]},"kind":{"type":"prismatic","axis":[0,1,0]},"initial":0,"limits":[0,0.04]}
        ],"collision":{"bodies":{"lever":[{"shape":{"type":"bounds"}}],"shoe":[{"shape":{"type":"bounds"}}]},"clearance_m":0,"backoff_m":0.000001}});
        let revision = crate::Revision {
            id: uuid::Uuid::new_v4().to_string(),
            parent: None,
            actor: "test".into(),
            restored_from: None,
            inputs: crate::Inputs {
                mechanism,
                ..crate::Inputs::default()
            },
            model: json!({"parts":[
                {"instance_id":"lever","position":[40,0,0],"bounds":{"min":[-40,-5,-5],"max":[40,5,5]},"volume":8000},
                {"instance_id":"shoe","position":[75,12,0],"bounds":{"min":[-10,-5,-5],"max":[10,5,5]},"volume":2000}
            ],"collision_validation":{"method":"brep_boolean_coverage","covered_instances":["lever","shoe"]}}),
        };
        let state: SimulationState = serde_json::from_value(json!({
            "initial_coordinates":{"lever_hinge":0,"shoe_slide":0},
            "simulation":{"gravity_m_s2":[0,0,0],"bodies":{
                "lever":{"type":"dynamic","mass":{"type":"kilograms","mass_kg":0.2},"friction":0,"restitution":0},
                "shoe":{"type":"dynamic","mass":{"type":"kilograms","mass_kg":0.1},"friction":0,"restitution":0}
            }},
            "actions":[{"ticks":120,"motors":[{"joint_id":"lever_hinge","target":0.3,"unit":"rad","stiffness":0.5,"damping":0.03,"max_force":0.2}],"loads":{"shoe":{"force_n":[0,-0.5,0],"torque_nm":[0,0,0]}}}]
        }))
        .unwrap();
        (revision, state)
    }

    fn run(
        revision: &crate::Revision,
        state: &SimulationState,
        cancel: &tokio::sync::watch::Receiver<bool>,
    ) -> Result<Vec<RequirementSimulationSample>> {
        simulate_requirement_state(
            revision,
            state,
            &[("lever".to_owned(), "shoe".to_owned())],
            &["lever_hinge".to_owned()],
            cancel,
        )
    }

    #[test]
    fn lever_contact_push_trace_is_repeatable_and_the_driver_baseline_stays_put() {
        let (revision, state) = fixture();
        let (_sender, cancel) = tokio::sync::watch::channel(false);
        let first = run(&revision, &state, &cancel).unwrap();
        assert_eq!(first.len(), 121);
        let second = run(&revision, &state, &cancel).unwrap();
        assert_eq!(
            format!("{first:?}"),
            format!("{second:?}"),
            "identical inputs must produce identical traces"
        );
        // Direct normal contact happened during the push.
        assert!(
            first.iter().any(|sample| sample
                .contact_impulses
                .get(&("lever".to_owned(), "shoe".to_owned()))
                .is_some_and(|impulse| impulse.iter().any(|v| v.abs() > 0.))),
            "expected sampled contact between lever and shoe"
        );
        // The shoe travelled in +y (pose positions are mm).
        let start_y = first[0].evaluation.poses["shoe"].position[1];
        let end_y = first.last().unwrap().evaluation.poses["shoe"].position[1];
        assert!(
            end_y - start_y > 4.,
            "shoe barely moved: {start_y} -> {end_y}"
        );
        // The driver-disabled baseline kept the lever parked, so its shoe
        // trace stays at the start (modulo the small persistent load).
        let baseline = &first
            .last()
            .unwrap()
            .baseline_poses
            .get("lever_hinge")
            .expect("driver baseline pose");
        let baseline_y = baseline["shoe"].position[1];
        assert!(
            (baseline_y - start_y).abs() < (end_y - start_y) / 2.,
            "baseline shoe moved as much as the driven run: {baseline_y} vs {end_y}"
        );
    }

    #[test]
    fn cancelled_missing_coordinate_and_out_of_limit_motor_never_run() {
        let (revision, mut state) = fixture();
        let (_sender, cancel) = tokio::sync::watch::channel(true);
        assert_eq!(
            run(&revision, &state, &cancel).unwrap_err().code(),
            "CANCELLED"
        );
        let (_sender, cancel) = tokio::sync::watch::channel(false);
        state.initial_coordinates.remove("shoe_slide");
        assert_eq!(
            run(&revision, &state, &cancel).unwrap_err().code(),
            "INVALID_REQUIREMENT"
        );
        state = fixture().1;
        state.actions[0].motors[0].target = 2.; // past the declared [0, 1] limit
        assert!(run(&revision, &state, &cancel).is_err());
    }
}
