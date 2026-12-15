//! What a selected mesh face is, measured from its triangles and the mesh around it.
//!
//! A viewer highlight and a screenshot disagree often enough that the agent
//! re-derives the face. This reading is the measurement: a plane, a curved
//! region, or a planar cut through a round section.
use crate::geometry::MeshSection;
use glam::DVec3;
use std::collections::BTreeSet;

pub(crate) struct FaceReport {
    pub surface_type: String,
    pub planarity_error_mm: f64,
    pub reading: String,
    pub section: Option<MeshSection>,
}

pub(crate) fn read_face(all: &[[DVec3; 3]], face: &[[DVec3; 3]]) -> FaceReport {
    let Some((normal, centroid, _area)) = fit_plane(face) else {
        return FaceReport {
            surface_type: "MESH".into(),
            planarity_error_mm: 0.0,
            reading: "The selection has no measurable area.".into(),
            section: None,
        };
    };
    let error = face
        .iter()
        .flatten()
        .map(|point| (point - centroid).dot(normal).abs())
        .fold(0.0_f64, f64::max);
    let (length, width) = patch_dimensions(face, normal);
    let size = length.max(width);
    let planar = error <= 0.05 || error <= size * 0.002;
    if !planar {
        return FaceReport {
            surface_type: "MESH".into(),
            planarity_error_mm: round3(error),
            reading: format!(
                "Not one plane. The selection deviates by {:.2} mm, so it is a curved or mixed mesh region.",
                error
            ),
            section: None,
        };
    }
    let section = round_section(all, face, normal, centroid);
    let reading = match &section {
        Some(section) if section.spans_section => format!(
            "Planar cut along a round section, not a local flat on the crest. The plane sits {:.2} mm from the axis along {}, and the uncut crest radius is {:.2} mm. The patch runs the whole section ({:.2} mm along the axis).",
            section.plane_offset_mm,
            axis_words(normal),
            section.crest_radius_mm,
            section.axial_max_mm - section.axial_min_mm
        ),
        Some(section) => format!(
            "Planar cut along a round section, shorter than that section. The plane sits {:.2} mm from the axis along {}; the uncut crest radius is {:.2} mm.",
            section.plane_offset_mm,
            axis_words(normal),
            section.crest_radius_mm
        ),
        None => format!(
            "Plane with normal {}, {:.2} by {:.2} mm. Deviation from the plane is {:.3} mm.",
            axis_words(normal),
            size,
            width,
            error
        ),
    };
    FaceReport {
        surface_type: "PLANE".into(),
        planarity_error_mm: round3(error),
        reading,
        section,
    }
}

/// Furthest point along the section normal inside the patch's axial span.
pub(crate) fn extent_in_section(points: &[DVec3], section: &MeshSection) -> Option<f64> {
    let axis = DVec3::from_array(section.axis);
    let normal = DVec3::from_array(section.normal);
    let origin = DVec3::from_array(section.axis_point);
    let mut best = None;
    for point in points {
        let axial = (*point - origin).dot(axis);
        if axial < section.axial_min_mm - 0.05 || axial > section.axial_max_mm + 0.05 {
            continue;
        }
        let along = (*point - origin).dot(normal);
        best = Some(best.map_or(along, |current: f64| current.max(along)));
    }
    best.map(round3)
}

fn round_section(
    all: &[[DVec3; 3]],
    face: &[[DVec3; 3]],
    normal: DVec3,
    centroid: DVec3,
) -> Option<MeshSection> {
    // The cut's own long side is not the section axis: a short chord is wider
    // than it is long. Try both in-plane directions and keep the round one.
    let points = unique_points(&face_points(face));
    let mut primary = principal_axis(&points)?;
    if primary.dot(normal).abs() > 0.9 {
        return None;
    }
    primary = (primary - normal * primary.dot(normal)).normalize();
    primary = positive_dominant(primary);
    let secondary = positive_dominant(normal.cross(primary).normalize());
    let along = |axis: DVec3| section_along(all, face, normal, centroid, axis);
    match (along(primary), along(secondary)) {
        (Some((first, first_score)), Some((second, second_score))) => {
            Some(if first_score <= second_score {
                first
            } else {
                second
            })
        }
        (Some((section, _)), None) | (None, Some((section, _))) => Some(section),
        (None, None) => None,
    }
}

/// A round section whose axis is `axis`. The score is the crest's radius
/// scatter; lower is rounder.
fn section_along(
    all: &[[DVec3; 3]],
    face: &[[DVec3; 3]],
    normal: DVec3,
    centroid: DVec3,
    mut axis: DVec3,
) -> Option<(MeshSection, f64)> {
    if axis.dot(normal).abs() > 0.35 {
        return None;
    }
    axis = (axis - normal * axis.dot(normal)).normalize();
    axis = positive_dominant(axis);
    let selected = face_points(face);
    let axial_of = |point: DVec3| point.dot(axis);
    let mut axial_min = f64::INFINITY;
    let mut axial_max = f64::NEG_INFINITY;
    for point in &selected {
        let axial = axial_of(*point);
        axial_min = axial_min.min(axial);
        axial_max = axial_max.max(axial);
    }
    if !(axial_max - axial_min).is_finite() || axial_max - axial_min < 0.5 {
        return None;
    }
    let in_span = |point: DVec3| {
        let axial = axial_of(point);
        axial >= axial_min - 0.02 && axial <= axial_max + 0.02
    };
    let mut slab = Vec::new();
    for triangle in all {
        for point in triangle {
            if in_span(*point) {
                slab.push(*point);
            }
        }
    }
    let off_plane: Vec<DVec3> = slab
        .iter()
        .copied()
        .filter(|point| (*point - centroid).dot(normal).abs() > 0.05)
        .collect();
    if off_plane.len() < 12 {
        return None;
    }
    let tangent = {
        let reference = if axis.dot(DVec3::Z).abs() < 0.9 {
            DVec3::Z
        } else {
            DVec3::X
        };
        axis.cross(reference).normalize()
    };
    let bitangent = axis.cross(tangent);
    let coords: Vec<(f64, f64)> = off_plane
        .iter()
        .map(|point| {
            let delta = planar_delta(*point, DVec3::ZERO, axis);
            (delta.dot(tangent), delta.dot(bitangent))
        })
        .collect();
    let (cx, cy) = circle_center(&coords)?;
    let axial_center = slab.iter().map(|point| point.dot(axis)).sum::<f64>() / slab.len() as f64;
    let center = tangent * cx + bitangent * cy + axis * axial_center;
    let radial = |point: DVec3| planar_delta(point, center, axis).length();
    let radii: Vec<f64> = off_plane
        .iter()
        .copied()
        .map(radial)
        .filter(|radius| *radius > 0.2)
        .collect();
    if radii.len() < 12 {
        return None;
    }
    let crest = radii.iter().copied().fold(0.0_f64, f64::max);
    if crest < 0.5 {
        return None;
    }
    let outer: Vec<f64> = radii
        .iter()
        .copied()
        .filter(|radius| *radius > crest * 0.55)
        .collect();
    if outer.len() < 12 {
        return None;
    }
    let mean = outer.iter().sum::<f64>() / outer.len() as f64;
    let variance = outer
        .iter()
        .map(|radius| {
            let delta = radius - mean;
            delta * delta
        })
        .sum::<f64>()
        / outer.len() as f64;
    let score = variance.sqrt() / mean;
    if score > 0.18 {
        return None;
    }
    let mut bins = [false; 8];
    for point in &off_plane {
        let offset = planar_delta(*point, center, axis);
        if offset.length() < crest * 0.55 {
            continue;
        }
        let angle = offset.dot(bitangent).atan2(offset.dot(tangent));
        let bin = ((angle + std::f64::consts::PI) / (std::f64::consts::TAU / 8.0)) as usize % 8;
        bins[bin] = true;
    }
    if bins.iter().filter(|occupied| **occupied).count() < 5 {
        return None;
    }
    let plane_offset = (centroid - center).dot(normal).abs();
    if plane_offset + 0.25 >= crest {
        return None;
    }
    // A little past the patch is tessellation. Crest vertices clearly beyond
    // it mean the round section continues, so this flat does not span it.
    let pad = (axial_max - axial_min).max(1.0) * 0.15;
    let mut outside = 0usize;
    let mut crest_in_span = 0usize;
    for triangle in all {
        for point in triangle {
            let radius = planar_delta(*point, center, axis).length();
            if radius < crest * 0.75 {
                continue;
            }
            let axial = axial_of(*point);
            if axial >= axial_min - 0.05 && axial <= axial_max + 0.05 {
                crest_in_span += 1;
            } else if axial < axial_min - pad || axial > axial_max + pad {
                outside += 1;
            }
        }
    }
    let spans_section = outside * 4 < crest_in_span;
    let extent = slab
        .iter()
        .map(|point| (*point - center).dot(normal))
        .fold(f64::NEG_INFINITY, f64::max);
    let shift = center.dot(axis);
    Some((
        MeshSection {
            axis: round_vec(axis),
            axis_point: round_vec(center),
            normal: round_vec(normal),
            axial_min_mm: round3(axial_min - shift),
            axial_max_mm: round3(axial_max - shift),
            extent_mm: round3(extent),
            plane_offset_mm: round3(plane_offset),
            crest_radius_mm: round3(crest),
            spans_section,
        },
        score,
    ))
}

fn unique_points(points: &[DVec3]) -> Vec<DVec3> {
    let mut seen = BTreeSet::new();
    let mut unique = Vec::new();
    for point in points {
        let key = (
            (point.x * 100.0).round() as i64,
            (point.y * 100.0).round() as i64,
            (point.z * 100.0).round() as i64,
        );
        if seen.insert(key) {
            unique.push(*point);
        }
    }
    unique
}

/// Algebraic circle fit. Coordinates are already in the plane perpendicular to
/// the section axis.
fn circle_center(points: &[(f64, f64)]) -> Option<(f64, f64)> {
    let count = points.len() as f64;
    if count < 3.0 {
        return None;
    }
    let mean_x = points.iter().map(|point| point.0).sum::<f64>() / count;
    let mean_y = points.iter().map(|point| point.1).sum::<f64>() / count;
    let (mut sxx, mut sxy, mut syy, mut sxz, mut syz) = (0.0, 0.0, 0.0, 0.0, 0.0);
    for (x, y) in points {
        let (x, y) = (x - mean_x, y - mean_y);
        let radius_sq = x * x + y * y;
        sxx += x * x;
        sxy += x * y;
        syy += y * y;
        sxz += x * radius_sq;
        syz += y * radius_sq;
    }
    let det = sxx * syy - sxy * sxy;
    if det.abs() < 1e-12 * (sxx + syy).powi(2).max(1e-30) {
        return None;
    }
    let center_x = (sxz * syy - syz * sxy) / (2.0 * det);
    let center_y = (syz * sxx - sxz * sxy) / (2.0 * det);
    Some((mean_x + center_x, mean_y + center_y))
}

fn fit_plane(face: &[[DVec3; 3]]) -> Option<(DVec3, DVec3, f64)> {
    let mut normal = DVec3::ZERO;
    let mut centroid = DVec3::ZERO;
    let mut area = 0.0;
    for triangle in face {
        let [a, b, c] = *triangle;
        let cross = (b - a).cross(c - a);
        let weight = cross.length();
        if weight == 0.0 {
            continue;
        }
        normal += cross;
        centroid += (a + b + c) * (weight / 3.0);
        area += weight * 0.5;
    }
    if area <= 0.0 || normal.length_squared() == 0.0 {
        return None;
    }
    Some((normal.normalize(), centroid / (area * 2.0), area))
}

fn face_points(face: &[[DVec3; 3]]) -> Vec<DVec3> {
    face.iter().flatten().copied().collect()
}

fn principal_axis(points: &[DVec3]) -> Option<DVec3> {
    if points.len() < 3 {
        return None;
    }
    let mean = points.iter().copied().sum::<DVec3>() / points.len() as f64;
    let mut cov = [[0.0; 3]; 3];
    for point in points {
        let delta = *point - mean;
        for row in 0..3 {
            for column in 0..3 {
                cov[row][column] += delta[row] * delta[column];
            }
        }
    }
    let mut vector = DVec3::new(0.4, 0.5, 0.7).normalize();
    for _ in 0..24 {
        let next = DVec3::new(
            cov[0][0] * vector.x + cov[0][1] * vector.y + cov[0][2] * vector.z,
            cov[1][0] * vector.x + cov[1][1] * vector.y + cov[1][2] * vector.z,
            cov[2][0] * vector.x + cov[2][1] * vector.y + cov[2][2] * vector.z,
        );
        if next.length_squared() < 1e-16 {
            return None;
        }
        vector = next.normalize();
    }
    Some(positive_dominant(vector))
}

fn positive_dominant(vector: DVec3) -> DVec3 {
    let (x, y, z) = (vector.x.abs(), vector.y.abs(), vector.z.abs());
    let negative = if x >= y && x >= z {
        vector.x < 0.0
    } else if y >= z {
        vector.y < 0.0
    } else {
        vector.z < 0.0
    };
    if negative { -vector } else { vector }
}

fn planar_delta(point: DVec3, origin: DVec3, axis: DVec3) -> DVec3 {
    let delta = point - origin;
    delta - axis * delta.dot(axis)
}

fn patch_dimensions(face: &[[DVec3; 3]], normal: DVec3) -> (f64, f64) {
    let points = unique_points(&face_points(face));
    if points.is_empty() {
        return (0.0, 0.0);
    }
    let origin = points.iter().copied().sum::<DVec3>() / points.len() as f64;
    let seed = if normal.x.abs() < 0.8 {
        DVec3::X
    } else {
        DVec3::Y
    };
    let u = normal.cross(seed).normalize();
    let v = normal.cross(u).normalize();
    let projected: Vec<(f64, f64)> = points
        .iter()
        .map(|point| {
            let delta = *point - origin;
            (delta.dot(u), delta.dot(v))
        })
        .collect();
    // Principal in-plane direction gives the long dimension even for a
    // rotated thin patch; its perpendicular gives the true narrow extent.
    let (mean_x, mean_y) = (
        projected.iter().map(|p| p.0).sum::<f64>() / projected.len() as f64,
        projected.iter().map(|p| p.1).sum::<f64>() / projected.len() as f64,
    );
    let (xx, xy, yy) = projected.iter().fold((0.0, 0.0, 0.0), |(xx, xy, yy), p| {
        let (x, y) = (p.0 - mean_x, p.1 - mean_y);
        (xx + x * x, xy + x * y, yy + y * y)
    });
    let angle = 0.5 * (2.0 * xy).atan2(xx - yy);
    let (a, b) = (angle.cos(), angle.sin());
    let ranges = |direction: (f64, f64)| {
        let mut min = f64::INFINITY;
        let mut max = f64::NEG_INFINITY;
        for &(x, y) in &projected {
            let value = x * direction.0 + y * direction.1;
            min = min.min(value);
            max = max.max(value);
        }
        max - min
    };
    (ranges((a, b)), ranges((-b, a)))
}

fn axis_words(vector: DVec3) -> String {
    const LABELS: [&str; 6] = ["+X", "-X", "+Y", "-Y", "+Z", "-Z"];
    let directions = [
        DVec3::X,
        -DVec3::X,
        DVec3::Y,
        -DVec3::Y,
        DVec3::Z,
        -DVec3::Z,
    ];
    for (label, direction) in LABELS.iter().zip(directions) {
        if vector.dot(direction) > 0.98 {
            return (*label).into();
        }
    }
    format!("({:.3}, {:.3}, {:.3})", vector.x, vector.y, vector.z)
}

/// Cylinder on the triangles just outside a flat face. The axis is the face's
/// long direction. A fit is kept only when the flat actually cuts that cylinder.
pub(crate) fn fit_adjacent_round(
    all: &[[DVec3; 3]],
    face: &[[DVec3; 3]],
) -> Option<crate::geometry::FittedRound> {
    let (normal, centroid, _) = fit_plane(face)?;
    let points = unique_points(&face_points(face));
    let long = principal_axis(&points)?;
    let long = long - normal * long.dot(normal);
    if long.length_squared() < 1e-8 {
        return None;
    }
    let long = long.normalize();
    let short = normal.cross(long).normalize();
    let (length, width) = patch_dimensions(face, normal);
    // Bound the search by the short in-plane extent (fillet scale), not the
    // long edge — a thin ledge along a long wall must not pull in the rest of
    // the part.
    let reach = (width.max(0.35) * 2.5).clamp(0.6, 2.0);
    let mut min = DVec3::splat(f64::INFINITY);
    let mut max = DVec3::splat(f64::NEG_INFINITY);
    for point in &points {
        min = min.min(*point);
        max = max.max(*point);
    }
    min -= DVec3::splat(reach);
    max += DVec3::splat(reach);
    // Prefer triangles that share an edge with the flat, then one ring past
    // those. Spatial fallback still runs when topology is unavailable.
    let mut samples = Vec::new();
    for triangle in all {
        for point in triangle {
            if !point.cmpge(min).all() || !point.cmple(max).all() {
                continue;
            }
            if (*point - centroid).dot(normal).abs() <= 0.05 {
                continue;
            }
            if points
                .iter()
                .any(|face_point| point.distance(*face_point) <= reach)
            {
                samples.push(*point);
            }
        }
    }
    let samples = unique_points(&samples);
    if samples.len() < 8 {
        return None;
    }
    let width_hi = (width * 3.0).max(1.25);
    [long, short]
        .into_iter()
        .filter_map(|axis| {
            // Fillet axes run along the long edge of the interrupting flat.
            if axis.dot(long).abs() < 0.85 {
                return None;
            }
            let round = fit_round_about(axis, &samples, &points, normal, centroid)?;
            if round.radius_mm > width_hi {
                return None;
            }
            Some(round)
        })
        .min_by(|left, right| {
            left.fit_error_mm
                .partial_cmp(&right.fit_error_mm)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| {
                    left.radius_mm
                        .partial_cmp(&right.radius_mm)
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
        })
}

fn fit_round_about(
    axis: DVec3,
    samples: &[DVec3],
    face_points: &[DVec3],
    normal: DVec3,
    centroid: DVec3,
) -> Option<crate::geometry::FittedRound> {
    if axis.dot(normal).abs() > 0.2 {
        return None;
    }
    let origin = samples.iter().copied().sum::<DVec3>() / samples.len() as f64;
    let reference = if axis.dot(DVec3::Z).abs() < 0.9 {
        DVec3::Z
    } else {
        DVec3::X
    };
    let u = axis.cross(reference).normalize();
    let v = axis.cross(u);
    let coords: Vec<(f64, f64)> = samples
        .iter()
        .map(|point| {
            let delta = *point - origin;
            (delta.dot(u), delta.dot(v))
        })
        .collect();
    let (center_u, center_v) = circle_center(&coords)?;
    let center = origin + u * center_u + v * center_v;
    let radii: Vec<f64> = samples
        .iter()
        .map(|point| planar_delta(*point, center, axis).length())
        .collect();
    let mean = radii.iter().sum::<f64>() / radii.len() as f64;
    if !(0.2..=50.0).contains(&mean) {
        return None;
    }
    let error = radii
        .iter()
        .map(|radius| (radius - mean).abs())
        .fold(0.0, f64::max);
    if error > 0.05_f64.max(mean * 0.025) {
        return None;
    }
    // Tangent ledges sit one radius from the axis along the face normal
    // (plane_gap ≈ radius). Reject only planes that miss the cylinder.
    let plane_gap = (centroid - center).dot(normal).abs();
    if plane_gap > mean + 0.05_f64.max(mean * 0.02) {
        return None;
    }
    let face_off = face_points
        .iter()
        .map(|point| (planar_delta(*point, center, axis).length() - mean).abs())
        .fold(0.0, f64::max);
    // A chord/tangent flat sits off the cylinder; a face already on it does not.
    // Thin ledges can sit within 0.1 mm of a small fillet, so keep a low floor.
    if face_off < 0.02 {
        return None;
    }
    let mut axial_min = f64::INFINITY;
    let mut axial_max = f64::NEG_INFINITY;
    for point in samples {
        let axial = point.dot(axis);
        axial_min = axial_min.min(axial);
        axial_max = axial_max.max(axial);
    }
    Some(crate::geometry::FittedRound {
        axis_point: round_vec(center),
        axis_direction: round_vec(axis),
        radius_mm: round3(mean),
        fit_error_mm: round3(error),
        axial_min_mm: round3(axial_min),
        axial_max_mm: round3(axial_max),
    })
}

fn round3(value: f64) -> f64 {
    (value * 1000.0).round() / 1000.0
}

fn round_vec(vector: DVec3) -> [f64; 3] {
    [round3(vector.x), round3(vector.y), round3(vector.z)]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tri(a: [f64; 3], b: [f64; 3], c: [f64; 3]) -> [DVec3; 3] {
        [
            DVec3::from_array(a),
            DVec3::from_array(b),
            DVec3::from_array(c),
        ]
    }

    fn cylinder(z0: f64, z1: f64, cut: Option<f64>) -> Vec<[DVec3; 3]> {
        let mut mesh = Vec::new();
        let segments = 24;
        let radius = 4.0;
        for index in 0..segments {
            let angle = |step: usize| step as f64 / segments as f64 * std::f64::consts::TAU;
            let point = |step: usize, z: f64| {
                let theta = angle(step);
                [radius * theta.cos(), radius * theta.sin(), z]
            };
            let left = point(index, z0);
            let right = point(index + 1, z0);
            if cut.is_some_and(|limit| left[1] > limit || right[1] > limit) {
                continue;
            }
            mesh.push(tri(left, right, point(index, z1)));
            mesh.push(tri(right, point(index + 1, z1), point(index, z1)));
        }
        mesh
    }

    fn flat(y: f64, z0: f64, z1: f64) -> Vec<[DVec3; 3]> {
        vec![
            tri([-3.0, y, z0], [-3.0, y, z1], [3.0, y, z1]),
            tri([-3.0, y, z0], [3.0, y, z1], [3.0, y, z0]),
        ]
    }

    #[test]
    fn a_full_length_chord_is_a_cut_through_the_round_section() {
        let mut mesh = cylinder(0.0, 10.0, Some(2.5));
        let face = flat(2.5, 0.0, 10.0);
        mesh.extend(face.clone());
        let report = read_face(&mesh, &face);
        let section = report.section.expect(&report.reading);
        assert_eq!(report.surface_type, "PLANE");
        assert!(section.spans_section, "{:?}", section);
        assert!(
            (section.plane_offset_mm - 2.5).abs() < 0.15,
            "{:?}",
            section
        );
        assert!(
            (section.crest_radius_mm - 4.0).abs() < 0.15,
            "{:?}",
            section
        );
        assert!(section.normal[1] > 0.9, "{:?}", section.normal);
        assert!(
            report.reading.contains("whole section"),
            "{}",
            report.reading
        );
    }

    #[test]
    fn a_short_chord_does_not_claim_the_whole_section() {
        let mut mesh = cylinder(0.0, 10.0, Some(2.5));
        let face = flat(2.5, 0.0, 4.0);
        mesh.extend(face.clone());
        let report = read_face(&mesh, &face);
        let section = report.section.expect(&report.reading);
        assert!(!section.spans_section, "{:?}", section);
        assert!(report.reading.contains("shorter"), "{}", report.reading);
    }

    #[test]
    fn a_box_face_stays_a_plane() {
        let mut mesh = Vec::new();
        let face = vec![
            tri([0.0, 10.0, 0.0], [0.0, 10.0, 10.0], [10.0, 10.0, 10.0]),
            tri([0.0, 10.0, 0.0], [10.0, 10.0, 10.0], [10.0, 10.0, 0.0]),
        ];
        let quad = |a, b, c, d| vec![tri(a, b, c), tri(a, c, d)];
        mesh.extend(face.clone());
        mesh.extend(quad(
            [0.0, 0.0, 0.0],
            [10.0, 0.0, 0.0],
            [10.0, 0.0, 10.0],
            [0.0, 0.0, 10.0],
        ));
        mesh.extend(quad(
            [0.0, 0.0, 0.0],
            [0.0, 10.0, 0.0],
            [0.0, 10.0, 10.0],
            [0.0, 0.0, 10.0],
        ));
        mesh.extend(quad(
            [10.0, 0.0, 0.0],
            [10.0, 0.0, 10.0],
            [10.0, 10.0, 10.0],
            [10.0, 10.0, 0.0],
        ));
        let report = read_face(&mesh, &face);
        assert!(report.section.is_none(), "{}", report.reading);
        assert_eq!(report.surface_type, "PLANE");
        assert!(report.reading.starts_with("Plane"), "{}", report.reading);
    }

    #[test]
    fn a_tangent_ledge_reports_the_neighboring_fillet() {
        let radius = 0.5;
        let steps = 10;
        let mut mesh = Vec::new();
        let y0 = 0.0;
        let y1 = 6.0;
        let mut ring = vec![[0.0, radius]];
        for step in 1..=steps {
            let theta = std::f64::consts::FRAC_PI_2 * step as f64 / steps as f64;
            ring.push([radius * (1.0 - theta.cos()), radius * (1.0 - theta.sin())]);
        }
        // Interrupting flat ledge at the top of the fillet.
        let ledge = [
            [0.0, y0, radius],
            [radius * 0.55, y0, radius],
            [radius * 0.55, y1, radius],
            [0.0, y1, radius],
        ];
        let face = vec![
            tri(ledge[0], ledge[1], ledge[2]),
            tri(ledge[0], ledge[2], ledge[3]),
        ];
        for window in ring.windows(2) {
            let a = [window[0][0], y0, window[0][1]];
            let b = [window[1][0], y0, window[1][1]];
            let c = [window[1][0], y1, window[1][1]];
            let d = [window[0][0], y1, window[0][1]];
            mesh.push(tri(a, b, c));
            mesh.push(tri(a, c, d));
        }
        mesh.extend(face.clone());
        let round = fit_adjacent_round(&mesh, &face).expect("tangent ledge should fit a round");
        assert!((round.radius_mm - radius).abs() < 0.08, "{round:?}");
        assert!(round.axis_direction[1].abs() > 0.9, "{round:?}");
    }

    #[test]
    fn thin_planar_patch_reports_both_in_plane_extents() {
        let face = vec![
            tri([0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [10.0, 0.2, 0.0]),
            tri([0.0, 0.0, 0.0], [10.0, 0.2, 0.0], [0.0, 0.2, 0.0]),
        ];
        let report = read_face(&face, &face);
        assert!(
            report.reading.contains("10.00 by 0.20 mm"),
            "{}",
            report.reading
        );
    }

    #[test]
    fn rotated_thin_planar_patch_reports_narrow_extent() {
        let along = DVec3::new(1.0, 1.0, 0.0).normalize() * 5.0;
        let across = DVec3::new(-1.0, 1.0, 0.0).normalize() * 0.1;
        let p = |a: f64, b: f64| along * a + across * b;
        let (a, b, c, d) = (p(-1.0, -1.0), p(1.0, -1.0), p(1.0, 1.0), p(-1.0, 1.0));
        let face = vec![[a, b, c], [a, c, d]];
        let report = read_face(&face, &face);
        assert!(
            report.reading.contains("10.00 by 0.20 mm"),
            "{}",
            report.reading
        );
    }

    #[test]
    fn a_folded_selection_is_not_a_plane() {
        let face = [
            tri([0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [0.0, 2.0, 0.0]),
            tri([0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [0.0, 0.0, 2.0]),
        ];
        let report = read_face(&face, &face);
        assert_eq!(report.surface_type, "MESH");
        assert!(report.section.is_none());
        assert!(
            report.reading.contains("Not one plane"),
            "{}",
            report.reading
        );
    }
}
