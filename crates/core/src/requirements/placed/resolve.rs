//! Which placed instance a reference means, and what the compiler says when
//! it cannot be decided: ambiguity (one fix per instance id, each with what
//! tells it apart geometrically), an unknown instance, or models that are
//! not placed together (with the engine's candidates attached).
//!
//! References are ids. A reference to a model file that has exactly one
//! placed instance means that instance, with no further concept shown; one
//! with several must carry an instance id.
use super::candidates::{FixedRef, PlacementAsk, mover_between};
use super::world::PlacementWorld;
use super::{is_placed_claim, side_args, sides_of};
use crate::placements::signature::{PartFrame, describe};
use crate::placements::{Anchor, Placement, Status};
use crate::requirements::diagnostics::{Diagnostic, DiagnosticCode, Fix, InstanceChoice, IrEdit};
use crate::requirements::ir::{Arg, FaceRef, ModelRef, PartRef, Requirement, StateSpace};
use crate::requirements::lifecycle::PlacementProblems;
use crate::requirements::snapshot::WorkspaceSnapshot;
use serde_json::json;
use std::collections::BTreeMap;

/// Geometric facts that tell one placed instance from the others of its file.
pub fn instance_facts(world: &PlacementWorld, p: &Placement) -> Vec<String> {
    let mut facts = Vec::new();
    match &p.anchor {
        Anchor::Ground => {
            facts.push("fixed at its file frame (the ground of its assembly)".to_string())
        }
        Anchor::Mated { partners } => {
            for partner in partners {
                let owner = world.find(&partner.instance);
                let path = owner.map_or("?", |o| o.part.last_path.as_str());
                let mates: Vec<String> = partner
                    .mates
                    .iter()
                    .map(|m| {
                        format!(
                            "{} ({})",
                            super::motion::mate_kind_name(m.kind),
                            describe(&m.fixed.signature)
                        )
                    })
                    .collect();
                facts.push(format!(
                    "mated to {} ({path}) by {}",
                    partner.instance,
                    mates.join(" and ")
                ));
            }
        }
    }
    if let (Ok(pose), Some(geometry)) = (world.pose(&p.instance), world.geometry(p)) {
        let c = pose.apply(PartFrame::of(&geometry.mesh).centroid);
        facts.push(format!(
            "centred at x={:.2}, y={:.2}, z={:.2} mm in its assembly",
            c.x, c.y, c.z
        ));
    }
    facts
}

enum Resolved<'a> {
    Instance(&'a Placement),
    Unplaced,
}

fn resolve_side<'a>(
    world: &'a PlacementWorld,
    reference: &PartRef,
    at: &str,
) -> Result<Resolved<'a>, Diagnostic> {
    let entry = &super::placement_key(&reference.model);
    let all = world.instances_of(entry);
    if let Some(id) = &reference.instance {
        let options: Vec<String> = all.iter().map(|p| p.instance.clone()).collect();
        return all
            .into_iter()
            .find(|p| &p.instance == id)
            .map(Resolved::Instance)
            .ok_or_else(|| {
                Diagnostic::new(
                    DiagnosticCode::EInstanceUnknown,
                    format!("{at}.part.instance"),
                    format!("{id} is not a placed instance of {entry}"),
                )
                .with_fix(Fix::AskUser {
                    options,
                    question: Some(format!("Which placed instance of {entry} is meant?")),
                })
            });
    }
    match all.as_slice() {
        [] => Ok(Resolved::Unplaced),
        [one] => Ok(Resolved::Instance(one)),
        many => Err(Diagnostic::new(
            DiagnosticCode::EInstanceAmbiguous,
            at,
            format!(
                "this refers to {entry}, which is placed {} times; say which instance",
                many.len()
            ),
        )
        .with_fix(Fix::ChooseInstance {
            question: format!(
                "Which of the {} placed instances of {entry} is meant?",
                many.len()
            ),
            options: many
                .iter()
                .map(|p| InstanceChoice {
                    instance: p.instance.clone(),
                    distinguishing: instance_facts(world, p),
                    edit: IrEdit {
                        at: format!("{at}.part.instance"),
                        value: Some(json!(p.instance)),
                    },
                })
                .collect(),
        })),
    }
}

fn problem(world: &PlacementWorld, p: &Placement) -> Option<String> {
    world.problem(p)
}

/// Diagnostics of one placed claim (`is_placed_claim`).
pub fn check_claim(req: &Requirement, claim: usize, snap: &WorkspaceSnapshot) -> Vec<Diagnostic> {
    let c = &req.claims[claim];
    let at = format!("claims[{claim}]");
    let Some([a, b]) = sides_of(c) else {
        return Vec::new();
    };
    let names = side_args(&c.rule).expect("a placed claim has a rule with sides");
    let mut out = Vec::new();
    for key in ["at", "over"] {
        // The states of a placed claim are the free motion of the placement;
        // only `rest` (no rebuilt or rotated states) says so.
        if let Some(arg) = c.args.get(key)
            && !matches!(arg, Arg::States(s) if matches!(**s, StateSpace::Rest {}))
        {
            out.push(Diagnostic::new(
                DiagnosticCode::ETypeKind,
                format!("{at}.args.{key}"),
                "a claim between placed model files is judged over the free motion of the placement (or at its pin): its states are `rest`, nothing else applies",
            ));
        }
    }
    // A face that cannot be found again was reported by `identify_faces`:
    // the claim is not checked against a different one.
    if snap.placements.is_some()
        && c.placement_faces
            .iter()
            .any(|f| f.identity.is_some() && f.resolved.is_none())
    {
        return out;
    }
    // Faces picked on these models that the engine could not identify: the
    // placement cannot follow them, and must not quietly ignore them.
    if c.placement_faces.is_empty() {
        let unresolved: Vec<String> = crate::requirements::bind::parse_chips(&req.text)
            .into_iter()
            .filter(|chip| chip.face.is_none() && (chip.model == a.model || chip.model == b.model))
            .filter_map(|chip| chip.face_letter.map(|l| (l, chip.model)))
            .map(|(letter, model)| {
                format!(
                    "{letter} (on {})",
                    super::display_name(&super::placement_key(&model))
                )
            })
            .collect();
        if !unresolved.is_empty() {
            out.push(Diagnostic::new(
                DiagnosticCode::ENeedsPlacement,
                &at,
                format!(
                    "the faces picked on the canvas, {}, were not identified by the engine (the face lookup failed when the request was sent), so they cannot decide where the parts go and the claim is not checked without them. Pick the faces again; if the model's tab says it must be rebuilt, rebuild it first",
                    unresolved.join(", ")
                ),
            ));
            return out;
        }
    }
    let Some(world) = snap.placements.as_deref() else {
        out.push(Diagnostic::new(
            DiagnosticCode::ENeedsPlacement,
            &at,
            "these models can only be placed together in a saved project folder",
        ));
        return out;
    };
    let path = |k: usize| format!("{at}.args.{}", names[k]);
    let resolved = [
        resolve_side(world, a, &path(0)),
        resolve_side(world, b, &path(1)),
    ];
    let mut failed = false;
    for r in &resolved {
        if let Err(d) = r {
            out.push(d.clone());
            failed = true;
        }
    }
    if failed {
        return out;
    }
    let [Ok(ra), Ok(rb)] = resolved else {
        return out;
    };
    let needs = |message: String| Diagnostic::new(DiagnosticCode::ENeedsPlacement, &at, message);
    match (ra, rb) {
        (Resolved::Instance(x), Resolved::Instance(y)) => {
            for p in [x, y] {
                if let Some(why) = problem(world, p) {
                    out.push(needs(why));
                }
            }
            if out.is_empty() && !world.component_of(&x.instance).contains(&y.instance) {
                out.push(needs(format!(
                    "{} ({}) and {} ({}) are placed in separate assemblies; they have to be placed together",
                    x.instance, x.part.last_path, y.instance, y.part.last_path
                )));
            }
            if out.is_empty()
                && !c.placement_faces.is_empty()
                && let Some(why) = super::faces::placement_misses_faces(
                    world,
                    [x, y],
                    &c.placement_faces
                        .iter()
                        .map(FaceRef::current)
                        .collect::<Vec<_>>(),
                )
            {
                // Offer one-step replacement when one side has no dependents
                // (prefer replacing a mated instance over the ground one).
                let replaceable = match (
                    matches!(x.anchor, Anchor::Ground),
                    matches!(y.anchor, Anchor::Ground),
                ) {
                    (true, false) if world.dependents_of(&y.instance).is_empty() => {
                        Some((&b.model, x.instance.clone(), y.instance.clone()))
                    }
                    (false, true) if world.dependents_of(&x.instance).is_empty() => {
                        Some((&a.model, y.instance.clone(), x.instance.clone()))
                    }
                    _ if world.dependents_of(&y.instance).is_empty() => {
                        Some((&b.model, x.instance.clone(), y.instance.clone()))
                    }
                    _ if world.dependents_of(&x.instance).is_empty() => {
                        Some((&a.model, y.instance.clone(), x.instance.clone()))
                    }
                    _ => None,
                };
                if let Some((moving_model, fixed_inst, replace_inst)) = replaceable {
                    out.push(candidates_diag_replacing(
                        world,
                        &at,
                        &PlacementAsk::of_claim(c),
                        moving_model,
                        FixedRef::Instance {
                            instance: fixed_inst,
                        },
                        Some(replace_inst),
                        Some(why),
                    ));
                } else {
                    out.push(needs(why));
                }
            }
        }
        (Resolved::Instance(x), Resolved::Unplaced) => {
            if let Some(why) = problem(world, x) {
                out.push(needs(why));
            } else {
                out.push(candidates_diag(
                    world,
                    &at,
                    &PlacementAsk::of_claim(c),
                    &b.model,
                    FixedRef::Instance {
                        instance: x.instance.clone(),
                    },
                ));
            }
        }
        (Resolved::Unplaced, Resolved::Instance(y)) => {
            if let Some(why) = problem(world, y) {
                out.push(needs(why));
            } else {
                out.push(candidates_diag(
                    world,
                    &at,
                    &PlacementAsk::of_claim(c),
                    &a.model,
                    FixedRef::Instance {
                        instance: y.instance.clone(),
                    },
                ));
            }
        }
        (Resolved::Unplaced, Resolved::Unplaced) => {
            if a.model == b.model {
                out.push(needs(format!(
                    "{} is not placed, and a claim between two copies of it needs both placed; place the first one, then the second",
                    a.model.entry
                )));
            } else if let Some((moving, fixed)) = mover_between(world, &a.model, &b.model) {
                out.push(candidates_diag(
                    world,
                    &at,
                    &PlacementAsk::of_claim(c),
                    moving,
                    FixedRef::Model {
                        model: fixed.clone(),
                    },
                ));
            } else {
                out.push(needs(format!(
                    "{} and {} are not placed, and their geometry could not be read",
                    a.model.entry, b.model.entry
                )));
            }
        }
    }
    out
}

fn candidates_diag(
    world: &PlacementWorld,
    at: &str,
    ask: &PlacementAsk,
    moving: &ModelRef,
    fixed: FixedRef,
) -> Diagnostic {
    candidates_diag_replacing(world, at, ask, moving, fixed, None, None)
}

fn candidates_diag_replacing(
    world: &PlacementWorld,
    at: &str,
    ask: &PlacementAsk,
    moving: &ModelRef,
    fixed: FixedRef,
    replace: Option<String>,
    reason_prefix: Option<String>,
) -> Diagnostic {
    let fixed_text = match &fixed {
        FixedRef::Model { model } => model.entry.clone(),
        FixedRef::Instance { instance } => world.find(instance).map_or(instance.clone(), |p| {
            format!("{} ({})", instance, p.part.last_path)
        }),
    };
    let fixed_name = match &fixed {
        FixedRef::Model { model } => super::display_name(&super::placement_key(model)),
        FixedRef::Instance { instance } => world.find(instance).map_or_else(
            || instance.clone(),
            |p| super::display_name(&p.part.last_path),
        ),
    };
    match super::candidates::suggest_between_replacing(
        world,
        moving,
        &fixed,
        ask,
        replace.as_deref(),
    ) {
        Err(e) => Diagnostic::new(
            DiagnosticCode::ENeedsPlacement,
            at,
            match reason_prefix {
                Some(why) => format!("{why} (and no replacement placement could be computed: {e})"),
                None => format!(
                    "{} and {fixed_text} are not placed together, and no placement could be computed: {e}",
                    moving.entry
                ),
            },
        ),
        Ok(s) => {
            let o = &s.outcome;
            let message = match reason_prefix {
                Some(why) => format!(
                    "{why} The engine found {} replacement candidate(s), {} valid{}.",
                    o.candidates.len(),
                    o.valid,
                    if o.equivalents_collapsed > 0 {
                        format!(" ({} equivalent ones collapsed)", o.equivalents_collapsed)
                    } else {
                        String::new()
                    },
                ),
                None => format!(
                    "{} and {fixed_text} are not placed together. The engine found {} candidate placement(s), {} valid{}. Placement is the user's decision: only a single valid candidate may be placed without asking.",
                    moving.entry,
                    o.candidates.len(),
                    o.valid,
                    if o.equivalents_collapsed > 0 {
                        format!(" ({} equivalent ones collapsed)", o.equivalents_collapsed)
                    } else {
                        String::new()
                    },
                ),
            };
            let question = if replace.is_some() {
                format!("Replace placement of {} on {fixed_text}?", moving.entry)
            } else {
                format!("How does {} sit on {fixed_text}?", moving.entry)
            };
            Diagnostic::new(DiagnosticCode::ENeedsPlacement, at, message).with_fix(
                Fix::ChoosePlacement {
                    question,
                    moving: moving.clone(),
                    fixed: o.fixed.clone(),
                    candidates: o.candidates.clone(),
                    intent: o.intent,
                    faces: o.faces.clone(),
                    equivalents_collapsed: o.equivalents_collapsed,
                    auto_place: o.auto_place.clone(),
                    moving_name: super::display_name(&super::placement_key(moving)),
                    fixed_name,
                    replace,
                },
            )
        }
    }
}

/// The placed claims of a requirement with the instance each side means
/// (when it is unambiguous), for bookkeeping.
fn referenced(
    world: &PlacementWorld,
    req: &Requirement,
) -> Vec<(usize, Vec<Result<String, String>>)> {
    let mut out = Vec::new();
    for (i, c) in req.claims.iter().enumerate() {
        if !is_placed_claim(c) {
            continue;
        }
        let Some(sides) = sides_of(c) else { continue };
        let found = sides
            .iter()
            .map(|r| match &r.instance {
                Some(id) => world
                    .instances_of(&super::placement_key(&r.model))
                    .into_iter()
                    .find(|p| &p.instance == id)
                    .map(|p| p.instance.clone())
                    .ok_or_else(|| {
                        format!("{id} is no longer a placed instance of {}", r.model.entry)
                    }),
                None => match world
                    .instances_of(&super::placement_key(&r.model))
                    .as_slice()
                {
                    [one] => Ok(one.instance.clone()),
                    [] => Err(format!("{} is not placed", r.model.entry)),
                    _ => Err(format!("{} is placed more than once", r.model.entry)),
                },
            })
            .collect();
        out.push((i, found));
    }
    out
}

/// What is wrong with the placements an approved requirement depends on,
/// in the placements' own words.
pub fn problems_for(req: &Requirement, snap: &WorkspaceSnapshot) -> PlacementProblems {
    let mut out = PlacementProblems::default();
    let Some(world) = snap.placements.as_deref() else {
        return out;
    };
    let push = |list: &mut Vec<String>, text: String| {
        if !list.contains(&text) {
            list.push(text);
        }
    };
    for (_, sides) in referenced(world, req) {
        let mut placed = Vec::new();
        for side in sides {
            match side {
                Err(reason) => push(&mut out.needs_placement, reason),
                Ok(instance) => {
                    let p = world.find(&instance).expect("found above");
                    match &p.status {
                        Status::Ok => placed.push(instance),
                        Status::Dormant { .. } => {
                            push(
                                &mut out.needs_placement,
                                world.problem(p).unwrap_or_default(),
                            );
                        }
                        Status::NeedsReview { .. } => {
                            push(&mut out.needs_review, world.problem(p).unwrap_or_default());
                        }
                    }
                }
            }
        }
        if let [x, y] = placed.as_slice()
            && !world.component_of(x).contains(y)
        {
            push(
                &mut out.needs_placement,
                format!("{x} and {y} are placed in separate assemblies"),
            );
        }
    }
    out
}

/// Digest of every placement record the requirement's result depends on:
/// both instances of each placed claim and everything connected to them.
/// It is part of the plan, so a changed placement makes a stored result stale.
pub fn dependency_digests(req: &Requirement, snap: &WorkspaceSnapshot) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let Some(world) = snap.placements.as_deref() else {
        return out;
    };
    for (_, sides) in referenced(world, req) {
        for instance in sides.into_iter().flatten() {
            for member in world.component_of(&instance) {
                if let Some(d) = world.digest(&member) {
                    out.insert(member, d);
                }
            }
        }
    }
    out
}

/// The instances a requirement refers to (not their assemblies).
pub fn instances_of_requirement(req: &Requirement, world: &PlacementWorld) -> Vec<String> {
    let mut out: Vec<String> = referenced(world, req)
        .into_iter()
        .flat_map(|(_, sides)| sides.into_iter().flatten())
        .collect();
    out.sort();
    out.dedup();
    out
}
