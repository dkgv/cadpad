//! Measuring a picked face from the stored display mesh of its revision.
//!
//! A face pick must work from what the user sees, whatever happened to the
//! sources since: it reads the published display buffers of the selection's
//! revision (no worker, no rebuild) and measures the displayed face's
//! triangles. The buffers are in the part's own frame; the part's published
//! `position` moves them into the world frame the builder's whole-output
//! tessellation (and `inspect`'s `world_center`) uses.
use crate::requirements::placed::faces::FaceProbe;
use crate::tools::Entity;
use crate::{Core, stl_model};
use glam::{DMat3, DVec3};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// Shared triangle edges between displayed faces. Faces can have duplicated
/// vertex indices, so edges are keyed by their quantized coordinates.
pub(crate) fn face_adjacency_from_buffers(
    vertices: &[u8],
    triangles: &[u8],
    per_face: &[u8],
    face_ids: &[String],
    entity_id: &str,
) -> Result<Vec<crate::geometry::FaceAdjacency>, String> {
    let vertices = f32s(vertices)?;
    let triangles = u32s(triangles)?;
    let counts = u32s(per_face)?;
    if counts.len() != face_ids.len() {
        return Err("display face metadata is inconsistent".into());
    }
    let selected = face_ids
        .iter()
        .position(|id| id == entity_id)
        .ok_or_else(|| format!("{entity_id} is not a displayed face"))?;
    let total_triangles: usize = counts.iter().map(|count| *count as usize).sum();
    const MAX_DISPLAY_TRIANGLES: usize = 2_000_000;
    const MAX_SELECTED_FACE_TRIANGLES: usize = 100_000;
    if total_triangles > MAX_DISPLAY_TRIANGLES {
        return Err(format!(
            "local adjacency skipped: display has {total_triangles} triangles; limit is {MAX_DISPLAY_TRIANGLES}"
        ));
    }
    let selected_count = *counts
        .get(selected)
        .ok_or("face is not in the display mesh")? as usize;
    if selected_count > MAX_SELECTED_FACE_TRIANGLES {
        return Err(format!(
            "local adjacency skipped: selected face has {selected_count} triangles; limit is {MAX_SELECTED_FACE_TRIANGLES}"
        ));
    }
    let quantized = |index: u32| -> Result<[i64; 3], String> {
        let start = index as usize * 3;
        let point = vertices
            .get(start..start + 3)
            .ok_or("display triangle refers past the vertices")?;
        Ok([
            (point[0] * 100_000.0).round() as i64,
            (point[1] * 100_000.0).round() as i64,
            (point[2] * 100_000.0).round() as i64,
        ])
    };
    if total_triangles.checked_mul(3) != Some(triangles.len()) {
        return Err("display face triangle counts do not match the index buffer".into());
    }
    let mut selected_edges = BTreeSet::new();
    let mut face_spans = Vec::with_capacity(counts.len());
    let mut offset = 0usize;
    for (face_index, count) in counts.iter().enumerate() {
        let end = offset
            .checked_add(*count as usize)
            .ok_or("display triangle count overflow")?;
        let indices = triangles
            .get(offset * 3..end * 3)
            .ok_or("display triangles are truncated")?;
        face_spans.push((offset, end));
        if face_index == selected {
            for tri in indices.chunks_exact(3) {
                let points = [quantized(tri[0])?, quantized(tri[1])?, quantized(tri[2])?];
                for (a, b) in [(0, 1), (1, 2), (2, 0)] {
                    selected_edges.insert(if points[a] <= points[b] {
                        (points[a], points[b])
                    } else {
                        (points[b], points[a])
                    });
                }
            }
        }
        offset = end;
    }
    let mut shared_edges: BTreeMap<usize, BTreeSet<([i64; 3], [i64; 3])>> = BTreeMap::new();
    for (face_index, (start, end)) in face_spans.into_iter().enumerate() {
        if face_index == selected {
            continue;
        }
        let indices = &triangles[start * 3..end * 3];
        for tri in indices.chunks_exact(3) {
            let points = [quantized(tri[0])?, quantized(tri[1])?, quantized(tri[2])?];
            for (a, b) in [(0, 1), (1, 2), (2, 0)] {
                let edge = if points[a] <= points[b] {
                    (points[a], points[b])
                } else {
                    (points[b], points[a])
                };
                if selected_edges.contains(&edge) {
                    shared_edges.entry(face_index).or_default().insert(edge);
                }
            }
        }
    }
    Ok(shared_edges
        .into_iter()
        .map(|(index, edges)| {
            let length = edges
                .iter()
                .map(|edge| {
                    DVec3::new(
                        (edge.0[0] - edge.1[0]) as f64,
                        (edge.0[1] - edge.1[1]) as f64,
                        (edge.0[2] - edge.1[2]) as f64,
                    )
                    .length()
                        / 100_000.0
                })
                .sum::<f64>();
            crate::geometry::FaceAdjacency {
                face_id: face_ids[index].clone(),
                shared_edge_count: edges.len(),
                shared_boundary_length_mm: (length * 1000.0).round() / 1000.0,
            }
        })
        .collect())
}

/// Normals within this angle of the mean normal make a face planar.
const PLANAR_COS: f64 = 0.999_847_7; // cos(1 degree)

fn f32s(bytes: &[u8]) -> Result<Vec<f64>, String> {
    if !bytes.len().is_multiple_of(4) {
        return Err("display buffer is truncated".into());
    }
    Ok(bytes
        .chunks_exact(4)
        .map(|c| f64::from(f32::from_le_bytes([c[0], c[1], c[2], c[3]])))
        .collect())
}

fn u32s(bytes: &[u8]) -> Result<Vec<u32>, String> {
    if !bytes.len().is_multiple_of(4) {
        return Err("display buffer is truncated".into());
    }
    Ok(bytes
        .chunks_exact(4)
        .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect())
}

/// The probe of display face `entity_id` (`face:12`) from the part's display
/// buffers (little-endian `f32` vertices xyz, `u32` triangle indices, `u32`
/// triangles per displayed face) and `face_ids` (display face order to
/// published entity id), moved by `offset`.
pub(crate) fn probe_from_buffers(
    vertices: &[u8],
    triangles: &[u8],
    per_face: &[u8],
    face_ids: &[String],
    entity_id: &str,
    offset: DVec3,
) -> Result<FaceProbe, String> {
    let vertices = f32s(vertices)?;
    let triangles = u32s(triangles)?;
    let counts = u32s(per_face)?;
    let face = face_ids
        .iter()
        .position(|id| id == entity_id)
        .ok_or_else(|| format!("{entity_id} is not a displayed face"))?;
    let start: usize = counts.iter().take(face).map(|&c| c as usize).sum();
    let end = start + *counts.get(face).ok_or("face is not in the display mesh")? as usize;
    let indices = triangles
        .get(start * 3..end * 3)
        .ok_or("display triangles are truncated")?;
    let vertex = |i: u32| -> Result<DVec3, String> {
        let i = i as usize * 3;
        match vertices.get(i..i + 3) {
            Some(v) => Ok(DVec3::new(v[0], v[1], v[2])),
            None => Err("display triangle refers past the vertices".into()),
        }
    };
    let mut area = 0.0;
    let mut weighted_centre = DVec3::ZERO;
    let mut weighted_normal = DVec3::ZERO;
    let mut unit_normals = Vec::new();
    let mut corners = Vec::with_capacity(indices.len());
    for t in indices.chunks_exact(3) {
        let (a, b, c) = (vertex(t[0])?, vertex(t[1])?, vertex(t[2])?);
        corners.extend([a, b, c]);
        let cross = (b - a).cross(c - a);
        let twice = cross.length();
        if twice <= 0.0 {
            continue;
        }
        area += twice / 2.0;
        weighted_centre += (a + b + c) / 3.0 * (twice / 2.0);
        weighted_normal += cross / 2.0;
        unit_normals.push((cross / twice, twice / 2.0));
    }
    if area <= 0.0 {
        return Err("the displayed face has no area".into());
    }
    let centre = weighted_centre / area + offset;
    let mean = weighted_normal.normalize_or_zero();
    let planar = mean != DVec3::ZERO && unit_normals.iter().all(|(n, _)| n.dot(mean) >= PLANAR_COS);
    Ok(FaceProbe {
        point: centre,
        normal: planar.then_some(mean),
        radius: if planar {
            None
        } else {
            cylinder_radius(&corners, &unit_normals)
        },
        planar,
    })
}

/// The radius of a cylindrical face: its normals all lie in one plane (the
/// axis is their least-variance direction) and its vertices lie on one
/// circle there. `None` for any other curved face.
fn cylinder_radius(corners: &[DVec3], normals: &[(DVec3, f64)]) -> Option<f64> {
    let mut m = DMat3::ZERO;
    for (n, w) in normals {
        m += DMat3::from_cols(*n * n.x, *n * n.y, *n * n.z) * *w;
    }
    let total = m.x_axis.x + m.y_axis.y + m.z_axis.z;
    // Power iteration on (trace I - M): its top direction is M's smallest.
    let shifted = DMat3::IDENTITY * total - m;
    let mut axis = DVec3::new(0.577, 0.5773, 0.5774);
    for _ in 0..100 {
        axis = (shifted * axis).normalize_or_zero();
    }
    if axis == DVec3::ZERO || (m * axis).dot(axis) > 1e-3 * total {
        return None;
    }
    let u = axis.any_orthonormal_vector();
    let v = axis.cross(u);
    let pts: Vec<(f64, f64)> = corners.iter().map(|p| (p.dot(u), p.dot(v))).collect();
    let k = pts.len() as f64;
    let (mx, my) = (
        pts.iter().map(|p| p.0).sum::<f64>() / k,
        pts.iter().map(|p| p.1).sum::<f64>() / k,
    );
    // Kasa fit of x^2 + y^2 = 2 a x + 2 b y + c about the mean.
    let (mut sxx, mut sxy, mut syy, mut sxz, mut syz) = (0.0, 0.0, 0.0, 0.0, 0.0);
    for (x, y) in &pts {
        let (x, y) = (x - mx, y - my);
        let z = x * x + y * y;
        sxx += x * x;
        sxy += x * y;
        syy += y * y;
        sxz += x * z;
        syz += y * z;
    }
    let det = sxx * syy - sxy * sxy;
    if det.abs() < 1e-12 * (sxx + syy).powi(2).max(1e-30) {
        return None;
    }
    let a = (sxz * syy - syz * sxy) / (2.0 * det);
    let b = (syz * sxx - sxz * sxy) / (2.0 * det);
    let r2 = a * a + b * b + (sxx + syy) / k;
    let radius = r2.sqrt();
    // Every vertex must sit on that circle.
    pts.iter()
        .all(|(x, y)| {
            (((x - mx - a).powi(2) + (y - my - b).powi(2)).sqrt() - radius).abs()
                <= 0.01 * radius + 1e-6
        })
        .then_some(radius)
}

/// Surface and curve names by the codes in the `face_types` and `edge_types`
/// buffers, as the worker's `inspect` spells them.
fn surface_name(code: Option<&u32>) -> &'static str {
    match code {
        Some(0) => "PLANE",
        Some(1) => "CYLINDER",
        Some(2) => "CONE",
        Some(3) => "SPHERE",
        Some(4) => "TORUS",
        _ => "SURFACE",
    }
}
fn curve_name(code: Option<&u32>) -> &'static str {
    match code {
        Some(0) => "LINE",
        Some(1) => "CIRCLE",
        _ => "CURVE",
    }
}

/// The radius of the circle through a displayed arc or full circle, whose
/// segment ends lie on it. `points` holds both ends of every segment.
fn arc_radius(points: &[DVec3]) -> Option<f64> {
    let count = points.len();
    let (a, b, c) = (
        *points.first()?,
        *points.get(count / 3)?,
        *points.get(count * 2 / 3)?,
    );
    let twice_area = (b - a).cross(c - a).length();
    let sides = a.distance(b) * b.distance(c) * c.distance(a);
    (twice_area > 1e-9).then(|| sides / (2.0 * twice_area))
}

/// One part's display buffers, decoded once for all its selected entities.
struct DisplayPart<'a> {
    part: &'a Value,
    vertices: Vec<f64>,
    triangles: Vec<u32>,
    triangles_per_face: Vec<u32>,
    face_types: Vec<u32>,
    edges: Vec<f64>,
    segments_per_edge: Vec<u32>,
    edge_types: Vec<u32>,
}

fn bounds_json(points: &[DVec3], offset: DVec3) -> Option<Value> {
    let first = *points.first()?;
    let (min, max) = points
        .iter()
        .fold((first, first), |(min, max), p| (min.min(*p), max.max(*p)));
    Some(json!({
        "min": (min + offset).to_array(),
        "max": (max + offset).to_array(),
        "size": (max - min).to_array(),
    }))
}

impl DisplayPart<'_> {
    fn position(&self) -> Option<DVec3> {
        serde_json::from_value::<[f64; 3]>(self.part["position"].clone())
            .ok()
            .map(DVec3::from_array)
    }

    fn labels(&self, entity_id: &str) -> Vec<&str> {
        let mut labels: Vec<&str> = self.part["features"]
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(_, ids)| {
                ids.as_array()
                    .is_some_and(|ids| ids.iter().any(|id| id == entity_id))
            })
            .map(|(label, _)| label.as_str())
            .collect();
        labels.sort_unstable();
        labels
    }

    /// Where `id` is in a display order, with the range of its triangles or segments.
    fn span(&self, ids: &str, counts: &[u32], id: &str) -> Option<(usize, usize, usize)> {
        let ids = self.part["mesh"][ids].as_array()?;
        if ids.len() != counts.len() {
            return None;
        }
        let index = ids.iter().position(|item| item == id)?;
        let start = counts[..index].iter().map(|&n| n as usize).sum::<usize>();
        Some((index, start, start + counts[index] as usize))
    }

    /// The `inspect` entry of one face, edge or whole part. `None` when the
    /// published data does not hold it.
    fn measure(&self, entity: &Entity) -> Option<Value> {
        let id = entity.entity_id.as_str();
        let position = self.position()?;
        let mut item = json!({
            "reference": entity,
            "coordinate_space": "part_local",
            "semantic_labels": self.labels(id),
        });
        let (points, center) = if id.starts_with("part:") {
            let bounds: crate::geometry::Bounds =
                serde_json::from_value(self.part["bounds"].clone()).ok()?;
            item["kind"] = json!("part");
            for key in ["volume", "area", "face_count", "edge_count", "centroid"] {
                item[key] = self.part[key].clone();
            }
            let (min, max) = (DVec3::from_array(bounds.min), DVec3::from_array(bounds.max));
            (vec![min, max], (min + max) / 2.0)
        } else if id.starts_with("face:") {
            let (index, start, end) = self.span("face_ids", &self.triangles_per_face, id)?;
            let mut corners = Vec::with_capacity((end - start) * 3);
            for &vertex in self.triangles.get(start * 3..end * 3)? {
                let at = vertex as usize * 3;
                corners.push(DVec3::from_slice(self.vertices.get(at..at + 3)?));
            }
            let mut area = 0.0;
            let (mut center, mut normal) = (DVec3::ZERO, DVec3::ZERO);
            let mut normals = Vec::with_capacity(end - start);
            for t in corners.chunks_exact(3) {
                let cross = (t[1] - t[0]).cross(t[2] - t[0]);
                let twice = cross.length();
                if twice > 0.0 {
                    area += twice / 2.0;
                    center += (t[0] + t[1] + t[2]) / 3.0 * (twice / 2.0);
                    normal += cross / 2.0;
                    normals.push((cross / twice, twice / 2.0));
                }
            }
            if area <= 0.0 {
                return None;
            }
            let surface = surface_name(self.face_types.get(index));
            item["kind"] = json!("face");
            item["surface_type"] = json!(surface);
            // The build publishes the exact area of every face.
            item["area"] = self.part["face_areas"]
                .get(index)
                .filter(|area| area.is_f64())
                .cloned()
                .unwrap_or_else(|| json!(area));
            if surface == "PLANE" {
                let normal = normal.normalize_or_zero().to_array();
                item["normal"] = json!(normal);
                item["world_normal"] = json!(normal);
            } else if surface == "CYLINDER"
                && let Some(radius) = cylinder_radius(&corners, &normals)
            {
                item["radius"] = json!(radius);
            }
            (corners, center / area)
        } else if id.starts_with("edge:") {
            let (index, start, end) = self.span("edge_ids", &self.segments_per_edge, id)?;
            let points: Vec<DVec3> = self
                .edges
                .get(start * 6..end * 6)?
                .chunks_exact(3)
                .map(DVec3::from_slice)
                .collect();
            let length: f64 = points.chunks_exact(2).map(|s| s[0].distance(s[1])).sum();
            if length <= 0.0 {
                return None;
            }
            let center = points
                .chunks_exact(2)
                .map(|s| (s[0] + s[1]) / 2.0 * s[0].distance(s[1]))
                .sum::<DVec3>()
                / length;
            item["kind"] = json!("edge");
            let curve = curve_name(self.edge_types.get(index));
            item["curve_type"] = json!(curve);
            item["length"] = json!(length);
            if curve == "CIRCLE"
                && let Some(radius) = arc_radius(&points)
            {
                item["radius"] = json!(radius);
                // The arc over each displayed chord.
                let arc = |chord: f64| 2.0 * radius * (chord / (2.0 * radius)).min(1.0).asin();
                item["length"] = json!(
                    points
                        .chunks_exact(2)
                        .map(|s| arc(s[0].distance(s[1])))
                        .sum::<f64>()
                );
            }
            (points, center)
        } else {
            return None;
        };
        item["bounds"] = bounds_json(&points, DVec3::ZERO)?;
        item["world_bounds"] = bounds_json(&points, position)?;
        item["center"] = json!(center.to_array());
        item["world_center"] = json!((center + position).to_array());
        Some(item)
    }
}

impl Core {
    /// Measure selected entities of a native model from its published model and
    /// display mesh, in the shape of an `inspect` reply. Exact inspection needs
    /// a worker holding the built model; without one it rebuilds the whole
    /// assembly first, which can take minutes. `None` when that worker is
    /// ready (ask it instead), or when any entity cannot be read from disk.
    pub async fn display_selection(
        &self,
        workspace: &str,
        revision: &str,
        entities: &[Entity],
    ) -> Option<Value> {
        let _memory = self.pin_workspace(workspace).await.ok()?;
        self.retire_stale_worker(workspace).await;
        let model = {
            let workspaces = self.workspace(workspace).await.ok()?;
            let ws = workspaces.get(workspace)?;
            if ws.stored.current != revision
                || ws.worker.as_ref().is_some_and(|w| w.try_lock().is_ok())
            {
                return None;
            }
            let current = ws.stored.current_revision();
            if !crate::native::project::is_native_inputs(&current.inputs) {
                return None;
            }
            current.model.clone()
        };
        let mut parts = BTreeMap::<&str, DisplayPart>::new();
        let mut items = Vec::with_capacity(entities.len());
        let mut tolerance = 0.0_f64;
        for entity in entities {
            let instance = entity.instance_id.as_str();
            if entity.revision != revision {
                return None;
            }
            if !parts.contains_key(instance) {
                let part = model["parts"]
                    .as_array()?
                    .iter()
                    .find(|part| part["instance_id"] == instance)?;
                let mesh = &part["mesh"];
                tolerance = tolerance.max(mesh["tolerance_mm"].as_f64()?);
                let read = |name: &'static str| async move {
                    let handle = mesh["buffers"][name]["handle"].as_str()?;
                    self.read_revision_artifact(workspace, revision, handle)
                        .await
                        .ok()
                };
                let (vertices, triangles, per_face, face_types, edges, per_edge, edge_types) = tokio::join!(
                    read("vertices"),
                    read("triangles"),
                    read("triangles_per_face"),
                    read("face_types"),
                    read("edges"),
                    read("segments_per_edge"),
                    read("edge_types"),
                );
                parts.insert(
                    instance,
                    DisplayPart {
                        part,
                        vertices: f32s(&vertices?).ok()?,
                        triangles: u32s(&triangles?).ok()?,
                        triangles_per_face: u32s(&per_face?).ok()?,
                        face_types: u32s(&face_types?).ok()?,
                        edges: f32s(&edges?).ok()?,
                        segments_per_edge: u32s(&per_edge?).ok()?,
                        edge_types: u32s(&edge_types?).ok()?,
                    },
                );
            }
            items.push(parts[instance].measure(entity)?);
        }
        Some(json!({
            "entities": items,
            "revision": revision,
            "accuracy": "display",
            "tolerance_mm": tolerance,
            "units": "mm",
        }))
    }

    /// Every displayed face of a part, as three corners per triangle, in the
    /// part's own frame.
    pub(crate) async fn display_faces(
        &self,
        workspace: &str,
        revision: &str,
        part: &Value,
    ) -> crate::Result<Vec<(String, Vec<DVec3>)>> {
        let unreadable = |reason: String| crate::Error::domain("IO_ERROR", reason);
        let mesh = &part["mesh"];
        let read = async |name: &str| -> crate::Result<Vec<u8>> {
            let handle = mesh["buffers"][name]["handle"]
                .as_str()
                .ok_or_else(|| unreadable("The part has no display geometry".into()))?;
            self.read_revision_artifact(workspace, revision, handle)
                .await
        };
        let (vertices, triangles, counts) = tokio::try_join!(
            read("vertices"),
            read("triangles"),
            read("triangles_per_face")
        )?;
        let vertices = f32s(&vertices).map_err(unreadable)?;
        let triangles = u32s(&triangles).map_err(unreadable)?;
        let counts = u32s(&counts).map_err(unreadable)?;
        let truncated = || unreadable("The display geometry is incomplete".into());
        let mut start = 0;
        let mut faces = Vec::with_capacity(counts.len());
        for (id, count) in mesh["face_ids"]
            .as_array()
            .into_iter()
            .flatten()
            .zip(counts)
        {
            let end = start + count as usize * 3;
            let corners = triangles
                .get(start..end)
                .ok_or_else(truncated)?
                .iter()
                .map(|&vertex| {
                    let at = vertex as usize * 3;
                    vertices
                        .get(at..at + 3)
                        .map(DVec3::from_slice)
                        .ok_or_else(truncated)
                })
                .collect::<crate::Result<Vec<_>>>()?;
            faces.push((id.as_str().unwrap_or_default().to_owned(), corners));
            start = end;
        }
        Ok(faces)
    }

    /// Every displayed edge of a part, as both ends of each segment, in the
    /// part's own frame.
    pub(crate) async fn display_edges(
        &self,
        workspace: &str,
        revision: &str,
        part: &Value,
    ) -> crate::Result<Vec<(String, Vec<DVec3>)>> {
        let unreadable = |reason: String| crate::Error::domain("IO_ERROR", reason);
        let mesh = &part["mesh"];
        let read = async |name: &str| -> crate::Result<Vec<u8>> {
            let handle = mesh["buffers"][name]["handle"]
                .as_str()
                .ok_or_else(|| unreadable("The part has no display geometry".into()))?;
            self.read_revision_artifact(workspace, revision, handle)
                .await
        };
        let (edges, counts) = tokio::try_join!(read("edges"), read("segments_per_edge"))?;
        let edges = f32s(&edges).map_err(unreadable)?;
        let counts = u32s(&counts).map_err(unreadable)?;
        let mut start = 0;
        let mut found = Vec::with_capacity(counts.len());
        for (id, count) in mesh["edge_ids"]
            .as_array()
            .into_iter()
            .flatten()
            .zip(counts)
        {
            let end = start + count as usize * 6;
            let points = edges
                .get(start..end)
                .ok_or_else(|| unreadable("The display geometry is incomplete".into()))?
                .chunks_exact(3)
                .map(DVec3::from_slice)
                .collect();
            found.push((id.as_str().unwrap_or_default().to_owned(), points));
            start = end;
        }
        Ok(found)
    }

    /// The displayed points of one face (three corners per triangle) or edge
    /// (both ends of each segment), in the part's own frame.
    pub(crate) async fn display_points(
        &self,
        workspace: &str,
        revision: &str,
        model: &Value,
        instance: &str,
        entity_id: &str,
    ) -> crate::Result<Vec<DVec3>> {
        let missing = |what: String| crate::Error::domain("STALE_ENTITY", what);
        let part = model["parts"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|part| part["instance_id"] == instance)
            .ok_or_else(|| missing(format!("The model has no part `{instance}`")))?;
        let mesh = &part["mesh"];
        let face = entity_id.starts_with("face:");
        let (ids, counts) = if face {
            ("face_ids", "triangles_per_face")
        } else {
            ("edge_ids", "segments_per_edge")
        };
        let index = mesh[ids]
            .as_array()
            .and_then(|ids| ids.iter().position(|id| id == entity_id))
            .ok_or_else(|| {
                missing(format!(
                    "`{instance}` has no displayed `{entity_id}`; use list_feature_faces or inspect"
                ))
            })?;
        let read = async |name: &str| -> crate::Result<Vec<u8>> {
            let handle = mesh["buffers"][name]["handle"]
                .as_str()
                .ok_or_else(|| missing(format!("`{instance}` has no display geometry")))?;
            self.read_revision_artifact(workspace, revision, handle)
                .await
        };
        let unreadable = |reason: String| crate::Error::domain("IO_ERROR", reason);
        let counts = u32s(&read(counts).await?).map_err(unreadable)?;
        let start = counts
            .iter()
            .take(index)
            .map(|&n| n as usize)
            .sum::<usize>();
        let end = start + counts.get(index).map_or(0, |&n| n as usize);
        let truncated = || unreadable("The display geometry is incomplete".into());
        if face {
            let (vertices, triangles) = tokio::try_join!(read("vertices"), read("triangles"))?;
            let vertices = f32s(&vertices).map_err(unreadable)?;
            u32s(&triangles)
                .map_err(unreadable)?
                .get(start * 3..end * 3)
                .ok_or_else(truncated)?
                .iter()
                .map(|&vertex| {
                    let at = vertex as usize * 3;
                    vertices
                        .get(at..at + 3)
                        .map(DVec3::from_slice)
                        .ok_or_else(truncated)
                })
                .collect()
        } else {
            let edges = f32s(&read("edges").await?).map_err(unreadable)?;
            Ok(edges
                .get(start * 6..end * 6)
                .ok_or_else(truncated)?
                .chunks_exact(3)
                .map(DVec3::from_slice)
                .collect())
        }
    }

    /// Read each selected STL instance's display artifacts once, then return
    /// exact shared-edge evidence for all selected faces in that instance.
    pub(crate) async fn display_face_adjacencies(
        &self,
        workspace: &str,
        entities: &[Entity],
    ) -> std::collections::BTreeMap<
        (String, String),
        Result<Vec<crate::geometry::FaceAdjacency>, String>,
    > {
        let Some(revision) = entities.first().map(|entity| entity.revision.as_str()) else {
            return Default::default();
        };
        let model = {
            let Ok(workspaces) = self.workspace(workspace).await else {
                return Default::default();
            };
            let Some(stored) = workspaces.get(workspace).map(|workspace| &workspace.stored) else {
                return Default::default();
            };
            if stored.current == revision {
                stored.current_revision().model.clone()
            } else {
                let Ok(loaded) = stored.revisions.load(revision).await else {
                    return Default::default();
                };
                loaded.model.clone()
            }
        };
        if !stl_model::is_mesh(&model) {
            return Default::default();
        }
        let Some(parts) = model["parts"].as_array() else {
            return Default::default();
        };
        let mut results = std::collections::BTreeMap::new();
        let mut instances = BTreeSet::new();
        for entity in entities {
            if entity.revision != entities[0].revision
                || !instances.insert(entity.instance_id.clone())
            {
                continue;
            }
            let Some(part) = parts
                .iter()
                .find(|p| p["instance_id"] == entity.instance_id)
            else {
                continue;
            };
            let mesh = &part["mesh"];
            let Some(face_ids) = mesh["face_ids"].as_array().map(|ids| {
                ids.iter()
                    .map(|v| v.as_str().unwrap_or_default().to_owned())
                    .collect::<Vec<_>>()
            }) else {
                continue;
            };
            let buffers = &mesh["buffers"];
            let handle = |name: &str| buffers[name]["handle"].as_str();
            let (Some(vh), Some(th), Some(ch)) = (
                handle("vertices"),
                handle("triangles"),
                handle("triangles_per_face"),
            ) else {
                continue;
            };
            let (vertices, triangles, counts) = tokio::join!(
                self.read_revision_artifact(workspace, &entities[0].revision, vh),
                self.read_revision_artifact(workspace, &entities[0].revision, th),
                self.read_revision_artifact(workspace, &entities[0].revision, ch),
            );
            let (Ok(vertices), Ok(triangles), Ok(counts)) = (vertices, triangles, counts) else {
                continue;
            };
            for entity in entities
                .iter()
                .filter(|e| e.instance_id == part["instance_id"].as_str().unwrap_or_default())
            {
                let neighbors = face_adjacency_from_buffers(
                    &vertices,
                    &triangles,
                    &counts,
                    &face_ids,
                    &entity.entity_id,
                );
                results.insert(
                    (entity.instance_id.clone(), entity.entity_id.clone()),
                    neighbors,
                );
            }
        }
        results
    }

    /// The probe of a picked face of a code model, from the stored display
    /// mesh of its revision (current or older). `None` when the display mesh
    /// is not there to read (unknown revision, a mesh model, buffers missing
    /// or collected): the caller then asks the worker.
    pub(crate) async fn display_face_probe(
        &self,
        workspace: &str,
        entity: &Entity,
    ) -> Option<FaceProbe> {
        let model = {
            let workspaces = self.workspace(workspace).await.ok()?;
            let stored = &workspaces.get(workspace)?.stored;
            let rev = if stored.current == entity.revision {
                Some(stored.current_revision().model.clone())
            } else {
                stored
                    .revisions
                    .load(&entity.revision)
                    .await
                    .ok()
                    .map(|r| r.model.clone())
            }?;
            (!stl_model::is_mesh(&rev)).then_some(rev)?
        };
        let part = model["parts"]
            .as_array()?
            .iter()
            .find(|p| p["instance_id"] == entity.instance_id.as_str())?;
        let mesh = &part["mesh"];
        let handle = |name: &str| mesh["buffers"][name]["handle"].as_str();
        let face_ids: Vec<String> = mesh["face_ids"]
            .as_array()?
            .iter()
            .map(|v| v.as_str().unwrap_or_default().to_owned())
            .collect();
        let read = |name: &'static str| async move {
            self.read_revision_artifact(workspace, &entity.revision, handle(name)?)
                .await
                .ok()
        };
        let (vertices, triangles, per_face) = tokio::join!(
            read("vertices"),
            read("triangles"),
            read("triangles_per_face")
        );
        let at = part["position"].as_array();
        let coordinate = |i: usize| {
            at.and_then(|a| a.get(i))
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0)
        };
        probe_from_buffers(
            &vertices?,
            &triangles?,
            &per_face?,
            &face_ids,
            &entity.entity_id,
            DVec3::new(coordinate(0), coordinate(1), coordinate(2)),
        )
        .ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes_f(v: &[f32]) -> Vec<u8> {
        v.iter().flat_map(|x| x.to_le_bytes()).collect()
    }
    fn bytes_u(v: &[u32]) -> Vec<u8> {
        v.iter().flat_map(|x| x.to_le_bytes()).collect()
    }

    #[test]
    fn shared_display_edge_reports_adjacent_face_and_length() {
        // Two triangles with duplicated vertex indices share the diagonal
        // from (1, 0, 0) to (0, 1, 0).
        let vertices = bytes_f(&[
            0., 0., 0., 1., 0., 0., 0., 1., 0., 0., 1., 0., 1., 0., 0., 1., 1., 0.,
        ]);
        let triangles = bytes_u(&[0, 1, 2, 3, 4, 5]);
        let adjacency = face_adjacency_from_buffers(
            &vertices,
            &triangles,
            &bytes_u(&[1, 1]),
            &["face:a".into(), "face:b".into()],
            "face:a",
        )
        .unwrap();
        assert_eq!(adjacency.len(), 1);
        assert_eq!(adjacency[0].face_id, "face:b");
        assert_eq!(adjacency[0].shared_edge_count, 1);
        assert!((adjacency[0].shared_boundary_length_mm - 2.0_f64.sqrt()).abs() < 1e-3);
    }

    /// A cube [0,2]^3 with six display faces of two triangles each (face
    /// ids published out of display order), outward winding.
    fn cube() -> (Vec<u8>, Vec<u8>, Vec<u8>, Vec<String>) {
        let mut vertices = Vec::new();
        let mut triangles = Vec::new();
        let faces: [(DVec3, DVec3, DVec3); 6] = [
            (DVec3::new(2., 0., 0.), DVec3::Y, DVec3::Z),
            (DVec3::new(0., 0., 0.), DVec3::Z, DVec3::Y),
            (DVec3::new(0., 2., 0.), DVec3::Z, DVec3::X),
            (DVec3::new(0., 0., 0.), DVec3::X, DVec3::Z),
            (DVec3::new(0., 0., 2.), DVec3::X, DVec3::Y),
            (DVec3::new(0., 0., 0.), DVec3::Y, DVec3::X),
        ];
        for (o, u, v) in faces {
            let base = (vertices.len() / 3) as u32;
            for p in [o, o + u * 2., o + u * 2. + v * 2., o + v * 2.] {
                vertices.extend([p.x as f32, p.y as f32, p.z as f32]);
            }
            triangles.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
        }
        let ids = ["face:3", "face:0", "face:5", "face:1", "face:4", "face:2"]
            .map(String::from)
            .to_vec();
        (
            bytes_f(&vertices),
            bytes_u(&triangles),
            bytes_u(&[2; 6]),
            ids,
        )
    }

    #[test]
    fn each_cube_face_is_a_plane_with_its_centroid_and_normal() {
        let (v, t, c, ids) = cube();
        let expected = [
            ("face:3", DVec3::new(2., 1., 1.), DVec3::X),
            ("face:0", DVec3::new(0., 1., 1.), -DVec3::X),
            ("face:5", DVec3::new(1., 2., 1.), DVec3::Y),
            ("face:1", DVec3::new(1., 0., 1.), -DVec3::Y),
            ("face:4", DVec3::new(1., 1., 2.), DVec3::Z),
            ("face:2", DVec3::new(1., 1., 0.), -DVec3::Z),
        ];
        for (id, centre, normal) in expected {
            let p = probe_from_buffers(&v, &t, &c, &ids, id, DVec3::ZERO).unwrap();
            assert!(p.planar && p.radius.is_none(), "{id}");
            assert!((p.point - centre).length() < 1e-6, "{id}: {:?}", p.point);
            let n = p.normal.unwrap();
            assert!(n.dot(normal) > 0.9999, "{id}: {n:?}");
        }
    }

    #[test]
    fn the_part_position_moves_the_probe_into_the_world() {
        let (v, t, c, ids) = cube();
        let p = probe_from_buffers(&v, &t, &c, &ids, "face:4", DVec3::new(10., 0., -5.)).unwrap();
        assert!((p.point - DVec3::new(11., 1., -3.)).length() < 1e-6);
    }

    #[test]
    fn an_unknown_face_is_an_error() {
        let (v, t, c, ids) = cube();
        assert!(probe_from_buffers(&v, &t, &c, &ids, "face:9", DVec3::ZERO).is_err());
    }

    #[test]
    fn a_faceted_cylinder_face_is_curved_with_its_radius() {
        let (r, h, n) = (5.0_f64, 30.0_f64, 48);
        let mut vertices = Vec::new();
        let mut triangles = Vec::new();
        for i in 0..=n {
            let a = std::f64::consts::TAU * f64::from(i) / f64::from(n);
            for z in [0.0, h] {
                vertices.extend([(r * a.cos()) as f32, (r * a.sin()) as f32, z as f32]);
            }
        }
        for i in 0..n {
            let b = (2 * i) as u32;
            triangles.extend([b, b + 2, b + 1, b + 1, b + 2, b + 3]);
        }
        let p = probe_from_buffers(
            &bytes_f(&vertices),
            &bytes_u(&triangles),
            &bytes_u(&[2 * n as u32]),
            &["face:0".to_string()],
            "face:0",
            DVec3::ZERO,
        )
        .unwrap();
        assert!(!p.planar && p.normal.is_none());
        assert!((p.radius.unwrap() - r).abs() < 0.01, "{:?}", p.radius);
        assert!((p.point.z - h / 2.0).abs() < 1e-6);
    }
}
