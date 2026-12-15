//! Faces of model files as the placement engine sees them, so an agent can
//! talk about real faces instead of inventing names, and so a face the user
//! selected in the viewer can be handed to a placement or a requirement.
//!
//! * `describe_model_faces`: every fitted face of a model file (STL, or STEP
//!   through its tessellation) with its id, shape, size, where it is and its
//!   role (`end`, `outer`), in the file's own millimetre coordinates.
//! * `find_model_face`: the fitted face under a selected viewer face. The
//!   selection is measured with `inspect` (its centre, normal and radius)
//!   and matched by geometry, so it works whatever the viewer's own face
//!   split is (mesh display faces, BRep faces).
//!
//! Face ids are valid for the file's current content; a requirement or
//! placement that keeps one is re-checked on every compile.
use super::intent::{ends_of, long_axis, plane};
use super::world::PlacementWorld;
use crate::mates::types::{Feature, Mesh, Side, Surface};
use crate::placements::PartGeometry;
use crate::placements::signature::describe;
use crate::requirements::ir::ModelRef;
use crate::{Core, Error, Result};
use glam::DVec3;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Faces listed at most, largest first.
pub const MAX_FACES: usize = 64;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct FaceInfo {
    /// The face id placements and requirements use (`plane_3`).
    pub face: String,
    /// `plane`, `cylinder`, `cone`, `sphere` or `torus`.
    pub kind: String,
    /// Plain words: "outward cylinder of radius 4.00 mm".
    pub description: String,
    pub area_mm2: f64,
    /// Area centroid of the face, mm, in the file's coordinates.
    pub center: [f64; 3],
    /// Outward normal of a plane.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub normal: Option<[f64; 3]>,
    /// Axis direction of a cylinder, cone or torus.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub axis: Option<[f64; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub radius_mm: Option<f64>,
    /// `shaft` (material inside: a pin, boss) or `bore` (a hole, socket).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub side: Option<String>,
    /// `end`: an end of the part (what `end_to_end` places against);
    /// `outer`: a flat face on the part's outside.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub roles: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ModelFacesReply {
    pub model: ModelRef,
    /// The part's long axis, when it has a clear one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub long_axis: Option<[f64; 3]>,
    /// Bounding box of the file, mm: `[min, max]`.
    pub bounds: [[f64; 3]; 2],
    pub faces: Vec<FaceInfo>,
    /// Smaller faces not listed.
    pub omitted: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct FoundFace {
    pub model: ModelRef,
    pub face: FaceInfo,
    /// Content fingerprint of the fitted geometry this ID refers to.
    pub picked_fingerprint: String,
    /// `exact`: the selection lies on this face; `nearest`: no face fits the
    /// selection's measurements, this one is closest (say so to the user).
    pub fit: String,
    /// Other faces that fit as well (ask the user which one).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub alternatives: Vec<FaceInfo>,
}

/// Arguments of `describe_model_faces`.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DescribeModelFacesArgs {
    /// Any workspace of the project.
    pub workspace_id: String,
    /// A model file of the project (STL or STEP), builder `$file`.
    pub model: ModelRef,
}

/// Arguments of `find_model_face`.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FindModelFaceArgs {
    /// The workspace the selection was made in (from get_selection): a
    /// model file's tab.
    pub workspace_id: String,
    /// The selected face, exactly as get_selection returns it.
    pub entity: crate::tools::Entity,
    /// The model file the selection is on. Defaults to the file the
    /// workspace shows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<ModelRef>,
}

/// Resolve several picks from one model tab in a single call.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InspectPlacementSelectionArgs {
    pub workspace_id: String,
    /// Faces from get_selection, in selection order, from one revision of this tab.
    pub entities: Vec<crate::tools::Entity>,
    /// Defaults to the model opened in the tab.
    pub model: Option<ModelRef>,
}

#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct PlacementSelection {
    pub model: ModelRef,
    pub faces: Vec<SelectedPlacementFace>,
    pub parallel_planes: Vec<SelectedPlanePair>,
}

#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct SelectedPlacementFace {
    pub entity: crate::tools::Entity,
    pub found: Option<FoundFace>,
    /// Ready to copy into placement_faces, only when the match is unambiguous and exact.
    pub placement_face: Option<super::super::ir::FaceRef>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct SelectedPlanePair {
    /// Indices into faces, in selection order.
    pub indices: [usize; 2],
    pub separation_mm: f64,
    pub facing: PlaneFacing,
}

#[derive(Clone, Debug, Serialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PlaneFacing {
    Inward,
    Outward,
    SameDirection,
    Coincident,
}

fn plane_pair(a: &FaceInfo, b: &FaceInfo) -> Option<(f64, PlaneFacing)> {
    let a_normal = DVec3::from_array(a.normal?).try_normalize()?;
    let b_normal = DVec3::from_array(b.normal?).try_normalize()?;
    let dot = a_normal.dot(b_normal);
    if dot.abs() < 0.99999 || a.face == b.face {
        return None;
    }
    let distance = (DVec3::from_array(b.center) - DVec3::from_array(a.center)).dot(a_normal);
    let facing = if distance.abs() < 1e-6 {
        PlaneFacing::Coincident
    } else if dot > 0.0 {
        PlaneFacing::SameDirection
    } else if distance > 0.0 {
        PlaneFacing::Inward
    } else {
        PlaneFacing::Outward
    };
    Some((distance.abs(), facing))
}

/// What a selection measured: a point on (or, for a curved face, the
/// centroid of) the face, and its normal or radius when known.
#[derive(Clone, Copy, Debug)]
pub struct FaceProbe {
    pub point: DVec3,
    pub normal: Option<DVec3>,
    pub radius: Option<f64>,
    pub planar: bool,
}

fn kind_name(s: &Surface) -> &'static str {
    match s {
        Surface::Plane { .. } => "plane",
        Surface::Cylinder { .. } => "cylinder",
        Surface::Cone { .. } => "cone",
        Surface::Sphere { .. } => "sphere",
        Surface::Torus { .. } => "torus",
    }
}

fn centroid(mesh: &Mesh, f: &Feature) -> DVec3 {
    let (mut sum, mut area) = (DVec3::ZERO, 0.0);
    for &t in &f.triangles {
        let [a, b, c] = mesh.corners(t as usize);
        let w = mesh.area(t as usize);
        sum += (a + b + c) / 3.0 * w;
        area += w;
    }
    if area > 0.0 { sum / area } else { DVec3::ZERO }
}

fn round3(v: DVec3) -> [f64; 3] {
    let r = |x: f64| (x * 1e4).round() / 1e4;
    [r(v.x), r(v.y), r(v.z)]
}

fn face_info(g: &PartGeometry, i: usize, ends: &[&Feature], outer: &[&Feature]) -> FaceInfo {
    let f = &g.features[i];
    let (axis, radius, side) = match &f.surface {
        Surface::Cylinder {
            axis, radius, side, ..
        } => (Some(*axis), Some(*radius), Some(*side)),
        Surface::Cone { axis, side, .. } => (Some(*axis), None, Some(*side)),
        Surface::Sphere { radius, side, .. } => (None, Some(*radius), Some(*side)),
        Surface::Torus {
            axis,
            major_radius,
            side,
            ..
        } => (Some(*axis), Some(*major_radius), Some(*side)),
        Surface::Plane { .. } => (None, None, None),
    };
    let mut roles = Vec::new();
    if ends.iter().any(|e| e.id == f.id) {
        roles.push("end".to_string());
    }
    if outer.iter().any(|e| e.id == f.id) {
        roles.push("outer".to_string());
    }
    FaceInfo {
        face: f.id.clone(),
        kind: kind_name(&f.surface).to_string(),
        description: describe(&g.signatures[i]),
        area_mm2: (f.area * 100.0).round() / 100.0,
        center: round3(centroid(&g.mesh, f)),
        normal: plane(f).map(|(_, n)| round3(n)),
        axis: axis.map(|a| round3(DVec3::from_array(a))),
        radius_mm: radius.map(|r| (r * 1e4).round() / 1e4),
        side: side.map(|s| {
            match s {
                Side::Outward => "shaft",
                Side::Inward => "bore",
            }
            .to_string()
        }),
        roles,
    }
}

/// Every fitted face of `model`, largest first.
pub fn model_faces(
    world: &PlacementWorld,
    model: &ModelRef,
) -> std::result::Result<ModelFacesReply, String> {
    let g = geometry_of(world, model)?;
    let found = ends_of(&g.mesh, &g.features);
    let mut order: Vec<usize> = (0..g.features.len()).collect();
    order.sort_by(|&a, &b| {
        g.features[b]
            .area
            .total_cmp(&g.features[a].area)
            .then_with(|| g.features[a].id.cmp(&g.features[b].id))
    });
    let omitted = order.len().saturating_sub(MAX_FACES);
    order.truncate(MAX_FACES);
    let (lo, hi) = g.mesh.vertices.iter().fold(
        (DVec3::splat(f64::INFINITY), DVec3::splat(f64::NEG_INFINITY)),
        |(l, h), v| (l.min(*v), h.max(*v)),
    );
    Ok(ModelFacesReply {
        model: model.clone(),
        long_axis: long_axis(&g.mesh).map(round3),
        bounds: [round3(lo), round3(hi)],
        faces: order
            .into_iter()
            .map(|i| face_info(&g, i, &found.ends, &found.outer))
            .collect(),
        omitted,
    })
}

fn geometry_of(
    world: &PlacementWorld,
    model: &ModelRef,
) -> std::result::Result<std::sync::Arc<PartGeometry>, String> {
    if !super::is_placeable_model(model) {
        return Err(format!(
            "{} is not a model the engine can place (an STL or STEP file with builder $file, or a code model)",
            model.entry
        ));
    }
    let key = super::placement_key(model);
    let fingerprint = world.files.get(&key).ok_or_else(|| {
        if super::is_code_model(model) {
            format!("{key} could not be built and turned into a mesh")
        } else {
            format!("{} is not a model file of the project", model.entry)
        }
    })?;
    world
        .source()
        .geometry(&key, fingerprint)
        .ok_or_else(|| format!("the geometry of {} could not be read", model.entry))
}

/// Closest point of triangle `abc` to `p` (Ericson, Real-Time Collision
/// Detection 5.1.5).
fn closest_on_triangle(p: DVec3, a: DVec3, b: DVec3, c: DVec3) -> DVec3 {
    let (ab, ac, ap) = (b - a, c - a, p - a);
    let (d1, d2) = (ab.dot(ap), ac.dot(ap));
    if d1 <= 0.0 && d2 <= 0.0 {
        return a;
    }
    let bp = p - b;
    let (d3, d4) = (ab.dot(bp), ac.dot(bp));
    if d3 >= 0.0 && d4 <= d3 {
        return b;
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        return a + ab * (d1 / (d1 - d3));
    }
    let cp = p - c;
    let (d5, d6) = (ab.dot(cp), ac.dot(cp));
    if d6 >= 0.0 && d5 <= d6 {
        return c;
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        return a + ac * (d2 / (d2 - d6));
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && (d4 - d3) >= 0.0 && (d5 - d6) >= 0.0 {
        return b + (c - b) * ((d4 - d3) / ((d4 - d3) + (d5 - d6)));
    }
    let denom = 1.0 / (va + vb + vc);
    a + ab * (vb * denom) + ac * (vc * denom)
}

fn distance_to(mesh: &Mesh, f: &Feature, p: DVec3) -> f64 {
    f.triangles
        .iter()
        .map(|&t| {
            let [a, b, c] = mesh.corners(t as usize);
            (closest_on_triangle(p, a, b, c) - p).length()
        })
        .fold(f64::INFINITY, f64::min)
}

/// The faces under a probe, best first, and whether they fit exactly.
pub fn faces_at(g: &PartGeometry, probe: &FaceProbe) -> (Vec<usize>, bool) {
    let diagonal = {
        let (lo, hi) = g.mesh.vertices.iter().fold(
            (DVec3::splat(f64::INFINITY), DVec3::splat(f64::NEG_INFINITY)),
            |(l, h), v| (l.min(*v), h.max(*v)),
        );
        (hi - lo).length()
    };
    let tol = (diagonal * 0.002).max(0.05);
    let mut exact: Vec<(f64, usize)> = Vec::new();
    for (i, f) in g.features.iter().enumerate() {
        let fits = match (&f.surface, probe.planar) {
            (Surface::Plane { .. }, true) => {
                let (p, n) = plane(f).expect("a plane");
                probe
                    .normal
                    .is_none_or(|m| m.normalize_or_zero().dot(n).abs() >= 0.98)
                    && (probe.point - p).dot(n).abs() <= tol
            }
            (Surface::Plane { .. }, false) => false,
            (Surface::Sphere { center, radius, .. }, false) => {
                probe
                    .radius
                    .is_none_or(|r| (r - radius).abs() <= tol.max(0.02 * radius))
                    && (probe.point - DVec3::from_array(*center)).length() <= radius + tol
            }
            (
                Surface::Cylinder {
                    axis_point,
                    axis,
                    radius,
                    ..
                },
                false,
            )
            | (
                Surface::Torus {
                    center: axis_point,
                    axis,
                    major_radius: radius,
                    ..
                },
                false,
            ) => {
                let (q, e) = (DVec3::from_array(*axis_point), DVec3::from_array(*axis));
                let w = probe.point - q;
                probe
                    .radius
                    .is_none_or(|r| (r - radius).abs() <= tol.max(0.02 * radius))
                    && (w - e * w.dot(e)).length() <= radius + tol
            }
            (Surface::Cone { .. }, false) => probe.radius.is_none(),
            (_, true) => false,
        };
        if fits {
            // Among faces on the same surface, the one the point is on.
            let d = if probe.planar {
                distance_to(&g.mesh, f, probe.point)
            } else {
                (centroid(&g.mesh, f) - probe.point).length()
            };
            exact.push((d, i));
        }
    }
    if !exact.is_empty() {
        exact.sort_by(|a, b| a.0.total_cmp(&b.0));
        let best = exact[0].0;
        // Several faces of one plane: only the one the point lies on.
        let ties: Vec<usize> = exact
            .iter()
            .filter(|(d, _)| *d <= best + tol)
            .map(|(_, i)| *i)
            .collect();
        return (ties, true);
    }
    // Nothing fits the measurements (a mesh display face across several
    // fitted faces, or a face the fit left out): the closest face.
    let nearest = (0..g.features.len()).min_by(|&a, &b| {
        distance_to(&g.mesh, &g.features[a], probe.point).total_cmp(&distance_to(
            &g.mesh,
            &g.features[b],
            probe.point,
        ))
    });
    (nearest.into_iter().collect(), false)
}

pub(super) fn feature_center(geometry: &PartGeometry, index: usize) -> DVec3 {
    crate::placements::signature::centroid_of(
        &geometry.mesh,
        geometry.features[index]
            .triangles
            .iter()
            .map(|&triangle| triangle as usize),
    )
}

/// Why two placed instances are not together the way the picked faces say,
/// or `None` when they are. The faces of one side say where the other side
/// sits: with two or more, its posed centre lies in the box of those faces
/// (plus [`super::candidates::REGION_TOLERANCE_MM`]), using the selected
/// moving feature's centre when given, as for a candidate;
/// with one, the other part touches that face. A placement made before the
/// faces were picked (or from other faces) is therefore never used silently
/// in their place.
pub fn placement_misses_faces(
    world: &PlacementWorld,
    sides: [&crate::placements::Placement; 2],
    faces: &[crate::requirements::ir::FaceRef],
) -> Option<String> {
    let mut posed = Vec::new();
    for p in sides {
        let geometry = world.geometry(p)?;
        let pose = world.pose(&p.instance).ok()?;
        posed.push((p, geometry, pose));
    }
    for (k, (side, geometry, pose)) in posed.iter().enumerate() {
        let picked: Vec<&crate::requirements::ir::FaceRef> = faces
            .iter()
            .filter(|f| super::placement_key(&f.model) == side.part.last_path)
            .collect();
        if picked.is_empty() {
            continue;
        }
        let (other, other_geometry, other_pose) = &posed[1 - k];
        let mut triangles: Vec<[DVec3; 3]> = Vec::new();
        for face in &picked {
            let Some(i) = geometry.index_of(&face.face) else {
                return Some(format!(
                    "{} has no face {} any more; pick the face again",
                    face.model.entry, face.face
                ));
            };
            for &t in &geometry.features[i].triangles {
                triangles.push(geometry.mesh.corners(t as usize).map(|c| pose.apply(c)));
            }
        }
        let labels = picked
            .iter()
            .map(|f| f.face.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let name = |p: &crate::placements::Placement| super::display_name(&p.part.last_path);
        let misses = if picked.len() > 1 {
            let (mut lo, mut hi) = (DVec3::splat(f64::INFINITY), DVec3::splat(f64::NEG_INFINITY));
            for c in triangles.iter().flatten() {
                lo = lo.min(*c);
                hi = hi.max(*c);
            }
            let pad = DVec3::splat(super::candidates::REGION_TOLERANCE_MM);
            let moving_feature = faces
                .iter()
                .find(|f| super::placement_key(&f.model) == other.part.last_path)
                .and_then(|f| other_geometry.index_of(&f.face));
            let anchor = moving_feature.map_or_else(
                || crate::placements::signature::PartFrame::of(&other_geometry.mesh).centroid,
                |index| feature_center(other_geometry, index),
            );
            let centre = other_pose.apply(anchor);
            !(centre.cmpge(lo - pad).all() && centre.cmple(hi + pad).all())
        } else {
            let tol = 0.05_f64.max(
                0.002 * crate::placements::signature::PartFrame::of(&other_geometry.mesh).diagonal,
            );
            !other_geometry.mesh.vertices.iter().any(|v| {
                let v = other_pose.apply(*v);
                triangles
                    .iter()
                    .any(|[a, b, c]| (closest_on_triangle(v, *a, *b, *c) - v).length() <= tol)
            })
        };
        if misses {
            // The one to place again is the one mated to the other.
            let mated_to = |p: &crate::placements::Placement, q: &crate::placements::Placement| {
                p.partners().iter().any(|r| r.instance == q.instance)
            };
            let moving = if mated_to(side, other) && !mated_to(other, side) {
                *side
            } else {
                *other
            };
            return Some(format!(
                "{} is already placed ({}), but not where the faces picked on {} ({labels}) say: {}. The placement was made without these faces, so it cannot stand in for them. Remove it (remove_placement {}) and place {} again with these faces, or pick other faces",
                name(moving),
                moving.instance,
                name(side),
                if picked.len() > 1 {
                    "it is outside the region they bound"
                } else {
                    "it does not touch that face"
                },
                moving.instance,
                name(moving),
            ));
        }
    }
    None
}

pub(super) fn resolve_selection(
    world: &PlacementWorld,
    model: ModelRef,
    probes: Vec<(crate::tools::Entity, std::result::Result<FaceProbe, String>)>,
) -> std::result::Result<PlacementSelection, String> {
    let geometry = geometry_of(world, &model)?;
    let roles = ends_of(&geometry.mesh, &geometry.features);
    let mut faces = Vec::with_capacity(probes.len());
    for (entity, probe) in probes {
        let resolved = probe.and_then(|probe| {
            let (hits, exact) = faces_at(&geometry, &probe);
            let mut infos = hits
                .into_iter()
                .map(|i| face_info(&geometry, i, &roles.ends, &roles.outer));
            let face = infos
                .next()
                .ok_or_else(|| format!("{} has no faces the engine can place by", model.entry))?;
            Ok(FoundFace {
                model: model.clone(),
                face,
                picked_fingerprint: world.files[&super::placement_key(&model)].clone(),
                fit: if exact { "exact" } else { "nearest" }.into(),
                alternatives: infos.collect(),
            })
        });
        let (found, error) = match resolved {
            Ok(found) => (Some(found), None),
            Err(error) => (None, Some(error)),
        };
        let placement_face = found
            .as_ref()
            .filter(|f| f.fit == "exact" && f.alternatives.is_empty())
            .map(|found| super::super::ir::FaceRef::new(model.clone(), found.face.face.clone()));
        faces.push(SelectedPlacementFace {
            entity,
            found,
            placement_face,
            error,
        });
    }
    let mut parallel_planes = Vec::new();
    for (i, a) in faces.iter().enumerate() {
        let Some(a) = a.found.as_ref().filter(|_| a.placement_face.is_some()) else {
            continue;
        };
        for (j, b) in faces.iter().enumerate().skip(i + 1) {
            let Some(b) = b.found.as_ref().filter(|_| b.placement_face.is_some()) else {
                continue;
            };
            if let Some((separation_mm, facing)) = plane_pair(&a.face, &b.face) {
                parallel_planes.push(SelectedPlanePair {
                    indices: [i, j],
                    separation_mm,
                    facing,
                });
            }
        }
    }
    Ok(PlacementSelection {
        model,
        faces,
        parallel_planes,
    })
}

impl Core {
    /// `describe_model_faces`.
    pub async fn describe_model_faces(
        &self,
        actor: &str,
        workspace_id: &str,
        model: ModelRef,
    ) -> Result<ModelFacesReply> {
        self.ensure_tessellations(workspace_id, actor, &[super::placement_key(&model)])
            .await?;
        let world = self.placement_world_of(workspace_id).await?;
        tokio::task::spawn_blocking(move || model_faces(&world, &model))
            .await
            .map_err(|e| Error::domain("RUN_INTERRUPTED", e.to_string()))?
            .map_err(|e| Error::domain("INVALID_PLACEMENT", e))
    }

    /// `find_model_face`.
    pub async fn find_model_face(&self, actor: &str, args: FindModelFaceArgs) -> Result<FoundFace> {
        self.ensure_actor_active(actor)?;
        let model = self
            .placement_selection_model(&args.workspace_id, args.model)
            .await?;
        let probe = self
            .selected_face_probe(actor, &args.workspace_id, &args.entity)
            .await?;
        let reply = self
            .resolve_placement_probes(
                actor,
                &args.workspace_id,
                model,
                vec![(args.entity, Ok(probe))],
            )
            .await?;
        let selected = reply
            .faces
            .into_iter()
            .next()
            .expect("one face was requested");
        selected.found.ok_or_else(|| {
            Error::domain(
                "INVALID_PLACEMENT",
                selected
                    .error
                    .unwrap_or_else(|| "Face could not be resolved".into()),
            )
        })
    }

    pub async fn inspect_placement_selection(
        &self,
        actor: &str,
        args: InspectPlacementSelectionArgs,
    ) -> Result<PlacementSelection> {
        self.ensure_actor_active(actor)?;
        let invalid = |m: String| Error::domain("INVALID_PLACEMENT", m);
        let Some(first) = args.entities.first() else {
            return Err(invalid("Select between one and sixteen faces".into()));
        };
        if args.entities.len() > 16 || args.entities.iter().any(|e| e.revision != first.revision) {
            return Err(invalid(
                "Select at most sixteen faces in one revision of this model tab".into(),
            ));
        }
        let model = self
            .placement_selection_model(&args.workspace_id, args.model)
            .await?;
        let mut probes = Vec::with_capacity(args.entities.len());
        for entity in args.entities {
            let probe = self
                .selected_face_probe(actor, &args.workspace_id, &entity)
                .await;
            probes.push((entity, probe.map_err(|e| e.to_string())));
        }
        self.resolve_placement_probes(actor, &args.workspace_id, model, probes)
            .await
    }

    async fn placement_selection_model(
        &self,
        workspace_id: &str,
        model: Option<ModelRef>,
    ) -> Result<ModelRef> {
        let invalid = |m: String| Error::domain("INVALID_PLACEMENT", m);
        let model = match model {
            Some(m) => m,
            None => self
                .requirement_view_model(workspace_id)
                .await?
                .ok_or_else(|| {
                    invalid("the selection is not in a model tab; pass the model explicitly".into())
                })?,
        };
        if !super::is_placeable_model(&model) {
            return Err(invalid(format!(
                "{} is not a model the engine can place",
                model.entry
            )));
        }
        Ok(model)
    }

    async fn selected_face_probe(
        &self,
        actor: &str,
        workspace_id: &str,
        entity: &crate::tools::Entity,
    ) -> Result<FaceProbe> {
        match self.display_face_probe(workspace_id, entity).await {
            Some(probe) => Ok(probe),
            None => self.inspect_face_probe(actor, workspace_id, entity).await,
        }
    }

    async fn resolve_placement_probes(
        &self,
        actor: &str,
        workspace_id: &str,
        model: ModelRef,
        probes: Vec<(crate::tools::Entity, std::result::Result<FaceProbe, String>)>,
    ) -> Result<PlacementSelection> {
        self.ensure_tessellations(workspace_id, actor, &[super::placement_key(&model)])
            .await?;
        let world = self.placement_world_of(workspace_id).await?;
        tokio::task::spawn_blocking(move || resolve_selection(&world, model, probes))
            .await
            .map_err(|e| Error::domain("RUN_INTERRUPTED", e.to_string()))?
            .map_err(|e| Error::domain("INVALID_PLACEMENT", e))
    }

    /// The probe of a picked face from the worker's `inspect`, for when the
    /// display mesh cannot be read. Never asks for a rebuild: a revision the
    /// worker cannot be recovered for is reported as a face that could not be
    /// measured.
    async fn inspect_face_probe(
        &self,
        actor: &str,
        workspace_id: &str,
        entity: &crate::tools::Entity,
    ) -> Result<FaceProbe> {
        let invalid = |m: String| Error::domain("INVALID_PLACEMENT", m);
        let reply = self
            .query_as_actor(
                actor,
                workspace_id,
                &entity.revision,
                "inspect",
                serde_json::json!({
                    "workspace_id": workspace_id,
                    "revision": entity.revision,
                    "entities": [entity],
                }),
            )
            .await
            .map_err(|e| {
                if e.code().starts_with("RECOVERY_") {
                    invalid(format!(
                        "the face {} could not be measured; reopen the model",
                        entity.entity_id
                    ))
                } else {
                    e
                }
            })?;
        let item = &reply["entities"][0];
        if item["kind"] != "face" {
            return Err(invalid(format!(
                "{} is a {}, not a face; select a face",
                entity.entity_id,
                item["kind"].as_str().unwrap_or("selection")
            )));
        }
        let vec = |v: &serde_json::Value| -> Option<DVec3> {
            let a = v.as_array()?;
            Some(DVec3::new(
                a.first()?.as_f64()?,
                a.get(1)?.as_f64()?,
                a.get(2)?.as_f64()?,
            ))
        };
        // A model file's tab shows the file in its own frame: the world
        // coordinates of the view are the file's.
        let point = vec(&item["world_center"])
            .or_else(|| vec(&item["center"]))
            .ok_or_else(|| invalid("the selected face has no measurable centre".into()))?;
        let planar = item["surface_type"].as_str().is_none_or(|t| t == "PLANE");
        Ok(FaceProbe {
            point,
            normal: if planar {
                vec(&item["world_normal"]).or_else(|| vec(&item["normal"]))
            } else {
                None
            },
            radius: item["radius"].as_f64(),
            planar,
        })
    }

    pub(crate) async fn placement_world_of(&self, workspace_id: &str) -> Result<PlacementWorld> {
        let owner = self.requirement_owner(workspace_id).await?;
        let directory = self.project_directory(&owner).await?;
        let source = self.placement_source(&directory);
        tokio::task::spawn_blocking(move || PlacementWorld::load_with(&directory, source))
            .await
            .map_err(|e| Error::domain("RUN_INTERRUPTED", e.to_string()))?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mates::fit::FitOptions;
    use crate::mates::test_meshes::{cuboid, cylinder};

    #[test]
    fn a_selected_flat_face_is_the_fitted_plane_it_lies_on() {
        let g = PartGeometry::fit(cuboid(200.0, 20.0, 20.0), &FitOptions::default());
        let (hits, exact) = faces_at(
            &g,
            &FaceProbe {
                point: DVec3::new(100.0, 2.0, -3.0),
                normal: Some(DVec3::X),
                radius: None,
                planar: true,
            },
        );
        assert!(exact);
        assert_eq!(hits.len(), 1);
        let (p, n) = plane(&g.features[hits[0]]).unwrap();
        assert!(n.x > 0.99 && (p.x - 100.0).abs() < 1e-6);
    }

    #[test]
    fn a_selected_round_face_is_the_fitted_cylinder() {
        let g = PartGeometry::fit(cylinder(48, 5.0, 30.0), &FitOptions::default());
        let (hits, exact) = faces_at(
            &g,
            &FaceProbe {
                point: DVec3::new(0.0, 0.0, 15.0),
                normal: None,
                radius: Some(5.0),
                planar: false,
            },
        );
        assert!(exact);
        assert!(matches!(
            g.features[hits[0]].surface,
            Surface::Cylinder { .. }
        ));
    }

    #[test]
    fn a_beam_lists_its_ends() {
        let g = PartGeometry::fit(cuboid(200.0, 20.0, 20.0), &FitOptions::default());
        let found = ends_of(&g.mesh, &g.features);
        let infos: Vec<FaceInfo> = (0..g.features.len())
            .map(|i| face_info(&g, i, &found.ends, &found.outer))
            .collect();
        let ends: Vec<&FaceInfo> = infos
            .iter()
            .filter(|f| f.roles.contains(&"end".into()))
            .collect();
        assert_eq!(ends.len(), 2);
        assert!(ends.iter().all(|f| f.normal.unwrap()[0].abs() > 0.99));
        assert!(infos.iter().all(|f| f.description.contains("plane")));
    }
}
