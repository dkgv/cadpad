//! Typecheck (spec §3.4): argument kinds against library signatures, units,
//! comparator and state ranges, state-count limit, parameter bounds, and one
//! subject model per claim.
use super::bind::{Bindings, feature_ref_key, model_key};
use super::diagnostics::{Diagnostic, DiagnosticCode};
use super::expand::{check_claim, expand_claim};
use super::ir::{Arg, Literal, ModelRef, ParamValues, Requirement, StateSpace};
use super::library::{ArgKind, library};
use super::quantity::{Dimension, Quantity};
use super::refs::claim_models;
use super::settings::ProjectSettings;
use super::snapshot::WorkspaceSnapshot;

fn state_spaces(arg: &Arg) -> Vec<&StateSpace> {
    match arg {
        Arg::States(s) => vec![s],
        Arg::List(items) => items.iter().flat_map(state_spaces).collect(),
        _ => vec![],
    }
}

fn within(q: &Quantity, min: Option<&Quantity>, max: Option<&Quantity>) -> Result<(), String> {
    let v = q.internal_value();
    let slack = 1e-9 * v.abs().max(1e-12);
    if let Some(lo) = min
        && v < lo.internal_value() - slack
    {
        return Err(format!("{q} is below the minimum {lo}"));
    }
    if let Some(hi) = max
        && v > hi.internal_value() + slack
    {
        return Err(format!("{q} is above the maximum {hi}"));
    }
    Ok(())
}

fn check_literal_bounds(
    lit: &Literal,
    at: &str,
    name: &str,
    bounds: (Quantity, Option<Quantity>, Option<Quantity>),
    out: &mut Vec<Diagnostic>,
) {
    let (declared, min, max) = bounds;
    if let Err(e) = lit.quantity().expect(declared.dimension()) {
        out.push(e.diagnostic(at));
    } else if let Err(why) = within(&lit.quantity(), min.as_ref(), max.as_ref()) {
        out.push(Diagnostic::new(
            DiagnosticCode::ETypeRange,
            at,
            format!("{name}: {why} (declared bounds of the model)"),
        ));
    }
}

fn check_bounds(
    space: &StateSpace,
    at: &str,
    subject: Option<&ModelRef>,
    b: &Bindings,
    out: &mut Vec<Diagnostic>,
) {
    match space {
        StateSpace::Param { param, values } => {
            let model = param.model.as_ref().or(subject);
            let Some(bound) =
                model.and_then(|m| b.params.get(&format!("{}:{}", model_key(m), param.name)))
            else {
                return; // unbound: already reported
            };
            let bounds = (bound.value, bound.min, bound.max);
            let name = param.name.as_str();
            match values {
                ParamValues::Value { value } => {
                    check_literal_bounds(value, &format!("{at}.values.value"), name, bounds, out)
                }
                ParamValues::Range { from, to, step } => {
                    check_literal_bounds(from, &format!("{at}.values.from"), name, bounds, out);
                    check_literal_bounds(to, &format!("{at}.values.to"), name, bounds, out);
                    if let Err(e) = step.quantity().expect(bound.value.dimension()) {
                        out.push(e.diagnostic(format!("{at}.values.step")));
                    }
                }
                ParamValues::List { values } => {
                    for (i, v) in values.iter().enumerate() {
                        check_literal_bounds(
                            v,
                            &format!("{at}.values.values[{i}]"),
                            name,
                            bounds,
                            out,
                        );
                    }
                }
            }
        }
        StateSpace::Joint { joint, range } => {
            let key = format!("{}:{}", model_key(&joint.model), joint.name);
            let Some(j) = b.joints.get(&key) else { return };
            let Some([lo, hi]) = j.limits else { return };
            // Joint limits are metres or radians; only angle and length ranges compare.
            let scale = |q: &Quantity| match q.dimension() {
                Dimension::Angle => Some(q.internal_value()),
                Dimension::Length => Some(q.internal_value() / 1000.0),
                _ => None,
            };
            for (field, lit) in [("from", &range.from), ("to", &range.to)] {
                if let Some(v) = scale(&lit.quantity())
                    && (v < lo - 1e-9 || v > hi + 1e-9)
                {
                    out.push(Diagnostic::new(
                        DiagnosticCode::ETypeRange,
                        format!("{at}.range.{field}"),
                        format!(
                            "{}: {} is outside the joint's limits [{lo}, {hi}]",
                            joint.name,
                            lit.quantity()
                        ),
                    ));
                }
            }
        }
        StateSpace::Product { factors } => {
            for (i, f) in factors.iter().enumerate() {
                check_bounds(f, &format!("{at}.factors[{i}]"), subject, b, out);
            }
        }
        StateSpace::Rest {}
        | StateSpace::Simulate { .. }
        | StateSpace::Rotate { .. }
        | StateSpace::Translate { .. } => {}
    }
}

fn check_state_args(
    spaces: &[(&StateSpace, String)],
    subject: Option<&ModelRef>,
    b: &Bindings,
    settings: &ProjectSettings,
    at: &str,
    out: &mut Vec<Diagnostic>,
) {
    for (s, path) in spaces {
        check_bounds(s, path, subject, b, out);
    }
    let counts: Option<Vec<u64>> = spaces.iter().map(|(s, _)| s.state_count()).collect();
    if let Some(counts) = counts {
        let total = counts.iter().fold(0u64, |a, c| a.saturating_add(*c));
        if total > settings.max_states as u64 {
            out.push(Diagnostic::new(
                DiagnosticCode::ETypeStates,
                at,
                format!(
                    "{total} states is more than the limit of {}; use a larger step or fewer values",
                    settings.max_states
                ),
            ));
        }
    }
}

/// All type errors, in a stable order, without duplicates.
pub fn typecheck(
    req: &Requirement,
    b: &Bindings,
    snap: &WorkspaceSnapshot,
    settings: &ProjectSettings,
) -> Vec<Diagnostic> {
    let mut out = req.validate();
    for (i, claim) in req.claims.iter().enumerate() {
        let at = format!("claims[{i}]");
        out.extend(check_claim(claim, &at));
        if !claim.pins.is_empty() && !super::placed::is_placed_claim(claim) {
            out.push(Diagnostic::new(
                DiagnosticCode::ETypeKind,
                format!("{at}.pins"),
                "a pin fixes a free parameter of a placed instance: it only applies to no_overlap, clear_of or moves_freely between parts of two placed STL files",
            ));
        }
        if let Ok(expanded) = expand_claim(claim, &at, settings) {
            for primitive in expanded {
                let Some(signature) = library().primitive(&primitive.primitive) else {
                    continue;
                };
                for spec in &signature.args {
                    if !matches!(spec.kind, ArgKind::Entities { single: true }) {
                        continue;
                    }
                    let Some(Arg::Feature(feature)) = primitive.args.get(spec.name) else {
                        continue;
                    };
                    let Some(key) = feature_ref_key(feature) else {
                        continue;
                    };
                    if let Some(bound) = b.features.get(&key)
                        && bound.count != 1
                    {
                        out.push(Diagnostic::new(
                            DiagnosticCode::ETypeKind,
                            format!("{at}.args.{}", spec.name),
                            format!(
                                "{} selects {} entities but this argument needs exactly one",
                                bound.name, bound.count
                            ),
                        ));
                    }
                }
            }
        }
        if claim.rule == "measure"
            && matches!(claim.args.get("fn"), Some(Arg::Text(name)) if name == "joint")
            && let (Some(Arg::Joint(joint)), Some(Arg::Compare(cmp))) =
                (claim.args.get("j"), claim.args.get("cmp"))
            && let Some(bound) =
                b.joints
                    .get(&format!("{}:{}", model_key(&joint.model), joint.name))
            && let (Some(unit), Some(found)) = (&bound.unit, cmp.dimension())
        {
            let expected = match unit.as_str() {
                "m" => Some(Dimension::Length),
                "rad" => Some(Dimension::Angle),
                _ => None,
            };
            if let Some(expected) = expected
                && found != expected
            {
                out.push(
                    super::quantity::DimensionMismatch { expected, found }
                        .diagnostic(format!("{at}.args.cmp")),
                );
            }
        }
        let models = claim_models(req, i);
        // `mounts` solves its own seat from mounting openings, so it may
        // span models; every other claim needs one scene.
        let spans_models = claim.rule == "mounts"
            || (claim.rule == "measure"
                && matches!(claim.args.get("fn"), Some(Arg::Text(name)) if name == "mount_fit"));
        if super::placed::is_placed_claim(claim) {
            // Between placed STL files: checked on the meshes, in Rust,
            // once the files are placed together.
            out.extend(super::placed::resolve::check_claim(req, i, snap));
        } else if models.len() > 1 && !spans_models {
            let mesh_only = super::placed::all_mesh(&models);
            let names: Vec<_> = models
                .iter()
                .map(|m| {
                    let file = m.entry.rsplit('/').next().unwrap_or(&m.entry);
                    if m.builder == "$file" {
                        file.to_string()
                    } else {
                        format!("{} ({file})", m.builder)
                    }
                })
                .collect();
            let message = if mesh_only {
                format!(
                    "{} are separate mesh files; claims between them are checked on the meshes for a single no_overlap, clear_of or moves_freely between one part of each (this rule or these arguments are not supported)",
                    names.join(" and ")
                )
            } else {
                format!(
                    "{} are in different models, so they need an assembly that places them together",
                    names.join(" and ")
                )
            };
            out.push(
                Diagnostic::new(DiagnosticCode::ETypeKind, &at, message).with_fix_opt(
                    if mesh_only {
                        None
                    } else {
                        super::assembly::cross_model_fix(req, i, snap)
                    },
                ),
            );
        }
        let subject = b.subjects.get(&claim.id);
        for (name, arg) in &claim.args {
            let path = format!("claims[{i}].args.{name}");
            let mut spaces: Vec<(&StateSpace, String)> = Vec::new();
            match arg {
                Arg::List(items) => {
                    for (j, it) in items.iter().enumerate() {
                        for sp in state_spaces(it) {
                            spaces.push((sp, format!("{path}[{j}]")));
                        }
                    }
                }
                other => {
                    for sp in state_spaces(other) {
                        spaces.push((sp, path.clone()));
                    }
                }
            }
            if !spaces.is_empty() {
                check_state_args(&spaces, subject, b, settings, &path, &mut out);
            }
        }
    }
    for (i, a) in req.allow.iter().enumerate() {
        if let Some(s) = &a.at {
            let at = format!("allow[{i}].at");
            let subject = super::refs::allowance_subject(req, i);
            check_state_args(
                &[(s, at.clone())],
                subject.as_ref(),
                b,
                settings,
                &at,
                &mut out,
            );
        }
    }
    let mut seen = std::collections::BTreeSet::new();
    out.retain(|d| seen.insert((d.code, d.at.clone(), d.message.clone())));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::requirements::Unit;
    use crate::requirements::bind::bind;
    use crate::requirements::snapshot::*;
    use serde_json::json;

    fn snapshot() -> WorkspaceSnapshot {
        let part = |n: &str| PartInfo {
            name: n.into(),
            geometry_hash: "h".into(),
            source: None,
            fastener: None,
            source_assets: vec![],
        };
        let model = |entry: &str, b: &str| ModelSnapshot {
            model: ModelRef {
                entry: entry.into(),
                builder: b.into(),
            },
            label: None,
            build_error: None,
            built: Some(BuiltModel {
                parts: vec![part("door"), part("frame")],
                params: vec![ParamInfo {
                    name: "door_angle".into(),
                    value: Quantity::new(0.0, Unit::Deg),
                    min: Some(Quantity::new(0.0, Unit::Deg)),
                    max: Some(Quantity::new(130.0, Unit::Deg)),
                }],
                joints: vec![JointInfo {
                    name: "hinge".into(),
                    unit: Some("rad".into()),
                    limits: Some([0.0, 2.0]),
                }],
                ..Default::default()
            }),
        };
        WorkspaceSnapshot {
            models: vec![model("c.py", "c"), model("d.py", "d")],
            ..Default::default()
        }
    }

    fn check(claims: serde_json::Value) -> Vec<Diagnostic> {
        let req: Requirement = serde_json::from_value(json!({
            "ir_version": 1, "id": "r", "name": "n", "text": "t", "claims": claims}))
        .unwrap();
        let (b, d) = bind(&req, &snapshot());
        assert!(d.is_empty(), "{d:?}");
        typecheck(&req, &b, &snapshot(), &ProjectSettings::default())
    }

    fn part(model: &str, name: &str) -> serde_json::Value {
        json!({"part": {"model": {"entry": format!("{model}.py"), "builder": model}, "part": {"name": name}}})
    }
    fn angle(from: f64, to: f64, step: f64) -> serde_json::Value {
        let l = |v: f64, u: &str| json!({"value": v, "unit": u});
        json!({"states": {"kind": "param", "param": {"name": "door_angle"}, "values": {"shape": "range",
            "from": l(from, "deg"), "to": l(to, "deg"), "step": l(step, "deg")}}})
    }
    fn moves(over: serde_json::Value) -> serde_json::Value {
        json!([{"id": "c1", "rule": "moves_freely", "args": {"moving": part("c", "door"), "against": part("c", "frame"), "over": over}}])
    }
    fn at(d: &[Diagnostic]) -> Vec<(DiagnosticCode, &str)> {
        d.iter().map(|x| (x.code, x.at.as_str())).collect()
    }
    fn codes(d: &[Diagnostic]) -> Vec<DiagnosticCode> {
        d.iter().map(|x| x.code).collect()
    }

    #[test]
    fn a_good_claim_has_no_diagnostics() {
        assert!(check(moves(angle(0.0, 110.0, 2.0))).is_empty());
    }

    #[test]
    fn simulated_joint_coordinate_uses_the_bound_revolute_unit() {
        let claim = |unit: &str| {
            json!([{
                "id": "c1", "rule": "measure", "args": {
                    "fn": {"text": "joint"},
                    "j": {"joint": {"model": {"entry": "c.py", "builder": "c"}, "name": "hinge"}},
                    "cmp": {"compare": {"op": ">=", "value": {"value": 1.0, "unit": unit}}}
                }
            }])
        };
        assert!(check(claim("rad")).is_empty());
        assert_eq!(codes(&check(claim("mm"))), [DiagnosticCode::ETypeUnit]);
    }

    #[test]
    fn simulated_joint_coordinate_uses_the_bound_prismatic_unit() {
        let req: Requirement = serde_json::from_value(json!({
            "ir_version": 1, "id": "r", "name": "n", "text": "t", "claims": [{
                "id": "c1", "rule": "measure", "args": {
                    "fn": {"text": "joint"},
                    "j": {"joint": {"model": {"entry": "c.py", "builder": "c"}, "name": "hinge"}},
                    "cmp": {"compare": {"op": ">=", "value": {"value": 1.0, "unit": "m"}}}
                }
            }]
        }))
        .unwrap();
        let mut snap = snapshot();
        for model in &mut snap.models {
            if let Some(joint) = model
                .built
                .as_mut()
                .and_then(|built| built.joints.first_mut())
            {
                joint.unit = Some("m".into());
            }
        }
        let (bindings, diagnostics) = bind(&req, &snap);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert!(typecheck(&req, &bindings, &snapshot(), &ProjectSettings::default()).is_empty());
        let bad: Requirement = serde_json::from_value(json!({
            "ir_version": 1, "id": "r", "name": "n", "text": "t", "claims": [{
                "id": "c1", "rule": "measure", "args": {
                    "fn": {"text": "joint"},
                    "j": {"joint": {"model": {"entry": "c.py", "builder": "c"}, "name": "hinge"}},
                    "cmp": {"compare": {"op": ">=", "value": {"value": 1.0, "unit": "rad"}}}
                }
            }]
        }))
        .unwrap();
        let (bindings, diagnostics) = bind(&bad, &snap);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert_eq!(
            codes(&typecheck(
                &bad,
                &bindings,
                &snapshot(),
                &ProjectSettings::default()
            )),
            [DiagnosticCode::ETypeUnit]
        );
    }

    #[test]
    fn parameter_bounds_are_checked_per_endpoint() {
        let d = check(moves(angle(0.0, 140.0, 2.0)));
        assert_eq!(
            at(&d),
            [(DiagnosticCode::ETypeRange, "claims[0].args.over.values.to")]
        );
        assert!(
            d[0].message.contains("above the maximum"),
            "{}",
            d[0].message
        );
        let d = check(moves(angle(-5.0, 10.0, 1.0)));
        assert_eq!(
            at(&d),
            [(
                DiagnosticCode::ETypeRange,
                "claims[0].args.over.values.from"
            )]
        );
    }

    #[test]
    fn units_must_match_the_parameter() {
        let mm = json!({"states": {"kind": "param", "param": {"name": "door_angle"}, "values": {"shape": "value", "value": {"value": 1.0, "unit": "mm"}}}});
        assert_eq!(
            at(&check(moves(mm))),
            [(
                DiagnosticCode::ETypeUnit,
                "claims[0].args.over.values.value"
            )]
        );
    }

    #[test]
    fn state_count_limit_is_enforced_including_unions() {
        let d = check(moves(angle(0.0, 130.0, 0.1)));
        assert_eq!(
            at(&d),
            [(DiagnosticCode::ETypeStates, "claims[0].args.over")]
        );
        // 3 x 200 is under 512 each, but a union sums.
        let union = json!({"list": [angle(0.0, 20.0, 0.1), angle(20.0, 40.0, 0.1), angle(40.0, 60.0, 0.1)]});
        let d = check(moves(union));
        assert_eq!(
            at(&d),
            [(DiagnosticCode::ETypeStates, "claims[0].args.over")]
        );
    }

    #[test]
    fn product_counts_multiply() {
        let big = json!({"states": {"kind": "product", "factors": [angle(0.0, 20.0, 1.0)["states"].clone(), angle(0.0, 25.0, 1.0)["states"].clone()]}});
        let d = check(moves(big));
        assert!(
            d.iter().any(|x| x.code == DiagnosticCode::ETypeStates),
            "{d:?}"
        );
    }

    #[test]
    fn signatures_comparators_and_ranges_are_checked() {
        let d =
            check(json!([{"id": "c1", "rule": "no_overlap", "args": {"a": part("c", "door")}}]));
        assert_eq!(at(&d), [(DiagnosticCode::ETypeKind, "claims[0].args")]);
        let bad = json!({"compare": {"op": ">=", "value": {"value": 1.0, "unit": "deg"}}});
        let d = check(json!([{"id": "c1", "rule": "moves_freely", "args": {
            "moving": part("c", "door"), "against": part("c", "frame"), "over": {"states": {"kind": "rest"}}, "clearance": bad}}]));
        assert_eq!(
            at(&d),
            [(DiagnosticCode::ETypeUnit, "claims[0].args.clearance")]
        );
        let inverted = json!({"compare": {"op": "in", "lo": {"value": 2.0, "unit": "mm"}, "hi": {"value": 1.0, "unit": "mm"}}});
        let d = check(json!([{"id": "c1", "rule": "moves_freely", "args": {
            "moving": part("c", "door"), "against": part("c", "frame"), "over": {"states": {"kind": "rest"}}, "clearance": inverted}}]));
        assert_eq!(
            at(&d),
            [(DiagnosticCode::ETypeRange, "claims[0].args.clearance")]
        );
    }

    #[test]
    fn a_claim_has_one_subject_model() {
        let d = check(
            json!([{"id": "c1", "rule": "no_overlap", "args": {"a": part("c", "door"), "b": part("d", "frame")}}]),
        );
        assert_eq!(at(&d), [(DiagnosticCode::ETypeKind, "claims[0]")]);
        assert!(
            d[0].message
                .contains("c (c.py) and d (d.py) are in different models")
        );
    }

    #[test]
    fn joint_ranges_respect_limits() {
        let joint = |to: f64| {
            json!({"states": {"kind": "joint", "joint": {"model": {"entry": "c.py", "builder": "c"}, "name": "hinge"},
            "range": {"from": {"value": 0.0, "unit": "rad"}, "to": {"value": to, "unit": "rad"}, "step": {"value": 0.5, "unit": "rad"}}}})
        };
        assert!(check(moves(joint(2.0))).is_empty());
        assert_eq!(
            at(&check(moves(joint(2.5)))),
            [(DiagnosticCode::ETypeRange, "claims[0].args.over.range.to")]
        );
    }
}
