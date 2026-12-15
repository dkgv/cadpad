//! Placed claims on real geometry: an M8 screw, nut and washer written as
//! binary STLs into a temporary project folder, placed with the engine's own
//! candidates, then claims compiled and run against them.
use super::candidates::FixedRef;
use super::candidates::PlacementAsk;
use super::commands::{place_model, remove_placement, suggest_placements};
use super::eval::fill_placed_results;
use super::sync::placements_changed;
use super::world::PlacementWorld;
use crate::mates::test_meshes::{iso_nut, iso_screw, washer};
use crate::mates::types::Mesh;
use crate::placements::ChosenBy;
use crate::requirements::compile::{Compiled, compile};
use crate::requirements::diagnostics::{DiagnosticCode, Fix};
use crate::requirements::ir::{ModelRef, Requirement};
use crate::requirements::snapshot::{BuiltModel, ModelSnapshot, PartInfo, WorkspaceSnapshot};
use crate::requirements::{
    ChunkOptions, EvalResult, FakeExecutor, ProjectSettings, RequirementStatus, evaluate, run_plan,
};
use serde_json::{Value, json};
use std::path::Path;

fn stl(mesh: &Mesh) -> Vec<u8> {
    let mut bytes = vec![0u8; 80];
    bytes.extend((mesh.triangles.len() as u32).to_le_bytes());
    for t in 0..mesh.triangles.len() {
        bytes.extend([0u8; 12]);
        for corner in mesh.corners(t) {
            for c in corner.to_array() {
                bytes.extend((c as f32).to_le_bytes());
            }
        }
        bytes.extend([0u8; 2]);
    }
    bytes
}

fn project(files: &[(&str, Mesh)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join(".cadpad")).unwrap();
    for (name, mesh) in files {
        std::fs::write(dir.path().join(name), stl(mesh)).unwrap();
    }
    dir
}

fn model(entry: &str) -> ModelRef {
    ModelRef {
        entry: entry.into(),
        builder: "$file".into(),
    }
}

fn snapshot(dir: &Path, entries: &[&str]) -> WorkspaceSnapshot {
    let models = entries
        .iter()
        .map(|e| ModelSnapshot {
            model: model(e),
            label: None,
            build_error: None,
            built: Some(BuiltModel {
                parts: vec![PartInfo {
                    name: e.rsplit('/').next().unwrap().into(),
                    geometry_hash: "h".into(),
                    source: None,
                    fastener: None,
                    source_assets: vec![],
                }],
                ..Default::default()
            }),
        })
        .collect();
    WorkspaceSnapshot {
        models,
        placements: Some(std::sync::Arc::new(PlacementWorld::load(dir).unwrap())),
    }
}

fn part(entry: &str, instance: Option<&str>) -> Value {
    let mut p = json!({"model": {"entry": entry, "builder": "$file"}, "part": {"name": entry}});
    if let Some(i) = instance {
        p["instance"] = json!(i);
    }
    json!({ "part": p })
}

/// One claim between two STL parts.
fn requirement(rule: &str, a: Value, b: Value, extra: Value) -> Requirement {
    let entry = |v: &Value| v["part"]["model"]["entry"].as_str().unwrap().to_string();
    let (ea, eb) = (entry(&a), entry(&b));
    let text = format!("@[{ea}]({ea}#$file) against @[{eb}]({eb}#$file).");
    let n = text.chars().count();
    let (left, right) = match rule {
        "moves_freely" => ("moving", "against"),
        "clear_of" => ("a", "envelope"),
        _ => ("a", "b"),
    };
    let mut claim = json!({"id": "c1", "rule": rule, "span": [0, n], "args": {left: a, right: b}});
    for (k, v) in extra.as_object().cloned().unwrap_or_default() {
        if k == "pins" {
            claim[k] = v;
        } else {
            claim["args"][k] = v;
        }
    }
    serde_json::from_value(json!({
        "ir_version": 1, "id": "r1", "name": "n", "text": text, "claims": [claim]
    }))
    .unwrap()
}

fn compiled(req: &Requirement, snap: &WorkspaceSnapshot) -> Compiled {
    compile(req, snap, &ProjectSettings::default())
}

fn run(c: &Compiled, snap: &WorkspaceSnapshot) -> EvalResult {
    let plan = c.plan.as_ref().expect("a plan");
    let manifest = c.manifest.as_ref().expect("a manifest");
    let mut exec = FakeExecutor::new(|_, _| panic!("placed claims never reach the worker"));
    let mut raw = run_plan(plan, manifest, &mut exec, &ChunkOptions::default()).unwrap();
    fill_placed_results(plan, snap.placements.as_deref(), &mut raw);
    evaluate(plan, manifest, &raw, &ProjectSettings::default(), "r1", 0)
}

fn codes(c: &Compiled) -> Vec<DiagnosticCode> {
    c.diagnostics.iter().map(|d| d.code).collect()
}

fn choose(dir: &Path, moving: &str, fixed: FixedRef) -> super::commands::Placed {
    let world = PlacementWorld::load(dir).unwrap();
    let outcome =
        suggest_placements(&world, &model(moving), &fixed, &PlacementAsk::default()).unwrap();
    let pick = outcome
        .candidates
        .iter()
        .find(|c| c.valid)
        .unwrap_or_else(|| panic!("a valid candidate: {outcome:#?}"));
    place_model(
        dir,
        &world,
        &pick.candidate_id,
        &model(moving),
        &outcome.fixed,
        &PlacementAsk::default(),
        ChosenBy::User,
    )
    .unwrap()
}

fn screw_and_nut() -> tempfile::TempDir {
    project(&[
        ("screw.stl", iso_screw(48, 0.0)),
        ("nut.stl", iso_nut(48, 0.0)),
        ("washer.stl", washer(48)),
    ])
}

fn on_model(entry: &str) -> FixedRef {
    FixedRef::Model {
        model: model(entry),
    }
}

fn helix_candidate(
    outcome: &super::candidates::SuggestOutcome,
) -> &super::candidates::CandidateInfo {
    use super::candidates::FreedomInfo;
    outcome
        .candidates
        .iter()
        .find(|c| {
            c.valid
                && c.free
                    .iter()
                    .any(|f| matches!(f, FreedomInfo::Helix { .. }))
        })
        .unwrap_or_else(|| panic!("a valid helix candidate: {outcome:#?}"))
}

/// Screw (ground) and nut (on its thread, free along the helix), placed.
fn placed_nut() -> (tempfile::TempDir, String, String) {
    let dir = screw_and_nut();
    let world = PlacementWorld::load(dir.path()).unwrap();
    let o = suggest_placements(
        &world,
        &model("nut.stl"),
        &on_model("screw.stl"),
        &PlacementAsk::default(),
    )
    .unwrap();
    let pick = helix_candidate(&o).candidate_id.clone();
    let placed = place_model(
        dir.path(),
        &world,
        &pick,
        &model("nut.stl"),
        &o.fixed,
        &PlacementAsk::default(),
        ChosenBy::User,
    )
    .unwrap();
    assert_eq!(placed.saved.len(), 2, "the screw became the ground first");
    (dir, placed.saved[0].clone(), placed.instance)
}

fn nut_vs_screw(rule: &str, extra: Value) -> Requirement {
    requirement(rule, part("nut.stl", None), part("screw.stl", None), extra)
}

#[test]
fn unplaced_models_defer_search_and_explicit_search_finds_the_helix() {
    let dir = screw_and_nut();
    // The global search cache is content-addressed. Vary the STL header
    // so another screw-and-nut test cannot finish this request first.
    let screw = dir.path().join("screw.stl");
    let mut bytes = std::fs::read(&screw).unwrap();
    bytes[..16].copy_from_slice(b"cold-search-test");
    std::fs::write(&screw, bytes).unwrap();
    let snap = snapshot(dir.path(), &["screw.stl", "nut.stl"]);
    let c = compiled(&nut_vs_screw("no_overlap", json!({})), &snap);
    assert_eq!(
        codes(&c),
        [DiagnosticCode::ENeedsPlacement],
        "{:?}",
        c.diagnostics
    );
    let Some(Fix::ChoosePlacement {
        moving,
        fixed,
        intent,
        faces,
        candidates,
        auto_place,
        search_pending,
        ..
    }) = &c.diagnostics[0].fix
    else {
        panic!("a placement choice: {:?}", c.diagnostics[0]);
    };
    assert!(candidates.is_empty() && auto_place.is_none());
    assert_eq!(*search_pending, Some(true));
    let ask = PlacementAsk {
        intent: *intent,
        faces: faces.clone(),
    };
    let world = snap.placements.as_deref().unwrap();
    let stopped = std::sync::atomic::AtomicBool::new(false);
    let cancelled = super::candidates::search(
        world,
        moving,
        fixed,
        &ask,
        None,
        super::candidates::SearchControl {
            cancelled: &|| stopped.load(std::sync::atomic::Ordering::Relaxed),
            progress: &|_| stopped.store(true, std::sync::atomic::Ordering::Relaxed),
        },
    );
    assert!(matches!(cancelled, Err(why) if why == super::candidates::SEARCH_CANCELLED));
    let outcome = suggest_placements(world, moving, fixed, &ask).unwrap();
    let candidates = &outcome.candidates;
    assert!(
        candidates.iter().any(|c| c.valid
            && c.free.iter().any(|f| matches!(
                f,
                super::candidates::FreedomInfo::Helix { range: Some(_), .. }
            ))),
        "{candidates:#?}"
    );
    let ids: std::collections::BTreeSet<_> = candidates.iter().map(|c| &c.candidate_id).collect();
    assert_eq!(ids.len(), candidates.len(), "stable, unique candidate ids");
    assert!(
        candidates
            .iter()
            .all(|c| !c.distinguishing.is_empty() && !c.evidence.is_empty())
    );
    assert!(
        outcome.auto_place.is_none(),
        "several are valid: the user chooses"
    );
    // A cached search still leaves compilation independent of candidates.
    let again = compiled(&nut_vs_screw("no_overlap", json!({})), &snap);
    assert_eq!(c.diagnostics, again.diagnostics);
}

#[test]
fn placing_then_compiling_runs_and_passes_over_the_whole_helix() {
    let (dir, _, nut) = placed_nut();
    let snap = snapshot(dir.path(), &["screw.stl", "nut.stl"]);
    let c = compiled(&nut_vs_screw("no_overlap", json!({})), &snap);
    assert!(!c.has_errors(), "{:?}", c.diagnostics);
    let plan = c.plan.as_ref().unwrap();
    assert_eq!(plan.claims[0].primitive, "placed_overlap");
    assert!(plan.requires.placements.contains_key(&nut));
    let result = run(&c, &snap);
    assert_eq!(
        result.body.status,
        RequirementStatus::Met,
        "{:#?}",
        result.body
    );
    let worst = result.body.primitives[0].worst.as_ref().unwrap();
    assert!(worst.value.unwrap().value <= 0.01, "{worst:?}");
}

#[test]
fn a_nut_swept_through_a_washer_fails_with_the_worst_position() {
    let (dir, screw, _nut) = placed_nut();
    choose(
        dir.path(),
        "washer.stl",
        FixedRef::Instance { instance: screw },
    );
    let snap = snapshot(dir.path(), &["screw.stl", "nut.stl", "washer.stl"]);
    let req = requirement(
        "no_overlap",
        part("nut.stl", None),
        part("washer.stl", None),
        json!({}),
    );
    let c = compiled(&req, &snap);
    assert!(!c.has_errors(), "{:?}", c.diagnostics);
    let result = run(&c, &snap);
    assert_eq!(
        result.body.status,
        RequirementStatus::NotMet,
        "{:#?}",
        result.body
    );
    let f = &result.body.findings[0];
    let evidence = f.evidence.as_deref().unwrap();
    assert!(
        evidence.contains("overlap") && evidence.contains("helix advance"),
        "{evidence}"
    );
    assert!(f.worst_value.as_ref().unwrap().value > 0.01);
}

#[test]
fn a_replay_poses_both_meshes_at_the_worst_overlap() {
    let (dir, screw, _nut) = placed_nut();
    choose(
        dir.path(),
        "washer.stl",
        FixedRef::Instance { instance: screw },
    );
    let snap = snapshot(dir.path(), &["screw.stl", "nut.stl", "washer.stl"]);
    let req = requirement(
        "no_overlap",
        part("nut.stl", None),
        part("washer.stl", None),
        json!({}),
    );
    let c = compiled(&req, &snap);
    let result = run(&c, &snap);
    let claim = c
        .plan
        .as_ref()
        .unwrap()
        .claims
        .iter()
        .find(|claim| claim.primitive == "placed_overlap")
        .unwrap();
    let world = snap.placements.as_deref().unwrap();
    let replay = super::replay::placed_replay(world, claim).unwrap();
    assert_eq!(replay.check, "overlap");
    // The same worst value the run reported.
    let worst = result.body.findings[0].worst_value.as_ref().unwrap().value;
    assert!(
        (replay.value_mm - worst).abs() < 1e-9,
        "{} vs {worst}",
        replay.value_mm
    );
    assert_eq!(replay.sides.len(), 2);
    assert!(replay.sides[0].path.ends_with("nut.stl"));
    assert!(replay.sides[1].path.ends_with("washer.stl"));
    // Overlapping parts meet at one point.
    assert_eq!(replay.point_a, replay.point_b);
    use base64::Engine;
    let b64 = base64::engine::general_purpose::STANDARD;
    for side in &replay.sides {
        let positions = b64.decode(&side.positions).unwrap();
        let indices = b64.decode(&side.indices).unwrap();
        assert!(!positions.is_empty() && positions.len() % 12 == 0);
        assert!(!indices.is_empty() && indices.len() % 12 == 0);
    }
}

#[test]
fn a_clearance_claim_reports_the_minimum_over_the_range() {
    let (dir, _, _) = placed_nut();
    let snap = snapshot(dir.path(), &["screw.stl", "nut.stl"]);
    let req = nut_vs_screw(
        "moves_freely",
        json!({"over": {"states": {"kind": "rest"}}, "clearance": {"compare": {"op": ">=", "value": {"value": 0.5, "unit": "mm", "source": "text"}}}}),
    );
    let c = compiled(&req, &snap);
    assert!(!c.has_errors(), "{:?}", c.diagnostics);
    let result = run(&c, &snap);
    assert_eq!(
        result.body.status,
        RequirementStatus::NotMet,
        "{:#?}",
        result.body
    );
    let clearance = result
        .body
        .primitives
        .iter()
        .find(|p| p.primitive == "placed_clearance")
        .unwrap();
    let value = clearance.worst.as_ref().unwrap().value.unwrap().value;
    assert!((0.0..0.5).contains(&value), "{value}");
    let f = result
        .body
        .findings
        .iter()
        .find(|f| f.primitive == "placed_clearance")
        .unwrap();
    assert!(
        f.evidence
            .as_deref()
            .unwrap()
            .contains("smallest clearance")
    );
}

#[test]
fn a_symmetric_washer_collapses_its_twin_faces() {
    let dir = screw_and_nut();
    let world = PlacementWorld::load(dir.path()).unwrap();
    let o = suggest_placements(
        &world,
        &model("washer.stl"),
        &on_model("screw.stl"),
        &PlacementAsk::default(),
    )
    .unwrap();
    assert!(o.equivalents_collapsed > 0, "{o:#?}");
    let ids: std::collections::BTreeSet<_> = o.candidates.iter().map(|c| &c.candidate_id).collect();
    assert_eq!(ids.len(), o.candidates.len());
}

fn helix_range(dir: &Path, instance: &str) -> [f64; 2] {
    use super::candidates::FreedomInfo;
    let world = PlacementWorld::load(dir).unwrap();
    let listed = super::commands::list_placements(&world);
    let info = listed
        .placements
        .iter()
        .find(|p| p.instance == instance)
        .unwrap();
    info.free
        .iter()
        .find_map(|f| match f {
            FreedomInfo::Helix { range: Some(r), .. } => Some(*r),
            _ => None,
        })
        .expect("a bounded helix")
}

#[test]
fn a_pin_is_evaluated_at_its_position_only() {
    let (dir, screw, nut) = placed_nut();
    choose(
        dir.path(),
        "washer.stl",
        FixedRef::Instance { instance: screw },
    );
    let snap = snapshot(dir.path(), &["screw.stl", "nut.stl", "washer.stl"]);
    let [lo, hi] = helix_range(dir.path(), &nut);
    let pinned = |advance: f64| {
        let req = requirement(
            "no_overlap",
            part("nut.stl", None),
            part("washer.stl", None),
            json!({"pins": [{"kind": "helix", "advance_mm": advance}]}),
        );
        let c = compiled(&req, &snap);
        assert!(!c.has_errors(), "{:?}", c.diagnostics);
        run(&c, &snap)
    };
    let low = pinned(lo + 0.3);
    let high = pinned(hi - 0.3);
    let statuses = [low.body.status, high.body.status];
    assert!(
        statuses.contains(&RequirementStatus::Met) && statuses.contains(&RequirementStatus::NotMet),
        "one end of the thread meets the washer, the other does not: {statuses:?}"
    );
    let failing = if low.body.status == RequirementStatus::NotMet {
        &low
    } else {
        &high
    };
    let evidence = failing.body.findings[0].evidence.as_deref().unwrap();
    assert!(evidence.contains("pinned at helix"), "{evidence}");
    assert!(
        evidence.contains(": 1 positions"),
        "only one position was evaluated: {evidence}"
    );
    // A pin outside the range is an error, not a pass.
    let outside = pinned(hi + 5.0);
    assert_ne!(outside.body.status, RequirementStatus::Met);
}

#[test]
fn two_instances_of_a_file_are_ambiguous_until_an_instance_id_is_given() {
    let (dir, screw, nut1) = placed_nut();
    let second = choose(
        dir.path(),
        "nut.stl",
        FixedRef::Instance { instance: screw },
    );
    let nut2 = second.instance;
    assert_ne!(nut1, nut2);
    let snap = snapshot(dir.path(), &["screw.stl", "nut.stl"]);
    let c = compiled(&nut_vs_screw("no_overlap", json!({})), &snap);
    let d = c
        .diagnostics
        .iter()
        .find(|d| d.code == DiagnosticCode::EInstanceAmbiguous)
        .unwrap_or_else(|| panic!("{:?}", c.diagnostics));
    let Some(Fix::ChooseInstance { options, .. }) = &d.fix else {
        panic!("{d:?}");
    };
    let mut ids: Vec<_> = options.iter().map(|o| o.instance.clone()).collect();
    ids.sort();
    let mut expected = vec![nut1.clone(), nut2.clone()];
    expected.sort();
    assert_eq!(ids, expected, "one fix per instance id");
    assert!(options.iter().all(|o| !o.distinguishing.is_empty()));
    assert_eq!(options[0].edit.at, "claims[0].args.a.part.instance");
    // Naming an instance compiles.
    let req = requirement(
        "no_overlap",
        part("nut.stl", Some(&nut1)),
        part("screw.stl", None),
        json!({}),
    );
    let ok = compiled(&req, &snap);
    assert!(!ok.has_errors(), "{:?}", ok.diagnostics);
    assert!(
        ok.print.as_ref().unwrap().render().contains(&nut1),
        "the print names the instance"
    );
    // An unknown instance is its own error.
    let req = requirement(
        "no_overlap",
        part("nut.stl", Some("inst_000000000000")),
        part("screw.stl", None),
        json!({}),
    );
    let unknown = compiled(&req, &snap);
    assert!(
        unknown
            .diagnostics
            .iter()
            .any(|d| d.code == DiagnosticCode::EInstanceUnknown)
    );
}

#[test]
fn re_exporting_the_nut_makes_the_result_stale_until_it_runs_again() {
    let (dir, _, nut) = placed_nut();
    let req = nut_vs_screw("no_overlap", json!({}));
    let snap = snapshot(dir.path(), &["screw.stl", "nut.stl"]);
    let before = compiled(&req, &snap);
    assert_eq!(run(&before, &snap).body.status, RequirementStatus::Met);
    let hash_before = before.plan.as_ref().unwrap().content_hash();
    // The same nut, exported with its triangles in another order.
    let mut mesh = iso_nut(48, 0.0);
    mesh.triangles.reverse();
    std::fs::write(dir.path().join("nut.stl"), stl(&mesh)).unwrap();
    let sync = placements_changed(dir.path(), &[("r1".to_string(), req.clone())]).unwrap();
    assert!(sync.instances.contains(&nut), "{sync:?}");
    assert_eq!(sync.requirements, ["r1"], "{sync:?}");
    let snap = snapshot(dir.path(), &["screw.stl", "nut.stl"]);
    let after = compiled(&req, &snap);
    assert!(!after.has_errors(), "{:?}", after.diagnostics);
    assert_ne!(
        after.plan.as_ref().unwrap().content_hash(),
        hash_before,
        "the stored result no longer matches the plan: stale"
    );
    assert_eq!(run(&after, &snap).body.status, RequirementStatus::Met);
}

#[test]
fn deleting_the_screw_sends_requirements_back_to_needs_placement_with_the_reason() {
    let (dir, _, _) = placed_nut();
    let req = nut_vs_screw("no_overlap", json!({}));
    std::fs::remove_file(dir.path().join("screw.stl")).unwrap();
    let snap = snapshot(dir.path(), &["screw.stl", "nut.stl"]);
    let c = compiled(&req, &snap);
    let d = c
        .diagnostics
        .iter()
        .find(|d| d.code == DiagnosticCode::ENeedsPlacement)
        .unwrap_or_else(|| panic!("{:?}", c.diagnostics));
    assert!(d.message.contains("dormant"), "{}", d.message);
    let problems = super::resolve::problems_for(&req, &snap);
    assert!(!problems.needs_placement.is_empty(), "{problems:?}");
    assert!(
        problems
            .needs_placement
            .iter()
            .any(|p| p.contains("dormant"))
    );
}

#[test]
fn the_engine_places_only_a_single_valid_candidate() {
    let dir = screw_and_nut();
    let world = PlacementWorld::load(dir.path()).unwrap();
    let o = suggest_placements(
        &world,
        &model("nut.stl"),
        &on_model("screw.stl"),
        &PlacementAsk::default(),
    )
    .unwrap();
    assert!(o.valid > 1, "{o:#?}");
    assert!(o.auto_place.is_none());
    let pick = helix_candidate(&o).candidate_id.clone();
    let refused = place_model(
        dir.path(),
        &world,
        &pick,
        &model("nut.stl"),
        &o.fixed,
        &PlacementAsk::default(),
        ChosenBy::Engine,
    )
    .unwrap_err()
    .to_string();
    assert!(refused.contains("user's decision"), "{refused}");
    assert!(
        crate::placements::load_all(dir.path()).unwrap().is_empty(),
        "nothing was saved"
    );
    // A made-up id is refused too.
    let unknown = place_model(
        dir.path(),
        &world,
        "cand_000000000000",
        &model("nut.stl"),
        &o.fixed,
        &PlacementAsk::default(),
        ChosenBy::User,
    );
    assert!(unknown.is_err());
    // The invariant: auto_place is set exactly when one candidate is valid.
    let w = suggest_placements(
        &world,
        &model("washer.stl"),
        &on_model("screw.stl"),
        &PlacementAsk::default(),
    )
    .unwrap();
    assert_eq!(w.auto_place.is_some(), w.valid == 1);
}

#[test]
fn removing_a_placement_is_refused_while_dependents_exist() {
    let (dir, screw, nut) = placed_nut();
    let world = PlacementWorld::load(dir.path()).unwrap();
    let refused = remove_placement(dir.path(), &world, &screw, &[])
        .unwrap_err()
        .to_string();
    assert!(refused.contains(&nut), "{refused}");
    let by_req = requirement(
        "no_overlap",
        part("nut.stl", Some(&nut)),
        part("screw.stl", None),
        json!({}),
    );
    let used = remove_placement(dir.path(), &world, &nut, &[("r1".into(), by_req)])
        .unwrap_err()
        .to_string();
    assert!(used.contains("r1"), "{used}");
    assert_eq!(
        remove_placement(dir.path(), &world, &nut, &[]).unwrap(),
        "nut.stl"
    );
}

/// Geometry as the project's source reads it, except that the nut's shell has
/// a hole in it (the placement was made before the file was damaged).
struct OpenNut(std::sync::Arc<dyn crate::placements::FeatureSource + Send + Sync>);

impl crate::placements::FeatureSource for OpenNut {
    fn geometry(
        &self,
        path: &str,
        fingerprint: &str,
    ) -> Option<std::sync::Arc<crate::placements::PartGeometry>> {
        let real = self.0.geometry(path, fingerprint)?;
        if path != "nut.stl" {
            return Some(real);
        }
        let mut open = (*real).clone();
        let n = open.mesh.triangles.len();
        open.mesh.triangles.remove(n / 3);
        Some(std::sync::Arc::new(open))
    }
}

#[test]
fn an_open_mesh_cannot_be_verified() {
    let (dir, _, _) = placed_nut();
    let real = super::world::shared_source(dir.path());
    let world = PlacementWorld::from_parts(
        dir.path(),
        crate::placements::current_files(dir.path()).unwrap(),
        crate::placements::load_all(dir.path()).unwrap(),
        std::sync::Arc::new(OpenNut(real)),
    );
    let mut snap = snapshot(dir.path(), &["screw.stl", "nut.stl"]);
    snap.placements = Some(std::sync::Arc::new(world));
    let req = nut_vs_screw("no_overlap", json!({}));
    let c = compiled(&req, &snap);
    assert!(!c.has_errors(), "{:?}", c.diagnostics);
    let result = run(&c, &snap);
    assert_ne!(
        result.body.status,
        RequirementStatus::Met,
        "{:#?}",
        result.body
    );
    let f = result
        .body
        .findings
        .first()
        .unwrap_or_else(|| panic!("{:#?}", result.body));
    assert!(f.cannot_verify, "{f:?}");
    assert!(
        f.evidence.as_deref().unwrap().contains("open mesh"),
        "{f:?}"
    );
}

/// A re-exported file that is open is not carried over silently: the
/// placement asks for review and says why.
#[test]
fn an_edited_open_mesh_sends_the_placement_to_review() {
    let (dir, _, _) = placed_nut();
    let mut open = iso_nut(48, 0.0);
    let n = open.triangles.len();
    open.triangles.remove(n / 3);
    std::fs::write(dir.path().join("nut.stl"), stl(&open)).unwrap();
    placements_changed(dir.path(), &[]).unwrap();
    let snap = snapshot(dir.path(), &["screw.stl", "nut.stl"]);
    let req = nut_vs_screw("no_overlap", json!({}));
    let c = compiled(&req, &snap);
    assert!(
        c.diagnostics.iter().any(
            |d| d.code == DiagnosticCode::ENeedsPlacement && d.message.contains("needs review")
        )
    );
    assert!(
        !super::resolve::problems_for(&req, &snap)
            .needs_review
            .is_empty()
    );
}

/// Place `moving` on `fixed` by the first valid candidate that leaves a slide.
fn place_valid_slide(dir: &Path, moving: &str, fixed: FixedRef) -> String {
    use super::candidates::FreedomInfo;
    let world = PlacementWorld::load(dir).unwrap();
    let o = suggest_placements(&world, &model(moving), &fixed, &PlacementAsk::default()).unwrap();
    let pick = o
        .candidates
        .iter()
        .find(|c| {
            c.valid
                && c.mates.len() == 1
                && c.free
                    .iter()
                    .any(|f| matches!(f, FreedomInfo::Slide { .. }))
        })
        .unwrap_or_else(|| panic!("a valid candidate with a slide: {o:#?}"));
    place_model(
        dir,
        &world,
        &pick.candidate_id,
        &model(moving),
        &o.fixed,
        &PlacementAsk::default(),
        ChosenBy::User,
    )
    .unwrap()
    .instance
}

/// Move where the stored record of `instance` is hinted along its slide
/// (`shift_of(range)` mm from the reference), optionally as a new instance
/// that is a copy of it: the records of a placement with the same mates at
/// another point of its free range, which no candidate can produce once the
/// first is placed.
fn rehint(dir: &Path, instance: &str, shift_of: impl Fn([f64; 2]) -> f64, copy: bool) -> String {
    use crate::mates::types::Freedom;
    let world = PlacementWorld::load(dir).unwrap();
    let mut p = world.find(instance).unwrap().clone();
    let motion = super::motion::motion_of(&world, &p).unwrap().unwrap();
    let (direction, range) = motion
        .freedoms
        .iter()
        .find_map(|f| match f {
            Freedom::Slide {
                direction,
                range: Some(r),
            } => Some((*direction, *r)),
            _ => None,
        })
        .expect("a slide");
    let pose = crate::mates::types::Pose::new(
        glam::DQuat::IDENTITY,
        glam::DVec3::from_array(direction).normalize() * shift_of(range),
    )
    .then_after(&motion.reference);
    if copy {
        p.id = crate::placements::new_placement_id();
        p.instance = crate::placements::new_instance_id();
    }
    let mut all = crate::placements::load_all(dir).unwrap();
    all.retain(|q| q.id != p.id);
    all.push(p.clone());
    let context = crate::placements::context_of(&all, &p.instance);
    let mesh = world.geometry(&p).unwrap().mesh.clone();
    let partner = world.find(&p.partners()[0].instance).unwrap();
    let upstream = world.geometry(partner).unwrap().mesh.clone();
    p.hint = Some(crate::placements::PoseHint::capture(
        &mesh, &pose, context, &upstream,
    ));
    crate::placements::save(dir, &p).unwrap();
    p.instance
}

fn positions_in(evidence: &str) -> usize {
    let (head, _) = evidence.split_once(" positions").expect("a position count");
    head.rsplit(": ").next().unwrap().trim().parse().unwrap()
}

#[test]
fn two_rings_on_a_rod_sweep_both_slides_and_skip_the_symmetric_spins() {
    use crate::mates::test_meshes::{cylinder, tube};
    let dir = project(&[
        ("rod.stl", cylinder(48, 4.0, 8.0)),
        ("ring.stl", tube(48, 4.05, 7.0, 3.0)),
    ]);
    let r1 = place_valid_slide(dir.path(), "ring.stl", on_model("rod.stl"));
    // The second ring has the same mates, at the other end of the rod.
    let r2 = rehint(dir.path(), &r1, |r| r[1] - 0.1, true);
    rehint(dir.path(), &r1, |r| r[0] + 0.1, false);
    let snap = snapshot(dir.path(), &["rod.stl", "ring.stl"]);
    let claim = |pins: Value| {
        requirement(
            "no_overlap",
            part("ring.stl", Some(&r1)),
            part("ring.stl", Some(&r2)),
            json!({ "pins": pins }),
        )
    };
    let c = compiled(&claim(json!([])), &snap);
    assert!(!c.has_errors(), "{:?}", c.diagnostics);
    let result = run(&c, &snap);
    assert_eq!(
        result.body.status,
        RequirementStatus::NotMet,
        "{:#?}",
        result.body
    );
    let f = &result.body.findings[0];
    let evidence = f.evidence.as_deref().unwrap();
    // Both parameters are reported, one per instance.
    assert!(
        evidence.contains(&format!("of {r1}")) && evidence.contains(&format!("of {r2}")),
        "{evidence}"
    );
    // 51 x 51 slide positions; the rings' spins are not swept.
    assert_eq!(positions_in(evidence), 51 * 51, "{evidence}");
    assert!(evidence.contains("rotationally symmetric"), "{evidence}");
    // Fixing both slides far apart passes, at one position.
    let apart = compiled(
        &claim(json!([
            {"kind": "slide", "mm": -2.4, "instance": r1},
            {"kind": "slide", "mm": 2.4, "instance": r2},
        ])),
        &snap,
    );
    assert!(!apart.has_errors(), "{:?}", apart.diagnostics);
    let apart = run(&apart, &snap);
    assert_eq!(
        apart.body.status,
        RequirementStatus::Met,
        "{:#?}",
        apart.body
    );
    // Pinning one leaves the other swept.
    let one = compiled(
        &claim(json!([{"kind": "slide", "mm": 0.0, "instance": r1}])),
        &snap,
    );
    let one = run(&one, &snap);
    assert_eq!(one.body.status, RequirementStatus::NotMet);
    assert_eq!(
        positions_in(one.body.findings[0].evidence.as_deref().unwrap()),
        51
    );
    // A pin that fits no parameter is an error, not a pass.
    let bad = compiled(&claim(json!([{"kind": "helix", "advance_mm": 1.0}])), &snap);
    assert_ne!(run(&bad, &snap).body.status, RequirementStatus::Met);
}

#[test]
fn a_motion_too_large_to_check_densely_asks_for_a_pin() {
    let (dir, screw, nut) = placed_nut();
    // The washer's slide runs through the nut, so it can only be placed
    // while the nut is away; the nut's record comes back after it.
    let nut_record = crate::placements::load_all(dir.path())
        .unwrap()
        .into_iter()
        .find(|p| p.instance == nut)
        .unwrap();
    let world = PlacementWorld::load(dir.path()).unwrap();
    remove_placement(dir.path(), &world, &nut, &[]).unwrap();
    let washer = place_valid_slide(
        dir.path(),
        "washer.stl",
        FixedRef::Instance { instance: screw },
    );
    rehint(dir.path(), &washer, |r| 0.9 * r[1], false);
    crate::placements::save(dir.path(), &nut_record).unwrap();
    let snap = snapshot(dir.path(), &["screw.stl", "nut.stl", "washer.stl"]);
    let req = requirement(
        "no_overlap",
        part("nut.stl", None),
        part("washer.stl", None),
        json!({}),
    );
    let c = compiled(&req, &snap);
    assert!(!c.has_errors(), "{:?}", c.diagnostics);
    let result = run(&c, &snap);
    assert_ne!(
        result.body.status,
        RequirementStatus::Met,
        "never a pass on a coarse sweep"
    );
    let f = result
        .body
        .findings
        .first()
        .unwrap_or_else(|| panic!("{:#?}", result.body));
    assert!(f.cannot_verify, "{f:?}");
    let evidence = f.evidence.as_deref().unwrap();
    assert!(
        evidence.contains("too large") && evidence.contains("Pin"),
        "{evidence}"
    );
    assert!(
        evidence.contains(&nut) && evidence.contains(&washer),
        "{evidence}"
    );
    // Pinning the nut's helix leaves only the washer's slide: densely checkable.
    let [lo, _] = helix_range(dir.path(), &nut);
    let req = requirement(
        "no_overlap",
        part("nut.stl", None),
        part("washer.stl", None),
        json!({"pins": [{"kind": "helix", "advance_mm": lo + 0.3, "instance": nut}]}),
    );
    let c = compiled(&req, &snap);
    let result = run(&c, &snap);
    assert!(
        result.body.findings.iter().all(|f| !f.cannot_verify),
        "{:#?}",
        result.body
    );
}

/// Release-mode timing: a helix sweep of a nut on a screw at high
/// tessellation, with the old per-sample `overlap` and the new
/// `overlap_depth` (clearance first). Run with
/// `SEGMENTS=1200 cargo test -p cadpad-core --lib --release -- --ignored --nocapture sweep_timing`.
#[test]
#[ignore = "timing; run with --release -- --ignored --nocapture"]
fn sweep_timing_on_large_meshes() {
    use crate::mates::measure::{PreparedMesh, overlap, overlap_depth};
    let segments: usize = std::env::var("SEGMENTS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1200);
    let (screw, nut) = (iso_screw(segments, 0.0), iso_nut(segments, 0.0));
    let (ps, pn) = (
        PreparedMesh::new(&screw).unwrap(),
        PreparedMesh::new(&nut).unwrap(),
    );
    eprintln!(
        "triangles: screw {} nut {}",
        ps.triangle_count(),
        pn.triangle_count()
    );
    let axis = glam::DVec3::Z;
    let poses: Vec<crate::mates::types::Pose> = (0..339)
        .map(|i| {
            super::motion::screw(
                glam::DVec3::ZERO,
                axis,
                1.25,
                -6.6 + 13.2 * i as f64 / 338.0,
            )
        })
        .collect();
    let t = std::time::Instant::now();
    let fast: Vec<f64> = poses
        .iter()
        .map(|p| overlap_depth(&pn, p, &ps, &crate::mates::types::Pose::IDENTITY).unwrap())
        .collect();
    let fast_total = t.elapsed();
    let sample = 12;
    let t = std::time::Instant::now();
    let slow: Vec<f64> = poses
        .iter()
        .step_by(poses.len() / sample)
        .map(|p| {
            let o = overlap(&pn, p, &ps, &crate::mates::types::Pose::IDENTITY).unwrap();
            if o.overlaps() { o.depth } else { 0.0 }
        })
        .collect();
    let slow_each = t.elapsed() / slow.len() as u32;
    for (k, s) in slow.iter().enumerate() {
        let f = fast[k * (poses.len() / sample)];
        assert!(
            (s - f).abs() < 1e-9,
            "sample {k}: overlap {s} vs overlap_depth {f}"
        );
    }
    eprintln!(
        "overlap: {slow_each:?} per position (x{} = {:?}); overlap_depth: {:?} for {} positions ({:?} each); worst depth {:.4}",
        poses.len(),
        slow_each * poses.len() as u32,
        fast_total,
        poses.len(),
        fast_total / poses.len() as u32,
        fast.iter().cloned().fold(0.0, f64::max)
    );
}

#[test]
fn overlap_depth_agrees_with_overlap_for_apart_touching_crossing_and_nested_parts() {
    use crate::mates::measure::{PreparedMesh, overlap, overlap_depth};
    use crate::mates::test_meshes::cuboid;
    use crate::mates::types::Pose;
    let big = PreparedMesh::new(&cuboid(20.0, 20.0, 20.0)).unwrap();
    let small = PreparedMesh::new(&cuboid(4.0, 4.0, 4.0)).unwrap();
    let at = |x: f64, y: f64, z: f64| Pose::new(glam::DQuat::IDENTITY, glam::DVec3::new(x, y, z));
    // cuboid() is centred on the origin or sits on it: probe a spread of offsets
    // covering apart, touching, crossing and nested placements.
    let mut seen = [false; 3];
    for x in [
        -40.0, -22.0, -12.0, -10.0, -9.0, -4.0, 0.0, 4.0, 9.0, 12.0, 30.0,
    ] {
        for z in [-30.0, -6.0, 0.0, 6.0, 25.0] {
            let p = at(x, 0.5, z);
            let o = overlap(&small, &p, &big, &Pose::IDENTITY).unwrap();
            let expected = if o.overlaps() { o.depth } else { 0.0 };
            let fast = overlap_depth(&small, &p, &big, &Pose::IDENTITY).unwrap();
            assert!(
                (fast - expected).abs() < 1e-9,
                "x={x} z={z}: {fast} vs {expected}"
            );
            seen[0] |= expected == 0.0;
            seen[1] |= o.surfaces_cross;
            seen[2] |= o.contained;
            let back = overlap_depth(&big, &Pose::IDENTITY, &small, &p).unwrap();
            assert!(
                (back - expected).abs() < 1e-9,
                "swapped x={x} z={z}: {back} vs {expected}"
            );
        }
    }
    assert_eq!(
        seen, [true; 3],
        "apart, crossing and nested were all exercised"
    );
    // Coincident and co-cylindrical surfaces (no triangle crosses another):
    // equal rings stacked at every offset, apart through identical.
    let ring = PreparedMesh::new(&crate::mates::test_meshes::tube(48, 4.05, 7.0, 3.0)).unwrap();
    let mut deepest = 0.0f64;
    for z in [0.0, 0.4, 1.0, 2.0, 2.9, 3.0, 3.1, 5.0] {
        let p = at(0.0, 0.0, z);
        let o = overlap(&ring, &p, &ring, &Pose::IDENTITY).unwrap();
        let expected = if o.overlaps() { o.depth } else { 0.0 };
        let fast = overlap_depth(&ring, &p, &ring, &Pose::IDENTITY).unwrap();
        assert!(
            (fast - expected).abs() < 1e-9,
            "rings at z={z}: {fast} vs {expected}"
        );
        deepest = deepest.max(expected);
    }
    assert!(deepest > 0.1, "stacked rings do overlap: {deepest}");
}

/// A STEP beam (read through its tessellation) placed end to end on an STL
/// slab, on the end face the user picked, then placed and read back.
#[test]
fn a_step_beam_goes_end_to_end_on_the_picked_face_of_an_stl_slab() {
    use crate::mates::test_meshes::cuboid;
    use crate::placements::{FileFeatureSource, tessellation_path};
    use crate::requirements::ir::{FaceRef, PlacementIntent};
    use std::sync::Arc;

    let dir = project(&[("slab.stl", cuboid(300.0, 40.0, 20.0))]);
    let step_bytes = b"ISO-10303-21; a stand-in for the STEP file".to_vec();
    std::fs::write(dir.path().join("beam_near.step"), &step_bytes).unwrap();
    let tessellations = tempfile::tempdir().unwrap();
    std::fs::write(
        tessellation_path(
            tessellations.path(),
            &crate::portable::bytes_hash(&step_bytes),
        ),
        stl(&cuboid(120.0, 40.0, 20.0)),
    )
    .unwrap();
    let source = Arc::new(FileFeatureSource::new(dir.path()));
    source.use_tessellations(tessellations.path().to_path_buf());
    let world = PlacementWorld::load_with(dir.path(), source.clone()).unwrap();

    // The slab's +x end, as find_model_face would name it.
    let slab = super::faces::model_faces(&world, &model("slab.stl")).unwrap();
    let end = slab
        .faces
        .iter()
        .find(|f| f.roles.contains(&"end".to_string()) && f.normal.unwrap()[0] > 0.99)
        .unwrap();
    let ask = PlacementAsk {
        intent: PlacementIntent::EndToEnd,
        faces: vec![FaceRef::new(model("slab.stl"), end.face.clone())],
    };
    let o = suggest_placements(
        &world,
        &model("beam_near.step"),
        &on_model("slab.stl"),
        &ask,
    )
    .unwrap();
    assert!(o.valid >= 1, "{o:#?}");
    for c in o.candidates.iter().filter(|c| c.valid) {
        // Out from the picked end only, in line with the slab.
        let lo = c.pose.apply(glam::DVec3::new(-60.0, -20.0, -10.0));
        let hi = c.pose.apply(glam::DVec3::new(60.0, 20.0, 10.0));
        assert!(lo.x.min(hi.x) >= 150.0 - 1e-3, "{lo} {hi}");
        assert!((lo.y.min(hi.y) + 20.0).abs() < 1e-3 && (lo.z.min(hi.z) + 10.0).abs() < 1e-3);
    }
    let pick = o.candidates.iter().find(|c| c.valid).unwrap();
    let placed = place_model(
        dir.path(),
        &world,
        &pick.candidate_id,
        &model("beam_near.step"),
        &o.fixed,
        &ask,
        ChosenBy::User,
    )
    .unwrap();
    let back = PlacementWorld::load_with(dir.path(), source).unwrap();
    assert!(back.pose(&placed.instance).is_ok());
    // Without the face, a wrong face id is refused in plain words.
    let wrong = PlacementAsk {
        intent: PlacementIntent::Any,
        faces: vec![FaceRef::new(model("slab.stl"), "end_edge")],
    };
    let err = suggest_placements(
        &world,
        &model("beam_near.step"),
        &on_model("slab.stl"),
        &wrong,
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("has no face end_edge"), "{err}");
}

/// A nut STL and a screw that is a code model (`frame.py#screw`, read
/// through the tessellation of its build): "fits" written as `inside` is
/// corrected to `no_overlap`, the two are offered placements, and once
/// placed the claim runs on the meshes and passes.
#[test]
fn an_stl_nut_is_placed_on_a_code_model_screw_and_checked() {
    use crate::placements::{DerivedModel, FileFeatureSource, tessellation_path};
    use crate::requirements::placed::fixes::apply_ir_edit;
    use std::sync::Arc;

    let dir = project(&[("nut.stl", iso_nut(48, 0.0))]);
    std::fs::write(dir.path().join("frame.py"), "# builds the screw\n").unwrap();
    let tessellations = tempfile::tempdir().unwrap();
    let screw = stl(&iso_screw(48, 0.0));
    let fingerprint = crate::portable::bytes_hash(&screw);
    std::fs::write(
        tessellation_path(tessellations.path(), &fingerprint),
        &screw,
    )
    .unwrap();
    let source = Arc::new(FileFeatureSource::new(dir.path()));
    source.use_tessellations(tessellations.path().to_path_buf());
    source
        .record_derived(
            "frame.py#screw",
            DerivedModel {
                sources: "s1".into(),
                fingerprint: fingerprint.clone(),
            },
        )
        .unwrap();
    // The index survives a restart (a fresh source over the same folders).
    let fresh = FileFeatureSource::new(dir.path());
    fresh.use_tessellations(tessellations.path().to_path_buf());
    assert_eq!(
        fresh.derived("frame.py#screw").unwrap().fingerprint,
        fingerprint
    );

    let code = ModelRef {
        entry: "frame.py".into(),
        builder: "screw".into(),
    };
    let snap_of = |source: &Arc<FileFeatureSource>| {
        let models = [(model("nut.stl"), "nut.stl"), (code.clone(), "model")]
            .into_iter()
            .map(|(m, name)| ModelSnapshot {
                model: m,
                label: None,
                build_error: None,
                built: Some(BuiltModel {
                    parts: vec![PartInfo {
                        name: name.into(),
                        geometry_hash: "h".into(),
                        source: None,
                        fastener: None,
                        source_assets: vec![],
                    }],
                    ..Default::default()
                }),
            })
            .collect();
        WorkspaceSnapshot {
            models,
            placements: Some(Arc::new(
                PlacementWorld::load_with(dir.path(), source.clone()).unwrap(),
            )),
        }
    };
    let text = "@[nut.stl](nut.stl#$file) sits on @[frame.py / model](frame.py#screw).";
    let n = text.chars().count();
    let nut = json!({"part": {"model": {"entry": "nut.stl", "builder": "$file"}, "part": {"name": "nut.stl"}}});
    let frame = json!({"part": {"model": {"entry": "frame.py", "builder": "screw"}, "part": {"name": "model"}}});
    let inside: Requirement = serde_json::from_value(json!({
        "ir_version": 1, "id": "r1", "name": "n", "text": text,
        "claims": [{"id": "c1", "rule": "inside", "span": [0, n], "args": {"a": nut, "envelope": frame}}]
    }))
    .unwrap();

    // `inside` between placed models is normalized to `no_overlap` by the
    // compiler itself: no error, and the compiled IR is what is approved.
    let snap = snap_of(&source);
    let c = compiled(&inside, &snap);
    assert!(
        !c.diagnostics
            .iter()
            .any(|d| d.code == DiagnosticCode::ETypeKind),
        "{:?}",
        c.diagnostics
    );
    assert_eq!(c.requirement.claims[0].rule, "no_overlap");
    assert!(c.requirement.claims[0].args.contains_key("b"));
    assert!(!c.requirement.claims[0].args.contains_key("envelope"));
    let fits = inside.clone();

    // Not placed yet: the engine offers placements of the nut on the code model.
    let c = compiled(&fits, &snap);
    assert_eq!(
        codes(&c),
        [DiagnosticCode::ENeedsPlacement],
        "{:?}",
        c.diagnostics
    );
    let Some(Fix::ChoosePlacement { moving, fixed, .. }) = &c.diagnostics[0].fix else {
        panic!("a placement choice: {:?}", c.diagnostics[0]);
    };
    assert_eq!(moving, &model("nut.stl"));
    let world = PlacementWorld::load_with(dir.path(), source.clone()).unwrap();
    let o = suggest_placements(&world, moving, fixed, &PlacementAsk::default()).unwrap();
    let pick = helix_candidate(&o).candidate_id.clone();
    let placed = place_model(
        dir.path(),
        &world,
        &pick,
        moving,
        &o.fixed,
        &PlacementAsk::default(),
        ChosenBy::User,
    )
    .unwrap();
    let ground = PlacementWorld::load_with(dir.path(), source.clone()).unwrap();
    assert!(
        ground.instances_of("frame.py#screw").len() == 1,
        "the code model is the ground: {:?}",
        ground.placements
    );

    // Placed: the claim compiles to a mesh check and passes.
    let snap = snap_of(&source);
    let c = compiled(&fits, &snap);
    assert!(!c.has_errors(), "{:?}", c.diagnostics);
    assert_eq!(
        c.plan.as_ref().unwrap().claims[0].primitive,
        "placed_overlap"
    );
    let result = run(&c, &snap);
    assert_eq!(
        result.body.status,
        RequirementStatus::Met,
        "{:#?}",
        result.body
    );
    assert!(placed.saved.len() == 2);
}

/// A 40 x 40 x 20 block (centred on the origin) with a 12 x 12 x 10 pocket
/// open at the top: floor at z = 0, walls up to z = 10.
fn pocket_block() -> Mesh {
    let mut soup: Vec<[[f32; 3]; 3]> = Vec::new();
    let mut quad = |a: [f32; 3], b: [f32; 3], c: [f32; 3], d: [f32; 3]| {
        soup.push([a, b, c]);
        soup.push([a, c, d]);
    };
    let (o, p, z0, z1, zb) = (20.0f32, 6.0f32, -10.0f32, 10.0f32, 0.0f32);
    // Outside: bottom, four sides, top ring (four strips round the pocket).
    quad([-o, -o, z0], [-o, o, z0], [o, o, z0], [o, -o, z0]);
    quad([-o, -o, z0], [o, -o, z0], [o, -o, z1], [-o, -o, z1]);
    quad([o, -o, z0], [o, o, z0], [o, o, z1], [o, -o, z1]);
    quad([o, o, z0], [-o, o, z0], [-o, o, z1], [o, o, z1]);
    quad([-o, o, z0], [-o, -o, z0], [-o, -o, z1], [-o, o, z1]);
    quad([-o, -o, z1], [o, -o, z1], [o, -p, z1], [-o, -p, z1]);
    quad([-o, p, z1], [o, p, z1], [o, o, z1], [-o, o, z1]);
    quad([-o, -p, z1], [-p, -p, z1], [-p, p, z1], [-o, p, z1]);
    quad([p, -p, z1], [o, -p, z1], [o, p, z1], [p, p, z1]);
    // Pocket: floor and four walls, normals into the pocket.
    quad([-p, -p, zb], [p, -p, zb], [p, p, zb], [-p, p, zb]);
    quad([-p, -p, zb], [-p, -p, z1], [p, -p, z1], [p, -p, zb]);
    quad([p, -p, zb], [p, -p, z1], [p, p, z1], [p, p, zb]);
    quad([p, p, zb], [p, p, z1], [-p, p, z1], [-p, p, zb]);
    quad([-p, p, zb], [-p, p, z1], [-p, -p, z1], [-p, -p, zb]);
    Mesh::from_soup(&soup)
}

#[test]
fn several_fixed_faces_ask_for_the_cavity_they_bound() {
    use crate::mates::test_meshes::cuboid;
    use crate::requirements::ir::{FaceRef, PlacementIntent};

    let dir = project(&[
        ("block.stl", pocket_block()),
        ("nut.stl", cuboid(10.0, 10.0, 6.0)),
    ]);
    let world = PlacementWorld::load(dir.path()).unwrap();
    let faces = super::faces::model_faces(&world, &model("block.stl")).unwrap();
    // The four pocket walls: planes inside the pocket's box, facing sideways.
    let walls: Vec<FaceRef> = faces
        .faces
        .iter()
        .filter(|f| {
            let n = f.normal.unwrap_or([0.0; 3]);
            n[2].abs() < 0.1
                && f.center[0].abs() < 7.0
                && f.center[1].abs() < 7.0
                && f.center[2] > 0.0
        })
        .map(|f| FaceRef::new(model("block.stl"), f.face.clone()))
        .collect();
    assert_eq!(walls.len(), 4, "{faces:#?}");
    let ask_of = |faces: Vec<FaceRef>| PlacementAsk {
        intent: PlacementIntent::Any,
        faces,
    };
    let run = |faces: Vec<FaceRef>| {
        suggest_placements(
            &world,
            &model("nut.stl"),
            &on_model("block.stl"),
            &ask_of(faces),
        )
    };

    // All four walls: every candidate sits inside the pocket.
    let o = run(walls.clone()).unwrap();
    assert!(!o.candidates.is_empty(), "{o:#?}");
    for c in &o.candidates {
        let p = c.pose.apply(glam::DVec3::ZERO);
        assert!(
            p.x.abs() <= 6.5 && p.y.abs() <= 6.5 && p.z >= -0.5 && p.z <= 10.5,
            "outside the pocket: {p} {c:#?}"
        );
    }

    // One wall: as before, no region test; the answer can lie anywhere the
    // wall can be mated.
    let one = run(vec![walls[0].clone()]).unwrap();
    assert!(!one.candidates.is_empty(), "{one:#?}");

    // An unknown face still errors.
    let mut bad = walls.clone();
    bad.push(FaceRef::new(model("block.stl"), "plane_99"));
    let err = run(bad).unwrap_err().to_string();
    assert!(err.contains("has no face plane_99"), "{err}");
}

#[test]
fn placement_selection_resolves_both_inward_walls_in_order() {
    use super::faces::{FaceProbe, PlaneFacing, model_faces, resolve_selection};
    use glam::DVec3;

    let dir = project(&[("block.stl", pocket_block())]);
    let world = PlacementWorld::load(dir.path()).unwrap();
    let block = model("block.stl");
    let faces = model_faces(&world, &block).unwrap();
    let mut walls = faces
        .faces
        .iter()
        .filter(|face| {
            face.normal.is_some_and(|normal| normal[0].abs() > 0.99)
                && face.center[0].abs() < 7.0
                && face.center[2] > 0.0
        })
        .collect::<Vec<_>>();
    walls.sort_by(|a, b| a.center[0].total_cmp(&b.center[0]));
    assert_eq!(walls.len(), 2);
    let probes = walls
        .iter()
        .enumerate()
        .map(|(index, face)| {
            (
                crate::tools::Entity {
                    revision: "r1".into(),
                    instance_id: "model/item_1".into(),
                    entity_id: format!("face:{index}"),
                },
                Ok(FaceProbe {
                    point: DVec3::from_array(face.center),
                    normal: face.normal.map(DVec3::from_array),
                    radius: None,
                    planar: true,
                }),
            )
        })
        .collect();
    let selected = resolve_selection(&world, block, probes).unwrap();
    assert_eq!(
        selected.faces[0].placement_face.as_ref().unwrap().face,
        walls[0].face
    );
    assert_eq!(
        selected.faces[1].placement_face.as_ref().unwrap().face,
        walls[1].face
    );
    let pair = &selected.parallel_planes[0];
    assert_eq!(pair.indices, [0, 1]);
    assert_eq!(pair.facing, PlaneFacing::Inward);
    assert!((pair.separation_mm - 12.0).abs() < 1e-4);
}

#[test]
fn assembly_pose_uses_one_connected_pose_and_keeps_thread_evidence_inconclusive() {
    use super::assembly_pose::{PoseCheck, PoseMeasurement, Verdict, evaluate};

    let (dir, screw, nut) = placed_nut();
    let washer = choose(
        dir.path(),
        "washer.stl",
        FixedRef::Instance {
            instance: screw.clone(),
        },
    )
    .instance;
    let world = PlacementWorld::load(dir.path()).unwrap();
    let reply = evaluate(
        &world,
        vec![
            PoseCheck::NoOverlap {
                instances: [screw.clone(), washer.clone()],
                max_depth_mm: None,
            },
            PoseCheck::NoOverlap {
                instances: [screw.clone(), nut.clone()],
                max_depth_mm: None,
            },
            PoseCheck::ThreadEvidence {
                instances: [screw.clone(), nut.clone()],
            },
        ],
        &|| false,
    )
    .unwrap();
    assert_eq!(reply.verdict, Verdict::Inconclusive);
    assert_eq!(reply.instances.len(), 3);
    for id in [&screw, &nut, &washer] {
        assert_eq!(reply.instances[id].pose, world.pose(id).unwrap());
    }
    assert!(
        reply.checks[..2]
            .iter()
            .all(|check| check.verdict == Verdict::Pass)
    );
    assert!(
        matches!(&reply.checks[2].measurement, Some(PoseMeasurement::ThreadEvidence { mates }) if !mates.is_empty())
    );

    let disconnected = crate::placements::Placement::ground(
        world.find(&washer).unwrap().part.clone(),
        ChosenBy::User,
    );
    let id = disconnected.instance.clone();
    crate::placements::save(dir.path(), &disconnected).unwrap();
    let separated = PlacementWorld::load(dir.path()).unwrap();
    let result = evaluate(
        &separated,
        vec![PoseCheck::NoOverlap {
            instances: [screw, id],
            max_depth_mm: None,
        }],
        &|| false,
    );
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("different placement assembly")
    );
}

#[test]
fn an_existing_placement_away_from_the_picked_face_is_not_used_in_its_place() {
    use crate::requirements::ir::FaceRef;

    let (dir, _, nut) = placed_nut();
    let world = world_of(dir.path());
    let snap = snapshot(dir.path(), &["screw.stl", "nut.stl", "washer.stl"]);
    // The screw face the nut was mated to: the placement honours it.
    let record = world.find(&nut).unwrap();
    let mated = record.partners()[0].mates[0].fixed.id.clone();
    // A flat screw face far from where the nut sits: it does not.
    let at = world.pose(&nut).unwrap().apply(glam::DVec3::ZERO);
    let faces = super::faces::model_faces(&world, &model("screw.stl")).unwrap();
    let far = faces
        .faces
        .iter()
        .filter(|f| f.kind == "plane")
        .max_by(|a, b| {
            let d = |f: &super::faces::FaceInfo| (glam::DVec3::from_array(f.center) - at).length();
            d(a).total_cmp(&d(b))
        })
        .unwrap()
        .face
        .clone();
    let with = |face: &str| {
        let mut req = nut_vs_screw("no_overlap", json!({}));
        req.claims[0].placement_faces = vec![FaceRef::new(model("screw.stl"), face)];
        compiled(&req, &snap)
    };
    let c = with(&mated);
    assert!(!c.has_errors(), "{:#?}", c.diagnostics);
    let c = with(&far);
    let d = c
        .diagnostics
        .iter()
        .find(|d| d.code == DiagnosticCode::ENeedsPlacement)
        .unwrap_or_else(|| panic!("E_NEEDS_PLACEMENT for {far}: {:#?}", c.diagnostics));
    assert!(
        d.message.contains("does not touch that face"),
        "{}",
        d.message
    );
    assert!(
        d.message.contains(&nut),
        "it names the nut to place again: {}",
        d.message
    );
    assert!(c.plan.is_none());
}

fn world_of(dir: &Path) -> PlacementWorld {
    PlacementWorld::load(dir).unwrap()
}

#[test]
fn faces_picked_but_not_identified_block_the_claim_instead_of_being_dropped() {
    let (dir, _, _) = placed_nut();
    let snap = snapshot(dir.path(), &["screw.stl", "nut.stl", "washer.stl"]);
    let mut req = nut_vs_screw("no_overlap", json!({}));
    // A face chip on the screw with no engine id: the lookup failed.
    req.text
        .push_str(" @[screw.stl](face:A@screw.stl#$file/screw.stl)");
    let n = req.text.chars().count();
    req.claims[0].span = Some([0, n]);
    let c = compiled(&req, &snap);
    let d = c
        .diagnostics
        .iter()
        .find(|d| d.code == DiagnosticCode::ENeedsPlacement)
        .unwrap_or_else(|| panic!("E_NEEDS_PLACEMENT: {:#?}", c.diagnostics));
    assert!(d.message.contains("A (on screw.stl)"), "{}", d.message);
    assert!(c.plan.is_none());
    // Coverage does not count the face chip as a mention of the screw.
    assert!(
        codes(&c).contains(&DiagnosticCode::ECoverMention),
        "{:#?}",
        c.diagnostics
    );
}

// ---------------------------------------------------------------- face identity
//
// Faces a requirement keeps are found again by identity on every compile.
// Tests marked NEEDS MATCHER depend on the real `placements::identity`
// matcher (the stub never re-identifies anything).

/// The nut/screw project with a no_overlap claim that keeps the screw face the
/// nut was mated to, and that face's id.
fn keeping_face() -> (tempfile::TempDir, Requirement, String) {
    let (dir, _, nut) = placed_nut();
    let world = world_of(dir.path());
    let face = world.find(&nut).unwrap().partners()[0].mates[0]
        .fixed
        .id
        .clone();
    let mut req = nut_vs_screw("no_overlap", json!({}));
    req.claims[0].placement_faces = vec![crate::requirements::ir::FaceRef::new(
        model("screw.stl"),
        face.clone(),
    )];
    (dir, req, face)
}

const ALL_FILES: [&str; 3] = ["screw.stl", "nut.stl", "washer.stl"];

fn face_errors(c: &Compiled) -> Vec<&crate::requirements::diagnostics::Diagnostic> {
    c.diagnostics
        .iter()
        .filter(|d| d.code == DiagnosticCode::EFaceUnidentified)
        .collect()
}

/// What the compiler saved is what a later compile reads: through JSON.
fn stored(c: &Compiled) -> Requirement {
    serde_json::from_value(serde_json::to_value(&c.requirement).unwrap()).unwrap()
}

#[test]
fn compiling_captures_the_identity_of_a_kept_face_and_saves_it() {
    let (dir, req, face) = keeping_face();
    let snap = snapshot(dir.path(), &ALL_FILES);
    assert!(req.claims[0].placement_faces[0].identity.is_none());
    let c = compiled(&req, &snap);
    let kept = &c.requirement.claims[0].placement_faces[0];
    assert!(kept.identity.is_some(), "captured: {kept:#?}");
    assert_eq!(kept.face, face, "the stored id is the one picked");
    assert_eq!(kept.id(), face);
    // It is part of the saved IR (what a draft stores), resolved is not.
    let json = serde_json::to_value(&c.requirement).unwrap();
    let saved = &json["claims"][0]["placement_faces"][0];
    assert!(saved["identity"].is_object(), "{saved}");
    assert!(saved.get("resolved").is_none(), "{saved}");
    assert_eq!(
        stored(&c).claims[0].placement_faces[0].identity,
        kept.identity
    );
}

#[test]
fn exact_slot_picks_keep_their_ids_and_legacy_walls_keep_their_set() {
    use crate::requirements::ir::FaceRef;
    let mut slot = pocket_block();
    // Two long opposing walls have the same size, and the short ends are
    // distinguishable. A square pocket can have *two* plausible wall pairs.
    for vertex in &mut slot.vertices {
        vertex.y *= 4.0;
    }
    let dir = project(&[
        ("block.stl", slot),
        (
            "nut.stl",
            crate::mates::test_meshes::cuboid(10.0, 10.0, 6.0),
        ),
    ]);
    let snap = snapshot(dir.path(), &["block.stl", "nut.stl"]);
    let world = snap.placements.as_deref().unwrap();
    let block = model("block.stl");
    let mut picks: Vec<_> = super::faces::model_faces(world, &block)
        .unwrap()
        .faces
        .into_iter()
        .filter(|f| {
            f.normal.is_some_and(|n| n[0].abs() > 0.99)
                && f.center[0].abs() < 7.0
                && f.center[2] > 0.0
        })
        .map(|f| FaceRef::new(block.clone(), f.face))
        .collect();
    assert_eq!(picks.len(), 2);
    picks.reverse();
    let mut req = requirement(
        "no_overlap",
        part("nut.stl", None),
        part("block.stl", None),
        json!({}),
    );
    req.claims[0].placement_faces = picks.clone();
    let first = compiled(&req, &snap);
    assert!(face_errors(&first).is_empty());
    let saved = stored(&first);
    let next = compiled(&saved, &snap);
    assert!(face_errors(&next).is_empty());
    for (resolved, pick) in next.requirement.claims[0]
        .placement_faces
        .iter()
        .zip(&picks)
    {
        assert_eq!(resolved.resolved.as_deref(), Some(pick.face.as_str()));
        assert!(resolved.picked_fingerprint.is_some());
    }

    let mut legacy = saved;
    for face in &mut legacy.claims[0].placement_faces {
        face.picked_fingerprint = None;
    }
    let next = compiled(&legacy, &snap);
    assert!(face_errors(&next).is_empty(), "{:?}", next.diagnostics);
    let mut actual: Vec<_> = next.requirement.claims[0]
        .placement_faces
        .iter()
        .map(|f| f.resolved.as_deref().unwrap())
        .collect();
    let mut expected: Vec<_> = picks.iter().map(|f| f.face.as_str()).collect();
    actual.sort_unstable();
    expected.sort_unstable();
    assert_eq!(actual, expected);

    req.claims[0].placement_faces[0].picked_fingerprint = Some("0".repeat(64));
    let stale = compiled(&req, &snap);
    assert!(
        face_errors(&stale)
            .iter()
            .any(|e| e.message.contains("earlier geometry"))
    );
}

#[test]
fn a_face_id_that_is_not_in_the_geometry_cannot_be_kept() {
    let (dir, mut req, _) = keeping_face();
    req.claims[0].placement_faces[0].face = "plane_9999".into();
    let snap = snapshot(dir.path(), &ALL_FILES);
    let c = compiled(&req, &snap);
    let errors = face_errors(&c);
    assert_eq!(errors.len(), 1, "{:#?}", c.diagnostics);
    assert!(
        errors[0].message.contains("plane_9999"),
        "{}",
        errors[0].message
    );
    assert!(c.plan.is_none());
}

#[test]
fn recompiling_unchanged_geometry_keeps_the_face_and_the_hashes() {
    // NEEDS MATCHER: identical geometry re-identifies to the same face.
    let (dir, req, face) = keeping_face();
    let snap = snapshot(dir.path(), &ALL_FILES);
    let first = compiled(&req, &snap);
    assert!(!first.has_errors(), "{:#?}", first.diagnostics);
    let again = compiled(&stored(&first), &snap);
    assert!(!again.has_errors(), "{:#?}", again.diagnostics);
    let kept = &again.requirement.claims[0].placement_faces[0];
    assert_eq!(kept.id(), face);
    assert_eq!(first.hashes, again.hashes);
    assert_eq!(
        first.requirement.content_hash(),
        again.requirement.content_hash()
    );
}

#[test]
fn a_removed_face_fails_the_requirement_naming_the_face() {
    // NEEDS MATCHER: a deleted face re-identifies to Missing.
    use crate::mates::test_meshes::cuboid;
    let (dir, req, face) = keeping_face();
    let snap = snapshot(dir.path(), &ALL_FILES);
    let first = compiled(&req, &snap);
    assert!(!first.has_errors(), "{:#?}", first.diagnostics);
    // The screw is replaced by a plain block: its thread face is gone.
    std::fs::write(dir.path().join("screw.stl"), stl(&cuboid(40.0, 12.0, 12.0))).unwrap();
    let snap = snapshot(dir.path(), &ALL_FILES);
    let c = compiled(&stored(&first), &snap);
    let errors = face_errors(&c);
    assert_eq!(errors.len(), 1, "{:#?}", c.diagnostics);
    assert!(errors[0].message.contains(&face), "{}", errors[0].message);
    assert!(
        errors[0].message.contains("screw.stl"),
        "{}",
        errors[0].message
    );
    assert!(c.plan.is_none() && c.hashes.is_none());
}

#[test]
fn a_renumbered_face_is_found_again_and_approval_does_not_move() {
    // NEEDS MATCHER: the same geometry written in another triangle order
    // may number its faces differently; the face is the same one.
    let (dir, req, _) = keeping_face();
    let snap = snapshot(dir.path(), &ALL_FILES);
    let first = compiled(&req, &snap);
    assert!(!first.has_errors(), "{:#?}", first.diagnostics);
    let before = {
        let world = world_of(dir.path());
        let id = first.requirement.claims[0].placement_faces[0]
            .id()
            .to_string();
        let faces = super::faces::model_faces(&world, &model("screw.stl")).unwrap();
        faces.faces.into_iter().find(|f| f.face == id).unwrap()
    };
    let original = iso_screw(48, 0.0);
    let reordered = Mesh {
        vertices: original.vertices.clone(),
        triangles: original.triangles.iter().rev().cloned().collect(),
    };
    std::fs::write(dir.path().join("screw.stl"), stl(&reordered)).unwrap();
    let snap = snapshot(dir.path(), &ALL_FILES);
    let again = compiled(&stored(&first), &snap);
    assert!(face_errors(&again).is_empty(), "{:#?}", again.diagnostics);
    let kept = &again.requirement.claims[0].placement_faces[0];
    assert!(kept.resolved.is_some(), "{kept:#?}");
    // What is stored (and approved) did not move, whatever the id is now.
    assert_eq!(
        kept.face,
        first.requirement.claims[0].placement_faces[0].face
    );
    assert_eq!(
        kept.identity,
        first.requirement.claims[0].placement_faces[0].identity
    );
    assert_eq!(
        first.requirement.content_hash(),
        again.requirement.content_hash(),
        "re-identifying to another id is not an edit"
    );
    // The face it resolved to is the same piece of the part.
    let world = world_of(dir.path());
    let faces = super::faces::model_faces(&world, &model("screw.stl")).unwrap();
    let now = faces
        .faces
        .into_iter()
        .find(|f| f.face == kept.id())
        .expect("a current face");
    assert_eq!(now.kind, before.kind);
    assert!(
        (now.area_mm2 - before.area_mm2).abs() < 0.5,
        "{now:?} vs {before:?}"
    );
}

#[test]
fn an_approved_requirement_whose_face_was_removed_fails_with_the_reason() {
    // NEEDS MATCHER.
    use crate::mates::test_meshes::cuboid;
    use crate::requirements::dispatch::LiveSnapshot;
    use crate::requirements::run::{assemble, prepare};
    use crate::requirements::storage::Approved;

    let (dir, req, face) = keeping_face();
    let settings = ProjectSettings::default();
    let snap = snapshot(dir.path(), &ALL_FILES);
    let c = compile(&req, &snap, &settings);
    assert!(!c.has_errors(), "{:#?}", c.diagnostics);
    let approved = Approved {
        requirement: c.requirement.clone(),
        manifest: c.manifest.clone().unwrap(),
        plan: c.plan.clone().unwrap(),
        print: c.print.clone().unwrap(),
        hashes: c.hashes.as_ref().unwrap().into(),
        library_version: crate::requirements::library_version().to_owned(),
        settings_hash: settings.content_hash(),
    };
    std::fs::write(dir.path().join("screw.stl"), stl(&cuboid(40.0, 12.0, 12.0))).unwrap();
    let live = LiveSnapshot {
        snapshot: snapshot(dir.path(), &ALL_FILES),
        views: Default::default(),
    };
    let p = prepare("r1", &approved, false, &live, &settings);
    assert!(p.run.is_none(), "must not evaluate");
    assert!(p.bind_failed);
    let result = assemble(&p, None, None);
    let status = result["status"].as_str().unwrap().to_string();
    assert!(
        !matches!(status.as_str(), "met" | "met_partial" | "pending"),
        "{result:#}"
    );
    let reasons = result["reasons"].to_string();
    assert_eq!(status, "error", "{reasons}");
    assert!(
        reasons.contains("E_FACE_UNIDENTIFIED") && reasons.contains(&face),
        "{status}: {reasons}"
    );
}

#[test]
fn a_resaved_draft_without_identities_keeps_the_stored_ones() {
    use crate::mates::test_meshes::cuboid;
    use crate::requirements::catalog::{Catalog, Saved};
    use crate::requirements::storage::{RequirementEntry, carry_face_identities};
    let (dir, req, _) = keeping_face();
    let snap = snapshot(dir.path(), &ALL_FILES);
    let first = compiled(&req, &snap);
    assert!(!first.has_errors(), "{:#?}", first.diagnostics);
    let mut catalog = Catalog::new();
    catalog.insert(
        req.id.clone(),
        Saved::Requirement(Box::new(RequirementEntry::new_draft(&first))),
    );
    // The model changes, then the assistant re-saves the IR it wrote first
    // (no identity): the stored identity is carried over, so the lost face
    // fails instead of being captured again under its old id.
    std::fs::write(dir.path().join("screw.stl"), stl(&cuboid(40.0, 12.0, 12.0))).unwrap();
    let snap = snapshot(dir.path(), &ALL_FILES);
    let carried = carry_face_identities(&req, &catalog);
    assert_eq!(
        carried.claims[0].placement_faces[0].identity,
        first.requirement.claims[0].placement_faces[0].identity
    );
    let c = compiled(&carried, &snap);
    assert_eq!(face_errors(&c).len(), 1, "{:#?}", c.diagnostics);
    // A requirement that is not stored yet is only normalized.
    assert_eq!(
        carry_face_identities(&req, &Catalog::new()),
        super::normalize_fits(&req)
    );
}
