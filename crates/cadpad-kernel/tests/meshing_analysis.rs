use std::f64::consts::{PI, TAU};
use std::sync::Arc;

use cadpad_kernel::analysis::{
    ClassifyCurve, ClassifySurface, CurveType, SampleCurve, SurfaceType,
    box_mass_properties, classify_curve, classify_surface, curve_polyline_max_deviation,
    cylinder_mass_properties, mesh_mass_properties, sample_curve, sphere_mass_properties,
    triangle_mesh_mass_properties, truncated_cone_mass_properties,
};
use cadpad_kernel::curves::{
    Arc as CurveArc, BSplineCurve, BezierCurve, Circle, Curve, Ellipse, Helix, Line, TrimmedCurve,
};
use cadpad_kernel::math::{Axis3, Direction3, Point3, Vector3};
use cadpad_kernel::meshing::{
    Deflection, EdgeInput, EdgeRef, FaceInput, Mesh, MeshInput, SurfaceDomain,
    mesh_parametric_surface, mesh_planar_polygon,
};
use cadpad_kernel::surfaces::{
    Cone, Cylinder, ExtrusionSurface, NurbsSurface, OffsetSurface, Plane, RevolutionSurface,
    Sphere, Surface, Torus,
};
use cadpad_kernel::tolerance::CONFUSION_TOLERANCE_MM;

fn direction(vector: Vector3) -> Direction3 {
    Direction3::new(vector).expect("non-zero direction")
}

fn assert_close(actual: f64, expected: f64, relative: f64, label: &str) {
    let scale = expected.abs().max(1.0);
    let error = (actual - expected).abs();
    assert!(
        error <= relative * scale,
        "{label}: actual {actual:.17e} expected {expected:.17e} error {error:.3e}"
    );
}

fn assert_point_close(actual: Point3, expected: Point3, relative: f64, label: &str) {
    assert_close(actual.x, expected.x, relative, &format!("{label}.x"));
    assert_close(actual.y, expected.y, relative, &format!("{label}.y"));
    assert_close(actual.z, expected.z, relative, &format!("{label}.z"));
}

fn assert_matrix_close(actual: [[f64; 3]; 3], expected: [[f64; 3]; 3], relative: f64, label: &str) {
    for i in 0..3 {
        for j in 0..3 {
            assert_close(
                actual[i][j],
                expected[i][j],
                relative,
                &format!("{label}[{i}][{j}]"),
            );
        }
    }
}

fn angle_between(a: Vector3, b: Vector3) -> f64 {
    let la = a.length();
    let lb = b.length();
    assert!(la > 0.0 && lb > 0.0);
    (a.dot(b) / (la * lb)).clamp(-1.0, 1.0).acos()
}

// ---------------------------------------------------------------------------
// Mesh construction fixtures
// ---------------------------------------------------------------------------

fn build_box_mesh(size: Vector3, deflection: Deflection) -> Mesh {
    let corners = [
        Point3::new(0.0, 0.0, 0.0),
        Point3::new(size.x, 0.0, 0.0),
        Point3::new(size.x, size.y, 0.0),
        Point3::new(0.0, size.y, 0.0),
        Point3::new(0.0, 0.0, size.z),
        Point3::new(size.x, 0.0, size.z),
        Point3::new(size.x, size.y, size.z),
        Point3::new(0.0, size.y, size.z),
    ];
    let edge_pairs = [
        (0usize, 1usize),
        (1, 2),
        (2, 3),
        (3, 0),
        (4, 5),
        (5, 6),
        (6, 7),
        (7, 4),
        (0, 4),
        (1, 5),
        (2, 6),
        (3, 7),
    ];
    let mut input = MeshInput::new(deflection);
    let mut edge_ids = std::collections::BTreeMap::new();
    for (index, &(a, b)) in edge_pairs.iter().enumerate() {
        let (lo, hi) = if a < b { (a, b) } else { (b, a) };
        let line = Line::from_points(corners[lo], corners[hi]).expect("box edge");
        let length = corners[lo].distance(corners[hi]);
        input = input.edge(EdgeInput::new(index as u32, line, (0.0, length)));
        edge_ids.insert((lo, hi), (index as u32, true));
    }
    let loops: [Vec<usize>; 6] = [
        vec![0, 3, 2, 1], // bottom -Z
        vec![4, 5, 6, 7], // top +Z
        vec![0, 1, 5, 4], // front -Y
        vec![1, 2, 6, 5], // right +X
        vec![3, 7, 6, 2], // back +Y
        vec![0, 4, 7, 3], // left -X
    ];
    for (face_index, loop_indices) in loops.iter().enumerate() {
        let mut refs = Vec::new();
        for index in 0..loop_indices.len() {
            let from = loop_indices[index];
            let to = loop_indices[(index + 1) % loop_indices.len()];
            let (lo, hi) = if from < to { (from, to) } else { (to, from) };
            let (id, stored_from_lo) = *edge_ids.get(&(lo, hi)).expect("edge exists");
            let forward = if stored_from_lo { from == lo } else { from == hi };
            refs.push(if forward {
                EdgeRef::forward(id)
            } else {
                EdgeRef::reversed(id)
            });
        }
        input = input.face(FaceInput::planar(face_index as u32, refs));
    }
    input.build()
}

struct CylinderMeshFixture {
    mesh: Mesh,
}

fn build_cylinder_mesh(
    radius: f64,
    height: f64,
    delta: f64,
    angular: f64,
) -> CylinderMeshFixture {
    let axis = Direction3::Z;
    let bottom = Circle::new(Point3::ORIGIN, axis, radius).expect("circle");
    let top = Circle::new(Point3::new(0.0, 0.0, height), axis, radius).expect("circle");
    let seam_bottom = bottom.eval(0.0);
    let seam_line = Line::from_points(
        seam_bottom,
        Point3::new(seam_bottom.x, seam_bottom.y, height),
    )
    .expect("seam");
    let cylinder = Cylinder::new(Point3::ORIGIN, axis, radius).expect("cylinder");
    let domain = SurfaceDomain::new((0.0, TAU), (0.0, height))
        .expect("domain")
        .periodic(true, false);
    let deflection = Deflection::new(delta, angular);
    let input = MeshInput::new(deflection)
        .edge(EdgeInput::new(0, bottom, (0.0, TAU)))
        .edge(EdgeInput::new(1, top, (0.0, TAU)))
        .edge(EdgeInput::new(2, seam_line, (0.0, height)))
        .face(FaceInput::planar(0, vec![EdgeRef::reversed(0)]))
        .face(FaceInput::planar(1, vec![EdgeRef::forward(1)]))
        .face(
            FaceInput::parametric(2, cylinder, domain).with_boundaries(vec![vec![
                EdgeRef::forward(0),
                EdgeRef::forward(1),
                EdgeRef::forward(2),
            ]]),
        );
    CylinderMeshFixture {
        mesh: input.build(),
    }
}

fn build_sphere_mesh(radius: f64, delta: f64, angular: f64) -> Mesh {
    let sphere = Sphere::new(Point3::ORIGIN, Direction3::Z, radius).expect("sphere");
    let domain = SurfaceDomain::from_surface(&sphere)
        .expect("sphere domain")
        .periodic(true, false);
    mesh_parametric_surface(0, sphere, domain, Deflection::new(delta, angular))
}

fn face_uses_chain(mesh: &Mesh, face_id: u32, chain: &[u32]) -> bool {
    let mut edges = std::collections::BTreeSet::new();
    for triangle_index in mesh.face_triangles(face_id) {
        let triangle = mesh.triangles[triangle_index];
        for (a, b) in [
            (triangle[0], triangle[1]),
            (triangle[1], triangle[2]),
            (triangle[2], triangle[0]),
        ] {
            let key = if a < b { (a, b) } else { (b, a) };
            edges.insert(key);
        }
    }
    if chain.is_empty() {
        return true;
    }
    for pair in chain.windows(2) {
        let key = if pair[0] < pair[1] {
            (pair[0], pair[1])
        } else {
            (pair[1], pair[0])
        };
        if !edges.contains(&key) {
            return false;
        }
    }
    chain.len() > 1
        && {
            let first = chain[0];
            let last = chain[chain.len() - 1];
            if first == last {
                true
            } else {
                let key = if first < last { (first, last) } else { (last, first) };
                edges.contains(&key)
            }
        }
}

fn point_triangle_distance(point: Point3, a: Point3, b: Point3, c: Point3) -> f64 {
    let ab = b - a;
    let ac = c - a;
    let ap = point - a;
    let d1 = ab.dot(ap);
    let d2 = ac.dot(ap);
    if d1 <= 0.0 && d2 <= 0.0 {
        return point.distance(a);
    }
    let bp = point - b;
    let d3 = ab.dot(bp);
    let d4 = ac.dot(bp);
    if d3 >= 0.0 && d4 <= d3 {
        return point.distance(b);
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        let v = d1 / (d1 - d3);
        return point.distance(a + ab * v);
    }
    let cp = point - c;
    let d5 = ab.dot(cp);
    let d6 = ac.dot(cp);
    if d6 >= 0.0 && d5 <= d6 {
        return point.distance(c);
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        let w = d2 / (d2 - d6);
        return point.distance(a + ac * w);
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && (d4 - d3) >= 0.0 && (d5 - d6) >= 0.0 {
        let w = (d4 - d3) / ((d4 - d3) + (d5 - d6));
        return point.distance(b + (c - b) * w);
    }
    let denominator = va + vb + vc;
    if denominator == 0.0 {
        return point.distance(a);
    }
    let v = vb / denominator;
    let w = vc / denominator;
    point.distance(a + ab * v + ac * w)
}

fn triangle_edges(triangle: [u32; 3]) -> [(u32, u32); 3] {
    let mut edges = [
        (triangle[0], triangle[1]),
        (triangle[1], triangle[2]),
        (triangle[2], triangle[0]),
    ];
    for edge in &mut edges {
        if edge.0 > edge.1 {
            *edge = (edge.1, edge.0);
        }
    }
    edges
}

// ---------------------------------------------------------------------------
// R1 tests
// ---------------------------------------------------------------------------

#[test]
fn cube_meshes_to_twelve_triangles_at_every_deflection() {
    for (delta, angular) in [(0.001, 0.01), (0.5, 0.5), (2.0, 1.5)] {
        let mesh = build_box_mesh(
            Vector3::new(2.0, 2.0, 2.0),
            Deflection::new(delta, angular),
        );
        assert_eq!(mesh.triangles.len(), 12, "cube triangle count at {delta}");
        assert_eq!(mesh.vertices.len(), 8, "cube vertex count");
        assert!(
            mesh.is_watertight(),
            "cube should be watertight: {:?}",
            mesh.watertight_check()
        );
        for edge_id in 0..12u32 {
            let points = mesh.edge_points(edge_id).expect("edge polyline");
            assert_eq!(points.len(), 2, "straight cube edge samples");
        }
    }
}

#[test]
fn cube_shared_edges_have_identical_vertex_sequences() {
    let mesh = build_box_mesh(
        Vector3::new(1.0, 2.0, 3.0),
        Deflection::new(0.1, 0.2),
    );
    // Each cube edge is used by exactly two planar faces; the shared edge
    // polyline vertices appear in both faces' triangle edge sets.
    for (&edge_id, chain) in &mesh.edge_polylines {
        assert_eq!(chain.len(), 2);
        let a = mesh.vertices[chain[0] as usize];
        let b = mesh.vertices[chain[1] as usize];
        let mut faces_using = Vec::new();
        for face_id in 0..6u32 {
            if face_uses_chain(&mesh, face_id, chain) {
                faces_using.push(face_id);
            }
        }
        assert_eq!(
            faces_using.len(),
            2,
            "edge {edge_id} ({a:?}->{b:?}) must belong to two faces, got {faces_using:?}"
        );
    }
}

#[test]
fn planar_polygon_with_hole_is_triangulated_without_overlap() {
    let outer = [
        Point3::new(0.0, 0.0, 0.0),
        Point3::new(10.0, 0.0, 0.0),
        Point3::new(10.0, 10.0, 0.0),
        Point3::new(0.0, 10.0, 0.0),
    ];
    let segments = 16usize;
    let radius = 2.0;
    let hole: Vec<Point3> = (0..segments)
        .map(|index| {
            let angle = TAU * index as f64 / segments as f64;
            Point3::new(5.0 + radius * angle.cos(), 5.0 + radius * angle.sin(), 0.0)
        })
        .collect();
    let mesh = mesh_planar_polygon(&outer, &[&hole], Deflection::new(0.05, 0.2));
    assert!(!mesh.triangles.is_empty());
    let mut triangle_area = 0.0;
    for &triangle in &mesh.triangles {
        let a = mesh.vertices[triangle[0] as usize];
        let b = mesh.vertices[triangle[1] as usize];
        let c = mesh.vertices[triangle[2] as usize];
        let normal = (b - a).cross(c - a);
        assert!(normal.z > 0.0, "planar triangles must face +Z");
        triangle_area += 0.5 * normal.length();
    }
    let hole_area = 0.5 * segments as f64 * radius * radius * (TAU / segments as f64).sin();
    let expected_area = 100.0 - hole_area;
    assert_close(triangle_area, expected_area, 1e-9, "polygon with hole area");
}

#[test]
fn cylinder_edge_segment_count_and_closed_mesh() {
    let radius = 10.0;
    let height = 4.0;
    let delta = 0.1;
    let angular = 0.2;
    let fixture = build_cylinder_mesh(radius, height, delta, angular);
    let mesh = &fixture.mesh;

    let circle_polyline = mesh
        .edge_polylines
        .get(&0)
        .expect("bottom circle polyline");
    let n = circle_polyline.len() - 1;
    assert!(n >= 3, "expected at least three circle segments, got {n}");
    let sagitta = radius * (1.0 - (PI / n as f64).cos());
    assert!(
        sagitta <= delta,
        "cylinder segment count {n}: sagitta {sagitta} > {delta}"
    );
    // Angular deflection also bounds the segment normal change.
    let normal_turn = TAU / n as f64;
    assert!(
        normal_turn <= angular + 1e-9,
        "cylinder normal turn {normal_turn} > {angular}"
    );

    assert!(
        mesh.is_watertight(),
        "cylinder mesh should be watertight: {:?}",
        mesh.watertight_check()
    );

    // Shared circular edges appear identically in the caps and the side face.
    for edge_id in [0u32, 1] {
        let chain = mesh.edge_polylines.get(&edge_id).expect("circle polyline");
        let cap_face = edge_id;
        assert!(
            face_uses_chain(mesh, cap_face, chain),
            "cap face {cap_face} must use shared circle edge {edge_id}"
        );
        assert!(
            face_uses_chain(mesh, 2, chain),
            "side face must use shared circle edge {edge_id}"
        );
    }

    // Chordal error on the side triangles: exact cylinder radius minus mesh
    // point radius at triangle centroids and edge midpoints.
    let mut max_chordal: f64 = 0.0;
    let mut side_normals: Vec<Option<Vector3>> = vec![None; mesh.triangles.len()];
    for (triangle_index, &triangle) in mesh.triangles.iter().enumerate() {
        if mesh.face_ids[triangle_index] != 2 {
            continue;
        }
        let a = mesh.vertices[triangle[0] as usize];
        let b = mesh.vertices[triangle[1] as usize];
        let c = mesh.vertices[triangle[2] as usize];
        let centroid = Point3::new(
            (a.x + b.x + c.x) / 3.0,
            (a.y + b.y + c.y) / 3.0,
            (a.z + b.z + c.z) / 3.0,
        );
        let samples = [
            centroid,
            a.midpoint(b),
            b.midpoint(c),
            c.midpoint(a),
        ];
        for sample in samples {
            let mesh_radius = (sample.x * sample.x + sample.y * sample.y).sqrt();
            let error = radius - mesh_radius;
            if error > max_chordal {
                max_chordal = error;
            }
        }
        let normal = (b - a).cross(c - a).normalize().expect("triangle normal");
        side_normals[triangle_index] = Some(normal.as_vector());
    }
    assert!(
        max_chordal <= delta + 1e-9,
        "cylinder chordal error {max_chordal} > {delta}"
    );
    // Adjacent triangle normals in the cylinder side face differ by at most
    // the angular deflection.
    let mut max_adjacent_normal_angle: f64 = 0.0;
    for triangle_index_a in 0..mesh.triangles.len() {
        if mesh.face_ids[triangle_index_a] != 2 {
            continue;
        }
        let edges_a = triangle_edges(mesh.triangles[triangle_index_a]);
        let Some(normal_a) = side_normals[triangle_index_a] else {
            continue;
        };
        for triangle_index_b in (triangle_index_a + 1)..mesh.triangles.len() {
            if mesh.face_ids[triangle_index_b] != 2 {
                continue;
            }
            let edges_b = triangle_edges(mesh.triangles[triangle_index_b]);
            if edges_a.iter().any(|edge| edges_b.contains(edge)) {
                let Some(normal_b) = side_normals[triangle_index_b] else {
                    continue;
                };
                max_adjacent_normal_angle =
                    max_adjacent_normal_angle.max(angle_between(normal_a, normal_b));
            }
        }
    }
    assert!(
        max_adjacent_normal_angle <= angular + 1e-9,
        "adjacent cylinder normals differ by {max_adjacent_normal_angle} > {angular}"
    );
}

#[test]
fn sphere_mesh_is_watertight_and_volume_bounded() {
    let radius = 1.0;
    let delta = 0.02;
    let angular = 0.2;
    let mesh = build_sphere_mesh(radius, delta, angular);
    assert!(
        mesh.is_watertight(),
        "sphere mesh should be watertight: {:?}",
        mesh.watertight_check()
    );

    let analytic_volume = 4.0 / 3.0 * PI * radius * radius * radius;
    let properties = mesh_mass_properties(&mesh).expect("sphere mesh mass properties");
    let lower = analytic_volume * (1.0 - delta / radius).powi(3);
    assert!(
        properties.volume >= lower,
        "sphere mesh volume {} < lower bound {lower}",
        properties.volume
    );
    assert!(
        properties.volume <= analytic_volume + 1e-9,
        "sphere mesh volume {} > analytic {analytic_volume}",
        properties.volume
    );

    // Chordal error sampled at triangle centroids and edge midpoints.
    let mut max_chordal: f64 = 0.0;
    let mut max_facet_angle: f64 = 0.0;
    for &triangle in &mesh.triangles {
        let a = mesh.vertices[triangle[0] as usize];
        let b = mesh.vertices[triangle[1] as usize];
        let c = mesh.vertices[triangle[2] as usize];
        let centroid = Point3::new(
            (a.x + b.x + c.x) / 3.0,
            (a.y + b.y + c.y) / 3.0,
            (a.z + b.z + c.z) / 3.0,
        );
        for sample in [centroid, a.midpoint(b), b.midpoint(c), c.midpoint(a)] {
            let length = sample.to_vector().length();
            max_chordal = max_chordal.max(radius - length);
        }
        let geometric = (b - a).cross(c - a).normalize().expect("triangle normal");
        let exact_direction = centroid.to_vector().normalize().expect("centroid normal");
        max_facet_angle = max_facet_angle.max(angle_between(geometric.as_vector(), exact_direction.as_vector()));
    }
    assert!(
        max_chordal <= delta + 1e-9,
        "sphere chordal error {max_chordal} > {delta}"
    );
    assert!(
        max_facet_angle <= angular + 1e-9,
        "sphere facet normal deviation {max_facet_angle} > {angular}"
    );
}

#[test]
fn sphere_mass_properties_from_mesh_match_analytic_within_tessellation() {
    let radius = 2.0;
    let mesh = build_sphere_mesh(radius, 0.01, 0.15);
    let analytic = sphere_mass_properties(radius, Point3::ORIGIN).expect("sphere props");
    let mesh_props = mesh_mass_properties(&mesh).expect("mesh props");
    assert_close(mesh_props.volume, analytic.volume, 0.02, "sphere mesh volume");
    assert_close(mesh_props.area, analytic.area, 0.03, "sphere mesh area");
    assert_point_close(mesh_props.centroid, Point3::ORIGIN, 0.02, "sphere centroid");
    for index in 0..3 {
        assert_close(
            mesh_props.inertia[index][index],
            analytic.inertia[index][index],
            0.05,
            &format!("sphere inertia[{index}]"),
        );
    }
}

#[test]
fn plane_patch_meshes_to_two_triangles() {
    let plane = Plane::new(Point3::ORIGIN, Direction3::Z);
    let domain = SurfaceDomain::new((0.0, 2.0), (0.0, 3.0)).expect("plane domain");
    let mesh = mesh_parametric_surface(0, plane, domain, Deflection::new(0.1, 0.2));
    assert_eq!(mesh.triangles.len(), 2);
    let mut area = 0.0;
    for &triangle in &mesh.triangles {
        let a = mesh.vertices[triangle[0] as usize];
        let b = mesh.vertices[triangle[1] as usize];
        let c = mesh.vertices[triangle[2] as usize];
        let normal = (b - a).cross(c - a);
        assert!(normal.z > 0.0, "plane patch triangles must face +Z");
        area += 0.5 * normal.length();
    }
    assert_close(area, 6.0, 1e-12, "plane patch area");
    assert_eq!(mesh.normals.len(), mesh.vertices.len());
    for normal in &mesh.normals {
        assert_close(normal.z, 1.0, 1e-12, "plane vertex normal");
    }
}

#[test]
fn nurbs_patch_mesh_meets_chordal_bound() {
    let knots = vec![0.0, 0.0, 0.0, 0.5, 1.0, 1.0, 1.0];
    let mut control_points = Vec::new();
    for i in 0..4 {
        let mut row = Vec::new();
        for j in 0..4 {
            let x = i as f64;
            let y = j as f64;
            let z = 0.4 * (x - 1.5) * (y - 1.5) + 0.15 * ((x - 1.5) * (x - 1.5) + (y - 1.5) * (y - 1.5));
            row.push(Point3::new(x, y, z));
        }
        control_points.push(row);
    }
    let nurbs = NurbsSurface::new(
        2,
        2,
        knots.clone(),
        knots,
        control_points,
    )
    .expect("nurbs surface");
    let domain = SurfaceDomain::from_surface(&nurbs).expect("nurbs domain");
    let nurbs_for_eval = nurbs.clone();
    let delta = 0.02;
    let angular = 0.35;
    let mesh = mesh_parametric_surface(0, nurbs, domain, Deflection::new(delta, angular));
    assert!(mesh.triangles.len() > 2, "curved NURBS patch should refine");
    assert_eq!(mesh.normals.len(), mesh.vertices.len());
    for &[ia, ib, ic] in &mesh.triangles {
        let a = mesh.vertices[ia as usize];
        let b = mesh.vertices[ib as usize];
        let c = mesh.vertices[ic as usize];
        assert!((b - a).cross(c - a).length() > 0.0);
    }

    // Sample the exact NURBS surface and verify distance to the mesh.
    let (u0, u1) = domain.u;
    let (v0, v1) = domain.v;
    let samples_u = 24usize;
    let samples_v = 24usize;
    let mut max_error: f64 = 0.0;
    for iu in 0..=samples_u {
        for iv in 0..=samples_v {
            let u = u0 + (u1 - u0) * iu as f64 / samples_u as f64;
            let v = v0 + (v1 - v0) * iv as f64 / samples_v as f64;
            let point = nurbs_for_eval.eval(u, v);
            let mut best = f64::INFINITY;
            for &[ia, ib, ic] in &mesh.triangles {
                let distance = point_triangle_distance(
                    point,
                    mesh.vertices[ia as usize],
                    mesh.vertices[ib as usize],
                    mesh.vertices[ic as usize],
                );
                if distance < best {
                    best = distance;
                }
            }
            max_error = max_error.max(best);
        }
    }
    assert!(
        max_error <= delta * 1.05,
        "NURBS deviation {max_error} > {delta}"
    );
}

#[test]
fn torus_patch_mesh_satisfies_deflection_bounds() {
    let major = 4.0;
    let minor = 1.0;
    let torus = Torus::new(Point3::ORIGIN, Direction3::Z, major, minor).expect("torus");
    let domain = SurfaceDomain::from_surface(&torus)
        .expect("torus domain")
        .periodic(true, true);
    let delta = 0.05;
    let angular = 0.3;
    let mesh = mesh_parametric_surface(0, torus, domain, Deflection::new(delta, angular));
    assert!(!mesh.triangles.is_empty());
    assert!(
        mesh.is_watertight(),
        "torus mesh should be watertight: {:?}",
        mesh.watertight_check()
    );

    // Exact torus distance: for a point on the mesh, project radially into
    // the tube and compare the minor radius.
    let mut max_chordal: f64 = 0.0;
    for &triangle in &mesh.triangles {
        let a = mesh.vertices[triangle[0] as usize];
        let b = mesh.vertices[triangle[1] as usize];
        let c = mesh.vertices[triangle[2] as usize];
        let centroid = Point3::new(
            (a.x + b.x + c.x) / 3.0,
            (a.y + b.y + c.y) / 3.0,
            (a.z + b.z + c.z) / 3.0,
        );
        for sample in [centroid, a.midpoint(b), b.midpoint(c), c.midpoint(a)] {
            // Distance from sample to the torus surface: radial distance in
            // the tube cross-section.
            let ring_radius = (sample.x * sample.x + sample.y * sample.y).sqrt();
            let radial_delta = ring_radius - major;
            let tube_distance = (radial_delta * radial_delta + sample.z * sample.z).sqrt();
            let error = (minor - tube_distance).abs();
            // Only interior samples matter; vertices are exact.
            let is_vertex = sample.distance(a) <= CONFUSION_TOLERANCE_MM
                || sample.distance(b) <= CONFUSION_TOLERANCE_MM
                || sample.distance(c) <= CONFUSION_TOLERANCE_MM;
            if !is_vertex {
                max_chordal = max_chordal.max(error);
            }
        }
    }
    assert!(
        max_chordal <= delta + 1e-8,
        "torus chordal error {max_chordal} > {delta}"
    );
}

// ---------------------------------------------------------------------------
// Q1 tests: analytic solids
// ---------------------------------------------------------------------------

#[test]
fn analytic_box_mass_properties_match_closed_form() {
    let size = Vector3::new(2.0, 3.0, 4.0);
    let center = Point3::new(1.0, -2.0, 3.0);
    let props = box_mass_properties(size, center).expect("box");
    let volume = 24.0;
    assert_close(props.volume, volume, 1e-12, "box volume");
    assert_close(props.area, 52.0, 1e-12, "box area");
    assert_point_close(props.centroid, center, 1e-12, "box centroid");
    assert_close(props.inertia[0][0], 50.0, 1e-12, "box Ixx");
    assert_close(props.inertia[1][1], 40.0, 1e-12, "box Iyy");
    assert_close(props.inertia[2][2], 26.0, 1e-12, "box Izz");
    assert_close(props.inertia[0][1], 0.0, 1e-12, "box Ixy");
}

#[test]
fn analytic_cylinder_and_sphere_match_closed_form() {
    let radius = 2.0;
    let height = 5.0;
    let props = cylinder_mass_properties(radius, height, Point3::ORIGIN, Direction3::Z)
        .expect("cylinder");
    let volume = PI * radius * radius * height;
    assert_close(props.volume, volume, 1e-12, "cylinder volume");
    assert_close(
        props.area,
        2.0 * PI * radius * radius + 2.0 * PI * radius * height,
        1e-12,
        "cylinder area",
    );
    assert_point_close(
        props.centroid,
        Point3::new(0.0, 0.0, 0.5 * height),
        1e-12,
        "cylinder centroid",
    );
    assert_close(props.inertia[2][2], 0.5 * volume * radius * radius, 1e-12, "cylinder Izz");
    let ixx = volume * (3.0 * radius * radius + height * height) / 12.0;
    assert_close(props.inertia[0][0], ixx, 1e-12, "cylinder Ixx");
    assert_close(props.inertia[1][1], ixx, 1e-12, "cylinder Iyy");
    assert_close(props.inertia[0][1], 0.0, 1e-12, "cylinder Ixy");

    // Oriented cylinder: trace and volume/area are rotation invariant.
    let axis = direction(Vector3::new(1.0, 2.0, 3.0));
    let oriented = cylinder_mass_properties(radius, height, Point3::new(4.0, -1.0, 2.0), axis)
        .expect("oriented cylinder");
    assert_close(oriented.volume, volume, 1e-12, "oriented volume");
    assert_close(
        oriented.inertia[0][0] + oriented.inertia[1][1] + oriented.inertia[2][2],
        props.inertia[0][0] + props.inertia[1][1] + props.inertia[2][2],
        1e-12,
        "oriented inertia trace",
    );
    assert_point_close(
        oriented.centroid,
        Point3::new(4.0, -1.0, 2.0) + axis.as_vector() * (0.5 * height),
        1e-12,
        "oriented centroid",
    );

    let sphere_radius = 3.0;
    let center = Point3::new(1.0, 2.0, 3.0);
    let sphere = sphere_mass_properties(sphere_radius, center).expect("sphere");
    let sphere_volume = 4.0 / 3.0 * PI * sphere_radius.powi(3);
    assert_close(sphere.volume, sphere_volume, 1e-12, "sphere volume");
    assert_close(
        sphere.area,
        4.0 * PI * sphere_radius * sphere_radius,
        1e-12,
        "sphere area",
    );
    assert_point_close(sphere.centroid, center, 1e-12, "sphere centroid");
    let sphere_inertia = 0.4 * sphere_volume * sphere_radius * sphere_radius;
    for index in 0..3 {
        assert_close(
            sphere.inertia[index][index],
            sphere_inertia,
            1e-12,
            &format!("sphere I{index}"),
        );
    }
}

#[test]
fn analytic_truncated_cone_matches_closed_form() {
    let r1 = 2.0;
    let r2 = 1.0;
    let height = 3.0;
    let props = truncated_cone_mass_properties(r1, r2, height, Point3::ORIGIN, Direction3::Z)
        .expect("frustum");
    let volume = 7.0 * PI;
    assert_close(props.volume, volume, 1e-12, "frustum volume");
    let area = PI * (r1 * r1 + r2 * r2) + PI * (r1 + r2) * 10.0_f64.sqrt();
    assert_close(props.area, area, 1e-12, "frustum area");
    let z_centroid = 33.0 / 28.0;
    assert_point_close(
        props.centroid,
        Point3::new(0.0, 0.0, z_centroid),
        1e-12,
        "frustum centroid",
    );
    assert_close(props.inertia[2][2], 93.0 / 10.0 * PI, 1e-12, "frustum Izz");
    assert_close(props.inertia[0][0], 5223.0 / 560.0 * PI, 1e-12, "frustum Ixx");
    assert_close(props.inertia[1][1], 5223.0 / 560.0 * PI, 1e-12, "frustum Iyy");

    // A zero top radius is a cone: centroid at h/4 from the base.
    let cone = truncated_cone_mass_properties(r1, 0.0, height, Point3::ORIGIN, Direction3::Z)
        .expect("cone");
    assert_close(cone.volume, PI * r1 * r1 * height / 3.0, 1e-12, "cone volume");
    assert_point_close(
        cone.centroid,
        Point3::new(0.0, 0.0, 0.25 * height),
        1e-12,
        "cone centroid",
    );
}

// ---------------------------------------------------------------------------
// Q1 tests: triangle mesh mass properties
// ---------------------------------------------------------------------------

#[test]
fn box_mesh_mass_properties_match_analytic() {
    let size = Vector3::new(2.0, 3.0, 4.0);
    let mesh = build_box_mesh(size, Deflection::new(0.1, 0.2));
    let analytic = box_mass_properties(size, Point3::new(1.0, 1.5, 2.0)).expect("box");
    let mesh_props = mesh_mass_properties(&mesh).expect("mesh props");
    assert_close(mesh_props.volume, analytic.volume, 1e-9, "mesh box volume");
    assert_close(mesh_props.area, analytic.area, 1e-9, "mesh box area");
    assert_point_close(mesh_props.centroid, analytic.centroid, 1e-9, "mesh box centroid");
    assert_matrix_close(mesh_props.inertia, analytic.inertia, 1e-9, "mesh box inertia");

    // Inward winding still yields physical positive mass properties.
    let mut flipped = mesh.clone();
    for triangle in &mut flipped.triangles {
        triangle.swap(1, 2);
    }
    let flipped_props = triangle_mesh_mass_properties(&flipped.vertices, &flipped.triangles)
        .expect("flipped props");
    assert_close(flipped_props.volume, analytic.volume, 1e-9, "flipped volume");
    assert_point_close(flipped_props.centroid, analytic.centroid, 1e-9, "flipped centroid");
    assert_matrix_close(flipped_props.inertia, analytic.inertia, 1e-9, "flipped inertia");
}

#[test]
fn cylinder_and_sphere_meshes_match_analytic_within_tessellation_error() {
    let radius = 2.0;
    let height = 5.0;
    let fixture = build_cylinder_mesh(radius, height, 0.002, PI / 4.0);
    let analytic_cylinder =
        cylinder_mass_properties(radius, height, Point3::ORIGIN, Direction3::Z)
            .expect("cylinder analytic");
    let cylinder_props = mesh_mass_properties(&fixture.mesh).expect("cylinder mesh props");
    assert_close(cylinder_props.volume, analytic_cylinder.volume, 0.002, "cylinder mesh volume");
    assert_close(cylinder_props.area, analytic_cylinder.area, 0.002, "cylinder mesh area");
    assert_point_close(cylinder_props.centroid, analytic_cylinder.centroid, 0.001, "cylinder mesh centroid");
    for index in 0..3 {
        assert_close(
            cylinder_props.inertia[index][index],
            analytic_cylinder.inertia[index][index],
            0.01,
            &format!("cylinder mesh inertia[{index}]"),
        );
    }

    let sphere_radius = 2.0;
    let sphere_mesh = build_sphere_mesh(sphere_radius, 0.02, 0.2);
    let analytic_sphere = sphere_mass_properties(sphere_radius, Point3::ORIGIN).expect("sphere");
    let sphere_props = mesh_mass_properties(&sphere_mesh).expect("sphere mesh props");
    assert_close(sphere_props.volume, analytic_sphere.volume, 0.01, "sphere mesh volume");
    assert_close(sphere_props.area, analytic_sphere.area, 0.02, "sphere mesh area");
    assert_point_close(sphere_props.centroid, Point3::ORIGIN, 0.01, "sphere mesh centroid");
    for index in 0..3 {
        assert_close(
            sphere_props.inertia[index][index],
            analytic_sphere.inertia[index][index],
            0.03,
            &format!("sphere mesh inertia[{index}]"),
        );
    }
}

// ---------------------------------------------------------------------------
// Q4 type classification tests
// ---------------------------------------------------------------------------

struct OtherCurve;

impl Curve for OtherCurve {
    fn domain(&self) -> (f64, f64) {
        (0.0, 1.0)
    }
    fn eval(&self, t: f64) -> Point3 {
        Point3::new(t, 0.0, 0.0)
    }
    fn first_derivative(&self, _t: f64) -> Vector3 {
        Vector3::X
    }
    fn second_derivative(&self, _t: f64) -> Vector3 {
        Vector3::ZERO
    }
    fn transformed(&self, _transform: &cadpad_kernel::math::Transform3) -> Self {
        Self
    }
}

impl ClassifyCurve for OtherCurve {
    fn curve_type(&self) -> CurveType {
        CurveType::Other
    }
}

struct OtherSurface;

impl Surface for OtherSurface {
    fn domain(&self) -> ((f64, f64), (f64, f64)) {
        ((0.0, 1.0), (0.0, 1.0))
    }
    fn eval(&self, u: f64, v: f64) -> Point3 {
        Point3::new(u, v, 0.0)
    }
    fn first_derivatives(&self, _u: f64, _v: f64) -> (Vector3, Vector3) {
        (Vector3::X, Vector3::Y)
    }
    fn second_derivatives(&self, _u: f64, _v: f64) -> (Vector3, Vector3, Vector3) {
        (Vector3::ZERO, Vector3::ZERO, Vector3::ZERO)
    }
    fn transformed(&self, _transform: &cadpad_kernel::math::Transform3) -> Self {
        Self
    }
}

impl ClassifySurface for OtherSurface {
    fn surface_type(&self) -> SurfaceType {
        SurfaceType::Other
    }
}

#[test]
fn curve_and_surface_types_classify_existing_types() {
    let line = Line::new(Point3::ORIGIN, Direction3::X);
    let circle = Circle::new(Point3::ORIGIN, Direction3::Z, 1.0).expect("circle");
    let arc = circle.arc(0.0, 1.0);
    let ellipse = Ellipse::new(Point3::ORIGIN, Direction3::Z, 2.0, 1.0).expect("ellipse");
    let bezier = BezierCurve::new(vec![
        Point3::ORIGIN,
        Point3::new(1.0, 0.0, 0.0),
        Point3::new(1.0, 1.0, 0.0),
    ])
    .expect("bezier");
    let bspline = BSplineCurve::new(
        2,
        vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
        vec![
            Point3::ORIGIN,
            Point3::new(1.0, 1.0, 0.0),
            Point3::new(2.0, 0.0, 0.0),
        ],
    )
    .expect("bspline");
    let trimmed = TrimmedCurve::new(line, 0.0, 1.0);
    let helix = Helix::new(Axis3::new(Point3::ORIGIN, Direction3::Z), 1.0, 1.0).expect("helix");
    let other = OtherCurve;

    assert_eq!(classify_curve(&line), CurveType::Line);
    assert_eq!(classify_curve(&circle), CurveType::Circle);
    assert_eq!(classify_curve(&arc), CurveType::Arc);
    assert_eq!(classify_curve(&ellipse), CurveType::Ellipse);
    assert_eq!(classify_curve(&bezier), CurveType::Bezier);
    assert_eq!(classify_curve(&bspline), CurveType::Bspline);
    assert_eq!(classify_curve(&trimmed), CurveType::Trimmed);
    assert_eq!(classify_curve(&helix), CurveType::Helix);
    assert_eq!(classify_curve(&other), CurveType::Other);
    assert_eq!(line.curve_type().name(), "line");

    let plane = Plane::new(Point3::ORIGIN, Direction3::Z);
    let cylinder = Cylinder::new(Point3::ORIGIN, Direction3::Z, 1.0).expect("cylinder");
    let cone = Cone::new(Point3::ORIGIN, Direction3::Z, 0.5).expect("cone");
    let sphere = Sphere::new(Point3::ORIGIN, Direction3::Z, 1.0).expect("sphere");
    let torus = Torus::new(Point3::ORIGIN, Direction3::Z, 2.0, 0.5).expect("torus");
    let knots = vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
    let row = vec![
        Point3::new(0.0, 0.0, 0.0),
        Point3::new(0.0, 1.0, 0.0),
        Point3::new(1.0, 0.0, 1.0),
    ];
    let nurbs = NurbsSurface::new(2, 2, knots.clone(), knots, vec![row.clone(), row.clone(), row])
        .expect("nurbs");
    let extrusion = ExtrusionSurface::new(line, Vector3::Z);
    let revolution = RevolutionSurface::new(line, Axis3::new(Point3::ORIGIN, Direction3::Z));
    let offset = OffsetSurface::new(plane, 1.0);
    let other_surface = OtherSurface;

    assert_eq!(classify_surface(&plane), SurfaceType::Plane);
    assert_eq!(classify_surface(&cylinder), SurfaceType::Cylinder);
    assert_eq!(classify_surface(&cone), SurfaceType::Cone);
    assert_eq!(classify_surface(&sphere), SurfaceType::Sphere);
    assert_eq!(classify_surface(&torus), SurfaceType::Torus);
    assert_eq!(classify_surface(&nurbs), SurfaceType::Nurbs);
    assert_eq!(classify_surface(&extrusion), SurfaceType::Other);
    assert_eq!(classify_surface(&revolution), SurfaceType::Other);
    assert_eq!(classify_surface(&offset), SurfaceType::Other);
    assert_eq!(classify_surface(&other_surface), SurfaceType::Other);
    assert_eq!(torus.surface_type().name(), "torus");
}

// ---------------------------------------------------------------------------
// Q5 tests: deflection-bounded curve sampling
// ---------------------------------------------------------------------------

#[test]
fn line_sampling_uses_only_endpoints() {
    let line = Line::new(Point3::new(1.0, 2.0, 3.0), Direction3::X);
    let points = sample_curve(&line, (0.0, 5.0), 0.1);
    assert_eq!(points.len(), 2);
    assert_eq!(points[0], Point3::new(1.0, 2.0, 3.0));
    assert_eq!(points[1], Point3::new(6.0, 2.0, 3.0));
}

#[test]
fn circle_sampling_meets_chordal_bound_with_minimal_segment_count() {
    let radius = 10.0;
    let delta = 0.1;
    let circle = Circle::new(Point3::ORIGIN, Direction3::Z, radius).expect("circle");
    let points = sample_curve(&circle, (0.0, TAU), delta);
    let segments = points.len() - 1;
    let expected = (PI / (1.0 - delta / radius).acos()).ceil() as usize;
    assert_eq!(segments, expected, "circle segment count should be minimal uniform");
    let deviation = curve_polyline_max_deviation(&circle, &points, (0.0, TAU), 4096)
        .expect("deviation");
    assert!(deviation <= delta, "circle deviation {deviation} > {delta}");
    // One fewer segment violates the bound; the count is minimal.
    let fewer = segments - 1;
    let sagitta = radius * (1.0 - (PI / fewer as f64).cos());
    assert!(sagitta > delta, "expected fewer segments to violate bound");

    let arc = CurveArc::new(circle, 0.3, 2.0);
    let arc_points = sample_curve(&arc, (0.3, 2.3), 0.05);
    let arc_deviation = curve_polyline_max_deviation(&arc, &arc_points, (0.3, 2.3), 2048)
        .expect("arc deviation");
    assert!(arc_deviation <= 0.05, "arc deviation {arc_deviation} > 0.05");
    assert!(arc.sample_with_deflection((0.3, 2.3), 0.05).len() == arc_points.len());
}

#[test]
fn bspline_sampling_meets_chordal_bound_with_adaptive_point_count() {
    let curve = BSplineCurve::new(
        3,
        vec![0.0, 0.0, 0.0, 0.0, 0.5, 0.5, 1.0, 1.0, 1.0, 1.0],
        vec![
            Point3::new(0.0, 0.0, 0.0),
            Point3::new(1.5, 2.5, 0.0),
            Point3::new(2.0, -2.0, 0.5),
            Point3::new(4.0, 1.0, 0.0),
            Point3::new(5.0, -0.5, 0.2),
            Point3::new(6.0, 0.0, 0.0),
        ],
    )
    .expect("bspline");
    let delta = 0.05;
    let points = sample_curve(&curve, (0.0, 1.0), delta);
    assert!(points.len() >= 2);
    assert_eq!(points.first(), Some(&curve.eval(0.0)));
    assert_eq!(points.last(), Some(&curve.eval(1.0)));
    let deviation = curve_polyline_max_deviation(&curve, &points, (0.0, 1.0), 8192)
        .expect("deviation");
    assert!(deviation <= delta, "bspline deviation {deviation} > {delta}");
    assert!(
        points.len() < 160,
        "adaptive bspline sample count should stay modest, got {}",
        points.len()
    );
    // A much denser uniform sample must not be required: adaptive stays
    // well below a conservative uniform count for the same bound.
    let uniform_count = 120usize;
    let uniform_points: Vec<Point3> = (0..=uniform_count)
        .map(|i| curve.eval(i as f64 / uniform_count as f64))
        .collect();
    let uniform_deviation =
        curve_polyline_max_deviation(&curve, &uniform_points, (0.0, 1.0), 8192).unwrap();
    assert!(uniform_deviation <= delta);
    assert!(
        points.len() <= uniform_count + 1,
        "adaptive point count {} should not exceed dense uniform",
        points.len()
    );
}

#[test]
fn curve_arc_length_sampling_preserves_closedness_for_trimmed_curve() {
    let circle = Circle::new(Point3::ORIGIN, Direction3::Z, 2.0).expect("circle");
    let trimmed = TrimmedCurve::new(circle, 0.0, PI);
    let points = sample_curve(&trimmed, (0.0, PI), 0.01);
    assert!(points.len() > 2);
    let deviation = curve_polyline_max_deviation(&trimmed, &points, (0.0, PI), 2048).unwrap();
    assert!(deviation <= 0.01, "trimmed circle deviation {deviation}");
    assert_point_close(points[0], circle.eval(0.0), 1e-12, "trimmed start");
    assert_point_close(points[points.len() - 1], circle.eval(PI), 1e-12, "trimmed end");
}

#[test]
fn sample_curve_works_through_erased_handle() {
    let circle = Circle::new(Point3::ORIGIN, Direction3::Z, 1.0).expect("circle");
    let handle: Arc<dyn SampleCurve> = Arc::new(circle);
    let points = cadpad_kernel::analysis::sample_curve_with_policy(
        &*handle,
        (0.0, TAU),
        0.05,
        0.4,
    );
    assert!(points.len() > 2);
    assert_point_close(points[0], circle.eval(0.0), 1e-12, "handle start");
}

/// Maximum distance from the curve to an ordered polyline that follows it.
///
/// `curve_polyline_max_deviation` measures every sample against every segment,
/// which is quadratic and far too slow for thousands of points (a 72-turn
/// helix). Here the curve samples and the polyline advance together, so each
/// sample is measured against a few segments at the current position. That can
/// only overestimate the true distance (a nearer segment elsewhere is ignored),
/// so the bound it checks is never loosened.
fn walking_deviation<C: Curve + ?Sized>(
    curve: &C,
    points: &[Point3],
    range: (f64, f64),
    samples: usize,
) -> f64 {
    fn segment_distance(p: Point3, a: Point3, b: Point3) -> f64 {
        let ab = b - a;
        let length_squared = ab.dot(ab);
        let t = if length_squared > 0.0 {
            ((p - a).dot(ab) / length_squared).clamp(0.0, 1.0)
        } else {
            0.0
        };
        (p - (a + ab * t)).length()
    }
    const WINDOW: usize = 4;
    assert!(points.len() >= 2, "polyline needs two points");
    let mut current = 0usize;
    let mut maximum = 0.0f64;
    for index in 0..=samples {
        let parameter = range.0 + (range.1 - range.0) * (index as f64 / samples as f64);
        let p = curve.eval(parameter);
        let last = (current + WINDOW).min(points.len() - 2);
        let (best, distance) = (current..=last)
            .map(|k| (k, segment_distance(p, points[k], points[k + 1])))
            .fold((current, f64::INFINITY), |acc, item| if item.1 < acc.1 { item } else { acc });
        current = best;
        maximum = maximum.max(distance);
    }
    maximum
}

fn check_every_turn<C: SampleCurve>(curve: &C, t0: f64, t1: f64, bound: f64, label: &str) {
    let sweep = t1 - t0;
    let turns = sweep / TAU;
    let samples_for = |count: usize| 32 * count.max(1);

    let deflection_points = curve.sample_with_deflection((t0, t1), 0.01);
    let policy_points = curve.sample_with_policy((t0, t1), 0.01, 0.2);
    let angular_minimum = (sweep / 0.2).ceil() as usize + 1;
    assert!(
        policy_points.len() >= angular_minimum,
        "{label}: angular policy gave {} points, need {angular_minimum}",
        policy_points.len()
    );

    for (name, points) in [("deflection", deflection_points), ("policy", policy_points)] {
        assert!(
            points.len() as f64 >= 8.0 * turns,
            "{label} {name}: {} points for {turns} turns",
            points.len()
        );
        let deviation = walking_deviation(curve, &points, (t0, t1), samples_for(points.len()));
        assert!(deviation <= bound, "{label} {name}: deviation {deviation}");
        assert_point_close(points[0], curve.eval(t0), 1e-12, "first");
        assert_point_close(points[points.len() - 1], curve.eval(t1), 1e-12, "last");
    }

    let forward_deflection = curve.sample_with_deflection((t0, t1), 0.01);
    let reversed_deflection = curve.sample_with_deflection((t1, t0), 0.01);
    assert_eq!(forward_deflection.len(), reversed_deflection.len(), "{label} reversed");
    assert_point_close(reversed_deflection[0], curve.eval(t1), 1e-12, "reversed first");
    assert_point_close(
        reversed_deflection[reversed_deflection.len() - 1],
        curve.eval(t0),
        1e-12,
        "reversed last",
    );
    let forward_policy = curve.sample_with_policy((t0, t1), 0.01, 0.2);
    let reversed_policy = curve.sample_with_policy((t1, t0), 0.01, 0.2);
    assert_eq!(forward_policy.len(), reversed_policy.len(), "{label} reversed policy");
    assert_point_close(reversed_policy[0], curve.eval(t1), 1e-12, "reversed policy first");
    assert_point_close(
        reversed_policy[reversed_policy.len() - 1],
        curve.eval(t0),
        1e-12,
        "reversed policy last",
    );
}

#[test]
fn helix_sampling_follows_every_turn() {
    for pitch in [1.5, -1.5] {
        let helix =
            Helix::new(Axis3::new(Point3::ORIGIN, Direction3::Z), 3.0, pitch).expect("helix");
        for turns in [1.0, 6.0, 8.0, 16.0, 72.0, 8.25, 72.25] {
            for start in [0.0, 1.3] {
                let (t0, t1) = (start, start + TAU * turns);
                let label = format!("pitch {pitch} turns {turns} start {start}");
                check_every_turn(&helix, t0, t1, 0.01 + 1.0e-9, &format!("direct {label}"));
                let trimmed = TrimmedCurve::new(helix, t0, t1);
                check_every_turn(&trimmed, t0, t1, 0.01 + 1.0e-9, &format!("trimmed {label}"));
                let nested = TrimmedCurve::new(trimmed.clone(), t0, t1);
                check_every_turn(&nested, t0, t1, 0.01 + 1.0e-9, &format!("nested {label}"));
            }
        }
    }
}

/// Helix that relies on the default (generic adaptive) sampler.
#[derive(Clone, Copy)]
struct GenericHelix {
    radius: f64,
    rise_per_radian: f64,
}

impl Curve for GenericHelix {
    fn domain(&self) -> (f64, f64) {
        (f64::NEG_INFINITY, f64::INFINITY)
    }
    fn eval(&self, t: f64) -> Point3 {
        Point3::new(self.radius * t.cos(), self.radius * t.sin(), self.rise_per_radian * t)
    }
    fn first_derivative(&self, t: f64) -> Vector3 {
        Vector3::new(-self.radius * t.sin(), self.radius * t.cos(), self.rise_per_radian)
    }
    fn second_derivative(&self, t: f64) -> Vector3 {
        Vector3::new(-self.radius * t.cos(), -self.radius * t.sin(), 0.0)
    }
    fn transformed(&self, _transform: &cadpad_kernel::math::Transform3) -> Self {
        *self
    }
}

impl SampleCurve for GenericHelix {}

#[test]
fn generic_adaptive_sampler_follows_every_turn() {
    let helix = GenericHelix { radius: 3.0, rise_per_radian: 1.5 / TAU };
    for turns in [8.0, 16.0] {
        // The generic sampler accepts a segment at 90% of the linear bound, so
        // the true deviation stays under the bound with a small margin.
        check_every_turn(&helix, 0.0, TAU * turns, 0.01 + 1.0e-9, &format!("generic {turns}"));
        let trimmed = TrimmedCurve::new(helix, 0.0, TAU * turns);
        check_every_turn(&trimmed, 0.0, TAU * turns, 0.01 + 1.0e-9, &format!("generic trimmed {turns}"));
    }
}
