//! Round continuation and local step drops on a closed triangle mesh.
//!
//! Both edits are bounded by topology, not by an infinite half-space or a
//! fixed distance. A flat that does not meet one cylindrical edge, or a step
//! whose faces do not connect the picked face to the plane, is rejected so the
//! rest of the part stays put; a step of any height is taken when the result
//! is valid.

use crate::mates::types::Mesh;
use crate::mesh_edit::MeshEditError;
use glam::DVec3;
use std::collections::{HashMap, HashSet};

/// Carry the neighboring round through a flat. When that round is not tangent
/// to the face beyond the flat, carrying it on would only move the flat, so the
/// corner is rounded with the same radius instead (see [`round_corner`]).
pub(crate) fn continue_cylinder(
    mesh: &Mesh,
    axis_point: [f64; 3],
    axis_direction: [f64; 3],
    radius: f64,
    region_point: [f64; 3],
    region_normal: [f64; 3],
) -> Result<Mesh, MeshEditError> {
    if let Some(error) =
        crate::mesh_step::step_notice(mesh, region_point, region_normal, "continue a round over")
    {
        return Err(error);
    }
    match continue_cylinder_exact(
        mesh,
        axis_point,
        axis_direction,
        radius,
        region_point,
        region_normal,
    ) {
        Err(MeshEditError::UnsupportedEdit(LEAVES_FLAT)) => {
            round_corner(mesh, region_point, region_normal, Some(radius))
        }
        other => other,
    }
}

const LEAVES_FLAT: &str = "the round is not tangent to the face beside the flat, so continuing it leaves a flat; use round_corner";

fn continue_cylinder_exact(
    mesh: &Mesh,
    axis_point: [f64; 3],
    axis_direction: [f64; 3],
    radius: f64,
    region_point: [f64; 3],
    region_normal: [f64; 3],
) -> Result<Mesh, MeshEditError> {
    ensure_closed(mesh)?;
    let axis = DVec3::from_array(axis_direction).normalize();
    let user_normal = DVec3::from_array(region_normal).normalize();
    let region = DVec3::from_array(region_point);
    let origin = DVec3::from_array(axis_point);
    if axis.dot(user_normal).abs() > 0.35 {
        return Err(MeshEditError::UnsupportedEdit(
            "the round axis is not along the flat",
        ));
    }
    let cyl = Cylinder {
        origin,
        axis,
        radius,
    };
    let surface_tol = 0.05_f64.max(radius * 0.02);

    let (seed, seed_normal) = seed_triangle(mesh, region, user_normal).ok_or(
        MeshEditError::UnsupportedEdit("region point is not on a flat face"),
    )?;
    let plane_offset = centroid(mesh, seed).dot(seed_normal);
    let patch = grow_patch(mesh, seed, seed_normal, plane_offset);
    if patch.is_empty() {
        return Err(MeshEditError::UnsupportedEdit(
            "region point is not on a flat face",
        ));
    }

    let boundary = directed_boundary(mesh, &patch)?;
    let mut loop_ids = walk_loop(&boundary)?;
    let on_round: Vec<bool> = loop_ids
        .iter()
        .map(|&id| cyl.on_surface(mesh.vertices[id as usize], surface_tol))
        .collect();
    if on_round.iter().all(|on| *on) || on_round.iter().all(|on| !*on) {
        return Err(MeshEditError::UnsupportedEdit(
            "the flat does not meet the neighboring round",
        ));
    }
    let transitions = (0..on_round.len())
        .filter(|&index| on_round[index] != on_round[(index + 1) % on_round.len()])
        .count();
    if transitions != 2 {
        return Err(MeshEditError::UnsupportedEdit(
            "the flat does not meet the round along one edge",
        ));
    }
    let start = (0..on_round.len())
        .find(|&index| on_round[index] && !on_round[(index + on_round.len() - 1) % on_round.len()])
        .ok_or(MeshEditError::UnsupportedEdit(
            "the flat does not meet the neighboring round",
        ))?;
    loop_ids.rotate_left(start);
    let on_round: Vec<bool> = loop_ids
        .iter()
        .map(|&id| cyl.on_surface(mesh.vertices[id as usize], surface_tol))
        .collect();
    let arc_len = on_round.iter().take_while(|on| **on).count();
    if arc_len < 2 || loop_ids.len() - arc_len < 2 {
        return Err(MeshEditError::UnsupportedEdit(
            "the flat does not meet the neighboring round",
        ));
    }
    let mut arc = loop_ids[..arc_len].to_vec();
    // The boundary walk returns along the outer edge, so reverse it to pair
    // stations with the arc.
    let mut outer: Vec<u32> = loop_ids[arc_len..].iter().rev().copied().collect();
    if cyl.axial(mesh.vertices[*arc.last().unwrap() as usize])
        < cyl.axial(mesh.vertices[arc[0] as usize])
    {
        arc.reverse();
        outer.reverse();
    }
    if !axial_monotonic(mesh, &cyl, &arc) {
        return Err(MeshEditError::UnsupportedEdit(
            "the flat's edges do not run along the round",
        ));
    }

    let mut toward = DVec3::ZERO;
    for &id in &outer {
        toward += cyl.radial(mesh.vertices[id as usize]);
    }
    toward -= axis * toward.dot(axis);
    if toward.length_squared() < 1e-12 {
        return Err(MeshEditError::UnsupportedEdit(
            "the flat does not meet the neighboring round",
        ));
    }
    toward = toward.normalize();
    let side = axis.cross(toward).normalize();

    let mut vertices = mesh.vertices.clone();
    let fans = vertex_triangles(mesh);
    // Move every outer boundary vert onto the cylinder tangent; neighbors of
    // the flat stay attached through these verts.
    for &id in &outer {
        let index = id as usize;
        let point = vertices[index];
        let tangent = cyl.origin + axis * cyl.axial(point) + toward * radius;
        let mut delta = tangent - point;
        let mut saw_face = false;
        for &triangle in &fans[index] {
            if patch.contains(&triangle) {
                continue;
            }
            saw_face = true;
            let normal = mesh.cross(triangle);
            let length = normal.length();
            if length < 1e-12 {
                continue;
            }
            let normal = normal / length;
            delta -= normal * delta.dot(normal);
        }
        if !saw_face {
            return Err(MeshEditError::UnsupportedEdit(
                "the edge beside the flat is not a single face",
            ));
        }
        delta -= axis * delta.dot(axis);
        if delta.length() > radius + 0.15 {
            return Err(MeshEditError::UnsupportedEdit(
                "the flat is too far from the round to continue it",
            ));
        }
        vertices[index] = point + delta;
        for &triangle in &fans[index] {
            if patch.contains(&triangle) {
                continue;
            }
            let [a, b, c] = mesh.triangles[triangle].map(|id| vertices[id as usize]);
            if (b - a).cross(c - a).length_squared() < 1e-16 {
                return Err(MeshEditError::UnsupportedEdit(
                    "continuing the round would collapse a neighboring face",
                ));
            }
        }
    }

    // Wall-side chain: outer verts sorted by axial position within the arc span.
    let arc_lo = cyl
        .axial(mesh.vertices[arc[0] as usize])
        .min(cyl.axial(mesh.vertices[*arc.last().unwrap() as usize]));
    let arc_hi = cyl
        .axial(mesh.vertices[arc[0] as usize])
        .max(cyl.axial(mesh.vertices[*arc.last().unwrap() as usize]));
    let mut wall: Vec<u32> = outer
        .iter()
        .copied()
        .filter(|&id| {
            let axial = cyl.axial(vertices[id as usize]);
            axial >= arc_lo - 0.35 && axial <= arc_hi + 0.35
        })
        .collect();
    wall.sort_by(|&left, &right| {
        cyl.axial(vertices[left as usize])
            .partial_cmp(&cyl.axial(vertices[right as usize]))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    wall.dedup();
    if wall.len() < 2 {
        return Err(MeshEditError::UnsupportedEdit(
            "the flat's edges do not run along the round",
        ));
    }

    let angle_of = |point: DVec3| {
        let radial = cyl.radial(point);
        radial.dot(side).atan2(radial.dot(toward))
    };
    let max_theta = arc
        .iter()
        .map(|&id| angle_of(vertices[id as usize]).abs())
        .fold(0.0, f64::max);
    let steps = ((max_theta / 12.0_f64.to_radians()).ceil() as usize).clamp(1, 32);
    let mut columns: Vec<Vec<u32>> = Vec::with_capacity(arc.len());
    for &id in &arc {
        let point = vertices[id as usize];
        let axial = cyl.axial(point);
        let theta = angle_of(point);
        let mut column = vec![id];
        for step in 1..=steps {
            let angle = theta * (1.0 - step as f64 / steps as f64);
            let direction = toward * angle.cos() + side * angle.sin();
            if direction.length_squared() < 1e-16 {
                column.push(*column.last().unwrap());
                continue;
            }
            let sample = cyl.origin + axis * axial + direction.normalize() * radius;
            if vertices[*column.last().unwrap() as usize].distance(sample) < 1e-5 {
                column.push(*column.last().unwrap());
                continue;
            }
            let new_id = vertices.len() as u32;
            vertices.push(sample);
            column.push(new_id);
        }
        columns.push(column);
    }

    let mut triangles = Vec::with_capacity(mesh.triangles.len());
    for (index, triangle) in mesh.triangles.iter().enumerate() {
        if !patch.contains(&index) {
            triangles.push(*triangle);
        }
    }
    let kept = triangles.len();
    for station in 0..columns.len().saturating_sub(1) {
        let left = &columns[station];
        let right = &columns[station + 1];
        let rows = left.len().min(right.len());
        for row in 0..rows.saturating_sub(1) {
            push_quad(
                &mut triangles,
                &vertices,
                left[row],
                right[row],
                right[row + 1],
                left[row + 1],
            );
        }
    }
    fan(&mut triangles, &vertices, wall[0], &columns[0]);
    fan(
        &mut triangles,
        &vertices,
        *wall.last().unwrap(),
        columns.last().unwrap(),
    );
    let tangents: Vec<u32> = columns
        .iter()
        .map(|column| *column.last().unwrap())
        .collect();
    stitch_polylines(&mut triangles, &vertices, &tangents, &wall);

    orient_new(&mut triangles, kept, &boundary)?;
    triangles.retain(|triangle| {
        let [a, b, c] = triangle.map(|id| vertices[id as usize]);
        a != b && b != c && a != c && (b - a).cross(c - a).length_squared() > 1e-16
    });
    let edited = Mesh {
        vertices,
        triangles,
    };
    ensure_closed(&edited).map_err(|_| {
        MeshEditError::UnsupportedEdit("continuing the round would not leave a closed mesh")
    })?;
    let before = signed_volume(mesh);
    let after = signed_volume(&edited);
    if before == 0.0 || after == 0.0 || before.signum() != after.signum() {
        return Err(MeshEditError::UnsupportedEdit(
            "continuing the round would invert the mesh",
        ));
    }
    // The edit is only done when the flat is gone. A round that is not tangent
    // to the face beside the flat stops short and leaves a narrower flat.
    let flat_area: f64 = patch.iter().map(|&face| mesh.area(face)).sum();
    let leftover = (0..edited.triangles.len())
        .filter(|&face| {
            let cross = edited.cross(face);
            let length = cross.length();
            length > 1e-12
                && (cross / length).dot(seed_normal) > 0.9995
                && centroid(&edited, face).distance(region) <= 2.0
                && (centroid(&edited, face).dot(seed_normal) - plane_offset).abs() <= radius
        })
        .min_by(|&l, &r| {
            centroid(&edited, l)
                .distance(region)
                .total_cmp(&centroid(&edited, r).distance(region))
        });
    if let Some(seed) = leftover {
        let offset = centroid(&edited, seed).dot(seed_normal);
        let left: f64 = grow_patch(&edited, seed, seed_normal, offset)
            .iter()
            .map(|&face| edited.area(face))
            .sum();
        if left >= flat_area * 0.25 {
            return Err(MeshEditError::UnsupportedEdit(LEAVES_FLAT));
        }
    }
    Ok(edited)
}

/// A picked face's center and normal carry rounding noise (a center 1e-7 off
/// the plane, a normal 1e-11 off its axis). Snap a near-axis normal onto the
/// axis, then the plane's offset onto the mean offset of the mesh verts lying
/// within weld distance of it, so moved verts land exactly on the verts they
/// meet and collapsed facets collapse to zero rather than to slivers.
fn snap_plane(mesh: &Mesh, normal: DVec3, origin: DVec3) -> (DVec3, DVec3) {
    let mut normal = normal;
    for axis in [DVec3::X, DVec3::Y, DVec3::Z] {
        for sign in [1.0, -1.0] {
            let candidate = axis * sign;
            if (normal - candidate).length() < 1e-6 {
                normal = candidate;
            }
        }
    }
    let offset = origin.dot(normal);
    let near: Vec<f64> = mesh
        .vertices
        .iter()
        .map(|point| point.dot(normal) - offset)
        .filter(|gap| gap.abs() <= 1e-5)
        .collect();
    // Verts of the reference face are exactly coplanar; take their mode-ish
    // mean only when the whole cluster agrees to within the weld distance.
    if near.is_empty() {
        return (normal, origin);
    }
    let mean = near.iter().sum::<f64>() / near.len() as f64;
    (normal, origin + normal * mean)
}

pub(crate) fn drop_to_plane(
    mesh: &Mesh,
    plane_point: [f64; 3],
    plane_normal: [f64; 3],
    region_point: [f64; 3],
) -> Result<Mesh, MeshEditError> {
    ensure_closed(mesh)?;
    let (normal, origin) = snap_plane(
        mesh,
        DVec3::from_array(plane_normal).normalize(),
        DVec3::from_array(plane_point),
    );
    let region = DVec3::from_array(region_point);
    let distance = |point: DVec3| (point - origin).dot(normal);
    let plane_tol = 1e-4;

    // The picked face is the facet closest to its center. How far that is
    // decides nothing: the step is whatever connects to this facet.
    let best_triangle = (0..mesh.triangles.len())
        .map(|index| {
            let [a, b, c] = mesh.corners(index);
            let touching = closest_on_triangle(region, a, b, c).distance(region);
            // A point on the facet (within float noise) ties with every facet
            // it lies on; the nearer center then wins.
            let touching = if touching <= WELD * 0.01 { 0.0 } else { touching };
            (index, touching, centroid(mesh, index).distance(region))
        })
        .min_by(|l, r| l.1.total_cmp(&r.1).then(l.2.total_cmp(&r.2)))
        .map(|(index, _, _)| index)
        .ok_or(MeshEditError::UnsupportedEdit("the mesh has no triangles"))?;

    // Measure the local step from faces near the seed, then grow only through
    // pad tops and short risers so a taller wall beside the pad cannot leak
    // the flood into neighboring co-height decks.
    // The step's height is read from the picked facet and the facets sharing
    // a vertex with it that lie in its plane or face along the plane normal
    // (its own riser or pad top), never from a distance around it.
    let flat_to_plane = |index: usize| {
        let cross = mesh.cross(index);
        cross.length() > 1e-12 && cross.normalize().dot(normal).abs() > 0.85
    };
    let seed_cross = mesh.cross(best_triangle);
    let seed_normal = seed_cross.normalize_or_zero();
    let neighbors = vertex_triangles(mesh);
    let mut considered: HashSet<usize> = HashSet::from([best_triangle]);
    for &id in &mesh.triangles[best_triangle] {
        considered.extend(neighbors[id as usize].iter().copied().filter(|&index| {
            let cross = mesh.cross(index);
            cross.length() > 1e-12
                && (flat_to_plane(index) || cross.normalize().dot(seed_normal).abs() > 0.99)
        }));
    }
    let mut band = 0.0_f64;
    for &index in &considered {
        for &id in &mesh.triangles[index] {
            let height = distance(mesh.vertices[id as usize]);
            if height > plane_tol {
                band = band.max(height);
            }
        }
    }
    // A picked flat top (a pad or a recessed bay) is the step itself: its own
    // height is the band. Measuring neighbors would count a round beside it
    // and widen the band until the flood walks onto that round.
    if seed_cross.length() > 1e-12 && flat_to_plane(best_triangle) {
        let heights = mesh.corners(best_triangle).map(distance);
        let top = heights.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let low = heights.iter().copied().fold(f64::INFINITY, f64::min);
        if top - low <= FLAT_TOL {
            if top < -plane_tol {
                return Err(MeshEditError::Rejected(format!(
                    "the picked face lies {:.3} mm below the reference plane; drop_to_plane lowers a step that stands above the plane (use level_end to raise a face)",
                    -top
                )));
            }
            if top > plane_tol {
                band = top;
            }
        }
    }
    if band <= plane_tol {
        return Err(MeshEditError::Rejected(format!(
            "the selected surface is already on the reference plane (within {plane_tol} mm) near the picked face"
        )));
    }
    // Heights agree within this: float noise and a hair of tessellation,
    // relative to the step itself so it holds at any scale.
    let slack = (0.02 * band).max(FLAT_TOL);
    let limit = band + slack;
    let patch = grow_step_patch(mesh, best_triangle, normal, distance, plane_tol, limit, slack)?;
    let mut moved = HashSet::new();
    for &index in &patch {
        for &id in &mesh.triangles[index] {
            let height = distance(mesh.vertices[id as usize]);
            // Only verts at the step's own height move. A vert part way up
            // belongs to a round or slope the patch merely touches.
            if height > plane_tol && height <= limit && height >= band - slack {
                moved.insert(id);
            }
        }
    }
    if moved.is_empty() {
        return Err(MeshEditError::UnsupportedEdit(
            "the selected surface is already on the plane",
        ));
    }
    if moved.len() > 100_000 {
        return Err(MeshEditError::UnsupportedEdit(
            "the step covers too much of the mesh",
        ));
    }

    let targets: HashMap<u32, DVec3> = moved
        .iter()
        .map(|&id| {
            let point = mesh.vertices[id as usize];
            (id, point - normal * distance(point))
        })
        .collect();
    let subject = format!("moving the picked face {band:.3} mm onto the reference plane");
    let edited = match move_patch(mesh, &patch, &targets, &|_| true) {
        Ok(edited) => edited,
        Err(error) => {
            // A face the move closes to zero height (a riser, a sliver or a
            // seam between the pad and the plane) is removed with the same
            // collapse and stitch that closes a step, instead of refusing.
            let collapsing = crate::mesh_step::collapsing_faces(mesh, &targets);
            let merged = if collapsing.is_empty() {
                None
            } else {
                Some(crate::mesh_step::collapse_faces(
                    mesh,
                    &collapsing,
                    targets.clone(),
                    &subject,
                ))
            };
            match merged {
                Some(Ok(edited)) => edited,
                other => {
                    let tried = match other {
                        Some(Err(failure)) => format!(
                            "; removing the {} triangle{} it collapses did not work either: {failure}",
                            collapsing.len(),
                            if collapsing.len() == 1 { "" } else { "s" }
                        ),
                        _ => String::new(),
                    };
                    let note = crate::mesh_step::face_note(mesh, best_triangle);
                    return Err(match error {
                        MeshEditError::UnsupportedEdit(reason) => MeshEditError::Rejected(format!(
                            "{subject} is refused (the picked face is {note}{tried}): {reason}"
                        )),
                        other => other,
                    });
                }
            }
        }
    };
    ensure_closed(&edited).map_err(|_| {
        MeshEditError::Rejected(format!(
            "moving the picked face {band:.3} mm onto the reference plane would not leave a closed mesh"
        ))
    })?;
    // The move may be any distance, so the result is judged on structure:
    // nothing it carried may pass through the surface it landed beside.
    let key = |p: DVec3| [p.x, p.y, p.z].map(|value| (value / (WELD * 0.1)).round() as i64);
    let landed: HashSet<[i64; 3]> = targets.values().map(|p| key(*p)).collect();
    let changed: HashSet<usize> = (0..edited.triangles.len())
        .filter(|&index| {
            edited.triangles[index]
                .iter()
                .any(|&id| landed.contains(&key(edited.vertices[id as usize])))
        })
        .collect();
    let crossing = crate::mesh_move_edge::crossings(&edited, &changed);
    if crossing > 0 {
        return Err(MeshEditError::Rejected(format!(
            "moving the picked face {band:.3} mm onto the reference plane would push {crossing} triangle{} through the surface beside it",
            if crossing == 1 { "" } else { "s" }
        )));
    }
    Ok(edited)
}

/// The point of triangle `abc` nearest to `p`.
fn closest_on_triangle(p: DVec3, a: DVec3, b: DVec3, c: DVec3) -> DVec3 {
    let ab = b - a;
    let ac = c - a;
    let ap = p - a;
    let d1 = ab.dot(ap);
    let d2 = ac.dot(ap);
    if d1 <= 0.0 && d2 <= 0.0 {
        return a;
    }
    let bp = p - b;
    let d3 = ab.dot(bp);
    let d4 = ac.dot(bp);
    if d3 >= 0.0 && d4 <= d3 {
        return b;
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        return a + ab * (d1 / (d1 - d3));
    }
    let cp = p - c;
    let d5 = ab.dot(cp);
    let d6 = ac.dot(cp);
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

/// Move `targets` verts of `patch`. A vert shared with faces outside the patch
/// moves with it when the move stays inside every such face's plane: a taller
/// wall beside a dropped pad simply extends down to the new deck. A vert whose
/// move would tilt an outside face is split so that face keeps the original,
/// and the cut is stitched with a strip that lies in the outside face's plane.
/// Collapsed facets are welded away; any that remain reject the edit.
///
/// A result that folds a face over itself (coplanar triangles facing opposite
/// ways) is never returned. Faces that follow the patch are tried first; when
/// that folds, the faces stay and a stitch covers the cut instead.
pub(crate) fn move_patch(
    mesh: &Mesh,
    patch: &HashSet<usize>,
    targets: &HashMap<u32, DVec3>,
    may_follow: &dyn Fn(usize) -> bool,
) -> Result<Mesh, MeshEditError> {
    let edited = move_patch_following(mesh, patch, targets, may_follow)?;
    if new_folds(mesh, &edited).is_empty() {
        return Ok(edited);
    }
    if let Ok(stayed) = move_patch_following(mesh, patch, targets, &|_| false)
        && new_folds(mesh, &stayed).is_empty()
    {
        return Ok(stayed);
    }
    Err(MeshEditError::UnsupportedEdit(
        "the edit would fold a face over itself",
    ))
}

fn move_patch_following(
    mesh: &Mesh,
    patch: &HashSet<usize>,
    targets: &HashMap<u32, DVec3>,
    may_follow: &dyn Fn(usize) -> bool,
) -> Result<Mesh, MeshEditError> {
    // Triangles the refill appended are unknown to the caller's `may_follow`.
    let original_count = mesh.triangles.len();
    let (refilled, reference, refill) = retriangulate_planes(mesh, patch, targets);
    let mesh = &refilled;
    let patch: &HashSet<usize> = &patch
        .difference(&refill.released)
        .chain(&refill.extra_patch)
        .copied()
        .collect();
    let targets: &HashMap<u32, DVec3> = &targets
        .iter()
        .chain(&refill.extra_targets)
        .map(|(&id, &point)| (id, point))
        .collect();
    // A refilled slot's triangle is laid out for the moved verts; judge it by
    // its plane's normal rather than by its corners before the move.
    let before_normal = |face: usize| match reference.get(&face) {
        Some(normal) => *normal,
        None => mesh.cross(face),
    };
    let fans = vertex_triangles(mesh);
    let mut pinned: HashSet<u32> = HashSet::new();
    let outside: HashSet<usize> = targets
        .keys()
        .flat_map(|&id| fans[id as usize].iter().copied())
        .filter(|face| !patch.contains(face))
        .collect();
    for _ in 0..8 {
        let position = |id: u32| match targets.get(&id) {
            Some(target) if !pinned.contains(&id) => *target,
            _ => mesh.vertices[id as usize],
        };
        let mut tilted: Vec<u32> = Vec::new();
        for &face in &outside {
            let triangle = mesh.triangles[face];
            let before = before_normal(face);
            let [a, b, c] = triangle.map(position);
            let after = (b - a).cross(c - a);
            if before.length_squared() < 1e-24 || after.length_squared() < 1e-16 {
                // An outside sliver that collapses is cleaned up below.
                continue;
            }
            // A reversed face (dot near -1) is as unfit to move as a tilted one.
            if before.normalize().dot(after.normalize()) < 0.9999 {
                tilted.extend(
                    triangle
                        .into_iter()
                        .filter(|id| targets.contains_key(id) && !pinned.contains(id)),
                );
            }
        }
        if tilted.is_empty() {
            break;
        }
        pinned.extend(tilted);
    }

    // Outside faces that keep their plane when every vert moves follow the
    // patch onto the copies; only the faces that would tilt keep the originals.
    // The stitch then lies in the follower's plane (an end face, a side cap).
    let full = |id: u32| {
        targets
            .get(&id)
            .copied()
            .unwrap_or(mesh.vertices[id as usize])
    };
    let mut patch: HashSet<usize> = patch.clone();
    for &face in &outside {
        let triangle = mesh.triangles[face];
        if !triangle.iter().any(|id| pinned.contains(id))
            || face >= original_count
            || !may_follow(face)
        {
            continue;
        }
        let before = before_normal(face);
        let [a, b, c] = triangle.map(full);
        let after = (b - a).cross(c - a);
        if before.length_squared() > 1e-24
            && after.length_squared() > 1e-16
            && before.normalize().dot(after.normalize()) >= 0.9999
        {
            patch.insert(face);
        }
    }
    let patch = &patch;
    let mut vertices = mesh.vertices.clone();
    let mut triangles = mesh.triangles.clone();
    let mut split: HashMap<u32, u32> = HashMap::new();
    let mut pinned_sorted: Vec<u32> = pinned.iter().copied().collect();
    pinned_sorted.sort_unstable();
    for id in pinned_sorted {
        split.insert(id, vertices.len() as u32);
        vertices.push(vertices[id as usize]);
    }
    if !split.is_empty() {
        let edge_users = edge_map(mesh);
        let mut cut_edges: Vec<(u32, u32)> = Vec::new();
        for &index in patch {
            let triangle = mesh.triangles[index];
            for edge in [
                (triangle[0], triangle[1]),
                (triangle[1], triangle[2]),
                (triangle[2], triangle[0]),
            ] {
                let key = (edge.0.min(edge.1), edge.0.max(edge.1));
                let users = edge_users.get(&key).map(Vec::as_slice).unwrap_or(&[]);
                if users.iter().any(|face| !patch.contains(face)) {
                    cut_edges.push(key);
                }
            }
        }
        cut_edges.sort_unstable();
        cut_edges.dedup();
        for &index in patch {
            for slot in 0..3 {
                if let Some(&new_id) = split.get(&triangles[index][slot]) {
                    triangles[index][slot] = new_id;
                }
            }
        }
        // Outside uses (a→b); the stitch must use (b→a). Patch uses the
        // opposite of the original shared edge on the copies.
        let outside_dir = |a: u32, b: u32| -> (u32, u32) {
            let outside = edge_users
                .get(&(a.min(b), a.max(b)))
                .into_iter()
                .flatten()
                .copied()
                .find(|face| !patch.contains(face));
            if let Some(face) = outside {
                let tri = mesh.triangles[face];
                let forward = [(tri[0], tri[1]), (tri[1], tri[2]), (tri[2], tri[0])]
                    .into_iter()
                    .any(|(u, v)| u == a && v == b);
                if forward { (a, b) } else { (b, a) }
            } else {
                (a, b)
            }
        };
        for &(a0, b0) in &cut_edges {
            match (split.get(&a0).copied(), split.get(&b0).copied()) {
                (Some(_), Some(_)) => {
                    let (a, b) = outside_dir(a0, b0);
                    let a2 = split[&a];
                    let b2 = split[&b];
                    triangles.push([a, a2, b2]);
                    triangles.push([a, b2, b]);
                }
                (Some(_), None) | (None, Some(_)) => {
                    let (a, b) = outside_dir(a0, b0);
                    let copy = split
                        .get(&a)
                        .or_else(|| split.get(&b))
                        .copied()
                        .expect("partial cut has one split endpoint");
                    triangles.push([a, copy, b]);
                }
                (None, None) => {}
            }
        }
    }

    let mut moved: HashSet<u32> = HashSet::new();
    for (&id, &target) in targets {
        let slot = split.get(&id).copied().unwrap_or(id);
        vertices[slot as usize] = target;
        moved.insert(slot);
    }
    // Outside faces that kept every vert must keep their plane too.
    for &face in outside.iter().filter(|face| !patch.contains(face)) {
        let triangle = triangles[face];
        let before = before_normal(face);
        let [a, b, c] = triangle.map(|id| vertices[id as usize]);
        let after = (b - a).cross(c - a);
        if before.length_squared() < 1e-24 || after.length_squared() < 1e-16 {
            continue;
        }
        if before.normalize().dot(after.normalize()) < 0.9999 {
            return Err(MeshEditError::UnsupportedEdit(
                "the edit would tilt a face beside it",
            ));
        }
    }
    // Facets the move collapsed (risers lowered onto their deck, stitches of
    // zero height) are welded away so no zero-area facet reaches the STL.
    repair_collapsed(vertices, triangles, &moved, 1.0e-4)
}

/// Planar faces beside a patch whose verts move inside their plane but whose
/// triangles would flip (a cap fanned from a moved corner) are re-triangulated
/// over their new outline. Slots keep their indices: a component's new
/// triangles fill its old slots and spare slots become `[v, v, v]`, which the
/// final cleanup drops. Returns the mesh and each refilled slot's plane normal.
pub(crate) fn retriangulate_planes(
    mesh: &Mesh,
    patch: &HashSet<usize>,
    targets: &HashMap<u32, DVec3>,
) -> (Mesh, HashMap<usize, DVec3>, Refilled) {
    let fans = vertex_triangles(mesh);
    let edges = edge_map(mesh);
    let position = |id: u32| {
        targets
            .get(&id)
            .copied()
            .unwrap_or(mesh.vertices[id as usize])
    };
    let mut out = mesh.clone();
    let mut reference: HashMap<usize, DVec3> = HashMap::new();
    let mut done: HashSet<usize> = HashSet::new();
    let refill = refill_folded_planes(
        mesh,
        patch,
        targets,
        &fans,
        &edges,
        &mut out,
        &mut reference,
        &mut done,
    );
    let mut candidates: Vec<usize> = targets
        .keys()
        .flat_map(|&id| fans[id as usize].iter().copied())
        .filter(|face| !patch.contains(face))
        .collect();
    candidates.sort_unstable();
    candidates.dedup();
    for face in candidates {
        if done.contains(&face) {
            continue;
        }
        let before = mesh.cross(face);
        if before.length_squared() < 1e-24 {
            continue;
        }
        let normal = before.normalize();
        let triangle = mesh.triangles[face];
        let in_plane = triangle.iter().all(|&id| {
            (position(id) - mesh.vertices[id as usize])
                .dot(normal)
                .abs()
                < 1e-7
        });
        let [a, b, c] = triangle.map(position);
        let after = (b - a).cross(c - a);
        let flips = after.length_squared() < 1e-16 || after.normalize().dot(normal) < 0.9999;
        if !in_plane || !flips {
            continue;
        }
        let component: HashSet<usize> = coplanar_component(mesh, &edges, face, normal)
            .into_iter()
            .filter(|f| !patch.contains(f))
            .collect();
        done.extend(component.iter().copied());
        if component.iter().any(|&f| {
            mesh.triangles[f].iter().any(|&id| {
                (position(id) - mesh.vertices[id as usize])
                    .dot(normal)
                    .abs()
                    >= 1e-7
            })
        }) {
            continue;
        }
        let Some(loop_ids) = single_boundary_loop(mesh, &component) else {
            continue;
        };
        let u = normal.any_orthonormal_vector();
        let v = normal.cross(u);
        let points: Vec<(f64, f64)> = loop_ids
            .iter()
            .map(|&id| {
                let p = position(id);
                (p.dot(u), p.dot(v))
            })
            .collect();
        let Some(ears) = ear_clip(&points) else {
            continue;
        };
        let mut slots: Vec<usize> = component.iter().copied().collect();
        slots.sort_unstable();
        if ears.len() > slots.len() {
            continue;
        }
        for (slot, ear) in slots
            .iter()
            .zip(ears.iter().map(Some).chain(std::iter::repeat(None)))
        {
            out.triangles[*slot] = match ear {
                Some(&[i, j, k]) => {
                    reference.insert(*slot, normal);
                    [loop_ids[i], loop_ids[j], loop_ids[k]]
                }
                None => {
                    let id = loop_ids[0];
                    [id, id, id]
                }
            };
        }
    }
    (out, reference, refill)
}

/// A planar face whose patch part slides inside its own plane (a step strip
/// that a flush collapses) while the rest of the face stays put can fold over
/// itself: the moved outline runs back along an edge of the fixed part. The
/// whole coplanar face (patch and non-patch triangles) is laid out again over
/// its moved outline. Outline edges that cancel (a spike of zero width) vanish,
/// and the faces beside the other run of the spike are split at the verts that
/// land on their edge, so every edge still has exactly one partner. Patch
/// triangles of a refilled face are returned: they no longer move with the
/// patch because the refill already accounts for the move.
#[allow(clippy::too_many_arguments)]
fn refill_folded_planes(
    mesh: &Mesh,
    patch: &HashSet<usize>,
    targets: &HashMap<u32, DVec3>,
    fans: &[Vec<usize>],
    edges: &HashMap<(u32, u32), Vec<usize>>,
    out: &mut Mesh,
    reference: &mut HashMap<usize, DVec3>,
    done: &mut HashSet<usize>,
) -> Refilled {
    const IN_PLANE: f64 = 1e-5;
    let position = |id: u32| {
        targets
            .get(&id)
            .copied()
            .unwrap_or(mesh.vertices[id as usize])
    };
    let mut jobs: Vec<(HashSet<usize>, DVec3)> = Vec::new();
    let mut tried: HashSet<usize> = HashSet::new();
    let mut faces: Vec<usize> = targets
        .keys()
        .flat_map(|&id| fans[id as usize].iter().copied())
        .collect();
    faces.sort_unstable();
    faces.dedup();
    for face in faces {
        if tried.contains(&face) || done.contains(&face) {
            continue;
        }
        let before = mesh.cross(face);
        if before.length_squared() < 1e-24 {
            continue;
        }
        let normal = before.normalize();
        let off_plane = |id: u32| {
            (position(id) - mesh.vertices[id as usize])
                .dot(normal)
                .abs()
                >= IN_PLANE
        };
        if mesh.triangles[face].iter().any(|&id| off_plane(id)) {
            continue;
        }
        let component = coplanar_component(mesh, edges, face, normal);
        tried.extend(component.iter().copied());
        let has_fixed = component.iter().any(|f| !patch.contains(f));
        if !has_fixed
            || component
                .iter()
                .any(|&f| mesh.triangles[f].iter().any(|&id| off_plane(id)))
        {
            continue;
        }
        // A patch triangle that reverses, or a fixed one that reverses or
        // collapses, means the moved outline no longer matches the old layout.
        let folded = component.iter().any(|&f| {
            let [a, b, c] = mesh.triangles[f].map(position);
            let area = (b - a).cross(c - a).dot(normal);
            area < -1e-8
        });
        if !folded {
            continue;
        }
        jobs.push((component, normal));
    }
    relayout_components(
        mesh, &jobs, patch, targets, edges, out, reference, done, false,
    )
}

/// Outline-edge tolerances of [`relayout_components`].
const ON_EDGE: f64 = 2e-5;
pub(crate) const WELD: f64 = 1e-4;

/// Lay each `(component, plane normal)` out again over its net outline. A
/// component may hold triangles of both facings: opposite uses of an edge
/// cancel, so what is laid out is the net (signed) coverage. `grow` lets a
/// layout use more triangles than the component had slots.
#[allow(clippy::too_many_arguments)]
fn relayout_components(
    mesh: &Mesh,
    jobs: &[(HashSet<usize>, DVec3)],
    patch: &HashSet<usize>,
    targets: &HashMap<u32, DVec3>,
    edges: &HashMap<(u32, u32), Vec<usize>>,
    out: &mut Mesh,
    reference: &mut HashMap<usize, DVec3>,
    done: &mut HashSet<usize>,
    grow: bool,
) -> Refilled {
    let position = |id: u32| {
        targets
            .get(&id)
            .copied()
            .unwrap_or(mesh.vertices[id as usize])
    };
    let mut released: HashSet<usize> = HashSet::new();
    let mut extra_targets: HashMap<u32, DVec3> = HashMap::new();
    let mut extra_patch: HashSet<usize> = HashSet::new();
    let mut relaid = 0usize;
    for (component, normal) in jobs {
        let normal = *normal;
        let component = component.clone();

        // Outline edges (directed as the triangles wind them).
        let mut directed: HashSet<(u32, u32)> = HashSet::new();
        for &f in &component {
            let t = mesh.triangles[f];
            for e in 0..3 {
                directed.insert((t[e], t[(e + 1) % 3]));
            }
        }
        let mut outline: Vec<(u32, u32)> = directed
            .iter()
            .copied()
            .filter(|&(a, b)| !directed.contains(&(b, a)))
            .collect();
        outline.sort_unstable();
        // Verts that land on each other share one id (unmoved first).
        let mut ids: Vec<u32> = outline.iter().flat_map(|&(a, b)| [a, b]).collect();
        ids.sort_unstable();
        ids.dedup();
        ids.sort_by_key(|id| (targets.contains_key(id), *id));
        let cell = |p: DVec3| {
            (
                (p.x / WELD).floor() as i64,
                (p.y / WELD).floor() as i64,
                (p.z / WELD).floor() as i64,
            )
        };
        let mut grid: HashMap<(i64, i64, i64), Vec<u32>> = HashMap::new();
        let mut canon: HashMap<u32, u32> = HashMap::new();
        for &id in &ids {
            let p = position(id);
            let (cx, cy, cz) = cell(p);
            let mut found = None;
            'search: for dx in -1..=1 {
                for dy in -1..=1 {
                    for dz in -1..=1 {
                        for &other in grid.get(&(cx + dx, cy + dy, cz + dz)).into_iter().flatten() {
                            if position(other).distance(p) <= WELD {
                                found = Some(other);
                                break 'search;
                            }
                        }
                    }
                }
            }
            match found {
                Some(other) => {
                    canon.insert(id, other);
                }
                None => {
                    grid.entry((cx, cy, cz)).or_default().push(id);
                    canon.insert(id, id);
                }
            }
        }
        let reps: Vec<u32> = {
            let mut r: Vec<u32> = canon.values().copied().collect();
            r.sort_unstable();
            r.dedup();
            r
        };
        if outline.len().saturating_mul(reps.len()) > 20_000_000 {
            continue;
        }

        // Split outline edges at reps that land inside them.
        let u = normal.any_orthonormal_vector();
        let v = normal.cross(u);
        // Each outline edge with the verts that land inside it, by position.
        struct Chain {
            a: u32,
            b: u32,
            from: u32,
            to: u32,
            inside: Vec<(f64, u32)>,
        }
        let mut chains: Vec<Chain> = Vec::new();
        for &(a, b) in &outline {
            let (from, to) = (canon[&a], canon[&b]);
            if from == to {
                continue;
            }
            let (pa, pb) = (position(from), position(to));
            let span = pb - pa;
            let length_squared = span.length_squared();
            let mut inside: Vec<(f64, u32)> = Vec::new();
            for &v in &reps {
                if v == from || v == to {
                    continue;
                }
                let t = (position(v) - pa).dot(span) / length_squared;
                if t > 0.0 && t < 1.0 && (position(v) - (pa + span * t)).length() <= ON_EDGE {
                    inside.push((t, v));
                }
            }
            inside.sort_by(|x, y| x.0.total_cmp(&y.0));
            chains.push(Chain {
                a,
                b,
                from,
                to,
                inside,
            });
        }
        // Opposite uses of one edge cancel; what is left is the true outline.
        let mut net: HashMap<(u32, u32), (i32, usize)> = HashMap::new();
        for (index, chain) in chains.iter().enumerate() {
            let nodes: Vec<u32> = std::iter::once(chain.from)
                .chain(chain.inside.iter().map(|&(_, v)| v))
                .chain(std::iter::once(chain.to))
                .collect();
            for pair in nodes.windows(2) {
                let key = (pair[0].min(pair[1]), pair[0].max(pair[1]));
                let entry = net.entry(key).or_insert((0, index));
                entry.0 += if pair[0] < pair[1] { 1 } else { -1 };
                entry.1 = index;
            }
        }
        let mut valid = true;
        let mut survivors: Vec<(u32, u32, usize)> = Vec::new();
        let mut keys: Vec<(u32, u32)> = net.keys().copied().collect();
        keys.sort_unstable();
        for key in keys {
            let (count, owner) = net[&key];
            match count {
                0 => {}
                1 => survivors.push((key.0, key.1, owner)),
                -1 => survivors.push((key.1, key.0, owner)),
                _ => valid = false,
            }
        }
        if !valid {
            continue;
        }
        // An outline that crosses itself (a moved edge sweeping past a fixed
        // one) is cut at the crossings; the loops it forms are laid out one by
        // one, those that wind the other way facing the other way.
        let base = out.vertices.len() as u32;
        let mut crossings: Vec<(u32, f64, DVec3, [u32; 4])> = Vec::new();
        let mut crossing_point: HashMap<u32, DVec3> = HashMap::new();
        if survivors.len() <= 4000 {
            for _ in 0..8 {
                let found = {
                    let flat_now = |id: u32| {
                        let p = crossing_point
                            .get(&id)
                            .copied()
                            .unwrap_or_else(|| position(id));
                        (p.dot(u), p.dot(v))
                    };
                    let side = |o: u32, p: u32, q: u32| {
                        let (po, pp, pq) = (flat_now(o), flat_now(p), flat_now(q));
                        (pp.0 - po.0) * (pq.1 - po.1) - (pp.1 - po.1) * (pq.0 - po.0)
                    };
                    const SIDE: f64 = 1e-12;
                    let mut found = None;
                    'scan: for i in 0..survivors.len() {
                        for j in i + 1..survivors.len() {
                            let (a1, b1, _) = survivors[i];
                            let (a2, b2, _) = survivors[j];
                            if a1 == a2 || a1 == b2 || b1 == a2 || b1 == b2 {
                                continue;
                            }
                            let (d1, d2) = (side(a1, b1, a2), side(a1, b1, b2));
                            let (d3, d4) = (side(a2, b2, a1), side(a2, b2, b1));
                            if d1.abs() < SIDE
                                || d2.abs() < SIDE
                                || d3.abs() < SIDE
                                || d4.abs() < SIDE
                                || d1 * d2 > 0.0
                                || d3 * d4 > 0.0
                            {
                                continue;
                            }
                            found = Some((i, j, d3 / (d3 - d4)));
                            break 'scan;
                        }
                    }
                    found
                };
                let Some((i, j, s)) = found else {
                    break;
                };
                let at = |id: u32| {
                    crossing_point
                        .get(&id)
                        .copied()
                        .unwrap_or_else(|| position(id))
                };
                let (a1, b1, o1) = survivors[i];
                let (a2, b2, o2) = survivors[j];
                let point = at(a1) + (at(b1) - at(a1)) * s;
                let x = base + crossings.len() as u32;
                crossings.push((x, s, point, [a1, b1, a2, b2]));
                crossing_point.insert(x, point);
                survivors[i] = (a1, x, o1);
                survivors[j] = (a2, x, o2);
                survivors.push((x, b1, o1));
                survivors.push((x, b2, o2));
            }
        }
        if crossings.len() >= 8 {
            continue;
        }
        let place = |id: u32| {
            crossing_point
                .get(&id)
                .copied()
                .unwrap_or_else(|| position(id))
        };
        let flat_at = |id: u32| {
            let p = place(id);
            (p.dot(u), p.dot(v))
        };
        // Crossing verts join the chain they cut, in position order.
        for &(x, _, point, _) in &crossings {
            for &(a, b, owner) in &survivors {
                if b == x && a != x {
                    let chain = &mut chains[owner];
                    let (pa, pb) = (position(chain.from), position(chain.to));
                    let span = pb - pa;
                    let t = (point - pa).dot(span) / span.length_squared();
                    if !chain.inside.iter().any(|&(_, id)| id == x) {
                        chain.inside.push((t, x));
                        chain.inside.sort_by(|p, q| p.0.total_cmp(&q.0));
                    }
                }
            }
        }
        // Walk the loops: a crossing sends an edge on along the other one.
        let mut turn: HashMap<(u32, u32), u32> = HashMap::new();
        for &(x, _, _, [a1, b1, a2, b2]) in &crossings {
            turn.insert((a1, x), b2);
            turn.insert((a2, x), b1);
        }
        let mut outgoing: HashMap<u32, Vec<u32>> = HashMap::new();
        for &(a, b, _) in &survivors {
            outgoing.entry(a).or_default().push(b);
        }
        let mut edges_left: Vec<(u32, u32)> = survivors.iter().map(|&(a, b, _)| (a, b)).collect();
        edges_left.sort_unstable();
        let mut used: HashSet<(u32, u32)> = HashSet::new();
        let mut ears_out: Vec<([u32; 3], bool)> = Vec::new();
        for start in edges_left {
            if used.contains(&start) {
                continue;
            }
            let mut loop_ids = vec![start.0];
            let mut edge = start;
            loop {
                used.insert(edge);
                let to = edge.1;
                if to == start.0 {
                    break;
                }
                let step = match turn.get(&edge) {
                    Some(&n) => Some(n),
                    None => match outgoing.get(&to).map(Vec::as_slice) {
                        Some(&[only]) => Some(only),
                        _ => None,
                    },
                };
                let Some(step) = step else {
                    valid = false;
                    break;
                };
                if loop_ids.contains(&to) || used.contains(&(to, step)) {
                    valid = false;
                    break;
                }
                loop_ids.push(to);
                edge = (to, step);
            }
            if !valid {
                break;
            }
            let area: f64 = (0..loop_ids.len())
                .map(|i| {
                    let (p, q) = (
                        flat_at(loop_ids[i]),
                        flat_at(loop_ids[(i + 1) % loop_ids.len()]),
                    );
                    p.0 * q.1 - q.0 * p.1
                })
                .sum();
            if area.abs() < 1e-12 {
                valid = false;
                break;
            }
            let reversed = area < 0.0;
            if reversed {
                loop_ids.reverse();
            }
            let points: Vec<(f64, f64)> = loop_ids.iter().map(|&id| flat_at(id)).collect();
            match ear_clip(&points) {
                Some(ears) => ears_out.extend(ears.iter().map(|&[i, j, k]| {
                    let t = [loop_ids[i], loop_ids[j], loop_ids[k]];
                    (if reversed { [t[2], t[1], t[0]] } else { t }, reversed)
                })),
                None => {
                    valid = false;
                    break;
                }
            }
        }
        if !valid {
            continue;
        }
        let mut slots: Vec<usize> = component.iter().copied().collect();
        slots.sort_unstable();
        if ears_out.len() > slots.len() && !grow {
            continue;
        }

        // The faces beside a split edge are split at the same verts.
        let mut replaced: Vec<(usize, Vec<[u32; 3]>)> = Vec::new();
        let mut crossing_start: HashMap<u32, DVec3> = HashMap::new();
        for chain in chains.iter().filter(|c| !c.inside.is_empty()) {
            let (a, b) = (chain.a, chain.b);
            let users = edges
                .get(&(a.min(b), a.max(b)))
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let [neighbor] = users
                .iter()
                .copied()
                .filter(|f| !component.contains(f))
                .collect::<Vec<_>>()[..]
            else {
                valid = false;
                break;
            };
            let t = mesh.triangles[neighbor];
            let Some(r) = (0..3).find(|&r| t[r] == b && t[(r + 1) % 3] == a) else {
                valid = false;
                break;
            };
            if done.contains(&neighbor) || replaced.iter().any(|(slot, _)| *slot == neighbor) {
                valid = false;
                break;
            }
            // A cut at a crossing needs a neighbor that moves with its edge or
            // stays with it; one that tilts is pinned later and would not.
            let cut = chain.inside.iter().any(|&(_, id)| id >= base);
            if cut
                && !patch.contains(&neighbor)
                && (targets.contains_key(&a) || targets.contains_key(&b))
            {
                valid = false;
                break;
            }
            if patch.contains(&neighbor) {
                // A cut vert on a moving edge starts where that edge started.
                for &(t, id) in &chain.inside {
                    if crossing_point.contains_key(&id) {
                        let (pa, pb) = (mesh.vertices[a as usize], mesh.vertices[b as usize]);
                        crossing_start.insert(id, pa + (pb - pa) * t);
                    }
                }
            }
            let apex = t[(r + 2) % 3];
            // The neighbor walks b -> a; the verts sit in a -> b order.
            let mut run = vec![b];
            run.extend(chain.inside.iter().rev().map(|&(_, id)| id));
            run.push(a);
            replaced.push((
                neighbor,
                run.windows(2).map(|w| [w[0], w[1], apex]).collect(),
            ));
        }
        if !valid {
            continue;
        }

        done.extend(component.iter().copied());
        released.extend(component.iter().copied().filter(|f| patch.contains(f)));
        for &(x, _, point, _) in &crossings {
            out.vertices
                .push(crossing_start.get(&x).copied().unwrap_or(point));
            extra_targets.insert(x, point);
        }
        let dead = mesh.triangles[slots[0]][0];
        for (slot, ear) in slots
            .iter()
            .zip(ears_out.iter().map(Some).chain(std::iter::repeat(None)))
        {
            out.triangles[*slot] = match ear {
                Some(&(triangle, reversed)) => {
                    reference.insert(*slot, if reversed { -normal } else { normal });
                    triangle
                }
                None => [dead, dead, dead],
            };
        }
        for &(triangle, reversed) in ears_out.iter().skip(slots.len()) {
            out.triangles.push(triangle);
            reference.insert(
                out.triangles.len() - 1,
                if reversed { -normal } else { normal },
            );
        }
        relaid += 1;
        for (neighbor, pieces) in replaced {
            let neighbor_normal = mesh.cross(neighbor).normalize_or_zero();
            let moves = patch.contains(&neighbor);
            for (n, piece) in pieces.into_iter().enumerate() {
                let slot = if n == 0 {
                    neighbor
                } else {
                    out.triangles.push(piece);
                    out.triangles.len() - 1
                };
                out.triangles[slot] = piece;
                if moves {
                    extra_patch.insert(slot);
                } else {
                    reference.insert(slot, neighbor_normal);
                }
            }
        }
    }
    Refilled {
        released,
        extra_targets,
        extra_patch,
        relaid,
    }
}

/// What [`refill_folded_planes`] changed besides the triangles it rewrote.
pub(crate) struct Refilled {
    /// Components that were laid out again.
    relaid: usize,
    /// Patch triangles that no longer move with the patch.
    released: HashSet<usize>,
    /// Verts it added where outline edges cross, with where they end up.
    pub(crate) extra_targets: HashMap<u32, DVec3>,
    /// Patch triangles it added by splitting one.
    extra_patch: HashSet<usize>,
}

/// The one boundary loop of a face set, in the faces' winding, or `None` when
/// the set has holes or pinches.
fn single_boundary_loop(mesh: &Mesh, faces: &HashSet<usize>) -> Option<Vec<u32>> {
    let mut directed: HashSet<(u32, u32)> = HashSet::new();
    for &face in faces {
        let t = mesh.triangles[face];
        for e in 0..3 {
            directed.insert((t[e], t[(e + 1) % 3]));
        }
    }
    let mut next: HashMap<u32, u32> = HashMap::new();
    for &(a, b) in &directed {
        if !directed.contains(&(b, a)) && next.insert(a, b).is_some() {
            return None;
        }
    }
    let start = *next.keys().min()?;
    let mut ids = vec![start];
    let mut cursor = next[&start];
    while cursor != start {
        if ids.len() > next.len() {
            return None;
        }
        ids.push(cursor);
        cursor = *next.get(&cursor)?;
    }
    (ids.len() == next.len() && ids.len() >= 3).then_some(ids)
}

/// Ear-clip a simple counter-clockwise polygon. Collinear corners stay as
/// verts of neighboring ears, so no zero-area triangle is emitted.
fn ear_clip(points: &[(f64, f64)]) -> Option<Vec<[usize; 3]>> {
    let cross = |o: (f64, f64), a: (f64, f64), b: (f64, f64)| {
        (a.0 - o.0) * (b.1 - o.1) - (a.1 - o.1) * (b.0 - o.0)
    };
    let area: f64 = (0..points.len())
        .map(|i| {
            let (a, b) = (points[i], points[(i + 1) % points.len()]);
            a.0 * b.1 - b.0 * a.1
        })
        .sum();
    if area <= 0.0 {
        return None;
    }
    let scale = points
        .iter()
        .fold(0.0_f64, |s, p| s.max(p.0.abs()).max(p.1.abs()))
        .max(1.0);
    let eps = 1e-12 * scale * scale;
    let mut remaining: Vec<usize> = (0..points.len()).collect();
    let mut ears = Vec::with_capacity(points.len().saturating_sub(2));
    while remaining.len() > 3 {
        let n = remaining.len();
        let mut clipped = false;
        for i in 0..n {
            let (ip, ic, inx) = (
                remaining[(i + n - 1) % n],
                remaining[i],
                remaining[(i + 1) % n],
            );
            let (a, b, c) = (points[ip], points[ic], points[inx]);
            if cross(a, b, c) <= eps {
                continue;
            }
            let blocked = remaining.iter().any(|&other| {
                if other == ip || other == ic || other == inx {
                    return false;
                }
                let p = points[other];
                if p == a || p == b || p == c {
                    return false;
                }
                cross(a, b, p) >= -eps && cross(b, c, p) >= -eps && cross(c, a, p) >= -eps
            });
            if blocked {
                continue;
            }
            ears.push([ip, ic, inx]);
            remaining.remove(i);
            clipped = true;
            break;
        }
        if !clipped {
            return None;
        }
    }
    let (a, b, c) = (
        points[remaining[0]],
        points[remaining[1]],
        points[remaining[2]],
    );
    // A leftover of zero area (collinear verts) is kept: it closes the edges
    // the earlier ears left open, and repair_collapsed splits the neighbor
    // across it. A reversed leftover cannot be repaired.
    if cross(a, b, c) < -eps {
        return None;
    }
    ears.push([remaining[0], remaining[1], remaining[2]]);
    Some(ears)
}

/// Weld `candidates` onto coincident verts, then remove facets an edit
/// collapsed: repeated corners, coincident opposite pairs, and collinear
/// slivers (by splitting the neighbor across their long edge). The result has
/// no zero-area facet, or the edit is rejected.
pub(crate) fn repair_collapsed(
    vertices: Vec<DVec3>,
    triangles: Vec<[u32; 3]>,
    candidates: &HashSet<u32>,
    weld: f64,
) -> Result<Mesh, MeshEditError> {
    repair_collapsed_with(vertices, triangles, candidates, weld, false)
}

/// The repair, checked against the rebuild-every-pass reference in tests.
fn repair_collapsed_with(
    vertices: Vec<DVec3>,
    triangles: Vec<[u32; 3]>,
    candidates: &HashSet<u32>,
    weld: f64,
    lenient: bool,
) -> Result<Mesh, MeshEditError> {
    #[cfg(test)]
    if triangles.len() <= 20_000 || tests::COMPARE_REFERENCE.with(|flag| flag.get()) {
        let reference = tests::repair_collapsed_reference(
            vertices.clone(),
            triangles.clone(),
            candidates,
            weld,
            lenient,
        );
        let fast = repair_collapsed_fast(vertices, triangles, candidates, weld, lenient);
        match (&reference, &fast) {
            (Ok(a), Ok(b)) => {
                assert_eq!(a.vertices, b.vertices);
                assert_eq!(a.triangles, b.triangles);
            }
            (Err(_), Err(_)) => {}
            _ => panic!("repair_collapsed disagrees with the reference on success"),
        }
        return fast;
    }
    repair_collapsed_fast(vertices, triangles, candidates, weld, lenient)
}

fn repair_collapsed_fast(
    vertices: Vec<DVec3>,
    triangles: Vec<[u32; 3]>,
    candidates: &HashSet<u32>,
    weld: f64,
    lenient: bool,
) -> Result<Mesh, MeshEditError> {
    let cell = |point: DVec3| {
        (
            (point.x / weld).floor() as i64,
            (point.y / weld).floor() as i64,
            (point.z / weld).floor() as i64,
        )
    };
    let mut remap: Vec<u32> = (0..vertices.len() as u32).collect();
    let mut grid: HashMap<(i64, i64, i64), Vec<u32>> = HashMap::new();
    let mut used = vec![false; vertices.len()];
    for triangle in &triangles {
        for &id in triangle {
            used[id as usize] = true;
        }
    }
    for (index, point) in vertices.iter().enumerate() {
        if used[index] && !candidates.contains(&(index as u32)) {
            grid.entry(cell(*point)).or_default().push(index as u32);
        }
    }
    let mut ordered: Vec<u32> = candidates.iter().copied().collect();
    ordered.sort_unstable();
    for id in ordered {
        if !used[id as usize] {
            continue;
        }
        let point = vertices[id as usize];
        let (cx, cy, cz) = cell(point);
        let mut best: Option<(u32, f64)> = None;
        for dx in -1..=1 {
            for dy in -1..=1 {
                for dz in -1..=1 {
                    for &other in grid.get(&(cx + dx, cy + dy, cz + dz)).into_iter().flatten() {
                        let gap = point.distance(vertices[other as usize]);
                        if gap <= weld && best.is_none_or(|(_, current)| gap < current) {
                            best = Some((other, gap));
                        }
                    }
                }
            }
        }
        match best {
            Some((other, _)) => remap[id as usize] = other,
            // Later candidates may weld onto this one.
            None => grid.entry(cell(point)).or_default().push(id),
        }
    }

    // Only facets that touch an edited vert are repaired or judged; an input
    // mesh may carry its own near-collinear facets far from the edit.
    let mut touched = vec![false; vertices.len()];
    for &id in candidates {
        touched[id as usize] = true;
        touched[remap[id as usize] as usize] = true;
    }
    // Facets live in slots: a dropped facet leaves a dead slot and an added one
    // takes a new slot at the end, so slot order is the order the facets would
    // have after each rebuild. The passes below only visit what can change.
    let mut slots: Vec<[u32; 3]> = triangles
        .iter()
        .map(|triangle| triangle.map(|id| remap[id as usize]))
        .filter(|t| t[0] != t[1] && t[1] != t[2] && t[0] != t[2])
        .collect();
    let mut alive = vec![true; slots.len()];
    let sorted_key = |t: &[u32; 3]| {
        let mut key = *t;
        key.sort_unstable();
        key
    };
    // Slots per sorted corner triple (opposite duplicates) and per directed
    // edge, each list in ascending slot order.
    let mut seen: HashMap<[u32; 3], Vec<usize>> = HashMap::new();
    let mut directed: HashMap<(u32, u32), Vec<usize>> = HashMap::new();
    // Live slots touching an edited vert, ascending.
    let mut region: Vec<usize> = Vec::new();
    for (index, t) in slots.iter().enumerate() {
        seen.entry(sorted_key(t)).or_default().push(index);
        for e in 0..3 {
            directed
                .entry((t[e], t[(e + 1) % 3]))
                .or_default()
                .push(index);
        }
        if t.iter().any(|&id| touched[id as usize]) {
            region.push(index);
        }
    }
    // Groups of opposite duplicates still to pair off. A group no new facet
    // joined has no reversed pair left, so only the first pass looks at all.
    let mut pending: Vec<[u32; 3]> = seen.keys().copied().collect();
    let collinear = |vertices: &[DVec3], t: &[u32; 3]| -> Option<usize> {
        // Index of the corner lying on the opposite edge, when the facet is a
        // sliver: its height over the longest edge is below the weld size.
        let p = t.map(|id| vertices[id as usize]);
        let lengths = [
            p[1].distance_squared(p[2]),
            p[2].distance_squared(p[0]),
            p[0].distance_squared(p[1]),
        ];
        let apex = (0..3)
            .max_by(|&a, &b| lengths[a].total_cmp(&lengths[b]))
            .unwrap();
        let base = lengths[apex].sqrt();
        if base < 1e-12 {
            return Some(apex);
        }
        let area2 = (p[1] - p[0]).cross(p[2] - p[0]).length();
        (area2 / base <= weld * 0.1).then_some(apex)
    };
    for _ in 0..256 {
        // Opposite duplicates enclose nothing.
        let mut drop: HashSet<usize> = HashSet::new();
        for key in pending.drain(..) {
            let Some(group) = seen.get(&key) else {
                continue;
            };
            let mut open: Vec<usize> = group.clone();
            while let Some(first) = open.pop() {
                let reversed = |a: &[u32; 3], b: &[u32; 3]| {
                    (0..3).any(|r| a[0] == b[r] && a[1] == b[(r + 2) % 3] && a[2] == b[(r + 1) % 3])
                };
                if let Some(pos) = open
                    .iter()
                    .position(|&o| reversed(&slots[first], &slots[o]))
                {
                    drop.insert(first);
                    drop.insert(open.remove(pos));
                }
            }
        }
        // Split the neighbor across each sliver's long edge at the sliver's apex.
        // The edge lookup ignores the duplicates dropped above, and the last
        // facet on an edge wins.
        let paired = drop.clone();
        let mut added = Vec::new();
        let mut changed = !drop.is_empty();
        for &index in &region {
            if drop.contains(&index) {
                continue;
            }
            let t = slots[index];
            let Some(apex) = collinear(&vertices, &t) else {
                continue;
            };
            let c = t[apex];
            let a = t[(apex + 1) % 3];
            let b = t[(apex + 2) % 3];
            let Some(&neighbor) = directed
                .get(&(b, a))
                .and_then(|list| list.iter().rev().find(|slot| !paired.contains(slot)))
            else {
                continue;
            };
            if drop.contains(&neighbor) || neighbor == index {
                continue;
            }
            let n = slots[neighbor];
            let r = (0..3).find(|&r| n[r] == b && n[(r + 1) % 3] == a).unwrap();
            let d = n[(r + 2) % 3];
            if d == c {
                // Sliver and neighbor are the same three corners.
                drop.insert(index);
                drop.insert(neighbor);
                changed = true;
                continue;
            }
            drop.insert(index);
            drop.insert(neighbor);
            added.push([b, c, d]);
            added.push([c, a, d]);
            changed = true;
        }
        if !changed {
            break;
        }
        for &index in &drop {
            let t = slots[index];
            alive[index] = false;
            if let Some(group) = seen.get_mut(&sorted_key(&t)) {
                group.retain(|&slot| slot != index);
            }
            for e in 0..3 {
                if let Some(list) = directed.get_mut(&(t[e], t[(e + 1) % 3])) {
                    list.retain(|&slot| slot != index);
                }
            }
        }
        region.retain(|&index| alive[index]);
        for t in added {
            if t[0] == t[1] || t[1] == t[2] || t[0] == t[2] {
                continue;
            }
            let index = slots.len();
            slots.push(t);
            alive.push(true);
            let key = sorted_key(&t);
            seen.entry(key).or_default().push(index);
            pending.push(key);
            for e in 0..3 {
                directed
                    .entry((t[e], t[(e + 1) % 3]))
                    .or_default()
                    .push(index);
            }
            if t.iter().any(|&id| touched[id as usize]) {
                region.push(index);
            }
        }
    }
    let out: Vec<[u32; 3]> = slots
        .iter()
        .zip(&alive)
        .filter(|(_, alive)| **alive)
        .map(|(t, _)| *t)
        .collect();
    let left = |t: &[u32; 3]| {
        if !t.iter().any(|&id| touched[id as usize]) {
            return false;
        }
        if lenient {
            // A repair of existing folds only answers for facets the STL
            // encoding would lose; slivers the input already had stay.
            let [a, b, c] = t.map(|id| vertices[id as usize].as_vec3());
            (b - a).cross(c - a).length_squared() == 0.0
        } else {
            collinear(&vertices, t).is_some()
        }
    };
    if region.iter().any(|&index| left(&slots[index])) {
        return Err(MeshEditError::UnsupportedEdit(
            "the edit leaves collapsed facets the mesh cannot absorb",
        ));
    }
    Ok(compact(Mesh {
        vertices,
        triangles: out,
    }))
}

/// Replace a narrow strip between two faces (a flat ledge, a chamfer, a
/// partial round, or any run of them) with a round of `radius` tangent to both
/// faces. The strip is found from the flat under `region_point`; the round runs
/// along the edge the two faces share. Verts move inside the profile, so the
/// topology is unchanged and every face outside the strip must keep its plane.
///
/// Without a `radius`, the round the strip already carries beside its flat
/// (see [`infer_corner_radius`]) sets it.
pub(crate) fn round_corner(
    mesh: &Mesh,
    region_point: [f64; 3],
    region_normal: [f64; 3],
    radius: Option<f64>,
) -> Result<Mesh, MeshEditError> {
    if let Some(error) =
        crate::mesh_step::step_notice(mesh, region_point, region_normal, "round")
    {
        return Err(error);
    }
    match round_corner_with(mesh, region_point, region_normal, radius, false)? {
        CornerOutcome::Edited(mesh) => Ok(mesh),
        CornerOutcome::Radius(_) => unreachable!("an edit was asked for"),
    }
}

/// The radius of the round already beside the flat under `region_point`: a
/// circle fitted to the strip's curved facets. `None` when the strip carries no
/// round that fits one circle.
pub(crate) fn infer_corner_radius(
    mesh: &Mesh,
    region_point: [f64; 3],
    region_normal: [f64; 3],
) -> Option<f64> {
    match round_corner_with(mesh, region_point, region_normal, None, true) {
        Ok(CornerOutcome::Radius(radius)) => Some(radius),
        _ => None,
    }
}

enum CornerOutcome {
    Edited(Mesh),
    Radius(f64),
}

fn round_corner_with(
    mesh: &Mesh,
    region_point: [f64; 3],
    region_normal: [f64; 3],
    radius: Option<f64>,
    infer_only: bool,
) -> Result<CornerOutcome, MeshEditError> {
    ensure_closed(mesh)?;
    if radius.is_some_and(|radius| !radius.is_finite() || radius <= 0.0) {
        return Err(MeshEditError::InvalidRadius);
    }
    let region = DVec3::from_array(region_point);
    let user_normal = DVec3::from_array(region_normal).normalize();
    let (seed, seed_normal) = seed_triangle(mesh, region, user_normal).ok_or(
        MeshEditError::UnsupportedEdit("region point is not on a flat face"),
    )?;
    // The strip runs along the flat's long direction. Facets beside it that
    // run past its ends (a round shared with the next section) are cut at the
    // ends first, so only the flat's own length is rounded.
    let (axis, span_lo, span_hi) = {
        let edges = edge_map(mesh);
        let flat = coplanar_component(mesh, &edges, seed, seed_normal);
        let ids = unique_ids(mesh, &flat);
        let axis = longest_boundary_direction(mesh, &flat)
            .filter(|d| d.dot(seed_normal).abs() < 1e-3)
            .or_else(|| principal_in_plane(mesh, &ids, seed_normal))
            .ok_or(MeshEditError::UnsupportedEdit(
                "the flat has no long direction to round along",
            ))?;
        let (lo, hi) = ids
            .iter()
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), &id| {
                let value = mesh.vertices[id as usize].dot(axis);
                (lo.min(value), hi.max(value))
            });
        (axis, lo, hi)
    };
    // Verts a hair off a cut plane (left by an earlier edit's rounding) would
    // leave sliver cap facets with noise normals that cannot follow the move;
    // they are put on the plane first.
    let mut snapped = mesh.clone();
    for vertex in &mut snapped.vertices {
        let value = vertex.dot(axis);
        for end in [span_lo, span_hi] {
            if (value - end).abs() < 1e-3 {
                *vertex += axis * (end - value);
            }
        }
    }
    let cut = split_at_plane(
        &split_at_plane(&snapped, axis, span_lo, 1e-5),
        axis,
        span_hi,
        1e-5,
    );
    let mesh = &cut;
    let (seed, seed_normal) = seed_triangle(mesh, region, user_normal).ok_or(
        MeshEditError::UnsupportedEdit("region point is not on a flat face"),
    )?;
    let edges = edge_map(mesh);
    let flat = coplanar_component(mesh, &edges, seed, seed_normal);
    let flat_ids: Vec<u32> = unique_ids(mesh, &flat);
    let across = axis.cross(seed_normal).normalize();
    let width_of = |ids: &[u32], dir: DVec3| {
        let (lo, hi) = ids
            .iter()
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), &id| {
                let value = mesh.vertices[id as usize].dot(dir);
                (lo.min(value), hi.max(value))
            });
        hi - lo
    };
    let flat_width = width_of(&flat_ids, across);
    if flat_width > width_of(&flat_ids, axis) {
        return Err(MeshEditError::UnsupportedEdit(
            "the flat is wider than it is long, so it is not an edge strip",
        ));
    }
    // A face beside the strip that is wider than the round is one of the two
    // faces it meets; a round's own facets are narrower than its radius.
    // Without a radius, a round's facets are told from a face it meets by
    // being no wider than a few flat widths.
    let narrow_limit = match radius {
        Some(radius) => radius.max(flat_width) + 1e-3,
        None => 3.0 * flat_width + 1e-3,
    };
    // The round spans the flat's length only; a neighboring section with its
    // own profile keeps it.
    let span_tol = 1e-4;
    let within_span = |index: usize| {
        mesh.triangles[index].iter().all(|&id| {
            let value = mesh.vertices[id as usize].dot(axis);
            value >= span_lo - span_tol && value <= span_hi + span_tol
        })
    };

    // Grow the strip through narrow faces that run along the axis. The first
    // wide faces on either side are the two faces the round must meet.
    let along_axis = |index: usize| {
        let cross = mesh.cross(index);
        let length = cross.length();
        // A sliver lying in a cut plane (all verts at one axial position) has
        // a noise normal that can point anywhere; it is a cap facet, never part
        // of the strip.
        let axial = mesh.triangles[index].map(|id| mesh.vertices[id as usize].dot(axis));
        let extent = axial.iter().copied().fold(f64::NEG_INFINITY, f64::max)
            - axial.iter().copied().fold(f64::INFINITY, f64::min);
        let [a, b, c] = mesh.triangles[index].map(|id| mesh.vertices[id as usize]);
        let longest = (b - a).length().max((c - b).length()).max((a - c).length());
        length > 1e-12
            && extent > 1e-5
            && extent > 3e-3 * longest
            && (cross / length).dot(axis).abs() < 0.05
    };
    let mut strip: HashSet<usize> = flat.clone();
    let mut wide: HashSet<usize> = HashSet::new();
    let mut flank_faces: Vec<usize> = Vec::new();
    let mut stack: Vec<usize> = flat.iter().copied().collect();
    while let Some(index) = stack.pop() {
        let triangle = mesh.triangles[index];
        for edge in [(0, 1), (1, 2), (2, 0)] {
            let key = (
                triangle[edge.0].min(triangle[edge.1]),
                triangle[edge.0].max(triangle[edge.1]),
            );
            for &neighbor in edges.get(&key).into_iter().flatten() {
                if strip.contains(&neighbor) || wide.contains(&neighbor) || !along_axis(neighbor) {
                    continue;
                }
                let normal = mesh.cross(neighbor).normalize();
                let component = coplanar_component(mesh, &edges, neighbor, normal);
                let ids = unique_ids(mesh, &component);
                let width = width_of(&ids, axis.cross(normal).normalize());
                if width <= narrow_limit {
                    let component: HashSet<usize> = component
                        .into_iter()
                        .filter(|&face| within_span(face))
                        .collect();
                    if strip.len() + component.len() > 50_000 {
                        return Err(MeshEditError::UnsupportedEdit(
                            "the strip covers too much of the mesh",
                        ));
                    }
                    for face in component {
                        if strip.insert(face) {
                            stack.push(face);
                        }
                    }
                } else {
                    flank_faces.push(neighbor);
                    wide.extend(component);
                }
            }
        }
    }
    let mut flanks: Vec<(DVec3, f64)> = Vec::new();
    for &face in &flank_faces {
        let normal = mesh.cross(face).normalize();
        let offset = mesh.vertices[mesh.triangles[face][0] as usize].dot(normal);
        if !flanks
            .iter()
            .any(|(n, d)| n.dot(normal) > 0.999 && (d - offset).abs() < 0.02)
        {
            flanks.push((normal, offset));
        }
    }
    if flanks.len() != 2 {
        return Err(MeshEditError::UnsupportedEdit(
            "the strip does not sit between exactly two faces",
        ));
    }
    let (n1, d1) = flanks[0];
    let (n2, d2) = flanks[1];
    if n1.dot(n2).abs() > 0.995 {
        return Err(MeshEditError::UnsupportedEdit(
            "the faces beside the strip are parallel, so there is no corner to round",
        ));
    }
    let mut axis = n1.cross(n2).normalize();
    if axis.dot(across.cross(seed_normal)) < 0.0 {
        axis = -axis;
    }

    let strip_ids = unique_ids(mesh, &strip);
    let side: f64 = strip_ids
        .iter()
        .map(|&id| {
            let p = mesh.vertices[id as usize];
            (p.dot(n1) - d1) + (p.dot(n2) - d2)
        })
        .sum();
    // Convex corners lose material (center inside); concave corners gain it.
    let sigma = if side < 0.0 { -1.0 } else { 1.0 };
    let e1 = (n1 - axis * n1.dot(axis)).normalize();
    let e2 = axis.cross(e1);
    let radius = match radius {
        Some(radius) => radius,
        None => fitted_strip_radius(mesh, &strip, &flat, [(n1, d1), (n2, d2)], e1, e2)
            .ok_or(MeshEditError::UnsupportedEdit(NO_NEIGHBOR_ROUND))?,
    };
    if infer_only {
        return Ok(CornerOutcome::Radius(radius));
    }
    // Solve n·(p0 + u e1 + v e2) = d + σr for both faces.
    let p0 = region;
    let (a11, a12, b1) = (n1.dot(e1), n1.dot(e2), d1 + sigma * radius - n1.dot(p0));
    let (a21, a22, b2) = (n2.dot(e1), n2.dot(e2), d2 + sigma * radius - n2.dot(p0));
    let det = a11 * a22 - a12 * a21;
    if det.abs() < 1e-9 {
        return Err(MeshEditError::UnsupportedEdit(
            "the faces beside the strip do not form a corner",
        ));
    }
    let u = (b1 * a22 - a12 * b2) / det;
    let v = (a11 * b2 - a21 * b1) / det;
    let center = p0 + e1 * u + e2 * v;
    let flat_dir = |vector: DVec3| vector - axis * vector.dot(axis);
    let w1 = flat_dir(-n1 * sigma).normalize();
    let w2 = flat_dir(-n2 * sigma).normalize();
    let sweep = w1.dot(w2).clamp(-1.0, 1.0).acos();
    let k = (w2 - w1 * w1.dot(w2)).normalize();
    let theta = |point: DVec3| {
        let rel = flat_dir(point - center);
        rel.dot(k).atan2(rel.dot(w1))
    };

    let on_plane = |id: u32, normal: DVec3, offset: f64| {
        (mesh.vertices[id as usize].dot(normal) - offset).abs() < 1e-3
    };
    let mean_theta = |normal: DVec3, offset: f64| {
        let hits: Vec<f64> = strip_ids
            .iter()
            .filter(|&&id| on_plane(id, normal, offset))
            .map(|&id| theta(mesh.vertices[id as usize]))
            .collect();
        (!hits.is_empty()).then(|| hits.iter().sum::<f64>() / hits.len() as f64)
    };
    let (Some(near1), Some(near2)) = (mean_theta(n1, d1), mean_theta(n2, d2)) else {
        return Err(MeshEditError::UnsupportedEdit(
            "the strip does not meet both faces beside it",
        ));
    };
    // Facets near a tangent edge sit within tolerance of the face too, so the
    // ends are the extreme angles of the strip, ordered by which face is near.
    let (lowest, highest) =
        strip_ids
            .iter()
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), &id| {
                let value = theta(mesh.vertices[id as usize]);
                (lo.min(value), hi.max(value))
            });
    let (start, end) = if near1 <= near2 {
        (lowest, highest)
    } else {
        (highest, lowest)
    };
    if (end - start).abs() < 1e-6 {
        return Err(MeshEditError::UnsupportedEdit(
            "the strip has no width across the corner",
        ));
    }
    let profile_points = {
        let mut seen: Vec<f64> = strip_ids
            .iter()
            .map(|&id| (theta(mesh.vertices[id as usize]) - start) / (end - start))
            .collect();
        seen.sort_by(f64::total_cmp);
        seen.dedup_by(|a, b| (*a - *b).abs() < 1e-4);
        seen
    };
    if profile_points.first().is_some_and(|t| *t < -0.02)
        || profile_points.last().is_some_and(|t| *t > 1.02)
    {
        return Err(MeshEditError::UnsupportedEdit(
            "the strip does not run monotonically from one face to the other",
        ));
    }
    if profile_points.len() < 4 {
        return Err(MeshEditError::UnsupportedEdit(
            "the strip has too few facets across it to bend into a round",
        ));
    }

    // Space the strip's profile verts evenly around the round: a flat
    // contributes few verts, and mapping by angle alone would leave coarse
    // chords where it was.
    // A gap narrower than an even step keeps its own proportion instead of a
    // full step: stitch slivers left by an earlier edit put verts a hair apart,
    // and stretching those to full steps would shear the long thin facets that
    // join them until they flip.
    let last = (profile_points.len() - 1) as f64;
    let stations: Vec<f64> = {
        let mut total = 0.0;
        let mut stations = vec![0.0];
        for pair in profile_points.windows(2) {
            total += ((pair[1] - pair[0]) * last).min(1.0);
            stations.push(total);
        }
        stations.iter().map(|value| value / total).collect()
    };
    let station = |t: f64| {
        let index = profile_points.partition_point(|&p| p < t - 1e-4);
        stations[index.min(profile_points.len() - 1)]
    };
    let mut targets: HashMap<u32, DVec3> = HashMap::new();
    for &id in &strip_ids {
        let point = mesh.vertices[id as usize];
        let t = station((theta(point) - start) / (end - start));
        let angle = t * sweep;
        let along = (point - center).dot(axis);
        let target = center + axis * along + (w1 * angle.cos() + k * angle.sin()) * radius;
        if target.distance(point) > 1e-9 {
            targets.insert(id, target);
        }
    }
    if targets.is_empty() {
        return Err(MeshEditError::UnsupportedEdit(
            "the strip already is that round",
        ));
    }
    for &face in &strip {
        let [a, b, c] = mesh.triangles[face].map(|id| {
            targets
                .get(&id)
                .copied()
                .unwrap_or(mesh.vertices[id as usize])
        });
        let after = (b - a).cross(c - a);
        if after.length_squared() < 1e-20 {
            continue;
        }
        let mid = (a + b + c) / 3.0;
        let outward = flat_dir(mid - center).normalize() * -sigma;
        if after.normalize().dot(outward) < 0.2 {
            return Err(MeshEditError::UnsupportedEdit(
                "the round would fold the strip's facets",
            ));
        }
    }
    let edited = move_patch(mesh, &strip, &targets, &within_span).map_err(|error| match error {
        MeshEditError::UnsupportedEdit("the edit would tilt a face beside it") => {
            MeshEditError::UnsupportedEdit(
                "a round of that radius does not fit: a face beside the strip would tilt or fold",
            )
        }
        other => other,
    })?;
    ensure_closed(&edited).map_err(|_| {
        MeshEditError::UnsupportedEdit("rounding the corner would not leave a closed mesh")
    })?;
    if signed_volume(&edited).signum() != signed_volume(mesh).signum() {
        return Err(MeshEditError::UnsupportedEdit(
            "rounding the corner would invert the mesh",
        ));
    }
    Ok(CornerOutcome::Edited(edited))
}

pub(crate) const NO_NEIGHBOR_ROUND: &str =
    "no neighboring round to take a radius from; pass radius_mm";

/// Radius of the round the strip already carries: the strip's curved facets
/// (not on the flat or on a face beside it) satisfy `p = c + t·n` for one
/// center `c` and `t = ±radius`, with `p` the facet's profile centroid and `n`
/// its profile normal. Facet normals are exact where the verts of an earlier
/// edit's slivers are not, so the fit is on them. `None` unless at least four
/// distinct profile points and a visible turn of the normals agree within 5%
/// of one circle.
fn fitted_strip_radius(
    mesh: &Mesh,
    strip: &HashSet<usize>,
    flat: &HashSet<usize>,
    flanks: [(DVec3, f64); 2],
    e1: DVec3,
    e2: DVec3,
) -> Option<f64> {
    let flat_face = *flat.iter().next()?;
    let flat_normal = mesh.cross(flat_face).normalize();
    let flat_offset = centroid(mesh, flat_face).dot(flat_normal);
    let on = |p: DVec3, normal: DVec3, offset: f64| (p.dot(normal) - offset).abs() < 1e-3;
    // (centroid, normal, area) in the profile plane.
    let mut facets: Vec<([f64; 2], [f64; 2], f64)> = Vec::new();
    let mut verts: HashSet<u32> = HashSet::new();
    for &face in strip {
        let triangle = mesh.triangles[face];
        let corners = triangle.map(|id| mesh.vertices[id as usize]);
        let flat_like = [(flat_normal, flat_offset), flanks[0], flanks[1]]
            .iter()
            .any(|&(n, d)| corners.iter().all(|&p| on(p, n, d)));
        let cross = mesh.cross(face);
        let area = cross.length() / 2.0;
        if flat_like || area < 1e-12 {
            continue;
        }
        let normal = cross / (2.0 * area);
        let mid = (corners[0] + corners[1] + corners[2]) / 3.0;
        let profile = [normal.dot(e1), normal.dot(e2)];
        let length = profile[0].hypot(profile[1]);
        if length < 0.5 {
            continue;
        }
        facets.push((
            [mid.dot(e1), mid.dot(e2)],
            [profile[0] / length, profile[1] / length],
            area,
        ));
        verts.extend(triangle);
    }
    let mut distinct: Vec<(f64, f64)> = Vec::new();
    for &id in &verts {
        let p = mesh.vertices[id as usize];
        let point = (p.dot(e1), p.dot(e2));
        if !distinct
            .iter()
            .any(|q| (q.0 - point.0).hypot(q.1 - point.1) < 1e-4)
        {
            distinct.push(point);
        }
    }
    if distinct.len() < 4 || facets.len() < 2 {
        return None;
    }
    // Slivers carry noise normals; judge by the facets with real area.
    let mut areas: Vec<f64> = facets.iter().map(|f| f.2).collect();
    areas.sort_by(f64::total_cmp);
    let floor = 0.2 * areas[areas.len() / 2];
    facets.retain(|f| f.2 >= floor);
    // Fit, then drop the facet farthest from the fit until the rest agree to 1%: an
    // earlier edit can leave a few off-circle facets beside the round.
    while facets.len() >= 2 {
        let total: f64 = facets.iter().map(|f| f.2).sum();
        let mean = |pick: &dyn Fn(&([f64; 2], [f64; 2], f64)) -> [f64; 2]| {
            let mut sum = [0.0; 2];
            for f in &facets {
                let v = pick(f);
                sum[0] += v[0] * f.2 / total;
                sum[1] += v[1] * f.2 / total;
            }
            sum
        };
        let (mean_p, mean_n) = (mean(&|f| f.0), mean(&|f| f.1));
        let (mut dot, mut spread) = (0.0, 0.0);
        for f in &facets {
            let dp = [f.0[0] - mean_p[0], f.0[1] - mean_p[1]];
            let dn = [f.1[0] - mean_n[0], f.1[1] - mean_n[1]];
            dot += f.2 * (dp[0] * dn[0] + dp[1] * dn[1]);
            spread += f.2 * (dn[0] * dn[0] + dn[1] * dn[1]);
        }
        // The normals must turn by a visible angle, or the radius is not
        // defined (a chamfer's facets all face one way).
        if spread / total < 1e-3 {
            return None;
        }
        let t = dot / spread;
        let center = [mean_p[0] - t * mean_n[0], mean_p[1] - t * mean_n[1]];
        let radius = t.abs();
        let residual = |f: &([f64; 2], [f64; 2], f64)| {
            (f.0[0] - center[0] - t * f.1[0]).hypot(f.0[1] - center[1] - t * f.1[1])
        };
        let (worst_index, worst) = facets
            .iter()
            .enumerate()
            .map(|(index, f)| (index, residual(f)))
            .max_by(|a, b| a.1.total_cmp(&b.1))?;
        if worst < 0.01 * radius {
            let mut points: Vec<[f64; 2]> = Vec::new();
            for f in &facets {
                if !points
                    .iter()
                    .any(|q| (q[0] - f.0[0]).hypot(q[1] - f.0[1]) < 1e-4)
                {
                    points.push(f.0);
                }
            }
            return (radius.is_finite() && radius > 1e-6 && points.len() >= 4).then_some(radius);
        }
        facets.swap_remove(worst_index);
    }
    None
}

/// Cut every facet that crosses the plane `p·normal = offset` along it. The
/// shape is unchanged; facets on either side now meet at verts on the plane.
/// Verts within `snap` of the plane count as on it, so no sliver is made.
fn split_at_plane(mesh: &Mesh, normal: DVec3, offset: f64, snap: f64) -> Mesh {
    let side: Vec<i8> = mesh
        .vertices
        .iter()
        .map(|p| {
            let d = p.dot(normal) - offset;
            if d > snap {
                1
            } else if d < -snap {
                -1
            } else {
                0
            }
        })
        .collect();
    let mut vertices = mesh.vertices.clone();
    let mut cuts: HashMap<(u32, u32), u32> = HashMap::new();
    let mut triangles = Vec::with_capacity(mesh.triangles.len());
    for triangle in &mesh.triangles {
        let crosses =
            (0..3).any(|e| side[triangle[e] as usize] * side[triangle[(e + 1) % 3] as usize] < 0);
        if !crosses {
            triangles.push(*triangle);
            continue;
        }
        // Walk the triangle, inserting crossing points; remember which polygon
        // corners lie on the plane.
        let mut polygon: Vec<u32> = Vec::with_capacity(5);
        let mut on_plane: Vec<usize> = Vec::with_capacity(2);
        for e in 0..3 {
            let a = triangle[e];
            let b = triangle[(e + 1) % 3];
            if side[a as usize] == 0 {
                on_plane.push(polygon.len());
            }
            polygon.push(a);
            if side[a as usize] * side[b as usize] < 0 {
                let key = (a.min(b), a.max(b));
                let id = *cuts.entry(key).or_insert_with(|| {
                    let (p, q) = (mesh.vertices[key.0 as usize], mesh.vertices[key.1 as usize]);
                    let (dp, dq) = (p.dot(normal) - offset, q.dot(normal) - offset);
                    vertices.push(p + (q - p) * (dp / (dp - dq)));
                    vertices.len() as u32 - 1
                });
                on_plane.push(polygon.len());
                polygon.push(id);
            }
        }
        if on_plane.len() != 2 {
            triangles.push(*triangle);
            continue;
        }
        let (i, j) = (on_plane[0], on_plane[1]);
        for (from, to) in [(i, j), (j, i)] {
            let mut part = vec![polygon[from]];
            let mut k = (from + 1) % polygon.len();
            while k != to {
                part.push(polygon[k]);
                k = (k + 1) % polygon.len();
            }
            part.push(polygon[to]);
            for f in 1..part.len().saturating_sub(1) {
                triangles.push([part[0], part[f], part[f + 1]]);
            }
        }
    }
    Mesh {
        vertices,
        triangles,
    }
}

/// Direction of the longest edge on a patch's boundary.
fn longest_boundary_direction(mesh: &Mesh, patch: &HashSet<usize>) -> Option<DVec3> {
    let mut uses: HashMap<(u32, u32), usize> = HashMap::new();
    for &face in patch {
        let t = mesh.triangles[face];
        for e in 0..3 {
            let (a, b) = (t[e], t[(e + 1) % 3]);
            *uses.entry((a.min(b), a.max(b))).or_default() += 1;
        }
    }
    uses.into_iter()
        .filter(|(_, count)| *count == 1)
        .map(|((a, b), _)| mesh.vertices[b as usize] - mesh.vertices[a as usize])
        .max_by(|l, r| l.length_squared().total_cmp(&r.length_squared()))
        .filter(|d| d.length_squared() > 1e-12)
        .map(DVec3::normalize)
}

pub(crate) fn edge_map(mesh: &Mesh) -> HashMap<(u32, u32), Vec<usize>> {
    let mut edges: HashMap<(u32, u32), Vec<usize>> = HashMap::new();
    for (index, triangle) in mesh.triangles.iter().enumerate() {
        for edge in [(0, 1), (1, 2), (2, 0)] {
            let a = triangle[edge.0];
            let b = triangle[edge.1];
            edges.entry((a.min(b), a.max(b))).or_default().push(index);
        }
    }
    edges
}

/// Faces connected to `seed` across edges that share its plane.
fn coplanar_component(
    mesh: &Mesh,
    edges: &HashMap<(u32, u32), Vec<usize>>,
    seed: usize,
    normal: DVec3,
) -> HashSet<usize> {
    let offset = centroid(mesh, seed).dot(normal);
    let coplanar = |index: usize| {
        let cross = mesh.cross(index);
        let length = cross.length();
        length > 1e-12
            && (cross / length).dot(normal) > 0.9995
            && mesh.triangles[index]
                .iter()
                .all(|&id| (mesh.vertices[id as usize].dot(normal) - offset).abs() <= 0.005)
    };
    let mut patch = HashSet::new();
    let mut stack = vec![seed];
    while let Some(index) = stack.pop() {
        if !coplanar(index) || !patch.insert(index) {
            continue;
        }
        let triangle = mesh.triangles[index];
        for edge in [(0, 1), (1, 2), (2, 0)] {
            let key = (
                triangle[edge.0].min(triangle[edge.1]),
                triangle[edge.0].max(triangle[edge.1]),
            );
            for &neighbor in edges.get(&key).into_iter().flatten() {
                if !patch.contains(&neighbor) {
                    stack.push(neighbor);
                }
            }
        }
    }
    patch
}

fn unique_ids(mesh: &Mesh, faces: &HashSet<usize>) -> Vec<u32> {
    let mut ids: Vec<u32> = faces
        .iter()
        .flat_map(|&face| mesh.triangles[face])
        .collect();
    ids.sort_unstable();
    ids.dedup();
    ids
}

/// Dominant in-plane direction of a vertex set.
fn principal_in_plane(mesh: &Mesh, ids: &[u32], normal: DVec3) -> Option<DVec3> {
    if ids.len() < 3 {
        return None;
    }
    let points: Vec<DVec3> = ids
        .iter()
        .map(|&id| {
            let p = mesh.vertices[id as usize];
            p - normal * p.dot(normal)
        })
        .collect();
    let mean = points.iter().copied().sum::<DVec3>() / points.len() as f64;
    let mut cov = glam::DMat3::ZERO;
    for p in &points {
        let d = *p - mean;
        cov += glam::DMat3::from_cols(d * d.x, d * d.y, d * d.z);
    }
    // Power iteration from a direction that is not the normal.
    let mut v = DVec3::new(0.8, 0.53, 0.29);
    v -= normal * v.dot(normal);
    if v.length_squared() < 1e-6 {
        v = normal.any_orthonormal_vector();
    }
    v = v.normalize();
    for _ in 0..64 {
        let next = cov * v;
        let next = next - normal * next.dot(normal);
        if next.length_squared() < 1e-24 {
            return None;
        }
        v = next.normalize();
    }
    Some(v)
}

struct Cylinder {
    origin: DVec3,
    axis: DVec3,
    radius: f64,
}

impl Cylinder {
    fn axial(&self, point: DVec3) -> f64 {
        (point - self.origin).dot(self.axis)
    }

    fn radial(&self, point: DVec3) -> DVec3 {
        let delta = point - self.origin;
        delta - self.axis * delta.dot(self.axis)
    }

    fn on_surface(&self, point: DVec3, tolerance: f64) -> bool {
        (self.radial(point).length() - self.radius).abs() <= tolerance
    }
}

fn seed_triangle(mesh: &Mesh, region: DVec3, user_normal: DVec3) -> Option<(usize, DVec3)> {
    let mut best: Option<(usize, DVec3, f64)> = None;
    for (index, _) in mesh.triangles.iter().enumerate() {
        let cross = mesh.cross(index);
        let length = cross.length();
        if length < 1e-12 {
            continue;
        }
        let normal = cross / length;
        if normal.dot(user_normal).abs() < 0.95 {
            continue;
        }
        let gap = centroid(mesh, index).distance(region);
        if best.as_ref().is_none_or(|(_, _, current)| gap < *current) {
            best = Some((index, normal, gap));
        }
    }
    let (index, normal, gap) = best?;
    (gap <= 2.0).then_some((index, normal))
}

const FLAT_TOL: f64 = 1e-3;

/// The facets of the step the picked facet `seed` belongs to: its pad tops and
/// the risers that span down to the plane, grown across shared edges. Distance
/// from the plane or from the seed decides nothing; only the connection does.
/// `limit` is the step height plus `slack`, the tolerance heights agree within.
fn grow_step_patch(
    mesh: &Mesh,
    seed: usize,
    plane_normal: DVec3,
    distance: impl Fn(DVec3) -> f64,
    plane_tol: f64,
    limit: f64,
    slack: f64,
) -> Result<HashSet<usize>, MeshEditError> {
    let mut edge_users: HashMap<(u32, u32), Vec<usize>> = HashMap::new();
    let fans = vertex_triangles(mesh);
    for (index, triangle) in mesh.triangles.iter().enumerate() {
        for edge in [(0, 1), (1, 2), (2, 0)] {
            let a = triangle[edge.0];
            let b = triangle[edge.1];
            edge_users
                .entry((a.min(b), a.max(b)))
                .or_default()
                .push(index);
        }
    }
    let tops_out_of_band = |index: usize, max_h: f64| {
        mesh.triangles[index].iter().any(|&id| {
            if distance(mesh.vertices[id as usize]) < max_h - slack {
                return false;
            }
            fans[id as usize].iter().any(|&other| {
                mesh.triangles[other]
                    .iter()
                    .any(|&vid| distance(mesh.vertices[vid as usize]) > limit + slack)
            })
        })
    };
    let on_step = |index: usize| {
        let cross = mesh.cross(index);
        let length = cross.length();
        if length < 1e-12 {
            return false;
        }
        let face_normal = cross / length;
        let heights: Vec<f64> = mesh.triangles[index]
            .iter()
            .map(|&id| distance(mesh.vertices[id as usize]))
            .collect();
        let max_h = heights.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let min_h = heights.iter().copied().fold(f64::INFINITY, f64::min);
        if max_h <= plane_tol || min_h > limit {
            return false;
        }
        // Pad top: facing along the plane normal, sitting in the step band.
        // It is flat: a tilted facet inside the band belongs to a round that
        // runs on along the wall, not to the pad.
        if face_normal.dot(plane_normal).abs() > 0.85 {
            return max_h <= limit + slack && min_h > plane_tol && max_h - min_h <= FLAT_TOL;
        }
        // Short riser: upright face whose whole span is the local step. Reject
        // wall footers whose top edge continues into a taller face, so the
        // flood cannot walk through them into a neighboring co-height deck.
        if face_normal.dot(plane_normal).abs() < 0.35 {
            // It spans the step; a facet reaching only part of the way is a
            // round or slope beside the step, which the flood must not follow.
            return max_h <= limit
                && min_h >= -plane_tol
                && max_h - min_h <= limit + plane_tol
                && max_h - min_h >= 0.5 * (limit - slack)
                && !tops_out_of_band(index, max_h);
        }
        false
    };
    if !on_step(seed) {
        let heights: Vec<f64> = mesh.triangles[seed]
            .iter()
            .map(|&id| distance(mesh.vertices[id as usize]))
            .collect();
        let low = heights.iter().copied().fold(f64::INFINITY, f64::min);
        let high = heights.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        return Err(MeshEditError::Rejected(format!(
            "the picked face spans {low:.3} to {high:.3} mm from the reference plane and is neither a flat top nor a riser that reaches down to the plane, so no faces connect it to the plane; pick the step's top or its riser"
        )));
    }
    let mut patch = HashSet::new();
    let mut stack = vec![seed];
    while let Some(index) = stack.pop() {
        if !on_step(index) || !patch.insert(index) {
            continue;
        }
        if patch.len() > 100_000 {
            return Err(MeshEditError::UnsupportedEdit(
                "the step covers too much of the mesh",
            ));
        }
        let triangle = mesh.triangles[index];
        for edge in [(0, 1), (1, 2), (2, 0)] {
            let key = (
                triangle[edge.0].min(triangle[edge.1]),
                triangle[edge.0].max(triangle[edge.1]),
            );
            for &neighbor in edge_users.get(&key).into_iter().flatten() {
                if !patch.contains(&neighbor) {
                    stack.push(neighbor);
                }
            }
        }
    }
    if patch.is_empty() {
        return Err(MeshEditError::UnsupportedEdit(
            "region point is not on a face beside the plane",
        ));
    }
    Ok(patch)
}

fn grow_patch(mesh: &Mesh, seed: usize, normal: DVec3, plane_offset: f64) -> HashSet<usize> {
    let mut edge_users: HashMap<(u32, u32), Vec<usize>> = HashMap::new();
    for (index, triangle) in mesh.triangles.iter().enumerate() {
        for edge in [(0, 1), (1, 2), (2, 0)] {
            let a = triangle[edge.0];
            let b = triangle[edge.1];
            edge_users
                .entry((a.min(b), a.max(b)))
                .or_default()
                .push(index);
        }
    }
    let coplanar = |index: usize| {
        let cross = mesh.cross(index);
        let length = cross.length();
        if length < 1e-12 || (cross / length).dot(normal) < 0.95 {
            return false;
        }
        mesh.triangles[index]
            .iter()
            .all(|&id| (mesh.vertices[id as usize].dot(normal) - plane_offset).abs() <= 0.02)
    };
    let mut patch = HashSet::new();
    let mut stack = vec![seed];
    while let Some(index) = stack.pop() {
        if !coplanar(index) || !patch.insert(index) {
            continue;
        }
        let triangle = mesh.triangles[index];
        for edge in [(0, 1), (1, 2), (2, 0)] {
            let key = (
                triangle[edge.0].min(triangle[edge.1]),
                triangle[edge.0].max(triangle[edge.1]),
            );
            for &neighbor in edge_users.get(&key).into_iter().flatten() {
                if !patch.contains(&neighbor) {
                    stack.push(neighbor);
                }
            }
        }
    }
    patch
}

fn directed_boundary(
    mesh: &Mesh,
    patch: &HashSet<usize>,
) -> Result<HashSet<(u32, u32)>, MeshEditError> {
    let mut uses: HashMap<(u32, u32), usize> = HashMap::new();
    for &index in patch {
        let triangle = mesh.triangles[index];
        for edge in [(0, 1), (1, 2), (2, 0)] {
            let a = triangle[edge.0];
            let b = triangle[edge.1];
            *uses.entry((a.min(b), a.max(b))).or_default() += 1;
        }
    }
    let mut directed = HashSet::new();
    for &index in patch {
        let triangle = mesh.triangles[index];
        for edge in [
            (triangle[0], triangle[1]),
            (triangle[1], triangle[2]),
            (triangle[2], triangle[0]),
        ] {
            let key = (edge.0.min(edge.1), edge.0.max(edge.1));
            if uses.get(&key).copied() == Some(1) {
                directed.insert(edge);
            }
        }
    }
    if directed.len() < 3 {
        return Err(MeshEditError::UnsupportedEdit(
            "the flat patch has no closed boundary",
        ));
    }
    Ok(directed)
}

fn walk_loop(boundary: &HashSet<(u32, u32)>) -> Result<Vec<u32>, MeshEditError> {
    let mut next: HashMap<u32, u32> = HashMap::new();
    for &(from, to) in boundary {
        if next.insert(from, to).is_some() {
            return Err(MeshEditError::UnsupportedEdit(
                "the flat patch boundary is not a single loop",
            ));
        }
    }
    let start = *next.keys().next().ok_or(MeshEditError::UnsupportedEdit(
        "the flat patch has no closed boundary",
    ))?;
    let mut loop_ids = vec![start];
    let mut cursor = next[&start];
    while cursor != start {
        loop_ids.push(cursor);
        cursor = *next.get(&cursor).ok_or(MeshEditError::UnsupportedEdit(
            "the flat patch boundary is not a single loop",
        ))?;
        if loop_ids.len() > next.len() {
            return Err(MeshEditError::UnsupportedEdit(
                "the flat patch boundary is not a single loop",
            ));
        }
    }
    if loop_ids.len() != next.len() {
        return Err(MeshEditError::UnsupportedEdit(
            "the flat patch boundary is not a single loop",
        ));
    }
    Ok(loop_ids)
}

fn axial_monotonic(mesh: &Mesh, cylinder: &Cylinder, ids: &[u32]) -> bool {
    let mut previous = f64::NEG_INFINITY;
    for &id in ids {
        let axial = cylinder.axial(mesh.vertices[id as usize]);
        if axial + 1e-6 < previous {
            return false;
        }
        previous = axial;
    }
    true
}

fn fan(triangles: &mut Vec<[u32; 3]>, vertices: &[DVec3], origin: u32, column: &[u32]) {
    for row in 0..column.len().saturating_sub(1) {
        push_triangle(triangles, vertices, [origin, column[row], column[row + 1]]);
    }
}

/// Stitch two polylines that run in the same direction but may differ in count.
fn stitch_polylines(
    triangles: &mut Vec<[u32; 3]>,
    vertices: &[DVec3],
    left: &[u32],
    right: &[u32],
) {
    if left.len() < 2 || right.len() < 2 {
        return;
    }
    let mut i = 0usize;
    let mut j = 0usize;
    while i + 1 < left.len() || j + 1 < right.len() {
        let advance_left = if j + 1 >= right.len() {
            true
        } else if i + 1 >= left.len() {
            false
        } else {
            let left_span = vertices[left[i + 1] as usize].distance(vertices[left[i] as usize]);
            let right_span = vertices[right[j + 1] as usize].distance(vertices[right[j] as usize]);
            left_span <= right_span
        };
        if advance_left {
            push_triangle(triangles, vertices, [left[i], left[i + 1], right[j]]);
            i += 1;
        } else {
            push_triangle(triangles, vertices, [left[i], right[j + 1], right[j]]);
            j += 1;
        }
    }
}

fn push_quad(triangles: &mut Vec<[u32; 3]>, vertices: &[DVec3], a: u32, b: u32, c: u32, d: u32) {
    push_triangle(triangles, vertices, [a, b, c]);
    push_triangle(triangles, vertices, [a, c, d]);
}

fn push_triangle(triangles: &mut Vec<[u32; 3]>, vertices: &[DVec3], triangle: [u32; 3]) {
    if triangle[0] == triangle[1] || triangle[1] == triangle[2] || triangle[0] == triangle[2] {
        return;
    }
    let [a, b, c] = triangle.map(|id| vertices[id as usize]);
    if (b - a).cross(c - a).length_squared() > 1e-16 {
        triangles.push(triangle);
    }
}

fn orient_new(
    triangles: &mut [[u32; 3]],
    kept: usize,
    boundary: &HashSet<(u32, u32)>,
) -> Result<(), MeshEditError> {
    let mut locked = vec![false; triangles.len()];
    for index in kept..triangles.len() {
        if align_to_boundary(&mut triangles[index], boundary) {
            locked[index] = true;
        }
    }
    for _ in 0..triangles.len() {
        let mut owner: HashMap<(u32, u32), usize> = HashMap::new();
        let mut flip = None;
        for index in kept..triangles.len() {
            let triangle = triangles[index];
            for edge in [
                (triangle[0], triangle[1]),
                (triangle[1], triangle[2]),
                (triangle[2], triangle[0]),
            ] {
                if let Some(&other) = owner.get(&edge) {
                    match (locked[index], locked[other]) {
                        (true, true) => {
                            return Err(MeshEditError::UnsupportedEdit(
                                "continuing the round would not leave a closed mesh",
                            ));
                        }
                        (false, _) => flip = Some(index),
                        (true, false) => flip = Some(other),
                    }
                    break;
                }
                owner.insert(edge, index);
            }
            if flip.is_some() {
                break;
            }
        }
        let Some(index) = flip else {
            return Ok(());
        };
        triangles[index].swap(1, 2);
        locked[index] = true;
    }
    Err(MeshEditError::UnsupportedEdit(
        "continuing the round would not leave a closed mesh",
    ))
}

fn align_to_boundary(triangle: &mut [u32; 3], boundary: &HashSet<(u32, u32)>) -> bool {
    let forward = [
        (triangle[0], triangle[1]),
        (triangle[1], triangle[2]),
        (triangle[2], triangle[0]),
    ];
    let reverse = [
        (triangle[1], triangle[0]),
        (triangle[2], triangle[1]),
        (triangle[0], triangle[2]),
    ];
    let good = forward.iter().any(|edge| boundary.contains(edge));
    let bad = reverse.iter().any(|edge| boundary.contains(edge));
    if bad && !good {
        triangle.swap(1, 2);
        true
    } else {
        good
    }
}

fn centroid(mesh: &Mesh, index: usize) -> DVec3 {
    let [a, b, c] = mesh.triangles[index].map(|id| mesh.vertices[id as usize]);
    (a + b + c) / 3.0
}

pub(crate) fn vertex_triangles(mesh: &Mesh) -> Vec<Vec<usize>> {
    let mut fans = vec![Vec::new(); mesh.vertices.len()];
    for (index, triangle) in mesh.triangles.iter().enumerate() {
        for &id in triangle {
            fans[id as usize].push(index);
        }
    }
    fans
}

fn vertex_neighbors(mesh: &Mesh) -> Vec<Vec<u32>> {
    let mut neighbors = vec![Vec::new(); mesh.vertices.len()];
    for triangle in &mesh.triangles {
        for edge in [(0, 1), (1, 2), (2, 0)] {
            let a = triangle[edge.0];
            let b = triangle[edge.1];
            neighbors[a as usize].push(b);
            neighbors[b as usize].push(a);
        }
    }
    neighbors
}

fn compact(mesh: Mesh) -> Mesh {
    let mut remap = vec![u32::MAX; mesh.vertices.len()];
    let mut vertices = Vec::new();
    let mut triangles = Vec::with_capacity(mesh.triangles.len());
    for triangle in mesh.triangles {
        let mut mapped = [0; 3];
        for (slot, id) in triangle.into_iter().enumerate() {
            let index = id as usize;
            if remap[index] == u32::MAX {
                remap[index] = vertices.len() as u32;
                vertices.push(mesh.vertices[index]);
            }
            mapped[slot] = remap[index];
        }
        triangles.push(mapped);
    }
    Mesh {
        vertices,
        triangles,
    }
}

fn signed_volume(mesh: &Mesh) -> f64 {
    mesh.triangles
        .iter()
        .map(|triangle| {
            let [a, b, c] = triangle.map(|id| mesh.vertices[id as usize]);
            a.dot(b.cross(c))
        })
        .sum()
}

/// Pairs of triangles folded over each other: edge-adjacent faces whose
/// normals are opposite (a 180 degree dihedral), or coplanar faces with
/// opposite normals whose interiors overlap (a zero-volume double layer).
pub(crate) fn find_folds(mesh: &Mesh) -> Vec<(usize, usize)> {
    let normals: Vec<DVec3> = (0..mesh.triangles.len())
        .map(|index| mesh.cross(index).normalize_or_zero())
        .collect();
    let mut folds: Vec<(usize, usize)> = Vec::new();
    for users in edge_map(mesh).values() {
        for (i, &a) in users.iter().enumerate() {
            for &b in &users[i + 1..] {
                if normals[a] != DVec3::ZERO
                    && normals[b] != DVec3::ZERO
                    && normals[a].dot(normals[b]) < -0.999
                {
                    folds.push((a.min(b), a.max(b)));
                }
            }
        }
    }

    // Bucket by plane: a canonical normal (first non-zero component positive)
    // quantized to 1e-3 and the plane offset quantized to 1e-3.
    let mut planes: HashMap<(i64, i64, i64), Vec<(i64, usize)>> = HashMap::new();
    for (index, normal) in normals.iter().enumerate() {
        if *normal == DVec3::ZERO {
            continue;
        }
        let flip = [normal.x, normal.y, normal.z]
            .into_iter()
            .find(|c| c.abs() > 1e-6)
            .is_some_and(|c| c < 0.0);
        let canon = if flip { -*normal } else { *normal };
        let key = (
            (canon.x * 1000.0).round() as i64,
            (canon.y * 1000.0).round() as i64,
            (canon.z * 1000.0).round() as i64,
        );
        let offset = mesh.vertices[mesh.triangles[index][0] as usize].dot(canon);
        planes
            .entry(key)
            .or_default()
            .push(((offset * 1000.0).round() as i64, index));
    }
    for members in planes.values() {
        let mut members = members.clone();
        members.sort_unstable();
        for (i, &(offset_a, a)) in members.iter().enumerate() {
            for &(offset_b, b) in &members[i + 1..] {
                if offset_b - offset_a > 1 {
                    break;
                }
                if normals[a].dot(normals[b]) < -0.999 && triangles_overlap(mesh, &normals, a, b) {
                    folds.push((a.min(b), a.max(b)));
                }
            }
        }
    }
    folds.sort_unstable();
    folds.dedup();
    folds
}

/// Folds in `after` that `before` did not already have, identified by the
/// corner positions of both triangles (an input may carry its own folds).
pub(crate) fn new_folds(before: &Mesh, after: &Mesh) -> Vec<(usize, usize)> {
    let key = |mesh: &Mesh, (a, b): (usize, usize)| {
        let one = |index: usize| {
            let mut corners = mesh.triangles[index].map(|id| {
                mesh.vertices[id as usize]
                    .as_vec3()
                    .to_array()
                    .map(f32::to_bits)
            });
            corners.sort_unstable();
            corners
        };
        let mut pair = [one(a), one(b)];
        pair.sort_unstable();
        pair
    };
    let known: HashSet<[[[u32; 3]; 3]; 2]> = find_folds(before)
        .into_iter()
        .map(|fold| key(before, fold))
        .collect();
    find_folds(after)
        .into_iter()
        .filter(|&fold| !known.contains(&key(after, fold)))
        .collect()
}

/// A triangle's identity for fold bookkeeping: its corner positions as f32
/// bits, in sorted order.
pub(crate) fn triangle_key(triangle: &[[f32; 3]; 3]) -> [[u32; 3]; 3] {
    let mut corners = triangle.map(|p| p.map(|c| if c == 0.0 { 0 } else { c.to_bits() }));
    corners.sort_unstable();
    corners
}

/// The keys ([`triangle_key`]) of every triangle of an STL soup that takes
/// part in a fold.
pub(crate) fn fold_triangle_keys(soup: &[[[f32; 3]; 3]]) -> HashSet<[[u32; 3]; 3]> {
    let mesh = Mesh::from_soup(soup);
    find_folds(&mesh)
        .into_iter()
        .flat_map(|(a, b)| [a, b])
        .map(|index| {
            triangle_key(
                &mesh.triangles[index].map(|id| mesh.vertices[id as usize].as_vec3().to_array()),
            )
        })
        .collect()
}

/// Remove every fold from `mesh` and return the repaired mesh with the number
/// of folds (pairs of triangles) that were removed.
///
/// Each plane's folded triangles are grouped, and the group is laid out again
/// over its net coverage: where one layer faces one way and another faces the
/// other way they cancel, and what is left is triangulated over the outline
/// that remains. No vertex leaves its plane. The result is closed and free of
/// collapsed facets, or the repair is rejected.
pub(crate) fn repair_folds(mesh: &Mesh) -> Result<(Mesh, usize), MeshEditError> {
    ensure_closed(mesh)?;
    let first = find_folds(mesh);
    if first.is_empty() {
        return Ok((mesh.clone(), 0));
    }
    let mut current = mesh.clone();
    let mut folds = first.clone();
    for _ in 0..6 {
        let next = relayout_folds(&current, &folds)?;
        ensure_closed(&next)?;
        current = next;
        folds = find_folds(&current);
        if folds.is_empty() {
            return Ok((current, first.len()));
        }
    }
    Err(MeshEditError::UnsupportedEdit(
        "some folded faces could not be repaired",
    ))
}

/// One pass of [`repair_folds`]: lay out each group of folded triangles again.
fn relayout_folds(mesh: &Mesh, folds: &[(usize, usize)]) -> Result<Mesh, MeshEditError> {
    // Group triangles: fold partners belong together, and so do groups in one
    // plane that share a vert (their layouts would otherwise fight over the
    // faces beside them).
    let mut members: Vec<usize> = folds.iter().flat_map(|&(a, b)| [a, b]).collect();
    members.sort_unstable();
    members.dedup();
    let slot: HashMap<usize, usize> = members.iter().enumerate().map(|(i, &t)| (t, i)).collect();
    let mut parent: Vec<usize> = (0..members.len()).collect();
    fn find(parent: &mut [usize], mut x: usize) -> usize {
        while parent[x] != x {
            parent[x] = parent[parent[x]];
            x = parent[x];
        }
        x
    }
    let normals: Vec<DVec3> = members
        .iter()
        .map(|&t| mesh.cross(t).normalize_or_zero())
        .collect();
    let union = |parent: &mut Vec<usize>, a: usize, b: usize| {
        let (ra, rb) = (find(parent, a), find(parent, b));
        if ra != rb {
            parent[ra.max(rb)] = ra.min(rb);
        }
    };
    for &(a, b) in folds {
        union(&mut parent, slot[&a], slot[&b]);
    }
    let mut at_vertex: HashMap<u32, Vec<usize>> = HashMap::new();
    for (i, &t) in members.iter().enumerate() {
        for &id in &mesh.triangles[t] {
            at_vertex.entry(id).or_default().push(i);
        }
    }
    for users in at_vertex.values() {
        for pair in users.windows(2) {
            if normals[pair[0]].dot(normals[pair[1]]).abs() > 0.9995 {
                union(&mut parent, pair[0], pair[1]);
            }
        }
    }
    let mut groups: HashMap<usize, HashSet<usize>> = HashMap::new();
    for (i, &t) in members.iter().enumerate() {
        let root = find(&mut parent, i);
        groups.entry(root).or_default().insert(t);
    }
    let mut jobs: Vec<(HashSet<usize>, DVec3)> = groups
        .into_values()
        .map(|group| {
            let seed = *group.iter().min().expect("a group has a triangle");
            let normal = mesh.cross(seed).normalize_or_zero();
            (group, normal)
        })
        .filter(|(_, normal)| *normal != DVec3::ZERO)
        .collect();
    jobs.sort_by_key(|(group, _)| *group.iter().min().expect("a group has a triangle"));

    let edges = edge_map(mesh);
    let mut out = mesh.clone();
    let mut reference: HashMap<usize, DVec3> = HashMap::new();
    let mut done: HashSet<usize> = HashSet::new();
    let refilled = relayout_components(
        mesh,
        &jobs,
        &HashSet::new(),
        &HashMap::new(),
        &edges,
        &mut out,
        &mut reference,
        &mut done,
        true,
    );
    if refilled.relaid == 0 {
        return Err(MeshEditError::UnsupportedEdit(
            "the folded faces could not be laid out again",
        ));
    }
    // Verts of the rewritten groups that land on each other are welded, and
    // the facets the cancellation collapsed are removed.
    let mut candidates: HashSet<u32> = HashSet::new();
    for (group, _) in &jobs {
        for &t in group {
            candidates.extend(mesh.triangles[t]);
        }
    }
    candidates.extend(mesh.vertices.len() as u32..out.vertices.len() as u32);
    repair_collapsed_with(out.vertices, out.triangles, &candidates, WELD, true)
}

/// Whether two coplanar triangles share interior area (touching does not count).
fn triangles_overlap(mesh: &Mesh, normals: &[DVec3], a: usize, b: usize) -> bool {
    let u = normals[a].any_orthonormal_vector();
    let v = normals[a].cross(u);
    let flat = |index: usize| {
        mesh.triangles[index].map(|id| {
            let p = mesh.vertices[id as usize];
            (p.dot(u), p.dot(v))
        })
    };
    let (ta, tb) = (flat(a), flat(b));
    for tri in [&ta, &tb] {
        for e in 0..3 {
            let (p, q) = (tri[e], tri[(e + 1) % 3]);
            let (dx, dy) = (q.0 - p.0, q.1 - p.1);
            let length = (dx * dx + dy * dy).sqrt();
            if length < 1e-12 {
                continue;
            }
            let axis = (-dy / length, dx / length);
            let range = |t: &[(f64, f64); 3]| {
                t.iter()
                    .map(|c| c.0 * axis.0 + c.1 * axis.1)
                    .fold((f64::MAX, f64::MIN), |(lo, hi), x| (lo.min(x), hi.max(x)))
            };
            let (a_lo, a_hi) = range(&ta);
            let (b_lo, b_hi) = range(&tb);
            if a_hi.min(b_hi) - a_lo.max(b_lo) <= 1e-6 {
                return false;
            }
        }
    }
    true
}

pub(crate) fn ensure_closed(mesh: &Mesh) -> Result<(), MeshEditError> {
    if mesh.vertices.is_empty() || mesh.triangles.is_empty() {
        return Err(MeshEditError::InvalidMesh);
    }
    let mut uses: HashMap<(u32, u32), i32> = HashMap::new();
    for triangle in &mesh.triangles {
        if triangle
            .iter()
            .any(|&id| id as usize >= mesh.vertices.len())
        {
            return Err(MeshEditError::InvalidMesh);
        }
        for edge in [
            (triangle[0], triangle[1]),
            (triangle[1], triangle[2]),
            (triangle[2], triangle[0]),
        ] {
            let key = (edge.0.min(edge.1), edge.0.max(edge.1));
            let sign = if edge.0 < edge.1 { 1 } else { -1 };
            *uses.entry(key).or_default() += sign;
        }
    }
    // Each undirected edge is stored once. Opposite windings contribute +1 and
    // -1, so a manifold edge sums to 0. A count of ±2 means the edge was used
    // twice in the same direction.
    if uses.values().any(|count| *count != 0) {
        return Err(MeshEditError::InvalidTopology);
    }
    let mut undirected: HashMap<(u32, u32), usize> = HashMap::new();
    for triangle in &mesh.triangles {
        for edge in [(0, 1), (1, 2), (2, 0)] {
            let a = triangle[edge.0];
            let b = triangle[edge.1];
            *undirected.entry((a.min(b), a.max(b))).or_default() += 1;
        }
    }
    if undirected.values().any(|count| *count != 2) || signed_volume(mesh).abs() < 1e-8 {
        return Err(MeshEditError::InvalidTopology);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    thread_local! {
        /// Also check meshes past the small-input cutoff against the reference.
        pub(super) static COMPARE_REFERENCE: std::cell::Cell<bool> =
            const { std::cell::Cell::new(false) };
    }

    /// The original algorithm, which rebuilds every index over all facets on
    /// each pass. `repair_collapsed_with` must return exactly what it returns.
    pub(super) fn repair_collapsed_reference(
        vertices: Vec<DVec3>,
        triangles: Vec<[u32; 3]>,
        candidates: &HashSet<u32>,
        weld: f64,
        lenient: bool,
    ) -> Result<Mesh, MeshEditError> {
        let cell = |point: DVec3| {
            (
                (point.x / weld).floor() as i64,
                (point.y / weld).floor() as i64,
                (point.z / weld).floor() as i64,
            )
        };
        let mut remap: Vec<u32> = (0..vertices.len() as u32).collect();
        let mut grid: HashMap<(i64, i64, i64), Vec<u32>> = HashMap::new();
        let mut used = vec![false; vertices.len()];
        for triangle in &triangles {
            for &id in triangle {
                used[id as usize] = true;
            }
        }
        for (index, point) in vertices.iter().enumerate() {
            if used[index] && !candidates.contains(&(index as u32)) {
                grid.entry(cell(*point)).or_default().push(index as u32);
            }
        }
        let mut ordered: Vec<u32> = candidates.iter().copied().collect();
        ordered.sort_unstable();
        for id in ordered {
            if !used[id as usize] {
                continue;
            }
            let point = vertices[id as usize];
            let (cx, cy, cz) = cell(point);
            let mut best: Option<(u32, f64)> = None;
            for dx in -1..=1 {
                for dy in -1..=1 {
                    for dz in -1..=1 {
                        for &other in grid.get(&(cx + dx, cy + dy, cz + dz)).into_iter().flatten() {
                            let gap = point.distance(vertices[other as usize]);
                            if gap <= weld && best.is_none_or(|(_, current)| gap < current) {
                                best = Some((other, gap));
                            }
                        }
                    }
                }
            }
            match best {
                Some((other, _)) => remap[id as usize] = other,
                None => grid.entry(cell(point)).or_default().push(id),
            }
        }
        let mut touched = vec![false; vertices.len()];
        for &id in candidates {
            touched[id as usize] = true;
            touched[remap[id as usize] as usize] = true;
        }
        let mut out: Vec<[u32; 3]> = triangles
            .iter()
            .map(|triangle| triangle.map(|id| remap[id as usize]))
            .filter(|t| t[0] != t[1] && t[1] != t[2] && t[0] != t[2])
            .collect();
        let collinear = |vertices: &[DVec3], t: &[u32; 3]| -> Option<usize> {
            let p = t.map(|id| vertices[id as usize]);
            let lengths = [
                p[1].distance_squared(p[2]),
                p[2].distance_squared(p[0]),
                p[0].distance_squared(p[1]),
            ];
            let apex = (0..3)
                .max_by(|&a, &b| lengths[a].total_cmp(&lengths[b]))
                .unwrap();
            let base = lengths[apex].sqrt();
            if base < 1e-12 {
                return Some(apex);
            }
            let area2 = (p[1] - p[0]).cross(p[2] - p[0]).length();
            (area2 / base <= weld * 0.1).then_some(apex)
        };
        for _ in 0..256 {
            let mut seen: HashMap<[u32; 3], Vec<usize>> = HashMap::new();
            for (index, t) in out.iter().enumerate() {
                let mut key = *t;
                key.sort_unstable();
                seen.entry(key).or_default().push(index);
            }
            let mut drop = HashSet::new();
            for group in seen.values() {
                let mut open: Vec<usize> = group.clone();
                while let Some(first) = open.pop() {
                    let reversed = |a: &[u32; 3], b: &[u32; 3]| {
                        (0..3).any(|r| {
                            a[0] == b[r] && a[1] == b[(r + 2) % 3] && a[2] == b[(r + 1) % 3]
                        })
                    };
                    if let Some(pos) = open.iter().position(|&o| reversed(&out[first], &out[o])) {
                        drop.insert(first);
                        drop.insert(open.remove(pos));
                    }
                }
            }
            let mut directed: HashMap<(u32, u32), usize> = HashMap::new();
            for (index, t) in out.iter().enumerate() {
                if drop.contains(&index) {
                    continue;
                }
                for e in 0..3 {
                    directed.insert((t[e], t[(e + 1) % 3]), index);
                }
            }
            let mut added = Vec::new();
            let mut changed = !drop.is_empty();
            for index in 0..out.len() {
                if drop.contains(&index) {
                    continue;
                }
                let t = out[index];
                if !t.iter().any(|&id| touched[id as usize]) {
                    continue;
                }
                let Some(apex) = collinear(&vertices, &t) else {
                    continue;
                };
                let c = t[apex];
                let a = t[(apex + 1) % 3];
                let b = t[(apex + 2) % 3];
                let Some(&neighbor) = directed.get(&(b, a)) else {
                    continue;
                };
                if drop.contains(&neighbor) || neighbor == index {
                    continue;
                }
                let n = out[neighbor];
                let r = (0..3).find(|&r| n[r] == b && n[(r + 1) % 3] == a).unwrap();
                let d = n[(r + 2) % 3];
                if d == c {
                    drop.insert(index);
                    drop.insert(neighbor);
                    changed = true;
                    continue;
                }
                drop.insert(index);
                drop.insert(neighbor);
                added.push([b, c, d]);
                added.push([c, a, d]);
                changed = true;
            }
            if !changed {
                break;
            }
            let mut next: Vec<[u32; 3]> = out
                .iter()
                .enumerate()
                .filter(|(index, _)| !drop.contains(index))
                .map(|(_, t)| *t)
                .collect();
            next.extend(added);
            out = next
                .into_iter()
                .filter(|t| t[0] != t[1] && t[1] != t[2] && t[0] != t[2])
                .collect();
        }
        let left = |t: &[u32; 3]| {
            if !t.iter().any(|&id| touched[id as usize]) {
                return false;
            }
            if lenient {
                let [a, b, c] = t.map(|id| vertices[id as usize].as_vec3());
                (b - a).cross(c - a).length_squared() == 0.0
            } else {
                collinear(&vertices, t).is_some()
            }
        };
        if out.iter().any(|t| left(t)) {
            return Err(MeshEditError::UnsupportedEdit(
                "the edit leaves collapsed facets the mesh cannot absorb",
            ));
        }
        Ok(compact(Mesh {
            vertices,
            triangles: out,
        }))
    }

    /// The edit must survive the f32 STL encoding without a zero-area facet;
    /// stage_mesh_edit rejects any.
    fn assert_stl_safe(mesh: &Mesh) {
        for triangle in &mesh.triangles {
            let [a, b, c] = triangle.map(|id| mesh.vertices[id as usize].as_vec3());
            assert!(
                (b - a).cross(c - a).length_squared() > 0.0,
                "zero-area facet after f32 rounding: {a:?} {b:?} {c:?}"
            );
        }
    }

    /// No two edge-adjacent triangles may lie in one plane facing opposite
    /// ways, and no two coplanar opposite-facing triangles may overlap.
    fn assert_no_folds(before: &Mesh, mesh: &Mesh) {
        let folds = new_folds(before, mesh);
        assert!(
            folds.is_empty(),
            "{} folded triangles: {:?}",
            folds.len(),
            &folds[..folds.len().min(6)]
        );
    }

    /// Edits of the user's real parts either succeed without a fold or are
    /// rejected for folding; any other failure is a bug. `None` means the
    /// edit was rejected for folding, so the caller has nothing to inspect.
    fn fold_free_or_rejected(
        before: &Mesh,
        result: Result<Mesh, MeshEditError>,
        what: &str,
    ) -> Option<Mesh> {
        match result {
            Ok(edited) => {
                assert_no_folds(before, &edited);
                Some(edited)
            }
            Err(MeshEditError::UnsupportedEdit("the edit would fold a face over itself")) => {
                eprintln!("{what}: rejected because the edit would fold a face");
                None
            }
            // The drop reports the same refusal with the distance it measured.
            Err(MeshEditError::Rejected(message))
                if message.ends_with("the edit would fold a face over itself") =>
            {
                eprintln!("{what}: rejected because the edit would fold a face ({message})");
                None
            }
            Err(error) => panic!("{what}: {error:?}"),
        }
    }

    #[test]
    fn find_folds_flags_a_double_layer() {
        let mut mesh = Mesh {
            vertices: vec![
                DVec3::new(0.0, 0.0, 0.0),
                DVec3::new(1.0, 0.0, 0.0),
                DVec3::new(0.0, 1.0, 0.0),
                DVec3::new(1.0, 1.0, 0.0),
            ],
            triangles: vec![[0, 1, 2], [1, 3, 2]],
        };
        assert!(find_folds(&mesh).is_empty());
        mesh.triangles[1] = [1, 2, 3];
        assert!(!find_folds(&mesh).is_empty());
    }

    fn dump_stl(mesh: &Mesh, name: &str) {
        let Ok(dir) = std::env::var("CADPAD_DUMP_DIR") else {
            return;
        };
        let mut bytes = vec![0u8; 80];
        bytes.extend((mesh.triangles.len() as u32).to_le_bytes());
        for triangle in &mesh.triangles {
            bytes.extend([0u8; 12]);
            for id in triangle {
                for c in mesh.vertices[*id as usize].to_array() {
                    bytes.extend((c as f32).to_le_bytes());
                }
            }
            bytes.extend([0u8; 2]);
        }
        std::fs::write(format!("{dir}/{name}.stl"), bytes).unwrap();
    }

    fn extrude(profile: &[[f64; 2]], y0: f64, y1: f64) -> Mesh {
        let count = profile.len();
        let mut vertices = Vec::new();
        for y in [y0, y1] {
            for point in profile {
                vertices.push(DVec3::new(point[0], y, point[1]));
            }
        }
        let mut triangles = Vec::new();
        for index in 0..count {
            let next = (index + 1) % count;
            let a = index as u32;
            let b = next as u32;
            let c = (count + next) as u32;
            let d = (count + index) as u32;
            triangles.push([a, b, c]);
            triangles.push([a, c, d]);
        }
        // Ear-clip the caps so a non-convex profile has no overlapping fan.
        let ccw = (0..count)
            .map(|i| {
                let (a, b) = (profile[i], profile[(i + 1) % count]);
                a[0] * b[1] - b[0] * a[1]
            })
            .sum::<f64>()
            > 0.0;
        let order: Vec<usize> = if ccw {
            (0..count).collect()
        } else {
            (0..count).rev().collect()
        };
        let points: Vec<(f64, f64)> = order
            .iter()
            .map(|&i| (profile[i][0], profile[i][1]))
            .collect();
        for ear in ear_clip(&points).expect("test profile must be simple") {
            let [i, j, k] = ear.map(|e| order[e] as u32);
            let ear = if ccw { [i, j, k] } else { [k, j, i] };
            triangles.push([ear[0], ear[2], ear[1]]);
            triangles.push(ear.map(|id| id + count as u32));
        }
        let mut mesh = Mesh {
            vertices,
            triangles,
        };
        if signed_volume(&mesh) < 0.0 {
            for triangle in &mut mesh.triangles {
                triangle.swap(1, 2);
            }
        }
        mesh
    }

    fn shelf() -> (Mesh, [f64; 3]) {
        let junction_x = 1.2 - (1.0_f64 - 0.7 * 0.7).sqrt();
        let junction = DVec3::new(junction_x, 0.0, 0.3);
        let center = DVec3::new(1.2, 0.0, 1.0);
        let bottom = DVec3::new(1.2, 0.0, 0.0);
        let mid = {
            let left = (junction - center).normalize();
            let down = (bottom - center).normalize();
            center + (left + down).normalize()
        };
        let profile = [
            [0.0, 0.3],
            [junction_x, 0.3],
            [mid.x, mid.z],
            [1.2, 0.0],
            [2.5, 0.0],
            [2.5, 2.0],
            [0.0, 2.0],
        ];
        let mesh = extrude(&profile, 0.0, 2.0);
        let region = [(0.0 + junction_x) / 2.0, 1.0, 0.3];
        (mesh, region)
    }

    #[test]
    fn continuing_the_round_removes_the_flat_and_stays_closed() {
        let (mesh, region) = shelf();
        ensure_closed(&mesh).unwrap();
        let edited = continue_cylinder(
            &mesh,
            [1.2, 0.0, 1.0],
            [0.0, 1.0, 0.0],
            1.0,
            region,
            [0.0, 0.0, 1.0],
        )
        .unwrap();
        ensure_closed(&edited).unwrap();
        assert!(signed_volume(&mesh) > 0.0 && signed_volume(&edited) > 0.0);
        assert!(
            edited
                .vertices
                .iter()
                .all(|point| point.x > 0.05 || point.z > 0.45 || point.z > 1.5),
            "the wall bottom of the flat shelf should lift onto the round"
        );
        // The round at x=1.2 stops 0.2 mm short of the wall, so the corner is
        // rounded with the same radius, tangent to the wall and the floor.
        let center = DVec3::new(1.0, 0.0, 1.0);
        let axis = DVec3::Y;
        assert!(
            edited.vertices.iter().any(|point| {
                let delta = *point - center;
                let radial = delta - axis * delta.dot(axis);
                (radial.length() - 1.0).abs() < 0.02 && point.z > 0.35 && point.z < 0.95
            }),
            "the corner should carry a round of the same radius"
        );
    }

    #[test]
    fn a_box_has_no_round_to_continue() {
        let mesh = extrude(&[[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]], 0.0, 1.0);
        let error = continue_cylinder(
            &mesh,
            [0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            1.0,
            [0.5, 0.5, 0.0],
            [0.0, 0.0, -1.0],
        )
        .unwrap_err();
        assert!(matches!(error, MeshEditError::UnsupportedEdit(_)));
    }

    fn stepped() -> Mesh {
        extrude(
            &[
                [0.0, 0.0],
                [2.0, 0.0],
                [2.0, 1.0],
                [1.0, 1.0],
                [1.0, 1.2],
                [0.0, 1.2],
            ],
            0.0,
            2.0,
        )
    }

    #[test]
    fn dropping_a_step_lands_on_the_plane_and_removes_the_riser() {
        let mesh = stepped();
        ensure_closed(&mesh).unwrap();
        let edited =
            drop_to_plane(&mesh, [1.5, 1.0, 1.0], [0.0, 0.0, 1.0], [1.0, 1.0, 1.1]).unwrap();
        ensure_closed(&edited).unwrap();
        assert_stl_safe(&edited);
        assert!(
            edited.vertices.iter().all(|point| point.z <= 1.001),
            "the pad should sit on the plane at z=1"
        );
        assert!(
            edited
                .vertices
                .iter()
                .any(|point| (point.z - 1.0).abs() < 1e-6)
        );
        assert!(signed_volume(&edited) < signed_volume(&mesh));
    }

    /// A deck at z=1 (times `scale`) with a pad `rise` above it on the left.
    fn pad_on_deck(scale: f64, rise: f64) -> Mesh {
        let s = |x: f64| x * scale;
        extrude(
            &[
                [s(0.0), s(0.0)],
                [s(20.0), s(0.0)],
                [s(20.0), s(1.0)],
                [s(10.0), s(1.0)],
                [s(10.0), s(1.0 + rise)],
                [s(0.0), s(1.0 + rise)],
            ],
            0.0,
            s(10.0),
        )
    }

    #[test]
    fn a_tall_step_drops_onto_the_plane_at_any_scale() {
        for scale in [0.1, 1.0, 10.0] {
            let mesh = pad_on_deck(scale, 15.0);
            let edited = drop_to_plane(
                &mesh,
                [15.0 * scale, 5.0 * scale, scale],
                [0.0, 0.0, 1.0],
                [5.0 * scale, 5.0 * scale, 16.0 * scale],
            )
            .unwrap_or_else(|error| panic!("scale {scale}: {error:?}"));
            ensure_closed(&edited).unwrap();
            assert_stl_safe(&edited);
            assert!(
                edited.vertices.iter().all(|p| p.z <= scale * 1.001),
                "scale {scale}: the pad should sit on the plane"
            );
            assert!(signed_volume(&edited) < signed_volume(&mesh));
        }
    }

    #[test]
    fn a_step_picked_by_its_riser_drops_the_same_distance() {
        let mesh = pad_on_deck(1.0, 12.0);
        let edited = drop_to_plane(&mesh, [15.0, 5.0, 1.0], [0.0, 0.0, 1.0], [10.0, 5.0, 7.0])
            .expect("a 12 mm step beside its riser should drop");
        ensure_closed(&edited).unwrap();
        assert!(edited.vertices.iter().all(|p| p.z <= 1.001));
    }

    #[test]
    fn a_drop_past_the_features_base_is_refused_by_the_result_checks() {
        // The plane lies 5 mm under the deck, so the pad would have to pass
        // through the deck beside it: refused for what it would do, with the
        // distance measured, not for how far it is.
        let mesh = pad_on_deck(1.0, 15.0);
        let error = drop_to_plane(&mesh, [15.0, 5.0, -5.0], [0.0, 0.0, 1.0], [5.0, 5.0, 16.0])
            .unwrap_err();
        let MeshEditError::Rejected(message) = error else {
            panic!("expected a refusal with a measured reason, got {error:?}");
        };
        assert!(message.contains("21.000 mm"), "{message}");
        assert!(
            message.contains("fold")
                || message.contains("through the surface")
                || message.contains("flip"),
            "{message}"
        );
    }

    #[test]
    fn dropping_a_pad_leaves_an_unconnected_feature_near_the_plane_alone() {
        // A 0.5 mm rib stands on the deck within the pad's own drop distance
        // but is joined to it only through the flat deck, not through any face
        // that stretches to the plane.
        let mesh = extrude(
            &[
                [0.0, 0.0],
                [40.0, 0.0],
                [40.0, 1.0],
                [22.0, 1.0],
                [22.0, 1.5],
                [20.0, 1.5],
                [20.0, 1.0],
                [10.0, 1.0],
                [10.0, 3.0],
                [0.0, 3.0],
            ],
            0.0,
            10.0,
        );
        ensure_closed(&mesh).unwrap();
        let edited = drop_to_plane(&mesh, [30.0, 5.0, 1.0], [0.0, 0.0, 1.0], [5.0, 5.0, 3.0])
            .expect("the pad should drop");
        ensure_closed(&edited).unwrap();
        assert!(
            edited
                .vertices
                .iter()
                .filter(|p| p.x < 9.99)
                .all(|p| p.z <= 1.001),
            "the pad sits on the plane"
        );
        let rib_top = |mesh: &Mesh| {
            mesh.vertices
                .iter()
                .filter(|p| (p.z - 1.5).abs() < 1e-9 && p.x > 19.9 && p.x < 22.1)
                .count()
        };
        assert_eq!(rib_top(&mesh), 4);
        assert_eq!(rib_top(&edited), 4, "the rib was flattened");
    }

    #[test]
    fn an_already_flush_face_is_unsupported() {
        let mesh = extrude(&[[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]], 0.0, 1.0);
        let error =
            drop_to_plane(&mesh, [0.5, 0.5, 1.0], [0.0, 0.0, 1.0], [0.5, 0.5, 1.0]).unwrap_err();
        assert_eq!(
            error,
            MeshEditError::Rejected(
                "the selected surface is already on the reference plane (within 0.0001 mm) near the picked face"
                    .into()
            )
        );
    }

    /// Pad at z=37 against a tall wall at x=7 that also meets the deck at z=36.8.
    /// Matches the comb-carriage crown: dropping the pad must not refuse because
    /// the shared wall edge would otherwise look like a flipped neighbor.
    fn pad_against_wall() -> Mesh {
        extrude(
            &[
                [0.0, 0.0],
                [20.0, 0.0],
                [20.0, 36.8],
                [16.0, 36.8],
                [16.0, 37.0],
                [7.0, 37.0],
                [7.0, 50.0],
                [0.0, 50.0],
            ],
            4.0,
            10.3,
        )
    }

    #[test]
    fn dropping_a_pad_beside_a_taller_wall_lands_on_the_plane() {
        let mesh = pad_against_wall();
        ensure_closed(&mesh).unwrap();
        let edited = drop_to_plane(&mesh, [18.0, 7.0, 36.8], [0.0, 0.0, 1.0], [11.5, 7.0, 37.0])
            .expect("pad beside a taller wall should drop");
        ensure_closed(&edited).unwrap();
        assert_stl_safe(&edited);
        assert!(
            edited
                .vertices
                .iter()
                .filter(|point| point.x > 7.01 && point.x < 16.0)
                .all(|point| point.z <= 36.801),
            "the pad top should sit on the plane"
        );
        assert!(
            edited.vertices.iter().any(|point| point.z > 49.0),
            "the tall wall must remain"
        );
    }

    #[test]
    fn dropping_a_pad_beside_a_slope_keeps_the_slope_and_stays_stl_safe() {
        // The slope at x<7 would tilt if its bottom corner moved, so that
        // corner is split and stitched instead.
        let mesh = extrude(
            &[
                [0.0, 0.0],
                [20.0, 0.0],
                [20.0, 36.8],
                [16.0, 36.8],
                [16.0, 37.0],
                [7.0, 37.0],
                [4.0, 40.0],
                [0.0, 40.0],
            ],
            4.0,
            10.3,
        );
        ensure_closed(&mesh).unwrap();
        let edited = drop_to_plane(&mesh, [18.0, 7.0, 36.8], [0.0, 0.0, 1.0], [16.0, 7.0, 36.9])
            .expect("pad beside a slope should drop");
        ensure_closed(&edited).unwrap();
        assert_stl_safe(&edited);
        assert!(
            edited
                .vertices
                .iter()
                .filter(|point| point.x > 7.01 && point.x < 16.0)
                .all(|point| point.z <= 36.801),
            "the pad top should sit on the plane"
        );
        assert!(
            edited
                .vertices
                .iter()
                .any(|point| (point.x - 4.0).abs() < 1e-9 && (point.z - 40.0).abs() < 1e-9),
            "the slope keeps its top corner"
        );
    }

    /// Wall x=0 over a 30°-free floor z=0, joined by a 0.33 mm flat lip and a
    /// round that is tangent to the floor but not to the wall: the crown A case.
    fn lipped_corner() -> Mesh {
        let center = (1.25, 1.0);
        let start = (-0.4_f64).atan2(-0.9165);
        let end = -std::f64::consts::FRAC_PI_2;
        let mut profile = vec![[5.0, 5.0], [0.0, 5.0], [0.0, 0.6]];
        let steps = 10;
        for step in 0..=steps {
            let mut angle = start + (end - start) * step as f64 / steps as f64;
            if start > 0.0 {
                angle -= 2.0 * std::f64::consts::PI * (step as f64 / steps as f64);
            }
            profile.push([center.0 + angle.cos(), center.1 + angle.sin()]);
        }
        profile.push([5.0, 0.0]);
        extrude(&profile, 0.0, 8.0)
    }

    #[test]
    fn rounding_a_lipped_corner_makes_a_round_tangent_to_both_faces() {
        let mesh = lipped_corner();
        ensure_closed(&mesh).unwrap();
        let edited = round_corner(&mesh, [0.15, 4.0, 0.6], [0.0, 0.0, -1.0], Some(1.0))
            .expect("the lip should round into the corner");
        ensure_closed(&edited).unwrap();
        assert_stl_safe(&edited);
        let corner: Vec<_> = edited
            .vertices
            .iter()
            .filter(|p| p.x < 0.999 && p.z < 0.999)
            .collect();
        assert!(corner.len() >= 8, "the corner should carry the round");
        for p in corner {
            let r = ((p.x - 1.0).powi(2) + (p.z - 1.0).powi(2)).sqrt();
            assert!((r - 1.0).abs() < 1e-6, "vertex {p:?} is off the round");
        }
        assert!(
            !edited
                .vertices
                .iter()
                .any(|p| p.x.abs() < 1e-9 && (p.z - 0.6).abs() < 1e-9),
            "the lip corner should be gone"
        );
        // The round is tangent to the wall, so it reaches lower than the lip
        // near the wall and fills some material back in.
        assert!((signed_volume(&edited) - signed_volume(&mesh)).abs() > 1e-3);
    }

    #[test]
    fn the_radius_of_a_lipped_corner_is_measured_from_its_partial_round() {
        let mesh = lipped_corner();
        let radius = infer_corner_radius(&mesh, [0.15, 4.0, 0.6], [0.0, 0.0, -1.0])
            .expect("the partial round should give a radius");
        assert!((radius - 1.0).abs() < 0.05, "inferred {radius}");
        let edited = round_corner(&mesh, [0.15, 4.0, 0.6], [0.0, 0.0, -1.0], None)
            .expect("the lip should round with the measured radius");
        ensure_closed(&edited).unwrap();
        assert_stl_safe(&edited);
        for p in edited
            .vertices
            .iter()
            .filter(|p| p.x < 0.999 && p.z < 0.999)
        {
            let r = ((p.x - 1.0).powi(2) + (p.z - 1.0).powi(2)).sqrt();
            assert!((r - 1.0).abs() < 0.05, "vertex {p:?} is off the round");
        }
    }

    #[test]
    fn a_strip_without_a_round_has_no_radius_to_measure() {
        let mesh = extrude(
            &[[0.0, 5.0], [0.0, 0.6], [0.3, 0.6], [5.0, 0.0], [5.0, 5.0]],
            0.0,
            8.0,
        );
        assert_eq!(
            infer_corner_radius(&mesh, [0.15, 4.0, 0.6], [0.0, 0.0, -1.0]),
            None
        );
    }

    #[test]
    fn continuing_a_round_that_misses_the_wall_rounds_the_corner_instead() {
        let mesh = lipped_corner();
        assert!(
            matches!(
                continue_cylinder_exact(
                    &mesh,
                    [1.25, 0.0, 1.0],
                    [0.0, 1.0, 0.0],
                    1.0,
                    [0.15, 4.0, 0.6],
                    [0.0, 0.0, -1.0],
                ),
                Err(MeshEditError::UnsupportedEdit(LEAVES_FLAT))
            ),
            "carrying a round that misses the wall only moves the flat"
        );
        let edited = continue_cylinder(
            &mesh,
            [1.25, 0.0, 1.0],
            [0.0, 1.0, 0.0],
            1.0,
            [0.15, 4.0, 0.6],
            [0.0, 0.0, -1.0],
        )
        .expect("the corner should be rounded instead");
        ensure_closed(&edited).unwrap();
        assert!(
            !edited
                .vertices
                .iter()
                .any(|p| p.x.abs() < 1e-9 && (p.z - 0.6).abs() < 1e-9),
            "no flat is left under the wall"
        );
    }

    #[test]
    fn a_round_too_big_for_the_faces_is_rejected() {
        let mesh = lipped_corner();
        let error = round_corner(&mesh, [0.15, 4.0, 0.6], [0.0, 0.0, -1.0], Some(6.0)).unwrap_err();
        assert!(matches!(error, MeshEditError::UnsupportedEdit(_)));
    }

    #[test]
    fn diagnose_real_crown_round_corner() {
        let path = crown_path();
        let Ok(bytes) = std::fs::read(path) else {
            return;
        };
        let mesh = Mesh::from_binary_stl(&bytes).expect("parse stl");
        let before = signed_volume(&mesh);
        let Some(edited) = fold_free_or_rejected(
            &mesh,
            round_corner(&mesh, [0.15, 8.7, 32.2], [0.0, 0.0, -1.0], Some(0.99)),
            "crown A round",
        ) else {
            return;
        };
        ensure_closed(&edited).unwrap();
        assert_stl_safe(&edited);
        dump_stl(&edited, "crown_round_a");
        assert!((signed_volume(&edited) - before).abs() > 1e-3);
        assert!(
            !edited.vertices.iter().any(|p| p.x.abs() < 1e-6
                && p.y > 5.5
                && p.y < 12.0
                && p.z < 32.9
                && p.z > 32.0),
            "the lip under the wall should be gone"
        );
    }

    #[test]
    fn diagnose_real_crown_round_corner_after_bad_edit() {
        let path =
            "/Users/gustavvalentinyde/Code/stringer/parts/towers/v3/comb_carriage_crown_flush.stl";
        let Ok(bytes) = std::fs::read(path) else {
            return;
        };
        let mesh = Mesh::from_binary_stl(&bytes).expect("parse stl");
        let inferred = infer_corner_radius(&mesh, [0.15, 8.7, 32.2], [0.0, 0.0, -1.0]);
        assert!(inferred.is_some_and(|radius| (radius - 0.99).abs() < 0.05));
        let Some(edited) = fold_free_or_rejected(
            &mesh,
            round_corner(&mesh, [0.15, 8.7, 32.2], [0.0, 0.0, -1.0], Some(0.99)),
            "leftover flat round",
        ) else {
            return;
        };
        ensure_closed(&edited).unwrap();
        assert_stl_safe(&edited);
        dump_stl(&edited, "crown_round_d");
        assert!(
            !edited.vertices.iter().any(|p| p.x.abs() < 1e-6
                && p.y > 5.5
                && p.y < 12.0
                && p.z < 32.9
                && p.z > 32.0),
            "the flat under the wall should be gone"
        );
        // Neighboring sections keep their profile.
        let key = |p: &DVec3| p.as_vec3().to_array().map(f32::to_bits);
        let kept: HashSet<[u32; 3]> = edited.vertices.iter().map(key).collect();
        assert!(
            mesh.vertices
                .iter()
                .filter(|p| p.y < 4.99 || p.y > 12.41)
                .all(|p| kept.contains(&key(p))),
            "geometry outside the strip should be unchanged"
        );
    }

    /// Flat underside ledge tangent to a quarter-round fillet — the crown A case.
    fn ledge_with_fillet() -> (Mesh, [f64; 3], f64) {
        let radius = 0.5;
        let steps = 8;
        let mut profile = vec![[0.0, radius]];
        for step in 1..=steps {
            let theta = std::f64::consts::FRAC_PI_2 * step as f64 / steps as f64;
            profile.push([radius * (1.0 - theta.cos()), radius * (1.0 - theta.sin())]);
        }
        profile.extend([[2.5, 0.0], [2.5, 2.0], [0.0, 2.0]]);
        // Insert the interrupting flat ledge before the fillet starts.
        profile.insert(1, [radius * 0.55, radius]);
        let mesh = extrude(&profile, 0.0, 8.0);
        let region = [radius * 0.275, 4.0, radius];
        (mesh, region, radius)
    }

    #[test]
    fn continuing_a_tangent_ledge_fillet_removes_the_flat() {
        let (mesh, region, radius) = ledge_with_fillet();
        ensure_closed(&mesh).unwrap();
        let axis_point = [radius, 0.0, radius];
        let edited = continue_cylinder(
            &mesh,
            axis_point,
            [0.0, 1.0, 0.0],
            radius,
            region,
            [0.0, 0.0, 1.0],
        )
        .expect("tangent ledge should continue onto its fillet");
        ensure_closed(&edited).unwrap();
        assert!(
            edited
                .vertices
                .iter()
                .filter(|point| point.y > 1.0 && point.y < 7.0)
                .all(|point| point.x > 0.02 || point.z > radius * 0.85 || point.z > 1.5),
            "the flat ledge should lift onto the round"
        );
    }

    /// The crown before any mesh edit: the retained original when Replace
    /// Original has run, else the project file. Override with CADPAD_CROWN_ORIGINAL.
    fn crown_path() -> String {
        const PROJECT: &str = "/Users/gustavvalentinyde/Code/stringer";
        if let Ok(path) = std::env::var("CADPAD_CROWN_ORIGINAL") {
            return path;
        }
        let original = format!(
            "{PROJECT}/.cadpad/mesh-edits/36cfd8c0bb337a6bfd73d81dba05dc12ae7b0d695c7ee012f41d75f4fe18b27b.stl"
        );
        if std::path::Path::new(&original).exists() {
            return original;
        }
        format!("{PROJECT}/parts/towers/v3/comb_carriage_crown_flush.stl")
    }

    #[test]
    fn diagnose_real_crown_drop() {
        let path = crown_path();
        let Ok(bytes) = std::fs::read(path) else {
            return;
        };
        let Some(mesh) = Mesh::from_binary_stl(&bytes) else {
            panic!("parse stl");
        };
        let Some(edited) = fold_free_or_rejected(
            &mesh,
            drop_to_plane(&mesh, [20.0, 7.0, 36.8], [0.0, 0.0, 1.0], [16.0, 7.0, 36.9]),
            "crown pad drop",
        ) else {
            return;
        };
        ensure_closed(&edited).unwrap();
        assert_stl_safe(&edited);
        dump_stl(&edited, "crown_drop_b");
        assert!(
            edited
                .vertices
                .iter()
                .filter(|point| point.x > 7.5 && point.x < 15.5 && point.y > 5.0 && point.y < 9.5)
                .all(|point| point.z <= 36.85),
            "pad should sit on the crown plane"
        );
        assert!(
            edited.vertices.iter().any(|point| point.z > 48.0),
            "tall wall must remain"
        );
    }

    #[test]
    fn flushing_a_recessed_end_bay_welds_away_the_collapsed_step() {
        // Plan outline in (x, y), extruded along z: the bay at y 4..5 sits
        // 0.2 behind the wall at y 5..12, with a step face between them.
        let profile = [
            [0.2, 4.0],
            [5.0, 4.0],
            [5.0, 12.0],
            [0.0, 12.0],
            [0.0, 5.0],
            [0.2, 5.0],
        ];
        let mut mesh = extrude(&profile, 0.0, 3.0);
        for vertex in &mut mesh.vertices {
            *vertex = DVec3::new(vertex.x, vertex.z, vertex.y);
        }
        for triangle in &mut mesh.triangles {
            triangle.swap(1, 2);
        }
        if signed_volume(&mesh) < 0.0 {
            for triangle in &mut mesh.triangles {
                triangle.swap(1, 2);
            }
        }
        ensure_closed(&mesh).unwrap();
        let edited =
            drop_to_plane(&mesh, [0.0, 8.0, 1.5], [1.0, 0.0, 0.0], [0.2, 4.5, 1.5]).unwrap();
        ensure_closed(&edited).unwrap();
        assert_stl_safe(&edited);
        assert_no_folds(&mesh, &edited);
        assert!(
            edited.vertices.iter().all(|p| (p.x - 0.2).abs() > 1e-4),
            "the bay should be on the wall plane"
        );
        // The bay gains 0.2 x 1 x 3 of material and nothing else changes.
        let gained = (signed_volume(&edited) - signed_volume(&mesh)).abs() / 6.0;
        assert!((gained - 0.6).abs() < 1e-9, "gained {gained}");
        assert!(
            edited
                .vertices
                .iter()
                .all(|p| p.y > 5.0 + 1e-9 || p.y < 5.0 - 1e-9 || p.x < 1e-9),
            "the collapsed step left a vertex off the wall"
        );
    }

    #[test]
    fn diagnose_real_crown_flush_end_bay() {
        // The wall's rounded end retreats up to 0.06 mm behind the plane, so
        // the flushed bay overshoots it and the cap outline crosses itself:
        // the edit is rejected rather than folded.
        flush_real_end_bay(
            "9011aff06d54a120a4c29218ccf8d98270ca88cb38ab49d37ddadce82482f47a",
            false,
        );
    }

    #[test]
    fn diagnose_real_crown_flush_end_bay_second_source() {
        flush_real_end_bay(
            "a8915e4a4041cc89477dfbd86177fcedc22de1c532a2fcee33945b58e110370e",
            true,
        );
    }

    fn flush_real_end_bay(hash: &str, strict: bool) {
        let path = format!("/Users/gustavvalentinyde/Code/stringer/.cadpad/mesh-edits/{hash}.stl");
        let Ok(bytes) = std::fs::read(&path) else {
            eprintln!("skipping: {path} missing");
            return;
        };
        let Some(mesh) = Mesh::from_binary_stl(&bytes) else {
            panic!("parse stl");
        };
        let flushed = drop_to_plane(
            &mesh,
            [9.997640895232157e-8, 9.46349628508629, 39.654741858979264],
            [1.0, 8.454868870837804e-12, -4.2506098288945846e-11],
            [0.2000001072883606, 4.5, 34.39107894897461],
        );
        let edited = if strict {
            flushed.expect("end bay should flush with the wall")
        } else {
            let Some(edited) = fold_free_or_rejected(&mesh, flushed, "end bay flush") else {
                return;
            };
            edited
        };
        ensure_closed(&edited).unwrap();
        assert_stl_safe(&edited);
        assert_no_folds(&mesh, &edited);
        dump_stl(&edited, &format!("crown_flush_{}", &hash[..6]));
        assert!(
            !edited.vertices.iter().any(|p| (p.x - 0.2).abs() < 1e-4
                && p.y > 4.0
                && p.y < 5.0
                && p.z > 32.9
                && p.z < 35.8),
            "a vertex is still on the recessed bay"
        );
        let kept: HashSet<[u32; 3]> = mesh
            .vertices
            .iter()
            .filter(|p| p.y > 5.01)
            .map(|p| p.as_vec3().to_array().map(f32::to_bits))
            .collect();
        let after: HashSet<[u32; 3]> = edited
            .vertices
            .iter()
            .filter(|p| p.y > 5.01)
            .map(|p| p.as_vec3().to_array().map(f32::to_bits))
            .collect();
        assert!(kept.is_subset(&after), "vertices beyond the bay moved");
    }

    #[test]
    fn diagnose_real_crown_ledge_round() {
        let path = crown_path();
        let Ok(bytes) = std::fs::read(path) else {
            return;
        };
        let Some(mesh) = Mesh::from_binary_stl(&bytes) else {
            panic!("parse stl");
        };
        let region = DVec3::new(0.23, 8.7, 32.2);
        let user_normal = DVec3::new(0.0, 0.0, -1.0);
        let (seed, seed_normal) = seed_triangle(&mesh, region, user_normal).expect("seed");
        let plane_offset = centroid(&mesh, seed).dot(seed_normal);
        let patch = grow_patch(&mesh, seed, seed_normal, plane_offset);
        eprintln!("A patch size={} seed_n={seed_normal:?}", patch.len());
        let soup: Vec<[DVec3; 3]> = mesh
            .triangles
            .iter()
            .map(|tri| tri.map(|id| mesh.vertices[id as usize]))
            .collect();
        let face: Vec<[DVec3; 3]> = patch
            .iter()
            .map(|&index| mesh.triangles[index].map(|id| mesh.vertices[id as usize]))
            .collect();
        let round = crate::mesh_reading::fit_adjacent_round(&soup, &face);
        eprintln!(
            "fitted_round: {round:?} face_tris={} soup={}",
            face.len(),
            soup.len()
        );
        // Probe nearby triangle normals and centers under A.
        let mut near = 0usize;
        for tri in &soup {
            let c = (tri[0] + tri[1] + tri[2]) / 3.0;
            if c.distance(region) < 2.0 && (c.z - 32.2).abs() < 1.5 {
                near += 1;
                if near <= 8 {
                    let n = (tri[1] - tri[0]).cross(tri[2] - tri[0]).normalize_or_zero();
                    eprintln!(
                        "  near tri c=({:.3},{:.3},{:.3}) n=({:.3},{:.3},{:.3})",
                        c.x, c.y, c.z, n.x, n.y, n.z
                    );
                }
            }
        }
        eprintln!("near tris={near}");
        let round = round.expect("A should report fitted_round");
        let result = continue_cylinder(
            &mesh,
            round.axis_point,
            round.axis_direction,
            round.radius_mm,
            region.to_array(),
            user_normal.to_array(),
        );
        assert!(
            result.is_ok()
                || matches!(
                    result,
                    Err(MeshEditError::UnsupportedEdit(
                        "the edit would fold a face over itself"
                    ))
                ),
            "real crown ledge should continue: {:?}",
            result.err()
        );
    }

    fn cuboid(lo: DVec3, hi: DVec3) -> Mesh {
        let vertices: Vec<DVec3> = (0..8)
            .map(|i| {
                DVec3::new(
                    if i & 1 == 0 { lo.x } else { hi.x },
                    if i & 2 == 0 { lo.y } else { hi.y },
                    if i & 4 == 0 { lo.z } else { hi.z },
                )
            })
            .collect();
        let quads = [
            [0, 2, 3, 1],
            [4, 5, 7, 6],
            [0, 1, 5, 4],
            [2, 6, 7, 3],
            [0, 4, 6, 2],
            [1, 3, 7, 5],
        ];
        let triangles = quads
            .iter()
            .flat_map(|&[a, b, c, d]| [[a, b, c], [a, c, d]])
            .collect();
        Mesh {
            vertices,
            triangles,
        }
    }

    /// Two boxes, one stacked on the other with a shifted footprint, as two
    /// separate shells: the contact patch is a double layer.
    fn stacked_shells() -> Mesh {
        let a = cuboid(DVec3::new(0.0, 0.0, 0.0), DVec3::new(2.0, 2.0, 1.0));
        let b = cuboid(DVec3::new(1.0, 0.0, 1.0), DVec3::new(3.0, 2.0, 2.0));
        let offset = a.vertices.len() as u32;
        let mut vertices = a.vertices;
        vertices.extend(b.vertices);
        let mut triangles = a.triangles;
        triangles.extend(b.triangles.iter().map(|t| t.map(|id| id + offset)));
        Mesh {
            vertices,
            triangles,
        }
    }

    #[test]
    fn repair_folds_merges_a_double_layer() {
        let mesh = stacked_shells();
        ensure_closed(&mesh).unwrap();
        let before = find_folds(&mesh).len();
        assert!(before > 0, "the contact patch is a fold");
        let (repaired, removed) = repair_folds(&mesh).unwrap();
        assert_eq!(removed, before);
        ensure_closed(&repaired).unwrap();
        assert_stl_safe(&repaired);
        assert!(find_folds(&repaired).is_empty());
        // The two solids merge: the volume is the sum, the contact is gone.
        let volume = signed_volume(&repaired) / 6.0;
        assert!((volume - 8.0).abs() < 1e-9, "volume {volume}");
        // No vertex left its plane (every vert is still a corner or a point
        // on the old contact plane).
        for p in &repaired.vertices {
            assert!(p.z == 0.0 || p.z == 1.0 || p.z == 2.0, "{p:?}");
        }
        // Nothing is left in the contact plane facing down inside x in 1..2.
        let (min, max) = repaired
            .vertices
            .iter()
            .fold((DVec3::MAX, DVec3::MIN), |(lo, hi), p| {
                (lo.min(*p), hi.max(*p))
            });
        assert_eq!((min, max), (DVec3::ZERO, DVec3::new(3.0, 2.0, 2.0)));
    }

    #[test]
    fn repair_folds_leaves_a_clean_mesh_alone() {
        let mesh = cuboid(DVec3::ZERO, DVec3::ONE);
        let (repaired, removed) = repair_folds(&mesh).unwrap();
        assert_eq!(removed, 0);
        assert_eq!(repaired.triangles, mesh.triangles);
    }

    #[test]
    fn repair_folds_removes_the_real_folds() {
        for hash in [
            "922f2caa7503455b21aea5a830fa70ab81539eef23f5ec761a9c4e41f1a3ec7b",
            "448a1849eaf483d4a141eeb6953eb6df6012d1e131ae84b1e86e9b224847654e",
        ] {
            let path =
                format!("/Users/gustavvalentinyde/Code/stringer/.cadpad/mesh-edits/{hash}.stl");
            let Ok(bytes) = std::fs::read(&path) else {
                eprintln!("skipping: {path} missing");
                continue;
            };
            let mesh = Mesh::from_binary_stl(&bytes).unwrap();
            let folds = find_folds(&mesh);
            assert!(!folds.is_empty(), "{hash} should carry folds");
            // The reference takes ~10 s per mesh in release and far longer in
            // debug, so the full-size comparison runs in release only.
            COMPARE_REFERENCE.with(|flag| flag.set(!cfg!(debug_assertions)));
            let (repaired, removed) = repair_folds(&mesh).unwrap();
            COMPARE_REFERENCE.with(|flag| flag.set(false));
            eprintln!(
                "{}: folds {} -> {}",
                &hash[..6],
                removed,
                find_folds(&repaired).len()
            );
            assert_eq!(removed, folds.len());
            ensure_closed(&repaired).unwrap();
            assert_stl_safe(&repaired);
            assert!(find_folds(&repaired).is_empty());
            let bounds = |m: &Mesh| {
                m.vertices
                    .iter()
                    .fold((DVec3::MAX, DVec3::MIN), |(lo, hi), p| {
                        (lo.min(*p), hi.max(*p))
                    })
            };
            let (lo, hi) = bounds(&mesh);
            let (new_lo, new_hi) = bounds(&repaired);
            assert!(lo.distance(new_lo) < 1e-6 && hi.distance(new_hi) < 1e-6);
            // A fold encloses nothing, so the volume is unchanged.
            let drift = (signed_volume(&mesh) - signed_volume(&repaired)).abs() / 6.0;
            assert!(drift < 1e-3, "volume drifted by {drift}");
            // Verts outside the fold region keep their positions.
            let mut region_lo = DVec3::MAX;
            let mut region_hi = DVec3::MIN;
            for &(a, b) in &folds {
                for index in [a, b] {
                    for &id in &mesh.triangles[index] {
                        region_lo = region_lo.min(mesh.vertices[id as usize]);
                        region_hi = region_hi.max(mesh.vertices[id as usize]);
                    }
                }
            }
            let key = |p: &DVec3| p.to_array().map(f64::to_bits);
            let kept: HashSet<[u64; 3]> = repaired.vertices.iter().map(key).collect();
            let outside = |p: &DVec3| {
                (0..3).any(|axis| {
                    p[axis] < region_lo[axis] - 1e-3 || p[axis] > region_hi[axis] + 1e-3
                })
            };
            let used: HashSet<u32> = mesh.triangles.iter().flatten().copied().collect();
            let moved = used
                .iter()
                .map(|&id| mesh.vertices[id as usize])
                .filter(|p| outside(p) && !kept.contains(&key(p)))
                .count();
            assert_eq!(moved, 0, "{moved} vertices outside the folds changed");
        }
    }
}
