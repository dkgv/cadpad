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

/// A mesh fixture under `fixtures/mesh/`, by file name. A missing fixture fails
/// the test with the file it needs: nothing passes by skipping.
fn mesh_fixture(name: &str) -> std::path::PathBuf {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/mesh")
        .join(name);
    assert!(
        path.is_file(),
        "missing mesh fixture {}; copy the STL into fixtures/mesh/ so this test can run",
        path.display()
    );
    path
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
    let error =
        drop_to_plane(&mesh, [15.0, 5.0, -5.0], [0.0, 0.0, 1.0], [5.0, 5.0, 16.0]).unwrap_err();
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
#[ignore = "needs fixtures/mesh/crown_original.stl, which is not in the repository"]
fn diagnose_real_crown_round_corner() {
    let bytes = std::fs::read(crown_path()).expect("read the crown fixture");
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
    // The crown after one bad round: `comb_carriage_crown_flush.stl` ships as
    // `fixtures/mesh/comb_carriage_crown_flush.stl`.
    let bytes = std::fs::read(mesh_fixture("comb_carriage_crown_flush.stl"))
        .expect("read the crown fixture");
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

/// The crown before any mesh edit: `fixtures/mesh/crown_original.stl`, or the
/// file named by `CADPAD_CROWN_ORIGINAL` on a machine that has another copy.
fn crown_path() -> std::path::PathBuf {
    if let Ok(path) = std::env::var("CADPAD_CROWN_ORIGINAL") {
        let path = std::path::PathBuf::from(path);
        assert!(
            path.is_file(),
            "CADPAD_CROWN_ORIGINAL points at {} which is not a file",
            path.display()
        );
        return path;
    }
    mesh_fixture("crown_original.stl")
}

#[test]
#[ignore = "needs fixtures/mesh/crown_original.stl, which is not in the repository"]
fn diagnose_real_crown_drop() {
    let bytes = std::fs::read(crown_path()).expect("read the crown fixture");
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
#[ignore = "needs fixtures/mesh/crown_end_bay.stl, which is not in the repository"]
fn diagnose_real_crown_flush_end_bay() {
    // The wall's rounded end retreats up to 0.06 mm behind the plane, so
    // the flushed bay overshoots it and the cap outline crosses itself:
    // the edit is rejected rather than folded.
    flush_real_end_bay("crown_end_bay.stl", false);
}

#[test]
fn diagnose_real_crown_flush_end_bay_second_source() {
    flush_real_end_bay("comb_carriage_crown_flush.stl", true);
}

fn flush_real_end_bay(fixture: &str, strict: bool) {
    let bytes = std::fs::read(mesh_fixture(fixture)).expect("read the crown fixture");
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
    dump_stl(
        &edited,
        &format!("crown_flush_{}", fixture.trim_end_matches(".stl")),
    );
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
#[ignore = "needs fixtures/mesh/crown_original.stl, which is not in the repository"]
fn diagnose_real_crown_ledge_round() {
    let bytes = std::fs::read(crown_path()).expect("read the crown fixture");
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
#[ignore = "needs fixtures/mesh/crown_folded.stl and crown_folded_b.stl, which are not in the repository"]
fn repair_folds_removes_the_real_folds() {
    for fixture in ["crown_folded.stl", "crown_folded_b.stl"] {
        let bytes = std::fs::read(mesh_fixture(fixture)).expect("read the folded fixture");
        let mesh = Mesh::from_binary_stl(&bytes).unwrap();
        let folds = find_folds(&mesh);
        assert!(!folds.is_empty(), "{fixture} should carry folds");
        // The reference takes ~10 s per mesh in release and far longer in
        // debug, so the full-size comparison runs in release only.
        COMPARE_REFERENCE.with(|flag| flag.set(!cfg!(debug_assertions)));
        let (repaired, removed) = repair_folds(&mesh).unwrap();
        COMPARE_REFERENCE.with(|flag| flag.set(false));
        eprintln!(
            "{fixture}: folds {} -> {}",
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
