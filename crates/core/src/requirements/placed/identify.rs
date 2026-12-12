//! Faces a requirement keeps by identity.
//!
//! A face id (`plane_3`) names a face of one version of a model file; after
//! the model changes it may name another face or none. A requirement is the
//! spec and does not know about versions, so a `FaceRef` also carries a
//! [`FaceIdentity`] of the face the user meant. Every compile, for every
//! placed claim:
//!
//! * a face without an identity gets one, captured from the current geometry
//!   of its model (all faces of one model on one claim together, so they are
//!   matched jointly later). The identity is saved with the draft, because
//!   the saved IR is the compiler's output. A face id that is not in the
//!   current geometry cannot be captured: `E_FACE_UNIDENTIFIED`.
//! * a face with an identity is found again in the current geometry. When it
//!   is unique, its current id is kept in [`FaceRef::resolved`] for
//!   everything downstream (placement candidates, the placement check). When
//!   it is missing or ambiguous, `E_FACE_UNIDENTIFIED` names the face and
//!   the matcher's reason, and the claim is not checked. Never a nearest
//!   face.
//!
//! The stored `face` and `identity` are never rewritten, so the requirement
//! hash, and with it the approval, does not move when a model change moves a
//! face's id.
use super::world::PlacementWorld;
use crate::placements::PartGeometry;
use crate::placements::identity::{
    EntityIdentity, Reidentified, ReidentifiedAxis, ReidentifiedEdge, capture, reidentify,
    reidentify_axis, reidentify_edge, reidentify_with_pins,
};
use crate::requirements::bind::parse_chips;
use crate::requirements::diagnostics::{Diagnostic, DiagnosticCode};
use crate::requirements::ir::{Arg, AxisRef, FaceRef, FeatureRef, ModelRef, PartName, Requirement};
use crate::requirements::snapshot::WorkspaceSnapshot;
use std::sync::Arc;

fn geometry_of(world: &PlacementWorld, model: &ModelRef) -> Result<Arc<PartGeometry>, String> {
    if !super::is_placeable_model(model) {
        return Err(format!(
            "{} is not a model the engine can place",
            model.entry
        ));
    }
    let key = super::placement_key(model);
    let fingerprint = world
        .files
        .get(&key)
        .ok_or_else(|| format!("{} is not a model file of the project", model.entry))?;
    world
        .source()
        .geometry(&key, fingerprint)
        .ok_or_else(|| format!("the geometry of {} could not be read", model.entry))
}

fn face_chip(req: &Requirement, face: &FaceRef) -> Option<crate::requirements::bind::Chip> {
    parse_chips(&req.text)
        .into_iter()
        .find(|c| c.model == face.model && c.face.as_deref() == Some(face.face.as_str()))
}

/// How the user knows the face: its chip letter when the text has one.
fn label(req: &Requirement, face: &FaceRef) -> String {
    let letter = face_chip(req, face).and_then(|c| c.face_letter);
    let name = super::display_name(&super::placement_key(&face.model));
    match letter {
        Some(l) => format!("face {l} ({}) on {name}", face.face),
        None => format!("face {} on {name}", face.face),
    }
}

fn unidentified(at: String, message: String) -> Diagnostic {
    Diagnostic::new(DiagnosticCode::EFaceUnidentified, at, message)
}

/// Capture and re-identify the faces of every placed claim of `req`, in
/// place. Returns the diagnostics for faces that cannot be used.
pub fn identify_faces(req: &mut Requirement, snap: &WorkspaceSnapshot) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    let Some(world) = snap.placements.as_deref() else {
        return out;
    };
    let snapshot = req.clone();
    for (ci, claim) in req.claims.iter_mut().enumerate() {
        if claim.placement_faces.is_empty() || !super::is_placed_claim(claim) {
            continue;
        }
        let mut models: Vec<ModelRef> = Vec::new();
        for f in &claim.placement_faces {
            if !models.contains(&f.model) {
                models.push(f.model.clone());
            }
        }
        for model in models {
            let at = |i: usize| format!("claims[{ci}].placement_faces[{i}]");
            let issue = |i, face: &FaceRef, message| {
                unidentified(at(i), message)
                    .with_span(face_chip(&snapshot, face).map(|chip| chip.span))
            };
            let mine: Vec<usize> = (0..claim.placement_faces.len())
                .filter(|&i| claim.placement_faces[i].model == model)
                .collect();
            let geometry = match geometry_of(world, &model) {
                Ok(g) => g,
                Err(why) => {
                    for &i in &mine {
                        let f = &claim.placement_faces[i];
                        out.push(issue(
                            i,
                            f,
                            format!(
                                "{} cannot be found again: {why}. Pick the face again once the model is available",
                                label(&snapshot, f)
                            ),
                        ));
                    }
                    continue;
                }
            };
            let fingerprint = &world.files[&super::placement_key(&model)];
            // File content pins its fitted IDs. Geometry matching is needed
            // only when the file changed or the reference predates this pin.
            for &i in &mine {
                let f = &mut claim.placement_faces[i];
                f.resolved = None;
                if f.identity.is_some()
                    && f.picked_fingerprint.as_ref() == Some(fingerprint)
                    && geometry.index_of(&f.face).is_some()
                {
                    f.resolved = Some(f.face.clone());
                }
            }
            // Faces without an identity: capture, jointly.
            let fresh: Vec<usize> = mine
                .iter()
                .copied()
                .filter(|&i| claim.placement_faces[i].identity.is_none())
                .collect();
            let mut indices = Vec::new();
            let mut capturable = Vec::new();
            for &i in &fresh {
                let f = &claim.placement_faces[i];
                if f.picked_fingerprint
                    .as_ref()
                    .is_some_and(|picked| picked != fingerprint)
                {
                    out.push(issue(i, f, format!(
                        "{} was picked on an earlier geometry of {}. Pick it again on the current model",
                        label(&snapshot, f), model.entry,
                    )));
                    continue;
                }
                match geometry.index_of(&f.face) {
                    Some(k) => {
                        indices.push(k);
                        capturable.push(i);
                    }
                    None => out.push(issue(
                        i,
                        f,
                        format!(
                            "{} has no such face in {} (describe_model_faces lists its faces). Pick the face again",
                            label(&snapshot, f),
                            model.entry
                        ),
                    )),
                }
            }
            for (i, identity) in capturable.into_iter().zip(capture(&geometry, &indices)) {
                let f = &mut claim.placement_faces[i];
                f.identity = Some(identity);
                f.picked_fingerprint = Some(fingerprint.clone());
                // Captured from the current geometry: the id is current.
                f.resolved = Some(f.face.clone());
            }
            // Faces with an identity: find them again, jointly.
            let stored: Vec<usize> = mine
                .iter()
                .copied()
                .filter(|&i| claim.placement_faces[i].identity.is_some())
                .collect();
            if stored.is_empty() {
                continue;
            }
            let identities: Vec<_> = stored
                .iter()
                .filter_map(|&i| claim.placement_faces[i].identity.clone())
                .collect();
            let pins: Vec<_> = stored
                .iter()
                .map(|&i| {
                    claim.placement_faces[i]
                        .resolved
                        .as_deref()
                        .and_then(|id| geometry.index_of(id))
                })
                .collect();
            if pins.iter().all(Option::is_some) {
                continue;
            }
            let found =
                reidentify_with_pins(&identities, &geometry, &pins, claim.placement.is_any());
            for (&i, found) in stored.iter().zip(found) {
                let f = &mut claim.placement_faces[i];
                match found {
                    Reidentified::Unique { index } => {
                        f.resolved = geometry.features.get(index).map(|x| x.id.clone());
                    }
                    Reidentified::Missing { reason } => {
                        f.resolved = None;
                        out.push(issue(
                            i,
                            f,
                            format!(
                                "{} cannot be found in {} as it is now: {reason}. The claim is not checked without it; pick the face again",
                                label(&snapshot, f),
                                model.entry
                            ),
                        ));
                    }
                    Reidentified::Ambiguous { candidates, reason } => {
                        f.resolved = None;
                        let ids: Vec<&str> = candidates
                            .iter()
                            .filter_map(|&k| geometry.features.get(k))
                            .map(|x| x.id.as_str())
                            .collect();
                        out.push(issue(
                            i,
                            f,
                            format!(
                                "{} fits several faces of {} equally well ({}): {reason}. The claim is not checked until the face is picked again",
                                label(&snapshot, f),
                                model.entry,
                                ids.join(", ")
                            ),
                        ));
                    }
                }
            }
        }
    }
    identify_single_model_features(req, world, &mut out);
    out
}

/// Visit every mutable [`FeatureRef`] in a claim's arguments (both direct
/// `Arg::Feature` and `Arg::Axis(AxisRef::Feature)`).
fn claim_feature_refs_mut(
    claim: &mut crate::requirements::ir::Claim,
) -> Vec<(String, &mut FeatureRef)> {
    let mut out = Vec::new();
    for (k, arg) in &mut claim.args {
        match arg {
            Arg::Feature(f) => out.push((format!("args.{k}"), f)),
            Arg::Axis(AxisRef::Feature(f)) => out.push((format!("args.{k}"), f)),
            _ => {}
        }
    }
    out
}

/// Capture and re-identify `FeatureRef`s (single-model `Geometric`, `History`,
/// and `Explicit` references, covering faces, edges, and axes) against the
/// project's fitted geometry when available.
fn identify_single_model_features(
    req: &mut Requirement,
    world: &PlacementWorld,
    out: &mut Vec<Diagnostic>,
) {
    for (ci, claim) in req.claims.iter_mut().enumerate() {
        for (sub_at, f) in claim_feature_refs_mut(claim) {
            let at = format!("claims[{ci}].{sub_at}");
            let model = f.part().model.clone();
            let PartName::Name(part_name) = &f.part().part else {
                continue;
            };
            let part_name = part_name.clone();
            let Ok(geometry) = geometry_of(world, &model) else {
                continue;
            };
            // 1. Capture identity for named/history faces that don't have one yet.
            if f.identity().is_none() {
                let tag = match f {
                    FeatureRef::Explicit { name, .. } => {
                        Some(format!("explicit:{part_name}:{name}"))
                    }
                    FeatureRef::History { name, .. } => Some(format!("history:{part_name}:{name}")),
                    FeatureRef::Geometric { .. } => None,
                };
                if let Some(tag) = tag {
                    let hits: Vec<usize> = geometry
                        .face_names
                        .iter()
                        .enumerate()
                        .filter(|(_, names)| names.contains(&tag))
                        .map(|(idx, _)| idx)
                        .collect();
                    if let [idx] = hits.as_slice() {
                        let ids = capture(&geometry, &[*idx]);
                        if let Some(id) = ids.into_iter().next() {
                            *f.identity_mut() = Some(EntityIdentity::Face(id));
                        }
                    }
                }
                continue;
            }
            // 2. Re-identify stored EntityIdentity (Face, Edge, or Axis).
            let Some(identity) = f.identity().cloned() else {
                continue;
            };
            match identity {
                EntityIdentity::Face(face_id) => match &reidentify(&[face_id], &geometry)[0] {
                    Reidentified::Unique { index } => {
                        let resolved = resolve_face_to_feature_name(&geometry, *index, &part_name)
                            .unwrap_or_else(|| geometry.features[*index].id.clone());
                        f.set_resolved(Some(resolved));
                    }
                    Reidentified::Missing { reason } => {
                        f.set_resolved(None);
                        if matches!(f, FeatureRef::Geometric { .. }) {
                            out.push(unidentified(
                                at,
                                format!(
                                    "feature on {} cannot be found in {} as it is now: {reason}. Pick the face again",
                                    part_name, model.entry
                                ),
                            ));
                        }
                    }
                    Reidentified::Ambiguous { candidates, reason } => {
                        f.set_resolved(None);
                        if matches!(f, FeatureRef::Geometric { .. }) {
                            let ids: Vec<&str> = candidates
                                .iter()
                                .filter_map(|&k| geometry.features.get(k))
                                .map(|x| x.id.as_str())
                                .collect();
                            out.push(unidentified(
                                at,
                                format!(
                                    "feature on {} fits several faces of {} equally well ({}): {reason}. Pick the face again",
                                    part_name,
                                    model.entry,
                                    ids.join(", ")
                                ),
                            ));
                        }
                    }
                },
                EntityIdentity::Edge(edge_id) => match reidentify_edge(&edge_id, &geometry) {
                    ReidentifiedEdge::Unique { face_a, face_b } => {
                        let id = format!(
                            "edge:{}:{}",
                            geometry.features[face_a].id, geometry.features[face_b].id
                        );
                        f.set_resolved(Some(id));
                    }
                    ReidentifiedEdge::Missing { reason } => {
                        f.set_resolved(None);
                        if matches!(f, FeatureRef::Geometric { .. }) {
                            out.push(unidentified(
                                at,
                                format!(
                                    "edge on {} cannot be found in {} as it is now: {reason}. Pick the edge again",
                                    part_name, model.entry
                                ),
                            ));
                        }
                    }
                    ReidentifiedEdge::Ambiguous { reason, .. } => {
                        f.set_resolved(None);
                        if matches!(f, FeatureRef::Geometric { .. }) {
                            out.push(unidentified(
                                at,
                                format!(
                                    "edge on {} fits several edges of {} equally well: {reason}. Pick the edge again",
                                    part_name, model.entry
                                ),
                            ));
                        }
                    }
                },
                EntityIdentity::Axis(axis_id) => match reidentify_axis(&axis_id, &geometry) {
                    ReidentifiedAxis::Unique { feature_index, .. } => {
                        let resolved = feature_index
                            .and_then(|idx| {
                                resolve_face_to_feature_name(&geometry, idx, &part_name)
                            })
                            .or_else(|| feature_index.map(|idx| geometry.features[idx].id.clone()))
                            .unwrap_or_else(|| "axis".into());
                        f.set_resolved(Some(resolved));
                    }
                    ReidentifiedAxis::Missing { reason } => {
                        f.set_resolved(None);
                        if matches!(f, FeatureRef::Geometric { .. }) {
                            out.push(unidentified(
                                at,
                                format!(
                                    "axis on {} cannot be found in {} as it is now: {reason}. Pick the axis again",
                                    part_name, model.entry
                                ),
                            ));
                        }
                    }
                    ReidentifiedAxis::Ambiguous { reason } => {
                        f.set_resolved(None);
                        if matches!(f, FeatureRef::Geometric { .. }) {
                            out.push(unidentified(
                                at,
                                format!(
                                    "axis on {} fits several axes of {} equally well: {reason}. Pick the axis again",
                                    part_name, model.entry
                                ),
                            ));
                        }
                    }
                },
            }
        }
    }
}

/// If the matched fitted face `index` carries an explicit or history name for
/// `part_name`, return that feature name so `bind_feature` can bind directly
/// to the worker's named feature.
fn resolve_face_to_feature_name(
    geometry: &PartGeometry,
    index: usize,
    part_name: &str,
) -> Option<String> {
    let names = geometry.face_names.get(index)?;
    let explicit_prefix = format!("explicit:{part_name}:");
    if let Some(found) = names.iter().find_map(|n| n.strip_prefix(&explicit_prefix)) {
        return Some(found.to_owned());
    }
    let history_prefix = format!("history:{part_name}:");
    names
        .iter()
        .find_map(|n| n.strip_prefix(&history_prefix))
        .map(ToOwned::to_owned)
}
