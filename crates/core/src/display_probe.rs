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

impl Core {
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
