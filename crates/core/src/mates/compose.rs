//! Moving fitted parts into a shared frame: transform a feature by a pose and
//! merge several posed parts into one model, so a part can be mated against
//! several already-placed parts at once.
use super::types::*;
use glam::DVec3;

fn point(pose: &Pose, p: [f64; 3]) -> [f64; 3] {
    pose.apply(DVec3::from_array(p)).to_array()
}

fn dir(pose: &Pose, d: [f64; 3]) -> [f64; 3] {
    pose.apply_vector(DVec3::from_array(d)).to_array()
}

impl Surface {
    /// The surface moved by `pose`. A cylinder's axis point stays the point
    /// closest to the origin; the second value is how far (mm) that point
    /// moved along the axis, which shifts axial spans and thread phases
    /// measured from it.
    fn transformed(&self, pose: &Pose) -> (Surface, f64) {
        match self {
            Surface::Plane { point: p, normal } => (
                Surface::Plane {
                    point: point(pose, *p),
                    normal: dir(pose, *normal),
                },
                0.0,
            ),
            Surface::Cylinder {
                axis_point,
                axis,
                radius,
                side,
                thread,
            } => {
                let d = pose.apply_vector(DVec3::from_array(*axis)).normalize();
                let moved = pose.apply(DVec3::from_array(*axis_point));
                let shift = -moved.dot(d);
                let thread = thread.map(|t| Thread {
                    phase: t.phase.map(|ph| {
                        let offset = ph.offset - shift;
                        ThreadPhase {
                            reference: dir(pose, ph.reference),
                            offset: match t.pitch {
                                Some(pitch) if pitch > 0.0 => offset.rem_euclid(pitch),
                                _ => offset,
                            },
                        }
                    }),
                    ..t
                });
                (
                    Surface::Cylinder {
                        axis_point: (moved + d * shift).to_array(),
                        axis: d.to_array(),
                        radius: *radius,
                        side: *side,
                        thread,
                    },
                    shift,
                )
            }
            Surface::Cone {
                apex,
                axis,
                half_angle,
                side,
            } => (
                Surface::Cone {
                    apex: point(pose, *apex),
                    axis: dir(pose, *axis),
                    half_angle: *half_angle,
                    side: *side,
                },
                0.0,
            ),
            Surface::Sphere {
                center,
                radius,
                side,
            } => (
                Surface::Sphere {
                    center: point(pose, *center),
                    radius: *radius,
                    side: *side,
                },
                0.0,
            ),
            Surface::Torus {
                center,
                axis,
                major_radius,
                minor_radius,
                side,
            } => (
                Surface::Torus {
                    center: point(pose, *center),
                    axis: dir(pose, *axis),
                    major_radius: *major_radius,
                    minor_radius: *minor_radius,
                    side: *side,
                },
                0.0,
            ),
        }
    }
}

impl Feature {
    /// The feature moved by `pose` (same id, area and triangles).
    ///
    /// Cylinder spans and thread phase offsets are measured from the axis
    /// point; because that point is re-seated as the point closest to the
    /// origin, they shift with it.
    pub fn transformed(&self, pose: &Pose) -> Feature {
        let (surface, shift) = self.surface.transformed(pose);
        Feature {
            surface,
            axial_span: self.axial_span.map(|[a, b]| {
                if matches!(self.surface, Surface::Cylinder { .. }) {
                    [a - shift, b - shift]
                } else {
                    [a, b]
                }
            }),
            ..self.clone()
        }
    }
}

/// One part to merge: its geometry and where it sits.
pub struct Posed<'a> {
    /// Prefix for its feature ids in the merged model (`<prefix><id>`), so
    /// features of different parts never collide.
    pub prefix: &'a str,
    pub mesh: &'a Mesh,
    pub features: &'a [Feature],
    pub pose: Pose,
}

/// Concatenate posed parts into one mesh (vertices moved by each pose) and
/// one feature list, with triangle indices offset to the merged mesh and ids
/// prefixed.
pub fn merge(parts: &[Posed]) -> (Mesh, Vec<Feature>) {
    let mut mesh = Mesh::default();
    let mut features = Vec::new();
    for part in parts {
        let vertex_base = mesh.vertices.len() as u32;
        let triangle_base = mesh.triangles.len() as u32;
        mesh.vertices
            .extend(part.mesh.vertices.iter().map(|v| part.pose.apply(*v)));
        mesh.triangles.extend(
            part.mesh
                .triangles
                .iter()
                .map(|t| t.map(|i| i + vertex_base)),
        );
        for feature in part.features {
            let mut moved = feature.transformed(&part.pose);
            moved.id = format!("{}{}", part.prefix, feature.id);
            for t in &mut moved.triangles {
                *t += triangle_base;
            }
            features.push(moved);
        }
    }
    (mesh, features)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mates::fit::{FitOptions, fit_features};
    use crate::mates::test_meshes::iso_screw;
    use glam::DQuat;

    fn pose() -> Pose {
        Pose::new(
            DQuat::from_euler(glam::EulerRot::XYZ, 0.9, -0.5, 1.7),
            DVec3::new(12.0, -7.0, 31.0),
        )
    }

    /// Moving fitted features agrees with fitting the moved mesh: same
    /// lines, radii and normals, and the same position of a cylinder's span.
    #[test]
    fn transformed_features_match_features_fitted_on_the_moved_mesh() {
        let mesh = iso_screw(48, 0.0);
        let options = FitOptions::default();
        let fitted = fit_features(&mesh, &options);
        let moved = fit_features(&mesh.transformed(&pose()), &options);
        assert_eq!(fitted.len(), moved.len());
        for (a, b) in fitted.iter().zip(&moved) {
            let a = a.transformed(&pose());
            assert_eq!(a.id, b.id);
            match (&a.surface, &b.surface) {
                (
                    Surface::Cylinder {
                        axis_point: pa,
                        axis: da,
                        radius: ra,
                        thread: ta,
                        ..
                    },
                    Surface::Cylinder {
                        axis_point: pb,
                        axis: db,
                        radius: rb,
                        thread: tb,
                        ..
                    },
                ) => {
                    let (da, db) = (DVec3::from_array(*da), DVec3::from_array(*db));
                    assert!(da.cross(db).length() < 1e-3, "{} axes", a.id);
                    let w = DVec3::from_array(*pa) - DVec3::from_array(*pb);
                    assert!(w.cross(da).length() < 1e-3, "{} lines", a.id);
                    assert!((ra - rb).abs() < 1e-3);
                    assert_eq!(ta.is_some(), tb.is_some());
                    // Same span in space, whichever way the axis points.
                    let span = |p: &[f64; 3], d: DVec3, s: [f64; 2]| {
                        let c = DVec3::from_array(*p) + d * (0.5 * (s[0] + s[1]));
                        (c, (s[1] - s[0]).abs())
                    };
                    let (sa, sb) = (a.axial_span.unwrap(), b.axial_span.unwrap());
                    let (ca, la) = span(pa, da, sa);
                    let (cb, lb) = span(pb, db, sb);
                    assert!((la - lb).abs() < 0.05, "{} span length", a.id);
                    assert!((ca - cb).length() < 0.05, "{} span centre", a.id);
                }
                (Surface::Plane { normal: na, .. }, Surface::Plane { normal: nb, .. }) => {
                    let (na, nb) = (DVec3::from_array(*na), DVec3::from_array(*nb));
                    assert!((na - nb).length() < 1e-3, "{} normals", a.id);
                }
                _ => {}
            }
        }
    }

    #[test]
    fn merge_offsets_triangles_and_prefixes_ids() {
        let mesh = iso_screw(48, 0.0);
        let features = fit_features(&mesh, &FitOptions::default());
        let (merged, all) = merge(&[
            Posed {
                prefix: "a:",
                mesh: &mesh,
                features: &features,
                pose: Pose::IDENTITY,
            },
            Posed {
                prefix: "b:",
                mesh: &mesh,
                features: &features,
                pose: pose(),
            },
        ]);
        assert_eq!(merged.triangles.len(), 2 * mesh.triangles.len());
        assert_eq!(all.len(), 2 * features.len());
        let n = mesh.triangles.len() as u32;
        let first_b = all.iter().find(|f| f.id.starts_with("b:")).unwrap();
        assert!(first_b.triangles.iter().all(|t| *t >= n));
        let count = merged.vertices.len();
        assert!(
            merged
                .triangles
                .iter()
                .all(|t| t.iter().all(|i| (*i as usize) < count))
        );
    }
}
