//! Deflection-driven tessellation, display buffers and binary STL triangles
//! for the analytic primitives.
use crate::DEFAULT_DEFLECTION;
use crate::features::{FeatureBoxKind, FeatureBoxShape};
use crate::finish::ChamferedHoledBoxShape;
use crate::shell::{ShellBoxShape, ShellPrismFaceKind, ShellPrismShape};
use crate::geometry::{
    BoxShape, HoledBoxShape, Mat3, MeshData, Pose, Shape, add, cross, distance, dot, normalize,
    scale, sub,
};
use crate::primitives::{
    Axis, CURVE_CIRCLE, CURVE_LINE, ConeShape, CylinderShape, CylinderWithHoleShape, SURFACE_CONE,
    SURFACE_CYLINDER, SURFACE_PLANE, SURFACE_SPHERE, SURFACE_TORUS, SphereShape, point_on_circle,
};
use crate::profile::{
    EdgeGeometry3D, ExtrudeShape, ProfileSegment, RevolveShape, arc_segment_count,
};
use crate::sweep_loft::{
    HelixSweepShape, LoftShape, SweepCylinder, SweepPiece, SweepShape, TorusArc, orthonormal_frame,
    sample_circle, sample_radial,
};
use crate::thread::ThreadedCylinderShape;
use cadpad_kernel::Point3;
use std::f64::consts::PI;

pub const MIN_CIRCLE_SEGMENTS: usize = 12;
pub const MAX_CIRCLE_SEGMENTS: usize = 512;

/// Segment count around a circle that keeps the inscribed-polygon chordal
/// error `r * (1 - cos(pi / n))` within `deflection`, clamped to a bounded
/// faceting budget and at least 12 segments.
pub fn circle_segments(radius: f64, deflection: f64) -> usize {
    let radius = radius.abs();
    if !(radius > 0.0) || !deflection.is_finite() || deflection <= 0.0 {
        return MIN_CIRCLE_SEGMENTS;
    }
    let ratio = deflection / radius;
    if ratio >= 1.0 {
        return MIN_CIRCLE_SEGMENTS;
    }
    let angle = (1.0 - ratio).acos();
    if !(angle > 0.0) {
        return MAX_CIRCLE_SEGMENTS;
    }
    let mut segments =
        ((PI / angle).ceil() as usize).clamp(MIN_CIRCLE_SEGMENTS, MAX_CIRCLE_SEGMENTS);
    while segments < MAX_CIRCLE_SEGMENTS
        && radius * (1.0 - (PI / segments as f64).cos()) > deflection
    {
        segments += 1;
    }
    segments
}

pub(crate) struct LocalMesh {
    vertices: Vec<[f64; 3]>,
    normals: Vec<[f64; 3]>,
    triangles: Vec<u32>,
    triangles_per_face: Vec<u32>,
    face_types: Vec<u32>,
    edge_segments: Vec<([f64; 3], [f64; 3])>,
    segments_per_edge: Vec<u32>,
    edge_types: Vec<u32>,
}

impl LocalMesh {
    fn new() -> Self {
        Self {
            vertices: Vec::new(),
            normals: Vec::new(),
            triangles: Vec::new(),
            triangles_per_face: Vec::new(),
            face_types: Vec::new(),
            edge_segments: Vec::new(),
            segments_per_edge: Vec::new(),
            edge_types: Vec::new(),
        }
    }

    fn begin_face(&mut self, face_type: u32) {
        self.face_types.push(face_type);
        self.triangles_per_face.push(0);
    }

    fn push_vertex(&mut self, position: [f64; 3], normal: [f64; 3]) -> u32 {
        let index = self.vertices.len() as u32;
        self.vertices.push(position);
        self.normals.push(normal);
        index
    }

    fn add_triangle(&mut self, a: u32, b: u32, c: u32) {
        self.triangles.extend_from_slice(&[a, b, c]);
        if let Some(count) = self.triangles_per_face.last_mut() {
            *count += 1;
        }
    }

    /// The surface with corners shared between faces, for measuring.
    pub(crate) fn welded(&self) -> cadpad_core::mates::types::Mesh {
        let soup = self
            .triangles
            .chunks_exact(3)
            .map(|triangle| {
                [triangle[0], triangle[1], triangle[2]]
                    .map(|index| self.vertices[index as usize].map(|value| value as f32))
            })
            .collect::<Vec<_>>();
        cadpad_core::mates::types::Mesh::from_soup(&soup)
    }

    fn add_oriented_triangle(&mut self, a: u32, b: u32, c: u32, desired: [f64; 3]) {
        let pa = self.vertices[a as usize];
        let pb = self.vertices[b as usize];
        let pc = self.vertices[c as usize];
        let normal = cross(sub(pb, pa), sub(pc, pa));
        if dot(normal, normal) <= 1.0e-24 {
            return;
        }
        if dot(normal, desired) < 0.0 {
            self.add_triangle(a, c, b);
        } else {
            self.add_triangle(a, b, c);
        }
    }
}

fn radial(axis: Axis, theta: f64) -> [f64; 3] {
    let (u, v, _) = axis.basis();
    let (sin, cos) = theta.sin_cos();
    [
        cos * u[0] + sin * v[0],
        cos * u[1] + sin * v[1],
        cos * u[2] + sin * v[2],
    ]
}

const PARALLEL_MESH_THRESHOLD: usize = 4;
const PARALLEL_FACE_THRESHOLD: usize = 16;

fn merge_local_mesh(target: &mut LocalMesh, source: LocalMesh) {
    let vertex_offset = target.vertices.len() as u32;
    target.vertices.extend(source.vertices);
    target.normals.extend(source.normals);
    target.triangles.extend(
        source
            .triangles
            .into_iter()
            .map(|index| index + vertex_offset),
    );
    target.triangles_per_face.extend(source.triangles_per_face);
    target.face_types.extend(source.face_types);
    target.edge_segments.extend(source.edge_segments);
    target.segments_per_edge.extend(source.segments_per_edge);
    target.edge_types.extend(source.edge_types);
}

fn merge_local_meshes_in_order(meshes: Vec<LocalMesh>) -> LocalMesh {
    let mut out = LocalMesh::new();
    for mesh in meshes {
        merge_local_mesh(&mut out, mesh);
    }
    out
}

/// Build per-item `LocalMesh` buffers in parallel using `std::thread::scope`
/// above `threshold`, preserving canonical item order.
fn parallel_build_chunks<T: Sync, F>(items: &[T], threshold: usize, build: F) -> Vec<LocalMesh>
where
    F: Fn(&T) -> LocalMesh + Sync,
{
    if items.len() < threshold {
        return items.iter().map(build).collect();
    }
    let workers = std::thread::available_parallelism()
        .map_or(1, |count| count.get())
        .min(items.len());
    if workers <= 1 {
        return items.iter().map(build).collect();
    }
    let chunk_size = items.len().div_ceil(workers);
    let build_ref = &build;
    std::thread::scope(|scope| {
        let handles: Vec<_> = items
            .chunks(chunk_size)
            .map(|chunk| {
                scope.spawn(move || chunk.iter().map(build_ref).collect::<Vec<LocalMesh>>())
            })
            .collect();
        let mut results = Vec::with_capacity(items.len());
        for handle in handles {
            results.extend(handle.join().expect("parallel mesh worker panicked"));
        }
        results
    })
}

fn add_circle_edge(
    mesh: &mut LocalMesh,
    center: [f64; 3],
    radius: f64,
    axis: Axis,
    segments: usize,
) {
    for index in 0..segments {
        let start = 2.0 * PI * index as f64 / segments as f64;
        let end = 2.0 * PI * (index + 1) as f64 / segments as f64;
        mesh.edge_segments.push((
            point_on_circle(center, radius, axis, start),
            point_on_circle(center, radius, axis, end),
        ));
    }
    mesh.segments_per_edge.push(segments as u32);
    mesh.edge_types.push(CURVE_CIRCLE);
}

fn build_box_local(shape: &BoxShape) -> LocalMesh {
    let mut mesh = LocalMesh::new();
    let normals = BoxShape::face_normals();
    for (face, normal) in normals.into_iter().enumerate() {
        mesh.begin_face(SURFACE_PLANE);
        let base = mesh.vertices.len() as u32;
        for corner in shape.face_corners(face) {
            mesh.push_vertex(corner, normal);
        }
        mesh.add_triangle(base, base + 1, base + 2);
        mesh.add_triangle(base, base + 2, base + 3);
    }
    for index in 0..12 {
        let (a, b) = shape.edge_endpoints(index);
        mesh.edge_segments.push((a, b));
        mesh.segments_per_edge.push(1);
        mesh.edge_types.push(CURVE_LINE);
    }
    mesh
}

fn build_shell_box_local(shape: &ShellBoxShape) -> LocalMesh {
    let mut mesh = LocalMesh::new();
    for face in &shape.faces {
        mesh.begin_face(SURFACE_PLANE);
        if face.holes.is_empty() {
            if face.outer.len() >= 3 {
                let first = face.outer[0];
                for index in 1..face.outer.len() - 1 {
                    push_planar_triangle(
                        &mut mesh,
                        face.normal,
                        [first, face.outer[index], face.outer[index + 1]],
                    );
                }
            }
            continue;
        }
        let outer: Vec<Point3> = face
            .outer
            .iter()
            .map(|point| Point3::new(point[0], point[1], point[2]))
            .collect();
        let hole_points: Vec<Vec<Point3>> = face
            .holes
            .iter()
            .map(|loop_points| {
                loop_points
                    .iter()
                    .map(|point| Point3::new(point[0], point[1], point[2]))
                    .collect()
            })
            .collect();
        let hole_refs: Vec<&[Point3]> = hole_points.iter().map(Vec::as_slice).collect();
        let exact_points: Vec<[f64; 3]> = face
            .outer
            .iter()
            .copied()
            .chain(face.holes.iter().flatten().copied())
            .collect();
        let kernel = cadpad_kernel::mesh_planar_polygon(
            &outer,
            &hole_refs,
            cadpad_kernel::Deflection::new(0.05, 0.5),
        );
        for triangle in &kernel.triangles {
            let corners = triangle.map(|index| {
                let point = kernel.vertices[index as usize];
                let raw = [point.x, point.y, point.z];
                exact_points
                    .iter()
                    .copied()
                    .min_by(|a, b| {
                        let da = dot(sub(*a, raw), sub(*a, raw));
                        let db = dot(sub(*b, raw), sub(*b, raw));
                        da.total_cmp(&db)
                    })
                    .unwrap_or(raw)
            });
            push_planar_triangle(&mut mesh, face.normal, corners);
        }
    }
    for (a, b) in &shape.edges {
        mesh.edge_segments.push((*a, *b));
        mesh.segments_per_edge.push(1);
        mesh.edge_types.push(CURVE_LINE);
    }
    mesh
}

fn emit_shell_prism_wall(
    mesh: &mut LocalMesh,
    extrude: &ExtrudeShape,
    segment: &ProfileSegment,
    samples: &[[f64; 2]],
    flip: bool,
) {
    let (u, v, _) = extrude.frame();
    let (s0, s1) = extrude.s_range();
    let sign = if flip { -1.0 } else { 1.0 };
    let count = samples.len().saturating_sub(1);
    if count == 0 {
        return;
    }
    for index in 0..count {
        let t0 = index as f64 / count as f64;
        let t1 = (index + 1) as f64 / count as f64;
        let a2 = samples[index];
        let b2 = samples[index + 1];
        let normal2_a = segment.outward_normal_at(t0);
        let normal2_b = segment.outward_normal_at(t1);
        let normal_a = scale(
            normalize(add(scale(u, normal2_a[0]), scale(v, normal2_a[1]))),
            sign,
        );
        let normal_b = scale(
            normalize(add(scale(u, normal2_b[0]), scale(v, normal2_b[1]))),
            sign,
        );
        let bottom_a = extrude.map_point(a2, s0);
        let bottom_b = extrude.map_point(b2, s0);
        let top_a = extrude.map_point(a2, s1);
        let top_b = extrude.map_point(b2, s1);
        push_wall_triangle(
            mesh,
            [bottom_a, bottom_b, top_b],
            [normal_a, normal_b, normal_b],
        );
        push_wall_triangle(
            mesh,
            [bottom_a, top_b, top_a],
            [normal_a, normal_b, normal_a],
        );
    }
}

fn emit_shell_prism_cap(
    mesh: &mut LocalMesh,
    extrude: &ExtrudeShape,
    points: &[[f64; 2]],
    s: f64,
    normal: [f64; 3],
    deflection: f64,
) {
    let outer = cap_points(extrude, points, s);
    let kernel = cadpad_kernel::mesh_planar_polygon(
        &outer,
        &[],
        cadpad_kernel::Deflection::new(deflection, 0.5),
    );
    let exact_points: Vec<[f64; 3]> = outer.iter().map(|p| [p.x, p.y, p.z]).collect();
    for triangle in &kernel.triangles {
        let corners = triangle.map(|index| {
            let point = kernel.vertices[index as usize];
            let raw = [point.x, point.y, point.z];
            exact_points
                .iter()
                .copied()
                .min_by(|a, b| {
                    let da = dot(sub(*a, raw), sub(*a, raw));
                    let db = dot(sub(*b, raw), sub(*b, raw));
                    da.total_cmp(&db)
                })
                .unwrap_or(raw)
        });
        push_planar_triangle(mesh, normal, corners);
    }
}

fn emit_shell_prism_ring_cap(
    mesh: &mut LocalMesh,
    outer_extrude: &ExtrudeShape,
    outer_points: &[[f64; 2]],
    outer_s: f64,
    inner_extrude: &ExtrudeShape,
    inner_points: &[[f64; 2]],
    inner_s: f64,
    normal: [f64; 3],
    deflection: f64,
) {
    let outer = cap_points(outer_extrude, outer_points, outer_s);
    let inner = cap_points(inner_extrude, inner_points, inner_s);
    let hole_refs: [&[Point3]; 1] = [inner.as_slice()];
    let kernel = cadpad_kernel::mesh_planar_polygon(
        &outer,
        &hole_refs,
        cadpad_kernel::Deflection::new(deflection, 0.5),
    );
    let exact_points: Vec<[f64; 3]> = outer
        .iter()
        .chain(inner.iter())
        .map(|p| [p.x, p.y, p.z])
        .collect();
    for triangle in &kernel.triangles {
        let corners = triangle.map(|index| {
            let point = kernel.vertices[index as usize];
            let raw = [point.x, point.y, point.z];
            exact_points
                .iter()
                .copied()
                .min_by(|a, b| {
                    let da = dot(sub(*a, raw), sub(*a, raw));
                    let db = dot(sub(*b, raw), sub(*b, raw));
                    da.total_cmp(&db)
                })
                .unwrap_or(raw)
        });
        push_planar_triangle(mesh, normal, corners);
    }
}

fn build_shell_prism_local(shape: &ShellPrismShape, deflection: f64) -> LocalMesh {
    let mut mesh = LocalMesh::new();
    let outer_sampled = shape.outer.profile.sampled_loops(deflection);
    let inner_sampled = shape.inner.profile.sampled_loops(deflection);
    let outer_segments = &shape.outer.profile.outer.segments;
    let inner_segments = &shape.inner.profile.outer.segments;
    let outer_range = shape.outer.s_range();
    let inner_range = shape.inner.s_range();
    for kind in &shape.faces {
        match *kind {
            ShellPrismFaceKind::OuterSide(segment) => {
                let segment_value = &outer_segments[segment];
                mesh.begin_face(if segment_value.is_arc() {
                    SURFACE_CYLINDER
                } else {
                    SURFACE_PLANE
                });
                if let Some(samples) = outer_sampled
                    .first()
                    .and_then(|loop_value| loop_value.segment_samples.get(segment))
                {
                    emit_shell_prism_wall(
                        &mut mesh,
                        &shape.outer,
                        segment_value,
                        samples,
                        false,
                    );
                }
            }
            ShellPrismFaceKind::InnerSide(segment) => {
                let segment_value = &inner_segments[segment];
                mesh.begin_face(if segment_value.is_arc() {
                    SURFACE_CYLINDER
                } else {
                    SURFACE_PLANE
                });
                if let Some(samples) = inner_sampled
                    .first()
                    .and_then(|loop_value| loop_value.segment_samples.get(segment))
                {
                    emit_shell_prism_wall(
                        &mut mesh,
                        &shape.inner,
                        segment_value,
                        samples,
                        true,
                    );
                }
            }
            ShellPrismFaceKind::OuterBottom => {
                mesh.begin_face(SURFACE_PLANE);
                if let Some(loop_value) = outer_sampled.first() {
                    emit_shell_prism_cap(
                        &mut mesh,
                        &shape.outer,
                        &loop_value.points,
                        outer_range.0,
                        [0.0, 0.0, -1.0],
                        deflection,
                    );
                }
            }
            ShellPrismFaceKind::InnerFloor => {
                mesh.begin_face(SURFACE_PLANE);
                if let Some(loop_value) = inner_sampled.first() {
                    emit_shell_prism_cap(
                        &mut mesh,
                        &shape.inner,
                        &loop_value.points,
                        inner_range.0,
                        [0.0, 0.0, 1.0],
                        deflection,
                    );
                }
            }
            ShellPrismFaceKind::OuterTop => {
                mesh.begin_face(SURFACE_PLANE);
                if let Some(loop_value) = outer_sampled.first() {
                    emit_shell_prism_cap(
                        &mut mesh,
                        &shape.outer,
                        &loop_value.points,
                        outer_range.1,
                        [0.0, 0.0, 1.0],
                        deflection,
                    );
                }
            }
            ShellPrismFaceKind::InnerCeiling => {
                mesh.begin_face(SURFACE_PLANE);
                if let Some(loop_value) = inner_sampled.first() {
                    emit_shell_prism_cap(
                        &mut mesh,
                        &shape.inner,
                        &loop_value.points,
                        inner_range.1,
                        [0.0, 0.0, -1.0],
                        deflection,
                    );
                }
            }
            ShellPrismFaceKind::TopRim => {
                mesh.begin_face(SURFACE_PLANE);
                if let (Some(outer_loop), Some(inner_loop)) =
                    (outer_sampled.first(), inner_sampled.first())
                {
                    emit_shell_prism_ring_cap(
                        &mut mesh,
                        &shape.outer,
                        &outer_loop.points,
                        outer_range.1,
                        &shape.inner,
                        &inner_loop.points,
                        inner_range.1,
                        [0.0, 0.0, 1.0],
                        deflection,
                    );
                }
            }
            ShellPrismFaceKind::BottomRim => {
                mesh.begin_face(SURFACE_PLANE);
                if let (Some(outer_loop), Some(inner_loop)) =
                    (outer_sampled.first(), inner_sampled.first())
                {
                    emit_shell_prism_ring_cap(
                        &mut mesh,
                        &shape.outer,
                        &outer_loop.points,
                        outer_range.0,
                        &shape.inner,
                        &inner_loop.points,
                        inner_range.0,
                        [0.0, 0.0, -1.0],
                        deflection,
                    );
                }
            }
        }
    }
    for edge in &shape.edges {
        push_edge_geometry(&mut mesh, edge, deflection);
    }
    mesh
}

fn build_boolean_box_local(shape: &crate::booleans::BooleanBoxShape) -> LocalMesh {
    let mut mesh = LocalMesh::new();
    for face in &shape.faces {
        mesh.begin_face(SURFACE_PLANE);
        let normal = face.normal();
        for rect in &face.rects {
            let base = mesh.vertices.len() as u32;
            for corner in face.rect_corners(rect) {
                mesh.push_vertex(corner, normal);
            }
            mesh.add_triangle(base, base + 1, base + 2);
            mesh.add_triangle(base, base + 2, base + 3);
        }
    }
    for (a, b) in &shape.edges {
        mesh.edge_segments.push((*a, *b));
        mesh.segments_per_edge.push(1);
        mesh.edge_types.push(CURVE_LINE);
    }
    mesh
}

fn build_cylinder_intersection_local(
    shape: &crate::intersections::PerpendicularCylindersShape,
    deflection: f64,
) -> LocalMesh {
    let mut mesh = LocalMesh::new();
    let m = shape.radius_u;
    let big = shape.radius_v;
    let segments = circle_segments(m.max(big), deflection).max(24);
    let mut local_neg = Vec::with_capacity(segments);
    let mut local_pos = Vec::with_capacity(segments);
    let mut local_points = Vec::with_capacity(segments);
    for index in 0..segments {
        let theta = 2.0 * PI * index as f64 / segments as f64;
        let (sin, cos) = theta.sin_cos();
        let v = m * cos;
        let w = m * sin;
        let b = (big * big - w * w).max(0.0).sqrt();
        local_neg.push([-b, v, w]);
        local_pos.push([b, v, w]);
        local_points.push([v, w]);
    }
    let eu = {
        let mut vector = [0.0; 3];
        vector[shape.axis_u] = 1.0;
        vector
    };
    let ev = {
        let mut vector = [0.0; 3];
        vector[shape.axis_v] = 1.0;
        vector
    };
    let ew = {
        let mut vector = [0.0; 3];
        vector[shape.axis_w] = 1.0;
        vector
    };
    let world = |local: [f64; 3]| shape.point(local[0], local[1], local[2]);
    let make_normal = |u: f64, v: f64, w: f64| -> [f64; 3] {
        let radial = [
            u * eu[0] + v * ev[0] + w * ew[0],
            u * eu[1] + v * ev[1] + w * ew[1],
            u * eu[2] + v * ev[2] + w * ew[2],
        ];
        normalize(radial)
    };

    // Face 0: the radius-m cylinder patch around the u axis.
    mesh.begin_face(SURFACE_CYLINDER);
    let mut negative_indices = Vec::with_capacity(segments);
    let mut positive_indices = Vec::with_capacity(segments);
    for local in &local_neg {
        let point = world(*local);
        let normal = normalize([
            local[1] * ev[0] + local[2] * ew[0],
            local[1] * ev[1] + local[2] * ew[1],
            local[1] * ev[2] + local[2] * ew[2],
        ]);
        negative_indices.push(mesh.push_vertex(point, normal));
    }
    for local in &local_pos {
        let point = world(*local);
        let normal = normalize([
            local[1] * ev[0] + local[2] * ew[0],
            local[1] * ev[1] + local[2] * ew[1],
            local[1] * ev[2] + local[2] * ew[2],
        ]);
        positive_indices.push(mesh.push_vertex(point, normal));
    }
    for index in 0..segments {
        let next = (index + 1) % segments;
        let [v0, w0] = local_points[index];
        let [v1, w1] = local_points[next];
        let desired = [
            (v0 + v1) * ev[0] + (w0 + w1) * ew[0],
            (v0 + v1) * ev[1] + (w0 + w1) * ew[1],
            (v0 + v1) * ev[2] + (w0 + w1) * ew[2],
        ];
        let neg_i = negative_indices[index];
        let neg_j = negative_indices[next];
        let pos_i = positive_indices[index];
        let pos_j = positive_indices[next];
        mesh.add_oriented_triangle(neg_i, neg_j, pos_j, desired);
        mesh.add_oriented_triangle(neg_i, pos_j, pos_i, desired);
    }

    // Faces 1 and 2: the two radius-big caps around the v axis.
    for (_face, positive) in [(1usize, true), (2usize, false)] {
        mesh.begin_face(SURFACE_CYLINDER);
        let center_local = if positive {
            [big, 0.0, 0.0]
        } else {
            [-big, 0.0, 0.0]
        };
        let center_normal = make_normal(center_local[0], 0.0, 0.0);
        let center_index = mesh.push_vertex(world(center_local), center_normal);
        let ring = if positive {
            &local_pos
        } else {
            &local_neg
        };
        let mut ring_indices = Vec::with_capacity(segments);
        for local in ring {
            let point = world(*local);
            let normal = normalize([
                local[0] * eu[0] + local[2] * ew[0],
                local[0] * eu[1] + local[2] * ew[1],
                local[0] * eu[2] + local[2] * ew[2],
            ]);
            ring_indices.push(mesh.push_vertex(point, normal));
        }
        for index in 0..segments {
            let next = (index + 1) % segments;
            let local_i = ring[index];
            let local_j = ring[next];
            let desired = [
                (center_local[0] * 2.0 + local_i[0] + local_j[0]) * eu[0]
                    + (local_i[2] + local_j[2]) * ew[0],
                (center_local[0] * 2.0 + local_i[0] + local_j[0]) * eu[1]
                    + (local_i[2] + local_j[2]) * ew[1],
                (center_local[0] * 2.0 + local_i[0] + local_j[0]) * eu[2]
                    + (local_i[2] + local_j[2]) * ew[2],
            ];
            mesh.add_oriented_triangle(
                center_index,
                ring_indices[index],
                ring_indices[next],
                desired,
            );
        }
    }
    mesh
}

fn sphere_face_basis(axis: usize, positive: bool) -> (usize, usize) {
    match (axis, positive) {
        (0, true) => (1, 2),
        (0, false) => (2, 1),
        (1, true) => (2, 0),
        (1, false) => (0, 2),
        (2, true) => (0, 1),
        _ => (1, 0),
    }
}

fn build_box_sphere_intersection_local(
    shape: &crate::intersections::BoxSphereIntersectionShape,
    deflection: f64,
) -> LocalMesh {
    let mut mesh = LocalMesh::new();
    let center = shape.center;
    let a = shape.half_extent;
    let radius = shape.radius;
    let disk_radius = shape.disk_radius();
    let base_segments = circle_segments(disk_radius, deflection);
    let n_quarter = ((base_segments + 3) / 4).max(12);
    let segments = 4 * n_quarter;
    let beta = (disk_radius / radius).clamp(-1.0, 1.0).asin();

    // Boundary circles for the six planar disk faces, in local coordinates.
    let mut circles: Vec<Vec<[f64; 3]>> = Vec::with_capacity(6);
    for face in 0..6 {
        let axis = face / 2;
        let positive = face % 2 == 1;
        let (u_axis, v_axis) = sphere_face_basis(axis, positive);
        let mut points = Vec::with_capacity(segments);
        for index in 0..segments {
            let theta = 2.0 * PI * index as f64 / segments as f64;
            let (sin, cos) = theta.sin_cos();
            let mut point = [0.0; 3];
            point[axis] = if positive { a } else { -a };
            point[u_axis] = disk_radius * cos;
            point[v_axis] = disk_radius * sin;
            points.push(point);
        }
        circles.push(points);
    }
    let face_normal = |face: usize| -> [f64; 3] {
        let mut normal = [0.0; 3];
        normal[face / 2] = if face % 2 == 1 { 1.0 } else { -1.0 };
        normal
    };
    let face_center = |face: usize| -> [f64; 3] {
        let mut point = [0.0; 3];
        point[face / 2] = if face % 2 == 1 { a } else { -a };
        point
    };

    // Six planar circular disk faces.
    for face in 0..6 {
        mesh.begin_face(SURFACE_PLANE);
        let normal = face_normal(face);
        let center_point = face_center(face);
        let center_index = mesh.push_vertex(add(center, center_point), normal);
        let mut ring_indices = Vec::with_capacity(segments);
        for local in &circles[face] {
            ring_indices.push(mesh.push_vertex(add(center, *local), normal));
        }
        for index in 0..segments {
            let next = (index + 1) % segments;
            mesh.add_oriented_triangle(
                center_index,
                ring_indices[index],
                ring_indices[next],
                normal,
            );
        }
    }

    // One spherical face assembled from eight octant patches.
    mesh.begin_face(SURFACE_SPHERE);
    let sign_list = [-1.0_f64, 1.0_f64];
    for sx in sign_list {
        for sy in sign_list {
            for sz in sign_list {
                let corner = |x: f64, y: f64, z: f64| [sx * x, sy * y, sz * z];
                let c0 = corner(a, disk_radius, 0.0);
                let c1 = corner(disk_radius, a, 0.0);
                let c2 = corner(0.0, a, disk_radius);
                let c3 = corner(0.0, disk_radius, a);
                let c4 = corner(disk_radius, 0.0, a);
                let c5 = corner(a, 0.0, disk_radius);
                let corner_index = |face: usize, point: [f64; 3]| -> usize {
                    let axis = face / 2;
                    let positive = face % 2 == 1;
                    let (u_axis, v_axis) = sphere_face_basis(axis, positive);
                    let u_value = point[u_axis];
                    let v_value = point[v_axis];
                    let q = if u_value.abs() > v_value.abs() {
                        if u_value > 0.0 { 0 } else { 2 }
                    } else if v_value > 0.0 {
                        1
                    } else {
                        3
                    };
                    (q * n_quarter) % segments
                };
                let face_x = 0 * 2 + usize::from(sx > 0.0);
                let face_y = 1 * 2 + usize::from(sy > 0.0);
                let face_z = 2 * 2 + usize::from(sz > 0.0);
                let i_c0 = corner_index(face_x, c0);
                let i_c1 = corner_index(face_y, c1);
                let i_c2 = corner_index(face_y, c2);
                let i_c3 = corner_index(face_z, c3);
                let i_c4 = corner_index(face_z, c4);
                let i_c5 = corner_index(face_x, c5);
                let face_arc = |face: usize, start: usize, end: usize| -> Vec<[f64; 3]> {
                    let forward = (end + segments - start) % segments;
                    let mut points = Vec::with_capacity(n_quarter + 1);
                    for step in 0..=n_quarter {
                        let index = if forward == n_quarter {
                            (start + step) % segments
                        } else {
                            (start + segments - step) % segments
                        };
                        points.push(circles[face][index]);
                    }
                    points
                };
                let seam = |start: [f64; 3],
                            end: [f64; 3],
                            axes: (usize, usize),
                            sign_i: f64,
                            sign_j: f64,
                            swap: bool|
                 -> Vec<[f64; 3]> {
                    let mut points = Vec::with_capacity(n_quarter + 1);
                    points.push(start);
                    for step in 1..n_quarter {
                        let phi = beta
                            + (PI / 2.0 - 2.0 * beta) * step as f64 / n_quarter as f64;
                        let (sin, cos) = phi.sin_cos();
                        let mut point = [0.0; 3];
                        if swap {
                            point[axes.0] = sign_i * radius * sin;
                            point[axes.1] = sign_j * radius * cos;
                        } else {
                            point[axes.0] = sign_i * radius * cos;
                            point[axes.1] = sign_j * radius * sin;
                        }
                        points.push(point);
                    }
                    points.push(end);
                    points
                };
                let arc0 = seam(circles[face_x][i_c0], circles[face_y][i_c1], (0, 1), sx, sy, false);
                let arc1 = face_arc(face_y, i_c1, i_c2);
                let arc2 = seam(circles[face_y][i_c2], circles[face_z][i_c3], (1, 2), sy, sz, false);
                let arc3 = face_arc(face_z, i_c3, i_c4);
                let arc4 = seam(circles[face_z][i_c4], circles[face_x][i_c5], (0, 2), sx, sz, true);
                let arc5 = face_arc(face_x, i_c5, i_c0);
                let mut loop_points: Vec<[f64; 3]> = Vec::with_capacity(6 * n_quarter);
                for arc in [arc0, arc1, arc2, arc3, arc4, arc5] {
                    loop_points.extend_from_slice(&arc[..arc.len() - 1]);
                }
                let center_local = [
                    sx * radius / 3.0_f64.sqrt(),
                    sy * radius / 3.0_f64.sqrt(),
                    sz * radius / 3.0_f64.sqrt(),
                ];
                let center_normal = normalize(center_local);
                let center_index = mesh.push_vertex(add(center, center_local), center_normal);
                let mut loop_indices = Vec::with_capacity(loop_points.len());
                for local in &loop_points {
                    let normal = normalize(*local);
                    loop_indices.push(mesh.push_vertex(add(center, *local), normal));
                }
                let count = loop_indices.len();
                for index in 0..count {
                    let next = (index + 1) % count;
                    let desired = add(
                        add(loop_points[index], loop_points[next]),
                        center_local,
                    );
                    mesh.add_oriented_triangle(
                        center_index,
                        loop_indices[index],
                        loop_indices[next],
                        desired,
                    );
                }
            }
        }
    }

    let edge_segments = circle_segments(disk_radius, deflection);
    for face in 0..6 {
        let axis = match face {
            0 => Axis::NegX,
            1 => Axis::X,
            2 => Axis::NegY,
            3 => Axis::Y,
            4 => Axis::NegZ,
            _ => Axis::Z,
        };
        add_circle_edge(
            &mut mesh,
            add(center, face_center(face)),
            disk_radius,
            axis,
            edge_segments,
        );
    }
    mesh
}

fn build_cylinder_local(shape: &CylinderShape, deflection: f64) -> LocalMesh {
    let mut mesh = LocalMesh::new();
    let axis = shape.axis;
    let d = axis.direction();
    let top_center = shape.top_center();
    let segments = circle_segments(shape.radius, deflection);

    // Lateral face.
    mesh.begin_face(SURFACE_CYLINDER);
    let bottom_base = mesh.vertices.len() as u32;
    for index in 0..segments {
        let theta = 2.0 * PI * index as f64 / segments as f64;
        let normal = radial(axis, theta);
        let point = add(shape.base, scale(normal, shape.radius));
        mesh.push_vertex(point, normal);
    }
    let top_base = mesh.vertices.len() as u32;
    for index in 0..segments {
        let theta = 2.0 * PI * index as f64 / segments as f64;
        let normal = radial(axis, theta);
        let point = add(top_center, scale(normal, shape.radius));
        mesh.push_vertex(point, normal);
    }
    for index in 0..segments {
        let next = (index + 1) % segments;
        let (b_i, b_j) = (bottom_base + index as u32, bottom_base + next as u32);
        let (t_i, t_j) = (top_base + index as u32, top_base + next as u32);
        mesh.add_triangle(b_i, b_j, t_j);
        mesh.add_triangle(b_i, t_j, t_i);
    }

    // Top cap (+d).
    mesh.begin_face(SURFACE_PLANE);
    let top_cap_base = mesh.vertices.len() as u32;
    for index in 0..segments {
        let theta = 2.0 * PI * index as f64 / segments as f64;
        let point = add(top_center, scale(radial(axis, theta), shape.radius));
        mesh.push_vertex(point, d);
    }
    for index in 1..segments - 1 {
        mesh.add_triangle(
            top_cap_base,
            top_cap_base + index as u32,
            top_cap_base + index as u32 + 1,
        );
    }

    // Bottom cap (-d).
    mesh.begin_face(SURFACE_PLANE);
    let bottom_cap_base = mesh.vertices.len() as u32;
    let down = scale(d, -1.0);
    for index in 0..segments {
        let theta = 2.0 * PI * index as f64 / segments as f64;
        let point = add(shape.base, scale(radial(axis, theta), shape.radius));
        mesh.push_vertex(point, down);
    }
    for index in 1..segments - 1 {
        mesh.add_triangle(
            bottom_cap_base,
            bottom_cap_base + index as u32 + 1,
            bottom_cap_base + index as u32,
        );
    }

    add_circle_edge(&mut mesh, shape.base, shape.radius, axis, segments);
    add_circle_edge(&mut mesh, top_center, shape.radius, axis, segments);
    mesh
}

fn reorder_local_faces(mesh: &mut LocalMesh, order: &[usize]) {
    let counts = mesh.triangles_per_face.clone();
    let types = mesh.face_types.clone();
    let mut starts = Vec::with_capacity(counts.len());
    let mut cumulative = 0usize;
    for count in &counts {
        starts.push(cumulative);
        cumulative += *count as usize;
    }
    let mut triangles = Vec::with_capacity(mesh.triangles.len());
    let mut new_counts = Vec::with_capacity(order.len());
    let mut new_types = Vec::with_capacity(order.len());
    for &face in order {
        let count = counts[face] as usize;
        let start = starts[face] * 3;
        triangles.extend_from_slice(&mesh.triangles[start..start + count * 3]);
        new_counts.push(counts[face]);
        new_types.push(types[face]);
    }
    mesh.triangles = triangles;
    mesh.triangles_per_face = new_counts;
    mesh.face_types = new_types;
}

fn build_cylinder_with_hole_local(shape: &CylinderWithHoleShape, deflection: f64) -> LocalMesh {
    let extrude = shape.extrude_shape();
    let mut mesh = build_extrude_local(&extrude, deflection);
    // Extrude face order is [start cap (bottom), end cap (top), outer wall,
    // hole wall]; cylinder-with-hole faces are [outer wall, top, bottom, hole].
    reorder_local_faces(&mut mesh, &[2, 1, 0, 3]);
    mesh
}

fn build_cone_local(shape: &ConeShape, deflection: f64) -> LocalMesh {
    let mut mesh = LocalMesh::new();
    let axis = shape.axis;
    let d = axis.direction();
    let top_center = shape.top_center();
    let r0 = shape.bottom_radius;
    let r1 = shape.top_radius;
    let delta = r1 - r0;
    let segments = circle_segments(r0.max(r1), deflection);

    let side_normal = |theta: f64| {
        let rhat = radial(axis, theta);
        normalize(add(scale(rhat, shape.height), scale(d, -delta)))
    };

    // Lateral face.
    mesh.begin_face(SURFACE_CONE);
    if r0 > 0.0 && r1 > 0.0 {
        let bottom_base = mesh.vertices.len() as u32;
        for index in 0..segments {
            let theta = 2.0 * PI * index as f64 / segments as f64;
            let point = add(shape.base, scale(radial(axis, theta), r0));
            mesh.push_vertex(point, side_normal(theta));
        }
        let top_base = mesh.vertices.len() as u32;
        for index in 0..segments {
            let theta = 2.0 * PI * index as f64 / segments as f64;
            let point = add(top_center, scale(radial(axis, theta), r1));
            mesh.push_vertex(point, side_normal(theta));
        }
        for index in 0..segments {
            let next = (index + 1) % segments;
            let (b_i, b_j) = (bottom_base + index as u32, bottom_base + next as u32);
            let (t_i, t_j) = (top_base + index as u32, top_base + next as u32);
            mesh.add_triangle(b_i, b_j, t_j);
            mesh.add_triangle(b_i, t_j, t_i);
        }
    } else if r0 > 0.0 {
        let bottom_base = mesh.vertices.len() as u32;
        for index in 0..segments {
            let theta = 2.0 * PI * index as f64 / segments as f64;
            let point = add(shape.base, scale(radial(axis, theta), r0));
            mesh.push_vertex(point, side_normal(theta));
        }
        let apex = mesh.push_vertex(top_center, d);
        for index in 0..segments {
            let next = (index + 1) % segments;
            mesh.add_triangle(bottom_base + index as u32, bottom_base + next as u32, apex);
        }
    } else {
        let apex = mesh.push_vertex(shape.base, scale(d, -1.0));
        let top_base = mesh.vertices.len() as u32;
        for index in 0..segments {
            let theta = 2.0 * PI * index as f64 / segments as f64;
            let point = add(top_center, scale(radial(axis, theta), r1));
            mesh.push_vertex(point, side_normal(theta));
        }
        for index in 0..segments {
            let next = (index + 1) % segments;
            mesh.add_triangle(apex, top_base + next as u32, top_base + index as u32);
        }
    }

    // Top cap (+d), present when the frustum is truncated.
    if r1 > 0.0 {
        mesh.begin_face(SURFACE_PLANE);
        let base = mesh.vertices.len() as u32;
        for index in 0..segments {
            let theta = 2.0 * PI * index as f64 / segments as f64;
            let point = add(top_center, scale(radial(axis, theta), r1));
            mesh.push_vertex(point, d);
        }
        for index in 1..segments - 1 {
            mesh.add_triangle(base, base + index as u32, base + index as u32 + 1);
        }
    }

    // Bottom cap (-d).
    if r0 > 0.0 {
        mesh.begin_face(SURFACE_PLANE);
        let base = mesh.vertices.len() as u32;
        let down = scale(d, -1.0);
        for index in 0..segments {
            let theta = 2.0 * PI * index as f64 / segments as f64;
            let point = add(shape.base, scale(radial(axis, theta), r0));
            mesh.push_vertex(point, down);
        }
        for index in 1..segments - 1 {
            mesh.add_triangle(base, base + index as u32 + 1, base + index as u32);
        }
    }

    if r0 > 0.0 {
        add_circle_edge(&mut mesh, shape.base, r0, axis, segments);
    }
    if r1 > 0.0 {
        add_circle_edge(&mut mesh, top_center, r1, axis, segments);
    }
    mesh
}

fn build_sphere_local(shape: &SphereShape, deflection: f64) -> LocalMesh {
    let mut mesh = LocalMesh::new();
    let axis = Axis::Z;
    let (u, v, d) = axis.basis();
    let radius = shape.radius;
    let n_lon = circle_segments(radius, deflection * 0.5).min(256);
    let n_lat = ((n_lon + 1) / 2).max(6);

    mesh.begin_face(SURFACE_SPHERE);
    let south = mesh.push_vertex(add(shape.center, scale(d, -radius)), scale(d, -1.0));
    let mut ring_bases = Vec::with_capacity(n_lat - 1);
    for ring in 1..n_lat {
        let latitude = -PI / 2.0 + PI * ring as f64 / n_lat as f64;
        let (sin_lat, cos_lat) = latitude.sin_cos();
        let ring_base = mesh.vertices.len() as u32;
        ring_bases.push(ring_base);
        for index in 0..n_lon {
            let theta = 2.0 * PI * index as f64 / n_lon as f64;
            let (sin_lon, cos_lon) = theta.sin_cos();
            let horizontal = [
                cos_lat * (cos_lon * u[0] + sin_lon * v[0]),
                cos_lat * (cos_lon * u[1] + sin_lon * v[1]),
                cos_lat * (cos_lon * u[2] + sin_lon * v[2]),
            ];
            let normal = add(horizontal, scale(d, sin_lat));
            let point = add(shape.center, scale(normal, radius));
            mesh.push_vertex(point, normal);
        }
    }
    let north = mesh.push_vertex(add(shape.center, scale(d, radius)), d);

    let first_ring = ring_bases[0];
    for index in 0..n_lon {
        let next = (index + 1) % n_lon;
        mesh.add_triangle(south, first_ring + next as u32, first_ring + index as u32);
    }
    for pair in ring_bases.windows(2) {
        let (lower, upper) = (pair[0], pair[1]);
        for index in 0..n_lon {
            let next = (index + 1) % n_lon;
            let (l_i, l_j) = (lower + index as u32, lower + next as u32);
            let (u_i, u_j) = (upper + index as u32, upper + next as u32);
            mesh.add_triangle(l_i, l_j, u_j);
            mesh.add_triangle(l_i, u_j, u_i);
        }
    }
    let last_ring = *ring_bases.last().unwrap();
    for index in 0..n_lon {
        let next = (index + 1) % n_lon;
        mesh.add_triangle(last_ring + index as u32, last_ring + next as u32, north);
    }
    mesh
}

fn push_planar_triangle(mesh: &mut LocalMesh, normal: [f64; 3], points: [[f64; 3]; 3]) {
    let ab = sub(points[1], points[0]);
    let ac = sub(points[2], points[0]);
    let n = cross(ab, ac);
    if !n.iter().all(|value| value.is_finite()) || dot(n, n) <= 1.0e-24 {
        return;
    }
    let base = mesh.vertices.len() as u32;
    for point in points {
        mesh.push_vertex(point, normal);
    }
    if dot(n, normal) < 0.0 {
        mesh.add_triangle(base, base + 2, base + 1);
    } else {
        mesh.add_triangle(base, base + 1, base + 2);
    }
}

fn push_wall_triangle(mesh: &mut LocalMesh, points: [[f64; 3]; 3], normals: [[f64; 3]; 3]) {
    let ab = sub(points[1], points[0]);
    let ac = sub(points[2], points[0]);
    let n = cross(ab, ac);
    if !n.iter().all(|value| value.is_finite()) || dot(n, n) <= 1.0e-24 {
        return;
    }
    let desired = add(add(normals[0], normals[1]), normals[2]);
    let base = mesh.vertices.len() as u32;
    for (point, normal) in points.into_iter().zip(normals) {
        mesh.push_vertex(point, normal);
    }
    if dot(n, desired) < 0.0 {
        mesh.add_triangle(base, base + 2, base + 1);
    } else {
        mesh.add_triangle(base, base + 1, base + 2);
    }
}

fn push_unique_2d(points: &mut Vec<[f64; 2]>, point: [f64; 2]) {
    if let Some(last) = points.last() {
        let dx = last[0] - point[0];
        let dy = last[1] - point[1];
        if dx * dx + dy * dy <= 1.0e-20 {
            return;
        }
    }
    points.push(point);
}

fn ray_rect_intersection(point: [f64; 2], rect: [f64; 4]) -> [f64; 2] {
    let [min_u, max_u, min_v, max_v] = rect;
    let [dx, dy] = point;
    let mut scale = f64::INFINITY;
    if dx > 1.0e-15 {
        scale = scale.min(max_u / dx);
    }
    if dx < -1.0e-15 {
        scale = scale.min(min_u / dx);
    }
    if dy > 1.0e-15 {
        scale = scale.min(max_v / dy);
    }
    if dy < -1.0e-15 {
        scale = scale.min(min_v / dy);
    }
    if !scale.is_finite() || scale <= 0.0 {
        return point;
    }
    let mut out = [dx * scale, dy * scale];
    let epsilon = 1.0e-9;
    if (out[0] - min_u).abs() < epsilon {
        out[0] = min_u;
    }
    if (out[0] - max_u).abs() < epsilon {
        out[0] = max_u;
    }
    if (out[1] - min_v).abs() < epsilon {
        out[1] = min_v;
    }
    if (out[1] - max_v).abs() < epsilon {
        out[1] = max_v;
    }
    out
}

fn build_holed_box_local(shape: &HoledBoxShape, deflection: f64) -> LocalMesh {
    let mut mesh = LocalMesh::new();
    let base = &shape.base;
    let axis = shape.hole.axis_index();
    let radius = shape.hole.radius;
    let segments = circle_segments(radius, deflection);
    let rect = shape.rect_bounds_uv();
    let [min_u, max_u, min_v, max_v] = rect;

    let mut circle_2d = Vec::with_capacity(segments);
    let mut outer_2d = Vec::with_capacity(segments);
    for index in 0..segments {
        let theta = 2.0 * PI * index as f64 / segments as f64;
        let (sin, cos) = theta.sin_cos();
        let point = [radius * cos, radius * sin];
        circle_2d.push(point);
        outer_2d.push(ray_rect_intersection([cos, sin], rect));
    }
    let corners = [
        [min_u, min_v],
        [max_u, min_v],
        [max_u, max_v],
        [min_u, max_v],
    ];
    let corner_angles: Vec<f64> = corners
        .iter()
        .map(|corner| {
            let mut angle = corner[1].atan2(corner[0]);
            if angle < 0.0 {
                angle += 2.0 * PI;
            }
            if angle >= 2.0 * PI {
                angle -= 2.0 * PI;
            }
            angle
        })
        .collect();

    for face_index in 0..7 {
        if face_index == 6 {
            mesh.begin_face(SURFACE_CYLINDER);
            let (u, v, _) = shape.hole.positive_axis().basis();
            for index in 0..segments {
                let next = (index + 1) % segments;
                let theta_a = 2.0 * PI * index as f64 / segments as f64;
                let theta_b = 2.0 * PI * next as f64 / segments as f64;
                let radial_a = add(scale(u, theta_a.cos()), scale(v, theta_a.sin()));
                let radial_b = add(scale(u, theta_b.cos()), scale(v, theta_b.sin()));
                let normal_a = scale(radial_a, -1.0);
                let normal_b = scale(radial_b, -1.0);
                let bottom_a = shape.map_uv_3d(false, circle_2d[index]);
                let bottom_b = shape.map_uv_3d(false, circle_2d[next]);
                let top_a = shape.map_uv_3d(true, circle_2d[index]);
                let top_b = shape.map_uv_3d(true, circle_2d[next]);
                push_wall_triangle(
                    &mut mesh,
                    [bottom_a, bottom_b, top_b],
                    [normal_a, normal_b, normal_b],
                );
                push_wall_triangle(
                    &mut mesh,
                    [bottom_a, top_b, top_a],
                    [normal_a, normal_b, normal_a],
                );
            }
            continue;
        }

        mesh.begin_face(SURFACE_PLANE);
        let normal = BoxShape::face_normals()[face_index];
        if face_index == 2 * axis || face_index == 2 * axis + 1 {
            let at_max = face_index == 2 * axis + 1;
            for index in 0..segments {
                let start = 2.0 * PI * index as f64 / segments as f64;
                let end = 2.0 * PI * (index + 1) as f64 / segments as f64;
                let mut cell = Vec::new();
                push_unique_2d(&mut cell, outer_2d[index]);
                let mut between: Vec<(f64, [f64; 2])> = Vec::new();
                for (corner_index, corner) in corners.iter().enumerate() {
                    let mut corner_angle = corner_angles[corner_index];
                    if index == segments - 1 && corner_angle < start {
                        corner_angle += 2.0 * PI;
                    }
                    if corner_angle > start + 1.0e-9 && corner_angle < end - 1.0e-9 {
                        between.push((corner_angle, *corner));
                    }
                }
                between.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
                for (_, corner) in between {
                    push_unique_2d(&mut cell, corner);
                }
                push_unique_2d(&mut cell, outer_2d[(index + 1) % segments]);
                push_unique_2d(&mut cell, circle_2d[(index + 1) % segments]);
                push_unique_2d(&mut cell, circle_2d[index]);
                if cell.len() >= 2 {
                    let first = cell[0];
                    let last = *cell.last().unwrap();
                    let dx = first[0] - last[0];
                    let dy = first[1] - last[1];
                    if dx * dx + dy * dy <= 1.0e-20 {
                        cell.pop();
                    }
                }
                if cell.len() < 3 {
                    continue;
                }
                let first_3d = shape.map_uv_3d(at_max, cell[0]);
                for i in 1..cell.len() - 1 {
                    let second_3d = shape.map_uv_3d(at_max, cell[i]);
                    let third_3d = shape.map_uv_3d(at_max, cell[i + 1]);
                    push_planar_triangle(&mut mesh, normal, [first_3d, second_3d, third_3d]);
                }
            }
        } else {
            let normal_axis = face_index / 2;
            let vary_axis = 3 - axis - normal_axis;
            let fixed = if face_index % 2 == 1 {
                base.max[normal_axis]
            } else {
                base.min[normal_axis]
            };
            let mut vary_values = vec![base.min[vary_axis], base.max[vary_axis]];
            for point in &outer_2d {
                let mapped = shape.map_uv_3d(false, *point);
                if (mapped[normal_axis] - fixed).abs() <= 1.0e-9 {
                    vary_values.push(mapped[vary_axis]);
                }
            }
            vary_values.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
            vary_values.dedup_by(|a, b| (*a - *b).abs() <= 1.0e-9);
            let make_point = |at_max: bool, vary: f64| {
                let mut point = [0.0; 3];
                point[axis] = if at_max {
                    base.max[axis]
                } else {
                    base.min[axis]
                };
                point[normal_axis] = fixed;
                point[vary_axis] = vary;
                point
            };
            for pair in vary_values.windows(2) {
                let low = pair[0];
                let high = pair[1];
                if high - low <= 1.0e-12 {
                    continue;
                }
                let a = make_point(false, low);
                let b = make_point(false, high);
                let c = make_point(true, high);
                let d = make_point(true, low);
                push_planar_triangle(&mut mesh, normal, [a, b, c]);
                push_planar_triangle(&mut mesh, normal, [a, c, d]);
            }
        }
    }

    for index in 0..12 {
        let (a, b) = base.edge_endpoints(index);
        mesh.edge_segments.push((a, b));
        mesh.segments_per_edge.push(1);
        mesh.edge_types.push(CURVE_LINE);
    }
    add_circle_edge(
        &mut mesh,
        shape.hole.center_on_plane(base, false),
        radius,
        shape.hole.positive_axis(),
        segments,
    );
    add_circle_edge(
        &mut mesh,
        shape.hole.center_on_plane(base, true),
        radius,
        shape.hole.positive_axis(),
        segments,
    );
    mesh
}

fn build_chamfered_holed_box_local(shape: &ChamferedHoledBoxShape, deflection: f64) -> LocalMesh {
    let mut mesh = LocalMesh::new();
    let base = &shape.base.base;
    let hole = &shape.base.hole;
    let axis = hole.axis_index();
    let axis_enum = hole.positive_axis();
    let (u, v, d) = axis_enum.basis();
    let radius = shape.radius();
    let opening = radius + shape.distance;
    let segments = circle_segments(opening.max(radius), deflection);
    let rect = shape.base.rect_bounds_uv();
    let [min_u, max_u, min_v, max_v] = rect;
    let center_min = hole.center_on_plane(base, false);
    let axial_point = |t: f64| add(center_min, scale(d, t));
    let mut unit_2d = Vec::with_capacity(segments);
    let mut outer_2d = Vec::with_capacity(segments);
    for index in 0..segments {
        let theta = 2.0 * PI * index as f64 / segments as f64;
        let (sin, cos) = theta.sin_cos();
        let point = [cos, sin];
        unit_2d.push(point);
        outer_2d.push(ray_rect_intersection(point, rect));
    }
    let corners = [
        [min_u, min_v],
        [max_u, min_v],
        [max_u, max_v],
        [min_u, max_v],
    ];
    let corner_angles: Vec<f64> = corners
        .iter()
        .map(|corner| {
            let mut angle = corner[1].atan2(corner[0]);
            if angle < 0.0 {
                angle += 2.0 * PI;
            }
            if angle >= 2.0 * PI {
                angle -= 2.0 * PI;
            }
            angle
        })
        .collect();

    for face_index in 0..6 {
        mesh.begin_face(SURFACE_PLANE);
        let normal = BoxShape::face_normals()[face_index];
        if let Some(opening_radius) = shape.face_opening_radius(face_index) {
            let at_max = face_index == 2 * axis + 1;
            let circle_2d: Vec<[f64; 2]> = unit_2d
                .iter()
                .map(|point| [point[0] * opening_radius, point[1] * opening_radius])
                .collect();
            for index in 0..segments {
                let start = 2.0 * PI * index as f64 / segments as f64;
                let end = 2.0 * PI * (index + 1) as f64 / segments as f64;
                let mut cell = Vec::new();
                push_unique_2d(&mut cell, outer_2d[index]);
                let mut between: Vec<(f64, [f64; 2])> = Vec::new();
                for (corner_index, corner) in corners.iter().enumerate() {
                    let mut corner_angle = corner_angles[corner_index];
                    if index == segments - 1 && corner_angle < start {
                        corner_angle += 2.0 * PI;
                    }
                    if corner_angle > start + 1.0e-9 && corner_angle < end - 1.0e-9 {
                        between.push((corner_angle, *corner));
                    }
                }
                between.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
                for (_, corner) in between {
                    push_unique_2d(&mut cell, corner);
                }
                push_unique_2d(&mut cell, outer_2d[(index + 1) % segments]);
                push_unique_2d(&mut cell, circle_2d[(index + 1) % segments]);
                push_unique_2d(&mut cell, circle_2d[index]);
                if cell.len() >= 2 {
                    let first = cell[0];
                    let last = *cell.last().unwrap();
                    let dx = first[0] - last[0];
                    let dy = first[1] - last[1];
                    if dx * dx + dy * dy <= 1.0e-20 {
                        cell.pop();
                    }
                }
                if cell.len() < 3 {
                    continue;
                }
                let first_3d = shape.base.map_uv_3d(at_max, cell[0]);
                for i in 1..cell.len() - 1 {
                    let second_3d = shape.base.map_uv_3d(at_max, cell[i]);
                    let third_3d = shape.base.map_uv_3d(at_max, cell[i + 1]);
                    push_planar_triangle(&mut mesh, normal, [first_3d, second_3d, third_3d]);
                }
            }
        } else {
            let normal_axis = face_index / 2;
            let vary_axis = 3 - axis - normal_axis;
            let fixed = if face_index % 2 == 1 {
                base.max[normal_axis]
            } else {
                base.min[normal_axis]
            };
            let mut vary_values = vec![base.min[vary_axis], base.max[vary_axis]];
            for point in &outer_2d {
                let mapped = shape.base.map_uv_3d(false, *point);
                if (mapped[normal_axis] - fixed).abs() <= 1.0e-9 {
                    vary_values.push(mapped[vary_axis]);
                }
            }
            vary_values.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
            vary_values.dedup_by(|a, b| (*a - *b).abs() <= 1.0e-9);
            let make_point = |at_max: bool, vary: f64| {
                let mut point = [0.0; 3];
                point[axis] = if at_max {
                    base.max[axis]
                } else {
                    base.min[axis]
                };
                point[normal_axis] = fixed;
                point[vary_axis] = vary;
                point
            };
            for pair in vary_values.windows(2) {
                let low = pair[0];
                let high = pair[1];
                if high - low <= 1.0e-12 {
                    continue;
                }
                let a = make_point(false, low);
                let b = make_point(false, high);
                let c = make_point(true, high);
                let e = make_point(true, low);
                push_planar_triangle(&mut mesh, normal, [a, b, c]);
                push_planar_triangle(&mut mesh, normal, [a, c, e]);
            }
        }
    }

    mesh.begin_face(SURFACE_CYLINDER);
    let (wall_start, wall_end) = shape.wall_range();
    for index in 0..segments {
        let next = (index + 1) % segments;
        let radial_a = add(scale(u, unit_2d[index][0]), scale(v, unit_2d[index][1]));
        let radial_b = add(scale(u, unit_2d[next][0]), scale(v, unit_2d[next][1]));
        let normal_a = scale(radial_a, -1.0);
        let normal_b = scale(radial_b, -1.0);
        let low_a = add(axial_point(wall_start), scale(radial_a, radius));
        let low_b = add(axial_point(wall_start), scale(radial_b, radius));
        let high_a = add(axial_point(wall_end), scale(radial_a, radius));
        let high_b = add(axial_point(wall_end), scale(radial_b, radius));
        push_wall_triangle(
            &mut mesh,
            [low_a, low_b, high_b],
            [normal_a, normal_b, normal_b],
        );
        push_wall_triangle(
            &mut mesh,
            [low_a, high_b, high_a],
            [normal_a, normal_b, normal_a],
        );
    }

    mesh.begin_face(SURFACE_CONE);
    let (cone_t0, cone_t1, cone_r0, cone_r1) = shape.cone_range();
    let axial_sign = if shape.at_max { 1.0 } else { -1.0 };
    for index in 0..segments {
        let next = (index + 1) % segments;
        let radial_a = add(scale(u, unit_2d[index][0]), scale(v, unit_2d[index][1]));
        let radial_b = add(scale(u, unit_2d[next][0]), scale(v, unit_2d[next][1]));
        let normal_a = normalize(add(scale(radial_a, -1.0), scale(d, axial_sign)));
        let normal_b = normalize(add(scale(radial_b, -1.0), scale(d, axial_sign)));
        let low_a = add(axial_point(cone_t0), scale(radial_a, cone_r0));
        let low_b = add(axial_point(cone_t0), scale(radial_b, cone_r0));
        let high_a = add(axial_point(cone_t1), scale(radial_a, cone_r1));
        let high_b = add(axial_point(cone_t1), scale(radial_b, cone_r1));
        push_wall_triangle(
            &mut mesh,
            [low_a, low_b, high_b],
            [normal_a, normal_b, normal_b],
        );
        push_wall_triangle(
            &mut mesh,
            [low_a, high_b, high_a],
            [normal_a, normal_b, normal_a],
        );
    }

    for index in 0..12 {
        let (a, b) = base.edge_endpoints(index);
        mesh.edge_segments.push((a, b));
        mesh.segments_per_edge.push(1);
        mesh.edge_types.push(CURVE_LINE);
    }
    for edge_index in 12..15 {
        let (t, edge_radius) = shape.circle_edge_spec(edge_index).unwrap();
        add_circle_edge(&mut mesh, axial_point(t), edge_radius, axis_enum, segments);
    }
    mesh
}


fn add_frame_circle_edge(
    mesh: &mut LocalMesh,
    center: [f64; 3],
    radius: f64,
    u: [f64; 3],
    v: [f64; 3],
    segments: usize,
) {
    for index in 0..segments {
        let start = 2.0 * PI * index as f64 / segments as f64;
        let end = 2.0 * PI * (index + 1) as f64 / segments as f64;
        mesh.edge_segments.push((
            sample_circle(center, radius, u, v, start),
            sample_circle(center, radius, u, v, end),
        ));
    }
    mesh.segments_per_edge.push(segments as u32);
    mesh.edge_types.push(CURVE_CIRCLE);
}

fn push_sweep_cylinder_local(mesh: &mut LocalMesh, segment: &SweepCylinder, deflection: f64) {
    let (u, v, d) = orthonormal_frame(segment.direction);
    let segments = circle_segments(segment.radius, deflection);
    let top_center = segment.top_center();

    mesh.begin_face(SURFACE_CYLINDER);
    let bottom_base = mesh.vertices.len() as u32;
    for index in 0..segments {
        let theta = 2.0 * PI * index as f64 / segments as f64;
        let normal = sample_radial(u, v, theta);
        let point = add(segment.base, scale(normal, segment.radius));
        mesh.push_vertex(point, normal);
    }
    let top_base = mesh.vertices.len() as u32;
    for index in 0..segments {
        let theta = 2.0 * PI * index as f64 / segments as f64;
        let normal = sample_radial(u, v, theta);
        let point = add(top_center, scale(normal, segment.radius));
        mesh.push_vertex(point, normal);
    }
    for index in 0..segments {
        let next = (index + 1) % segments;
        let (b_i, b_j) = (bottom_base + index as u32, bottom_base + next as u32);
        let (t_i, t_j) = (top_base + index as u32, top_base + next as u32);
        mesh.add_triangle(b_i, b_j, t_j);
        mesh.add_triangle(b_i, t_j, t_i);
    }

    mesh.begin_face(SURFACE_PLANE);
    let top_cap_base = mesh.vertices.len() as u32;
    for index in 0..segments {
        let theta = 2.0 * PI * index as f64 / segments as f64;
        let point = sample_circle(top_center, segment.radius, u, v, theta);
        mesh.push_vertex(point, d);
    }
    for index in 1..segments - 1 {
        mesh.add_triangle(
            top_cap_base,
            top_cap_base + index as u32,
            top_cap_base + index as u32 + 1,
        );
    }

    mesh.begin_face(SURFACE_PLANE);
    let bottom_cap_base = mesh.vertices.len() as u32;
    let down = scale(d, -1.0);
    for index in 0..segments {
        let theta = 2.0 * PI * index as f64 / segments as f64;
        let point = sample_circle(segment.base, segment.radius, u, v, theta);
        mesh.push_vertex(point, down);
    }
    for index in 1..segments - 1 {
        mesh.add_triangle(
            bottom_cap_base,
            bottom_cap_base + index as u32 + 1,
            bottom_cap_base + index as u32,
        );
    }

    add_frame_circle_edge(mesh, segment.base, segment.radius, u, v, segments);
    add_frame_circle_edge(mesh, top_center, segment.radius, u, v, segments);
}

fn torus_arc_ring_point(arc: &TorusArc, theta: f64, phi: f64) -> ([f64; 3], [f64; 3]) {
    let (u, v, axis_normal) = arc.axis.basis();
    let (sin_t, cos_t) = theta.sin_cos();
    let radial = add(scale(u, cos_t), scale(v, sin_t));
    let (sin_p, cos_p) = phi.sin_cos();
    let normal = add(scale(radial, cos_p), scale(axis_normal, sin_p));
    let point = add(
        arc.center,
        add(
            scale(radial, arc.radius + arc.profile_radius * cos_p),
            scale(axis_normal, arc.profile_radius * sin_p),
        ),
    );
    (point, normal)
}

fn push_torus_cap(
    mesh: &mut LocalMesh,
    ring: &[[f64; 3]],
    center: [f64; 3],
    normal: [f64; 3],
) {
    mesh.begin_face(SURFACE_PLANE);
    let center_index = mesh.push_vertex(center, normal);
    let ring_base = mesh.vertices.len() as u32;
    for point in ring {
        mesh.push_vertex(*point, normal);
    }
    let count = ring.len();
    for index in 0..count {
        let next = (index + 1) % count;
        mesh.add_oriented_triangle(
            center_index,
            ring_base + index as u32,
            ring_base + next as u32,
            normal,
        );
    }
}

fn build_torus_arc_local(mesh: &mut LocalMesh, arc: &TorusArc, deflection: f64) {
    let minor = circle_segments(arc.profile_radius, deflection);
    if arc.is_full() {
        let major = circle_segments(arc.radius + arc.profile_radius, deflection);
        let mut ring_points = vec![vec![[0.0; 3]; minor]; major];
        let mut ring_normals = vec![vec![[0.0; 3]; minor]; major];
        for (ring, (points, normals)) in ring_points
            .iter_mut()
            .zip(ring_normals.iter_mut())
            .enumerate()
        {
            let theta = arc.start_angle + 2.0 * PI * ring as f64 / major as f64;
            for index in 0..minor {
                let phi = 2.0 * PI * index as f64 / minor as f64;
                let (point, normal) = torus_arc_ring_point(arc, theta, phi);
                points[index] = point;
                normals[index] = normal;
            }
        }
        mesh.begin_face(SURFACE_TORUS);
        let base = mesh.vertices.len() as u32;
        for ring in 0..major {
            for index in 0..minor {
                mesh.push_vertex(ring_points[ring][index], ring_normals[ring][index]);
            }
        }
        let vertex = |ring: usize, index: usize| base + (ring * minor + index) as u32;
        for ring in 0..major {
            let next_ring = (ring + 1) % major;
            for index in 0..minor {
                let next_index = (index + 1) % minor;
                let a = vertex(ring, index);
                let b = vertex(next_ring, index);
                let c = vertex(next_ring, next_index);
                let d = vertex(ring, next_index);
                let first = add(
                    add(
                        ring_normals[ring][index],
                        ring_normals[next_ring][index],
                    ),
                    ring_normals[next_ring][next_index],
                );
                let second = add(
                    add(ring_normals[ring][index], ring_normals[next_ring][next_index]),
                    ring_normals[ring][next_index],
                );
                mesh.add_oriented_triangle(a, b, c, first);
                mesh.add_oriented_triangle(a, c, d, second);
            }
        }
        return;
    }

    let major = ((circle_segments(arc.radius + arc.profile_radius, deflection) as f64
        * arc.sweep_angle.abs()
        / (2.0 * PI))
        .ceil() as usize)
        .max(4);
    let mut ring_points = vec![vec![[0.0; 3]; minor]; major + 1];
    let mut ring_normals = vec![vec![[0.0; 3]; minor]; major + 1];
    for ring in 0..=major {
        let theta =
            arc.start_angle + arc.sweep_angle * ring as f64 / major as f64;
        for index in 0..minor {
            let phi = 2.0 * PI * index as f64 / minor as f64;
            let (point, normal) = torus_arc_ring_point(arc, theta, phi);
            ring_points[ring][index] = point;
            ring_normals[ring][index] = normal;
        }
    }
    mesh.begin_face(SURFACE_TORUS);
    let base = mesh.vertices.len() as u32;
    for ring in 0..=major {
        for index in 0..minor {
            mesh.push_vertex(ring_points[ring][index], ring_normals[ring][index]);
        }
    }
    let vertex = |ring: usize, index: usize| base + (ring * minor + index) as u32;
    for ring in 0..major {
        for index in 0..minor {
            let next_index = (index + 1) % minor;
            let a = vertex(ring, index);
            let b = vertex(ring + 1, index);
            let c = vertex(ring + 1, next_index);
            let d = vertex(ring, next_index);
            let first = add(
                add(ring_normals[ring][index], ring_normals[ring + 1][index]),
                ring_normals[ring + 1][next_index],
            );
            let second = add(
                add(ring_normals[ring][index], ring_normals[ring + 1][next_index]),
                ring_normals[ring][next_index],
            );
            mesh.add_oriented_triangle(a, b, c, first);
            mesh.add_oriented_triangle(a, c, d, second);
        }
    }
    let end_theta = arc.start_angle + arc.sweep_angle;
    let end_center = add(arc.center, scale(arc.radial(end_theta), arc.radius));
    push_torus_cap(
        mesh,
        &ring_points[major],
        end_center,
        arc.end_normal(),
    );
    let start_center = add(
        arc.center,
        scale(arc.radial(arc.start_angle), arc.radius),
    );
    push_torus_cap(
        mesh,
        &ring_points[0],
        start_center,
        arc.start_normal(),
    );
}

fn build_sweep_local(shape: &SweepShape, deflection: f64) -> LocalMesh {
    let parts = parallel_build_chunks(&shape.pieces, PARALLEL_MESH_THRESHOLD, |piece| {
        let mut part = LocalMesh::new();
        match piece {
            SweepPiece::Cylinder(segment) => {
                push_sweep_cylinder_local(&mut part, segment, deflection);
            }
            SweepPiece::Arc(arc) => {
                build_torus_arc_local(&mut part, arc, deflection);
            }
        }
        part
    });
    merge_local_meshes_in_order(parts)
}

fn build_threaded_cylinder_local(shape: &ThreadedCylinderShape, deflection: f64) -> LocalMesh {
    let mut mesh = LocalMesh::new();
    for face in shape.mesh_faces() {
        mesh.begin_face(face.face_type);
        let base = mesh.vertices.len() as u32;
        for (position, normal) in face.vertices.iter().zip(face.normals.iter()) {
            mesh.push_vertex(*position, *normal);
        }
        for triangle in face.triangles {
            mesh.add_triangle(
                base + triangle[0],
                base + triangle[1],
                base + triangle[2],
            );
        }
    }
    let segments = circle_segments(shape.cylinder.radius, deflection);
    add_circle_edge(
        &mut mesh,
        shape.cylinder.base,
        shape.cylinder.radius,
        shape.cylinder.axis,
        segments,
    );
    add_circle_edge(
        &mut mesh,
        shape.cylinder.top_center(),
        shape.cylinder.radius,
        shape.cylinder.axis,
        segments,
    );
    if let Some(bore) = shape.bore {
        add_circle_edge(
            &mut mesh,
            shape.cylinder.base,
            bore,
            shape.cylinder.axis,
            segments,
        );
        add_circle_edge(
            &mut mesh,
            shape.cylinder.top_center(),
            bore,
            shape.cylinder.axis,
            segments,
        );
    }
    mesh
}

fn build_helix_sweep_local(shape: &HelixSweepShape, deflection: f64) -> LocalMesh {
    let mut mesh = LocalMesh::new();
    for face in shape.mesh_faces(deflection) {
        mesh.begin_face(face.face_type);
        let base = mesh.vertices.len() as u32;
        for (position, normal) in face.vertices.iter().zip(face.normals.iter()) {
            mesh.push_vertex(*position, *normal);
        }
        for triangle in face.triangles {
            mesh.add_triangle(
                base + triangle[0],
                base + triangle[1],
                base + triangle[2],
            );
        }
    }
    mesh
}

fn build_section_loft_local(loft: &crate::sweep_loft::SectionLoft) -> LocalMesh {
    let mut mesh = LocalMesh::new();
    for face in &loft.faces {
        mesh.begin_face(face.surface_type);
        let base = mesh.vertices.len() as u32;
        for (position, normal) in face.vertices.iter().zip(face.normals.iter()) {
            mesh.push_vertex(*position, *normal);
        }
        for triangle in &face.triangles {
            mesh.add_triangle(
                base + triangle[0],
                base + triangle[1],
                base + triangle[2],
            );
        }
    }
    for (start, end) in &loft.edges {
        mesh.edge_segments.push((*start, *end));
        mesh.segments_per_edge.push(1);
        mesh.edge_types.push(CURVE_LINE);
    }
    mesh
}

fn build_loft_local(shape: &LoftShape, deflection: f64) -> LocalMesh {
    let mut mesh = LocalMesh::new();
    let (u, v, d) = orthonormal_frame(shape.axis);
    let max_radius = shape
        .sections
        .iter()
        .map(|section| section.radius)
        .fold(0.0_f64, f64::max)
        .max(1.0e-6);
    let segments = circle_segments(max_radius, deflection);
    let last_index = shape.sections.len() - 1;

    // Face 0: start cap (-d).
    let start_center = shape.section_center(0);
    let start_radius = shape.sections[0].radius;
    mesh.begin_face(SURFACE_PLANE);
    let start_base = mesh.vertices.len() as u32;
    let down = scale(d, -1.0);
    for index in 0..segments {
        let theta = 2.0 * PI * index as f64 / segments as f64;
        let point = sample_circle(start_center, start_radius, u, v, theta);
        mesh.push_vertex(point, down);
    }
    for index in 1..segments - 1 {
        mesh.add_triangle(
            start_base,
            start_base + index as u32 + 1,
            start_base + index as u32,
        );
    }

    // Face 1: end cap (+d).
    let end_center = shape.section_center(last_index);
    let end_radius = shape.sections[last_index].radius;
    mesh.begin_face(SURFACE_PLANE);
    let end_base = mesh.vertices.len() as u32;
    for index in 0..segments {
        let theta = 2.0 * PI * index as f64 / segments as f64;
        let point = sample_circle(end_center, end_radius, u, v, theta);
        mesh.push_vertex(point, d);
    }
    for index in 1..segments - 1 {
        mesh.add_triangle(
            end_base,
            end_base + index as u32,
            end_base + index as u32 + 1,
        );
    }

    // Side faces: one conical face per section interval.
    let pair_indices: Vec<usize> = (0..shape.sections.len() - 1).collect();
    let side_meshes = parallel_build_chunks(&pair_indices, PARALLEL_FACE_THRESHOLD, |&pair_index| {
        let mut side = LocalMesh::new();
        let r0 = shape.sections[pair_index].radius;
        let r1 = shape.sections[pair_index + 1].radius;
        let h = shape.sections[pair_index + 1].t - shape.sections[pair_index].t;
        let delta = r1 - r0;
        let bottom_center = shape.section_center(pair_index);
        let top_center = shape.section_center(pair_index + 1);
        side.begin_face(SURFACE_CONE);
        let bottom_base = side.vertices.len() as u32;
        let side_normal = |theta: f64| {
            let rhat = sample_radial(u, v, theta);
            normalize(add(scale(rhat, h), scale(d, -delta)))
        };
        for index in 0..segments {
            let theta = 2.0 * PI * index as f64 / segments as f64;
            let normal = side_normal(theta);
            let point = sample_circle(bottom_center, r0, u, v, theta);
            side.push_vertex(point, normal);
        }
        let top_base = side.vertices.len() as u32;
        for index in 0..segments {
            let theta = 2.0 * PI * index as f64 / segments as f64;
            let normal = side_normal(theta);
            let point = sample_circle(top_center, r1, u, v, theta);
            side.push_vertex(point, normal);
        }
        for index in 0..segments {
            let next = (index + 1) % segments;
            let (b_i, b_j) = (bottom_base + index as u32, bottom_base + next as u32);
            let (t_i, t_j) = (top_base + index as u32, top_base + next as u32);
            side.add_triangle(b_i, b_j, t_j);
            side.add_triangle(b_i, t_j, t_i);
        }
        side
    });
    for side in side_meshes {
        merge_local_mesh(&mut mesh, side);
    }

    add_frame_circle_edge(&mut mesh, start_center, start_radius, u, v, segments);
    add_frame_circle_edge(&mut mesh, end_center, end_radius, u, v, segments);
    mesh
}

fn cap_points(shape: &ExtrudeShape, points: &[[f64; 2]], s: f64) -> Vec<Point3> {
    points
        .iter()
        .map(|point| {
            let mapped = shape.map_point(*point, s);
            Point3::new(mapped[0], mapped[1], mapped[2])
        })
        .collect()
}

fn build_extrude_local(shape: &ExtrudeShape, deflection: f64) -> LocalMesh {
    let mut mesh = LocalMesh::new();
    let (u, v, d) = shape.frame();
    let (s0, s1) = shape.s_range();
    let sampled = shape.profile.sampled_loops(deflection);
    let cap_normals = [scale(d, -1.0), d];
    let cap_s = [s0, s1];
    for face in 0..2 {
        mesh.begin_face(SURFACE_PLANE);
        if sampled.is_empty() {
            continue;
        }
        let outer = cap_points(shape, &sampled[0].points, cap_s[face]);
        let hole_points: Vec<Vec<Point3>> = sampled
            .iter()
            .skip(1)
            .map(|loop_value| cap_points(shape, &loop_value.points, cap_s[face]))
            .collect();
        let hole_refs: Vec<&[Point3]> = hole_points.iter().map(Vec::as_slice).collect();
        let exact_points: Vec<[f64; 3]> = sampled
            .iter()
            .flat_map(|loop_value| loop_value.points.iter())
            .map(|point| shape.map_point(*point, cap_s[face]))
            .collect();
        let kernel = cadpad_kernel::mesh_planar_polygon(
            &outer,
            &hole_refs,
            cadpad_kernel::Deflection::new(deflection, 0.5),
        );
        for triangle in &kernel.triangles {
            let corners = triangle.map(|index| {
                let point = kernel.vertices[index as usize];
                let raw = [point.x, point.y, point.z];
                exact_points
                    .iter()
                    .copied()
                    .min_by(|a, b| {
                        let da = dot(sub(*a, raw), sub(*a, raw));
                        let db = dot(sub(*b, raw), sub(*b, raw));
                        da.total_cmp(&db)
                    })
                    .unwrap_or(raw)
            });
            push_planar_triangle(&mut mesh, cap_normals[face], corners);
        }
    }

    for (loop_index, (loop_value, _)) in shape.profile.loops().enumerate() {
        let loop_sampled = &sampled[loop_index];
        for (segment, samples) in loop_value
            .segments
            .iter()
            .zip(loop_sampled.segment_samples.iter())
        {
            let arc = segment.is_arc();
            mesh.begin_face(if arc { SURFACE_CYLINDER } else { SURFACE_PLANE });
            let count = samples.len().saturating_sub(1);
            for index in 0..count {
                let t0 = if count == 0 {
                    0.0
                } else {
                    index as f64 / count as f64
                };
                let t1 = if count == 0 {
                    0.0
                } else {
                    (index + 1) as f64 / count as f64
                };
                let a2 = samples[index];
                let b2 = samples[index + 1];
                let normal2_a = segment.outward_normal_at(t0);
                let normal2_b = segment.outward_normal_at(t1);
                let normal_a = normalize(add(scale(u, normal2_a[0]), scale(v, normal2_a[1])));
                let normal_b = normalize(add(scale(u, normal2_b[0]), scale(v, normal2_b[1])));
                let bottom_a = shape.map_point(a2, s0);
                let bottom_b = shape.map_point(b2, s0);
                let top_a = shape.map_point(a2, s1);
                let top_b = shape.map_point(b2, s1);
                push_wall_triangle(
                    &mut mesh,
                    [bottom_a, bottom_b, top_b],
                    [normal_a, normal_b, normal_b],
                );
                push_wall_triangle(
                    &mut mesh,
                    [bottom_a, top_b, top_a],
                    [normal_a, normal_b, normal_a],
                );
            }
        }
    }

    for edge in shape.edge_geometries() {
        push_edge_geometry(&mut mesh, &edge, deflection);
    }
    mesh
}

fn push_edge_geometry(mesh: &mut LocalMesh, edge: &EdgeGeometry3D, deflection: f64) {
    match edge {
        EdgeGeometry3D::Line { start, end } => {
            mesh.edge_segments.push((*start, *end));
            mesh.segments_per_edge.push(1);
            mesh.edge_types.push(CURVE_LINE);
        }
        EdgeGeometry3D::Arc { radius, sweep, .. } => {
            let segments = arc_segment_count(*radius, *sweep, deflection);
            for index in 0..segments {
                let a = edge.arc_point(index as f64 / segments as f64);
                let b = edge.arc_point((index + 1) as f64 / segments as f64);
                mesh.edge_segments.push((a, b));
            }
            mesh.segments_per_edge.push(segments as u32);
            mesh.edge_types.push(CURVE_CIRCLE);
        }
    }
}

fn radial_dir(shape: &RevolveShape, theta: f64) -> [f64; 3] {
    let (sin, cos) = theta.sin_cos();
    add(scale(shape.radial(), cos), scale(shape.tangential(), sin))
}

fn build_revolve_local(shape: &RevolveShape, deflection: f64) -> LocalMesh {
    let mut mesh = LocalMesh::new();
    let (min2, max2) = shape.profile.bounds_2d();
    let max_radius = max2[0].abs().max(min2[0].abs()).max(1.0e-6);
    let theta_segments = circle_segments(max_radius, deflection);
    let cell_size = (max2[0] - min2[0]).max(max2[1] - min2[1]).max(0.0);

    for (loop_value, _) in shape.profile.loops() {
        for segment in &loop_value.segments {
            match segment {
                ProfileSegment::Line { start, end } => {
                    let dr = end[0] - start[0];
                    let dy = end[1] - start[1];
                    let length = (dr * dr + dy * dy).sqrt();
                    let normal2 = if length > 1.0e-12 {
                        [dy / length, -dr / length]
                    } else {
                        [0.0, 0.0]
                    };
                    if dy.abs() <= 1.0e-9 {
                        build_revolve_planar(
                            shape,
                            *start,
                            *end,
                            normal2,
                            theta_segments,
                            &mut mesh,
                        );
                    } else if dr.abs() <= 1.0e-9 {
                        build_revolve_ring(
                            shape,
                            *start,
                            *end,
                            normal2,
                            theta_segments,
                            SURFACE_CYLINDER,
                            &mut mesh,
                        );
                    } else {
                        build_revolve_ring(
                            shape,
                            *start,
                            *end,
                            normal2,
                            theta_segments,
                            SURFACE_CONE,
                            &mut mesh,
                        );
                    }
                }
                ProfileSegment::Arc { .. } => {
                    build_revolve_torus(shape, segment, theta_segments, deflection, &mut mesh);
                }
            }
        }
    }
    let _ = cell_size;

    for edge in shape.edge_geometries() {
        push_edge_geometry(&mut mesh, &edge, deflection);
    }
    mesh
}

fn push_planar_ring(
    mesh: &mut LocalMesh,
    shape: &RevolveShape,
    radius: f64,
    y: f64,
    theta_segments: usize,
    normal: [f64; 3],
) -> u32 {
    let base = mesh.vertices.len() as u32;
    for index in 0..theta_segments {
        let theta = 2.0 * PI * index as f64 / theta_segments as f64;
        let point = shape.map_point([radius, y], theta);
        mesh.push_vertex(point, normal);
    }
    base
}

fn push_surface_ring(
    mesh: &mut LocalMesh,
    shape: &RevolveShape,
    radius: f64,
    y: f64,
    theta_segments: usize,
    normal2: [f64; 2],
) -> (u32, Vec<[f64; 3]>) {
    let base = mesh.vertices.len() as u32;
    let mut normals = Vec::with_capacity(theta_segments);
    for index in 0..theta_segments {
        let theta = 2.0 * PI * index as f64 / theta_segments as f64;
        let radial = radial_dir(shape, theta);
        let normal = normalize(add(
            scale(radial, normal2[0]),
            scale(shape.axial(), normal2[1]),
        ));
        let point = shape.map_point([radius, y], theta);
        mesh.push_vertex(point, normal);
        normals.push(normal);
    }
    (base, normals)
}

fn build_revolve_planar(
    shape: &RevolveShape,
    start: [f64; 2],
    end: [f64; 2],
    normal2: [f64; 2],
    theta_segments: usize,
    mesh: &mut LocalMesh,
) {
    mesh.begin_face(SURFACE_PLANE);
    let y = start[1];
    let radius_a = start[0].abs();
    let radius_b = end[0].abs();
    let inner = radius_a.min(radius_b);
    let outer = radius_a.max(radius_b);
    let normal = normalize(scale(shape.axial(), normal2[1]));
    if inner <= 1.0e-9 {
        let center = mesh.push_vertex(shape.map_point([0.0, y], 0.0), normal);
        let outer_base = push_planar_ring(mesh, shape, outer, y, theta_segments, normal);
        for index in 0..theta_segments {
            let next = (index + 1) % theta_segments;
            mesh.add_oriented_triangle(
                center,
                outer_base + index as u32,
                outer_base + next as u32,
                normal,
            );
        }
    } else {
        let inner_base = push_planar_ring(mesh, shape, inner, y, theta_segments, normal);
        let outer_base = push_planar_ring(mesh, shape, outer, y, theta_segments, normal);
        for index in 0..theta_segments {
            let next = (index + 1) % theta_segments;
            let i0 = inner_base + index as u32;
            let i1 = inner_base + next as u32;
            let o0 = outer_base + index as u32;
            let o1 = outer_base + next as u32;
            mesh.add_oriented_triangle(i0, o0, o1, normal);
            mesh.add_oriented_triangle(i0, o1, i1, normal);
        }
    }
}

fn build_revolve_ring(
    shape: &RevolveShape,
    start: [f64; 2],
    end: [f64; 2],
    normal2: [f64; 2],
    theta_segments: usize,
    face_type: u32,
    mesh: &mut LocalMesh,
) {
    mesh.begin_face(face_type);
    let apex_start = start[0].abs() <= 1.0e-9;
    let apex_end = end[0].abs() <= 1.0e-9;
    if apex_start {
        let apex_normal = normalize(scale(shape.axial(), normal2[1]));
        let apex = mesh.push_vertex(shape.map_point([0.0, start[1]], 0.0), apex_normal);
        let (end_base, end_normals) =
            push_surface_ring(mesh, shape, end[0].abs(), end[1], theta_segments, normal2);
        for index in 0..theta_segments {
            let next = (index + 1) % theta_segments;
            let desired = add(add(apex_normal, end_normals[index]), end_normals[next]);
            mesh.add_oriented_triangle(
                apex,
                end_base + index as u32,
                end_base + next as u32,
                desired,
            );
        }
    } else if apex_end {
        let (start_base, start_normals) = push_surface_ring(
            mesh,
            shape,
            start[0].abs(),
            start[1],
            theta_segments,
            normal2,
        );
        let apex_normal = normalize(scale(shape.axial(), normal2[1]));
        let apex = mesh.push_vertex(shape.map_point([0.0, end[1]], 0.0), apex_normal);
        for index in 0..theta_segments {
            let next = (index + 1) % theta_segments;
            let desired = add(add(start_normals[index], start_normals[next]), apex_normal);
            mesh.add_oriented_triangle(
                start_base + index as u32,
                start_base + next as u32,
                apex,
                desired,
            );
        }
    } else {
        let (start_base, start_normals) = push_surface_ring(
            mesh,
            shape,
            start[0].abs(),
            start[1],
            theta_segments,
            normal2,
        );
        let (end_base, end_normals) =
            push_surface_ring(mesh, shape, end[0].abs(), end[1], theta_segments, normal2);
        for index in 0..theta_segments {
            let next = (index + 1) % theta_segments;
            let s0 = start_base + index as u32;
            let s1 = start_base + next as u32;
            let e0 = end_base + index as u32;
            let e1 = end_base + next as u32;
            let d0 = add(
                add(start_normals[index], start_normals[next]),
                end_normals[index],
            );
            mesh.add_oriented_triangle(s0, s1, e0, d0);
            let d1 = add(
                add(start_normals[next], end_normals[next]),
                end_normals[index],
            );
            mesh.add_oriented_triangle(s1, e1, e0, d1);
        }
    }
}

fn build_revolve_torus(
    shape: &RevolveShape,
    segment: &ProfileSegment,
    theta_segments: usize,
    deflection: f64,
    mesh: &mut LocalMesh,
) {
    mesh.begin_face(SURFACE_TORUS);
    let full = segment.is_full_circle();
    let samples = segment.sample_points(deflection);
    let total = samples.len();
    let phi_count = if full { total.saturating_sub(1) } else { total };
    let mut bases = Vec::with_capacity(phi_count);
    for phi_index in 0..phi_count {
        let t = if full {
            phi_index as f64 / phi_count as f64
        } else if phi_count <= 1 {
            0.0
        } else {
            phi_index as f64 / (phi_count - 1) as f64
        };
        let uv = samples[phi_index];
        let normal2 = segment.outward_normal_at(t);
        let base = mesh.vertices.len() as u32;
        bases.push(base);
        for theta_index in 0..theta_segments {
            let theta = 2.0 * PI * theta_index as f64 / theta_segments as f64;
            let radial = radial_dir(shape, theta);
            let normal = normalize(add(
                scale(radial, normal2[0]),
                scale(shape.axial(), normal2[1]),
            ));
            let point = shape.map_point(uv, theta);
            mesh.push_vertex(point, normal);
        }
    }
    let phi_edges: Vec<(usize, usize)> = if full {
        (0..phi_count)
            .map(|index| (index, (index + 1) % phi_count))
            .collect()
    } else {
        (0..phi_count.saturating_sub(1))
            .map(|index| (index, index + 1))
            .collect()
    };
    for (first, second) in phi_edges {
        let base_a = bases[first];
        let base_b = bases[second];
        for index in 0..theta_segments {
            let next = (index + 1) % theta_segments;
            let a0 = base_a + index as u32;
            let a1 = base_a + next as u32;
            let b0 = base_b + index as u32;
            let b1 = base_b + next as u32;
            let na0 = mesh.normals[a0 as usize];
            let na1 = mesh.normals[a1 as usize];
            let nb0 = mesh.normals[b0 as usize];
            let nb1 = mesh.normals[b1 as usize];
            mesh.add_oriented_triangle(a0, a1, b1, add(add(na0, na1), nb1));
            mesh.add_oriented_triangle(a0, b1, b0, add(add(na0, nb1), nb0));
        }
    }
}

fn feature_uv_at(holed: &HoledBoxShape, axis: usize, axial: f64, uv: [f64; 2]) -> [f64; 3] {
    let mut point = holed.map_uv_3d(false, uv);
    point[axis] = axial;
    point
}

fn push_quad_triangles(mesh: &mut LocalMesh, corners: [[f64; 3]; 4], normal: [f64; 3]) {
    push_planar_triangle(mesh, normal, [corners[0], corners[1], corners[2]]);
    push_planar_triangle(mesh, normal, [corners[0], corners[2], corners[3]]);
}

fn push_split_side_face(
    mesh: &mut LocalMesh,
    holed: &HoledBoxShape,
    face_index: usize,
    segments: usize,
) {
    let base = &holed.base;
    let axis = holed.hole.axis_index();
    let rect = holed.rect_bounds_uv();
    let mut outer_2d = Vec::with_capacity(segments);
    for index in 0..segments {
        let theta = 2.0 * PI * index as f64 / segments as f64;
        let (sin, cos) = theta.sin_cos();
        outer_2d.push(ray_rect_intersection([cos, sin], rect));
    }
    let normal = BoxShape::face_normals()[face_index];
    mesh.begin_face(SURFACE_PLANE);
    let normal_axis = face_index / 2;
    let vary_axis = 3 - axis - normal_axis;
    let fixed = if face_index % 2 == 1 {
        base.max[normal_axis]
    } else {
        base.min[normal_axis]
    };
    let mut vary_values = vec![base.min[vary_axis], base.max[vary_axis]];
    for point in &outer_2d {
        let mapped = holed.map_uv_3d(false, *point);
        if (mapped[normal_axis] - fixed).abs() <= 1.0e-9 {
            vary_values.push(mapped[vary_axis]);
        }
    }
    vary_values.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    vary_values.dedup_by(|a, b| (*a - *b).abs() <= 1.0e-9);
    let make_point = |at_max: bool, vary: f64| {
        let mut point = [0.0; 3];
        point[axis] = if at_max {
            base.max[axis]
        } else {
            base.min[axis]
        };
        point[normal_axis] = fixed;
        point[vary_axis] = vary;
        point
    };
    for pair in vary_values.windows(2) {
        let low = pair[0];
        let high = pair[1];
        if high - low <= 1.0e-12 {
            continue;
        }
        let a = make_point(false, low);
        let b = make_point(false, high);
        let c = make_point(true, high);
        let d = make_point(true, low);
        push_quad_triangles(mesh, [a, b, c, d], normal);
    }
}

fn push_circular_hole_face(
    mesh: &mut LocalMesh,
    holed: &HoledBoxShape,
    face_index: usize,
    axial: f64,
    radius: f64,
    segments: usize,
) {
    let axis = holed.hole.axis_index();
    let rect = holed.rect_bounds_uv();
    let [min_u, max_u, min_v, max_v] = rect;
    let mut circle_2d = Vec::with_capacity(segments);
    let mut outer_2d = Vec::with_capacity(segments);
    for index in 0..segments {
        let theta = 2.0 * PI * index as f64 / segments as f64;
        let (sin, cos) = theta.sin_cos();
        let point = [radius * cos, radius * sin];
        circle_2d.push(point);
        outer_2d.push(ray_rect_intersection([cos, sin], rect));
    }
    let corners = [
        [min_u, min_v],
        [max_u, min_v],
        [max_u, max_v],
        [min_u, max_v],
    ];
    let corner_angles: Vec<f64> = corners
        .iter()
        .map(|corner| {
            let mut angle = corner[1].atan2(corner[0]);
            if angle < 0.0 {
                angle += 2.0 * PI;
            }
            if angle >= 2.0 * PI {
                angle -= 2.0 * PI;
            }
            angle
        })
        .collect();
    let normal = BoxShape::face_normals()[face_index];
    mesh.begin_face(SURFACE_PLANE);
    for index in 0..segments {
        let start = 2.0 * PI * index as f64 / segments as f64;
        let end = 2.0 * PI * (index + 1) as f64 / segments as f64;
        let mut cell = Vec::new();
        push_unique_2d(&mut cell, outer_2d[index]);
        let mut between: Vec<(f64, [f64; 2])> = Vec::new();
        for (corner_index, corner) in corners.iter().enumerate() {
            let mut corner_angle = corner_angles[corner_index];
            if index == segments - 1 && corner_angle < start {
                corner_angle += 2.0 * PI;
            }
            if corner_angle > start + 1.0e-9 && corner_angle < end - 1.0e-9 {
                between.push((corner_angle, *corner));
            }
        }
        between.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
        for (_, corner) in between {
            push_unique_2d(&mut cell, corner);
        }
        push_unique_2d(&mut cell, outer_2d[(index + 1) % segments]);
        push_unique_2d(&mut cell, circle_2d[(index + 1) % segments]);
        push_unique_2d(&mut cell, circle_2d[index]);
        if cell.len() >= 2 {
            let first = cell[0];
            let last = *cell.last().unwrap();
            let dx = first[0] - last[0];
            let dy = first[1] - last[1];
            if dx * dx + dy * dy <= 1.0e-20 {
                cell.pop();
            }
        }
        if cell.len() < 3 {
            continue;
        }
        let first_3d = feature_uv_at(holed, axis, axial, cell[0]);
        for i in 1..cell.len() - 1 {
            let second_3d = feature_uv_at(holed, axis, axial, cell[i]);
            let third_3d = feature_uv_at(holed, axis, axial, cell[i + 1]);
            push_planar_triangle(mesh, normal, [first_3d, second_3d, third_3d]);
        }
    }
}

fn push_cavity_cylinder_wall(
    mesh: &mut LocalMesh,
    holed: &HoledBoxShape,
    axial_bottom: f64,
    axial_top: f64,
    radius: f64,
    segments: usize,
) {
    let axis = holed.hole.axis_index();
    let positive = holed.hole.positive_axis();
    let (u, v, _) = positive.basis();
    for index in 0..segments {
        let next = (index + 1) % segments;
        let theta_a = 2.0 * PI * index as f64 / segments as f64;
        let theta_b = 2.0 * PI * next as f64 / segments as f64;
        let radial_a = add(scale(u, theta_a.cos()), scale(v, theta_a.sin()));
        let radial_b = add(scale(u, theta_b.cos()), scale(v, theta_b.sin()));
        let normal_a = scale(radial_a, -1.0);
        let normal_b = scale(radial_b, -1.0);
        let uv_a = [radius * theta_a.cos(), radius * theta_a.sin()];
        let uv_b = [radius * theta_b.cos(), radius * theta_b.sin()];
        let bottom_a = feature_uv_at(holed, axis, axial_bottom, uv_a);
        let bottom_b = feature_uv_at(holed, axis, axial_bottom, uv_b);
        let top_a = feature_uv_at(holed, axis, axial_top, uv_a);
        let top_b = feature_uv_at(holed, axis, axial_top, uv_b);
        push_wall_triangle(
            mesh,
            [bottom_a, bottom_b, top_b],
            [normal_a, normal_b, normal_b],
        );
        push_wall_triangle(
            mesh,
            [bottom_a, top_b, top_a],
            [normal_a, normal_b, normal_a],
        );
    }
}

fn push_cavity_cone_wall(
    mesh: &mut LocalMesh,
    holed: &HoledBoxShape,
    axial_bottom: f64,
    axial_top: f64,
    bottom_radius: f64,
    top_radius: f64,
    segments: usize,
) {
    let axis = holed.hole.axis_index();
    let positive = holed.hole.positive_axis();
    let (u, v, d) = positive.basis();
    let height = axial_top - axial_bottom;
    let delta = top_radius - bottom_radius;
    let side_normal = |theta: f64| {
        let radial = add(scale(u, theta.cos()), scale(v, theta.sin()));
        normalize(add(scale(radial, -height), scale(d, delta)))
    };
    for index in 0..segments {
        let next = (index + 1) % segments;
        let theta_a = 2.0 * PI * index as f64 / segments as f64;
        let theta_b = 2.0 * PI * next as f64 / segments as f64;
        let bottom_a = feature_uv_at(
            holed,
            axis,
            axial_bottom,
            [bottom_radius * theta_a.cos(), bottom_radius * theta_a.sin()],
        );
        let bottom_b = feature_uv_at(
            holed,
            axis,
            axial_bottom,
            [bottom_radius * theta_b.cos(), bottom_radius * theta_b.sin()],
        );
        let top_a = feature_uv_at(
            holed,
            axis,
            axial_top,
            [top_radius * theta_a.cos(), top_radius * theta_a.sin()],
        );
        let top_b = feature_uv_at(
            holed,
            axis,
            axial_top,
            [top_radius * theta_b.cos(), top_radius * theta_b.sin()],
        );
        let na = side_normal(theta_a);
        let nb = side_normal(theta_b);
        push_wall_triangle(mesh, [bottom_a, bottom_b, top_b], [na, nb, nb]);
        push_wall_triangle(mesh, [bottom_a, top_b, top_a], [na, nb, na]);
    }
}

fn push_annulus_face(
    mesh: &mut LocalMesh,
    holed: &HoledBoxShape,
    axial: f64,
    inner_radius: f64,
    outer_radius: f64,
    segments: usize,
    normal: [f64; 3],
) {
    let axis = holed.hole.axis_index();
    for index in 0..segments {
        let next = (index + 1) % segments;
        let theta_a = 2.0 * PI * index as f64 / segments as f64;
        let theta_b = 2.0 * PI * next as f64 / segments as f64;
        let outer_a = feature_uv_at(
            holed,
            axis,
            axial,
            [outer_radius * theta_a.cos(), outer_radius * theta_a.sin()],
        );
        let outer_b = feature_uv_at(
            holed,
            axis,
            axial,
            [outer_radius * theta_b.cos(), outer_radius * theta_b.sin()],
        );
        let inner_a = feature_uv_at(
            holed,
            axis,
            axial,
            [inner_radius * theta_a.cos(), inner_radius * theta_a.sin()],
        );
        let inner_b = feature_uv_at(
            holed,
            axis,
            axial,
            [inner_radius * theta_b.cos(), inner_radius * theta_b.sin()],
        );
        push_planar_triangle(mesh, normal, [outer_a, outer_b, inner_b]);
        push_planar_triangle(mesh, normal, [outer_a, inner_b, inner_a]);
    }
}

fn circle_center_at(hole: &crate::primitives::HoleSpec, base: &BoxShape, axial: f64) -> [f64; 3] {
    let mut center = hole.center_on_plane(base, false);
    center[hole.axis_index()] = axial;
    center
}

fn build_feature_box_local(shape: &FeatureBoxShape, deflection: f64) -> LocalMesh {
    match &shape.kind {
        FeatureBoxKind::Offset { .. } => build_box_local(&shape.expanded_box().unwrap()),
        FeatureBoxKind::Pocket { size, at, depth } => {
            let mut mesh = LocalMesh::new();
            let base = &shape.base;
            let px0 = at[0] - size[0] * 0.5;
            let px1 = at[0] + size[0] * 0.5;
            let py0 = at[1] - size[1] * 0.5;
            let py1 = at[1] + size[1] * 0.5;
            let z_top = base.max[2];
            let z_floor = z_top - *depth;
            let xs = [base.min[0], px0, px1, base.max[0]];
            let ys = [base.min[1], py0, py1, base.max[1]];
            // Box side faces split to match the top/bottom grid boundaries.
            mesh.begin_face(SURFACE_PLANE);
            for pair in ys.windows(2) {
                let corners = [
                    [base.min[0], pair[0], base.min[2]],
                    [base.min[0], pair[1], base.min[2]],
                    [base.min[0], pair[1], base.max[2]],
                    [base.min[0], pair[0], base.max[2]],
                ];
                push_quad_triangles(&mut mesh, corners, BoxShape::face_normals()[0]);
            }
            mesh.begin_face(SURFACE_PLANE);
            for pair in ys.windows(2) {
                let corners = [
                    [base.max[0], pair[0], base.min[2]],
                    [base.max[0], pair[1], base.min[2]],
                    [base.max[0], pair[1], base.max[2]],
                    [base.max[0], pair[0], base.max[2]],
                ];
                push_quad_triangles(&mut mesh, corners, BoxShape::face_normals()[1]);
            }
            mesh.begin_face(SURFACE_PLANE);
            for pair in xs.windows(2) {
                let corners = [
                    [pair[0], base.min[1], base.min[2]],
                    [pair[1], base.min[1], base.min[2]],
                    [pair[1], base.min[1], base.max[2]],
                    [pair[0], base.min[1], base.max[2]],
                ];
                push_quad_triangles(&mut mesh, corners, BoxShape::face_normals()[2]);
            }
            mesh.begin_face(SURFACE_PLANE);
            for pair in xs.windows(2) {
                let corners = [
                    [pair[0], base.max[1], base.min[2]],
                    [pair[1], base.max[1], base.min[2]],
                    [pair[1], base.max[1], base.max[2]],
                    [pair[0], base.max[1], base.max[2]],
                ];
                push_quad_triangles(&mut mesh, corners, BoxShape::face_normals()[3]);
            }
            // Bottom face split into a 3x3 grid to match the side faces.
            mesh.begin_face(SURFACE_PLANE);
            let bottom_normal = BoxShape::face_normals()[4];
            for ix in 0..3 {
                for iy in 0..3 {
                    let x0 = xs[ix];
                    let x1 = xs[ix + 1];
                    let y0 = ys[iy];
                    let y1 = ys[iy + 1];
                    let a = [x0, y0, base.min[2]];
                    let b = [x1, y0, base.min[2]];
                    let c = [x1, y1, base.min[2]];
                    let d = [x0, y1, base.min[2]];
                    push_quad_triangles(&mut mesh, [a, b, c, d], bottom_normal);
                }
            }
            // Top face split into a 3x3 grid minus the pocket opening.
            mesh.begin_face(SURFACE_PLANE);
            let normal = BoxShape::face_normals()[5];
            for ix in 0..3 {
                for iy in 0..3 {
                    if ix == 1 && iy == 1 {
                        continue;
                    }
                    let x0 = xs[ix];
                    let x1 = xs[ix + 1];
                    let y0 = ys[iy];
                    let y1 = ys[iy + 1];
                    let a = [x0, y0, z_top];
                    let b = [x1, y0, z_top];
                    let c = [x1, y1, z_top];
                    let d = [x0, y1, z_top];
                    push_quad_triangles(&mut mesh, [a, b, c, d], normal);
                }
            }
            // Pocket floor.
            mesh.begin_face(SURFACE_PLANE);
            let floor = [
                [px0, py0, z_floor],
                [px1, py0, z_floor],
                [px1, py1, z_floor],
                [px0, py1, z_floor],
            ];
            push_planar_triangle(&mut mesh, [0.0, 0.0, 1.0], [floor[0], floor[1], floor[2]]);
            push_planar_triangle(&mut mesh, [0.0, 0.0, 1.0], [floor[0], floor[2], floor[3]]);
            // Four pocket walls.
            let walls: [([[f64; 3]; 4], [f64; 3]); 4] = [
                (
                    [
                        [px0, py0, z_floor],
                        [px0, py1, z_floor],
                        [px0, py1, z_top],
                        [px0, py0, z_top],
                    ],
                    [1.0, 0.0, 0.0],
                ),
                (
                    [
                        [px1, py0, z_floor],
                        [px1, py1, z_floor],
                        [px1, py1, z_top],
                        [px1, py0, z_top],
                    ],
                    [-1.0, 0.0, 0.0],
                ),
                (
                    [
                        [px0, py0, z_floor],
                        [px1, py0, z_floor],
                        [px1, py0, z_top],
                        [px0, py0, z_top],
                    ],
                    [0.0, 1.0, 0.0],
                ),
                (
                    [
                        [px0, py1, z_floor],
                        [px1, py1, z_floor],
                        [px1, py1, z_top],
                        [px0, py1, z_top],
                    ],
                    [0.0, -1.0, 0.0],
                ),
            ];
            for (corners, normal) in walls {
                mesh.begin_face(SURFACE_PLANE);
                push_planar_triangle(&mut mesh, normal, [corners[0], corners[1], corners[2]]);
                push_planar_triangle(&mut mesh, normal, [corners[0], corners[2], corners[3]]);
            }
            for index in 0..24 {
                let (a, b) = shape.pocket_edge_endpoints(index);
                mesh.edge_segments.push((a, b));
                mesh.segments_per_edge.push(1);
                mesh.edge_types.push(CURVE_LINE);
            }
            mesh
        }
        FeatureBoxKind::Counterbore { radius, depth } => {
            let mut mesh = LocalMesh::new();
            let base = &shape.base;
            let hole = shape.hole_ref().unwrap();
            let holed = HoledBoxShape {
                base: base.clone(),
                hole: hole.clone(),
            };
            let axis = hole.axis_index();
            let bottom_axial = base.min[axis];
            let top_axial = base.max[axis];
            let floor_axial = top_axial - depth;
            let r = hole.radius;
            let segments = circle_segments(r.max(*radius), deflection);
            for face in 0..6 {
                if face == 2 * axis {
                    push_circular_hole_face(&mut mesh, &holed, face, bottom_axial, r, segments);
                } else if face == 2 * axis + 1 {
                    push_circular_hole_face(&mut mesh, &holed, face, top_axial, *radius, segments);
                } else {
                    push_split_side_face(&mut mesh, &holed, face, segments);
                }
            }
            mesh.begin_face(SURFACE_CYLINDER);
            push_cavity_cylinder_wall(&mut mesh, &holed, bottom_axial, floor_axial, r, segments);
            mesh.begin_face(SURFACE_CYLINDER);
            push_cavity_cylinder_wall(&mut mesh, &holed, floor_axial, top_axial, *radius, segments);
            mesh.begin_face(SURFACE_PLANE);
            push_annulus_face(
                &mut mesh,
                &holed,
                floor_axial,
                r,
                *radius,
                segments,
                hole.positive_axis().direction(),
            );
            for index in 0..12 {
                let (a, b) = base.edge_endpoints(index);
                mesh.edge_segments.push((a, b));
                mesh.segments_per_edge.push(1);
                mesh.edge_types.push(CURVE_LINE);
            }
            add_circle_edge(
                &mut mesh,
                hole.center_on_plane(base, false),
                r,
                hole.positive_axis(),
                segments,
            );
            add_circle_edge(
                &mut mesh,
                hole.center_on_plane(base, true),
                *radius,
                hole.positive_axis(),
                segments,
            );
            add_circle_edge(
                &mut mesh,
                circle_center_at(hole, base, floor_axial),
                *radius,
                hole.positive_axis(),
                segments,
            );
            add_circle_edge(
                &mut mesh,
                circle_center_at(hole, base, floor_axial),
                r,
                hole.positive_axis(),
                segments,
            );
            mesh
        }
        FeatureBoxKind::Countersink { radius, depth, .. } => {
            let mut mesh = LocalMesh::new();
            let base = &shape.base;
            let hole = shape.hole_ref().unwrap();
            let holed = HoledBoxShape {
                base: base.clone(),
                hole: hole.clone(),
            };
            let axis = hole.axis_index();
            let bottom_axial = base.min[axis];
            let top_axial = base.max[axis];
            let junction_axial = top_axial - depth;
            let r = hole.radius;
            let segments = circle_segments(r.max(*radius), deflection);
            for face in 0..6 {
                if face == 2 * axis {
                    push_circular_hole_face(&mut mesh, &holed, face, bottom_axial, r, segments);
                } else if face == 2 * axis + 1 {
                    push_circular_hole_face(&mut mesh, &holed, face, top_axial, *radius, segments);
                } else {
                    push_split_side_face(&mut mesh, &holed, face, segments);
                }
            }
            mesh.begin_face(SURFACE_CYLINDER);
            push_cavity_cylinder_wall(&mut mesh, &holed, bottom_axial, junction_axial, r, segments);
            mesh.begin_face(SURFACE_CONE);
            push_cavity_cone_wall(
                &mut mesh,
                &holed,
                junction_axial,
                top_axial,
                r,
                *radius,
                segments,
            );
            for index in 0..12 {
                let (a, b) = base.edge_endpoints(index);
                mesh.edge_segments.push((a, b));
                mesh.segments_per_edge.push(1);
                mesh.edge_types.push(CURVE_LINE);
            }
            add_circle_edge(
                &mut mesh,
                hole.center_on_plane(base, false),
                r,
                hole.positive_axis(),
                segments,
            );
            add_circle_edge(
                &mut mesh,
                hole.center_on_plane(base, true),
                *radius,
                hole.positive_axis(),
                segments,
            );
            add_circle_edge(
                &mut mesh,
                circle_center_at(hole, base, junction_axial),
                r,
                hole.positive_axis(),
                segments,
            );
            mesh
        }
    }
}

fn transform_local_mesh(local: LocalMesh, rotation: Mat3, translation: [f64; 3]) -> LocalMesh {
    let negative = rotation.det() < 0.0;
    let vertices = local
        .vertices
        .iter()
        .map(|point| add(rotation.mul_vec(*point), translation))
        .collect();
    let normals = local
        .normals
        .iter()
        .map(|normal| normalize(rotation.mul_vec(*normal)))
        .collect();
    let triangles = if negative {
        local
            .triangles
            .chunks_exact(3)
            .flat_map(|triangle| [triangle[0], triangle[2], triangle[1]])
            .collect()
    } else {
        local.triangles
    };
    let edge_segments = local
        .edge_segments
        .iter()
        .map(|(a, b)| {
            (
                add(rotation.mul_vec(*a), translation),
                add(rotation.mul_vec(*b), translation),
            )
        })
        .collect();
    LocalMesh {
        vertices,
        normals,
        triangles,
        triangles_per_face: local.triangles_per_face,
        face_types: local.face_types,
        edge_segments,
        segments_per_edge: local.segments_per_edge,
        edge_types: local.edge_types,
    }
}

fn push_planar_polygon_exact(
    mesh: &mut LocalMesh,
    points: &[[f64; 3]],
    normal: [f64; 3],
    deflection: f64,
) {
    let outer: Vec<Point3> = points
        .iter()
        .map(|point| Point3::new(point[0], point[1], point[2]))
        .collect();
    let kernel = cadpad_kernel::mesh_planar_polygon(
        &outer,
        &[],
        cadpad_kernel::Deflection::new(deflection, 0.5),
    );
    let exact = points;
    for triangle in &kernel.triangles {
        let corners = triangle.map(|index| {
            let point = kernel.vertices[index as usize];
            let raw = [point.x, point.y, point.z];
            exact
                .iter()
                .copied()
                .min_by(|a, b| {
                    let da = dot(sub(*a, raw), sub(*a, raw));
                    let db = dot(sub(*b, raw), sub(*b, raw));
                    da.total_cmp(&db)
                })
                .unwrap_or(raw)
        });
        push_planar_triangle(mesh, normal, corners);
    }
}

fn push_planar_polygon_with_hole_exact(
    mesh: &mut LocalMesh,
    outer_points: &[[f64; 3]],
    hole_points: &[[f64; 3]],
    normal: [f64; 3],
    deflection: f64,
) {
    let outer: Vec<Point3> = outer_points
        .iter()
        .map(|point| Point3::new(point[0], point[1], point[2]))
        .collect();
    let hole: Vec<Point3> = hole_points
        .iter()
        .map(|point| Point3::new(point[0], point[1], point[2]))
        .collect();
    let hole_refs: [&[Point3]; 1] = [hole.as_slice()];
    let kernel = cadpad_kernel::mesh_planar_polygon(
        &outer,
        &hole_refs,
        cadpad_kernel::Deflection::new(deflection, 0.5),
    );
    let mut exact: Vec<[f64; 3]> = outer_points.to_vec();
    exact.extend_from_slice(hole_points);
    for triangle in &kernel.triangles {
        let corners = triangle.map(|index| {
            let point = kernel.vertices[index as usize];
            let raw = [point.x, point.y, point.z];
            exact
                .iter()
                .copied()
                .min_by(|a, b| {
                    let da = dot(sub(*a, raw), sub(*a, raw));
                    let db = dot(sub(*b, raw), sub(*b, raw));
                    da.total_cmp(&db)
                })
                .unwrap_or(raw)
        });
        push_planar_triangle(mesh, normal, corners);
    }
}

fn build_filleted_single_box_edge_local(
    shape: &crate::fillet::SingleBoxEdgeShape,
    deflection: f64,
) -> LocalMesh {
    build_extrude_local(&shape.extrude, deflection)
}

fn build_filleted_all_edges_box_local(
    shape: &crate::fillet::AllEdgesRoundedBoxShape,
    deflection: f64,
) -> LocalMesh {
    let mut mesh = LocalMesh::new();
    let base = &shape.base;
    let r = shape.radius;
    let [x0, y0, z0] = base.min;
    let [x1, y1, z1] = base.max;
    let steps = arc_segment_count(r, PI / 2.0, deflection).max(2);
    // Planar faces 0..5
    let planar_corners = [
        vec![[x0, y0 + r, z0 + r], [x0, y1 - r, z0 + r], [x0, y1 - r, z1 - r], [x0, y0 + r, z1 - r]],
        vec![[x1, y0 + r, z0 + r], [x1, y1 - r, z0 + r], [x1, y1 - r, z1 - r], [x1, y0 + r, z1 - r]],
        vec![[x0 + r, y0, z0 + r], [x1 - r, y0, z0 + r], [x1 - r, y0, z1 - r], [x0 + r, y0, z1 - r]],
        vec![[x0 + r, y1, z0 + r], [x1 - r, y1, z0 + r], [x1 - r, y1, z1 - r], [x0 + r, y1, z1 - r]],
        vec![[x0 + r, y0 + r, z0], [x1 - r, y0 + r, z0], [x1 - r, y1 - r, z0], [x0 + r, y1 - r, z0]],
        vec![[x0 + r, y0 + r, z1], [x1 - r, y0 + r, z1], [x1 - r, y1 - r, z1], [x0 + r, y1 - r, z1]],
    ];
    let normals = BoxShape::face_normals();
    for (face, corners) in planar_corners.iter().enumerate() {
        mesh.begin_face(SURFACE_PLANE);
        let normal = normals[face];
        push_planar_triangle(&mut mesh, normal, [corners[0], corners[1], corners[2]]);
        push_planar_triangle(&mut mesh, normal, [corners[0], corners[2], corners[3]]);
    }
    // Cylinder faces 6..17, ordered by box edge index.
    for edge_index in 0..12 {
        mesh.begin_face(SURFACE_CYLINDER);
        let (p0, p1) = base.edge_endpoints(edge_index);
        let mut va = 0usize;
        for axis in 0..3 {
            if (p1[axis] - p0[axis]).abs() > crate::geometry::TOL_MM {
                va = axis;
            }
        }
        let o1 = (va + 1) % 3;
        let o2 = (va + 2) % 3;
        let mid = [0.5 * (x0 + x1), 0.5 * (y0 + y1), 0.5 * (z0 + z1)];
        let mut n1 = [0.0; 3];
        n1[o1] = if p0[o1] > mid[o1] { 1.0 } else { -1.0 };
        let mut n2 = [0.0; 3];
        n2[o2] = if p0[o2] > mid[o2] { 1.0 } else { -1.0 };
        let corner_base = p0;
        let mut min_axis = p0[va].min(p1[va]);
        let max_axis = p0[va].max(p1[va]);
        min_axis += r;
        let max_t = max_axis - r;
        // Center point at axial coordinate.
        let center_at = |t: f64| -> [f64; 3] {
            let mut center = corner_base;
            center[va] = t;
            for k in 0..3 {
                center[k] -= r * (n1[k] + n2[k]);
            }
            center
        };
        let radial = |theta: f64| -> [f64; 3] {
            let (sin, cos) = theta.sin_cos();
            [
                n1[0] * cos + n2[0] * sin,
                n1[1] * cos + n2[1] * sin,
                n1[2] * cos + n2[2] * sin,
            ]
        };
        let mut a_points = Vec::with_capacity(steps + 1);
        let mut b_points = Vec::with_capacity(steps + 1);
        for step in 0..=steps {
            let theta = PI / 2.0 * step as f64 / steps as f64;
            let dir = radial(theta);
            let ca = center_at(min_axis);
            let cb = center_at(max_t);
            a_points.push(add(ca, scale(dir, r)));
            b_points.push(add(cb, scale(dir, r)));
        }
        for step in 0..steps {
            let theta0 = PI / 2.0 * step as f64 / steps as f64;
            let theta1 = PI / 2.0 * (step + 1) as f64 / steps as f64;
            let na = radial(theta0);
            let nb = radial(theta1);
            push_wall_triangle(
                &mut mesh,
                [a_points[step], a_points[step + 1], b_points[step + 1]],
                [na, nb, nb],
            );
            push_wall_triangle(
                &mut mesh,
                [a_points[step], b_points[step + 1], b_points[step]],
                [na, nb, na],
            );
        }
    }
    // Sphere faces 18..25, ordered by box corner order.
    let corners = base.corners();
    let box_mid = [0.5 * (x0 + x1), 0.5 * (y0 + y1), 0.5 * (z0 + z1)];
    for corner_index in 0..8 {
        mesh.begin_face(SURFACE_SPHERE);
        let corner = corners[corner_index];
        let mut signs = [0.0; 3];
        for axis in 0..3 {
            signs[axis] = if corner[axis] > box_mid[axis] { 1.0 } else { -1.0 };
        }
        let center = [
            corner[0] - signs[0] * r,
            corner[1] - signs[1] * r,
            corner[2] - signs[2] * r,
        ];
        let ex = [signs[0], 0.0, 0.0];
        let ey = [0.0, signs[1], 0.0];
        let ez = [0.0, 0.0, signs[2]];
        let mut rings: Vec<Vec<([f64; 3], [f64; 3])>> = Vec::new();
        for k in 1..=steps {
            let phi = PI / 2.0 * k as f64 / steps as f64;
            let (sin_phi, cos_phi) = phi.sin_cos();
            let mut ring = Vec::with_capacity(steps + 1);
            for i in 0..=steps {
                let theta = PI / 2.0 * i as f64 / steps as f64;
                let (sin_t, cos_t) = theta.sin_cos();
                let dir = [
                    ex[0] * sin_phi * cos_t + ey[0] * sin_phi * sin_t + ez[0] * cos_phi,
                    ex[1] * sin_phi * cos_t + ey[1] * sin_phi * sin_t + ez[1] * cos_phi,
                    ex[2] * sin_phi * cos_t + ey[2] * sin_phi * sin_t + ez[2] * cos_phi,
                ];
                let point = add(center, scale(dir, r));
                ring.push((point, dir));
            }
            rings.push(ring);
        }
        let pole = add(center, scale(ez, r));
        let pole_normal = ez;
        let first = &rings[0];
        for i in 0..steps {
            push_wall_triangle(
                &mut mesh,
                [pole, first[i].0, first[i + 1].0],
                [pole_normal, first[i].1, first[i + 1].1],
            );
        }
        for pair in rings.windows(2) {
            let lower = &pair[0];
            let upper = &pair[1];
            for i in 0..steps {
                let l0 = lower[i];
                let l1 = lower[i + 1];
                let u0 = upper[i];
                let u1 = upper[i + 1];
                push_wall_triangle(
                    &mut mesh,
                    [l0.0, l1.0, u1.0],
                    [l0.1, l1.1, u1.1],
                );
                push_wall_triangle(
                    &mut mesh,
                    [l0.0, u1.0, u0.0],
                    [l0.1, u1.1, u0.1],
                );
            }
        }
    }
    mesh
}

fn corner_box_world(shape: &crate::fillet::CornerFilletBoxShape, u: f64, v: f64, w: f64) -> [f64; 3] {
    let corner = [
        if shape.signs[0] > 0.0 { shape.base.max[0] } else { shape.base.min[0] },
        if shape.signs[1] > 0.0 { shape.base.max[1] } else { shape.base.min[1] },
        if shape.signs[2] > 0.0 { shape.base.max[2] } else { shape.base.min[2] },
    ];
    [
        corner[0] - shape.signs[0] * u,
        corner[1] - shape.signs[1] * v,
        corner[2] - shape.signs[2] * w,
    ]
}

fn corner_box_dir(shape: &crate::fillet::CornerFilletBoxShape, d: [f64; 3]) -> [f64; 3] {
    normalize([
        -shape.signs[0] * d[0],
        -shape.signs[1] * d[1],
        -shape.signs[2] * d[2],
    ])
}

fn corner_box_face_bounds_local(
    shape: &crate::fillet::CornerFilletBoxShape,
) -> ([f64; 3], [f64; 3]) {
    let [a, b, c] = shape.base.size();
    ([0.0, 0.0, 0.0], [a, b, c])
}

fn build_filleted_corner_box_local(
    shape: &crate::fillet::CornerFilletBoxShape,
    deflection: f64,
) -> LocalMesh {
    let mut mesh = LocalMesh::new();
    let [a, b, c] = shape.base.size();
    let [rx, ry, rz] = shape.radii;
    let _ = corner_box_face_bounds_local(shape);
    let step_x = arc_segment_count(rx, PI / 2.0, deflection).max(2);
    let step_y = arc_segment_count(ry, PI / 2.0, deflection).max(2);
    let step_z = arc_segment_count(rz, PI / 2.0, deflection).max(2);
    let steps = step_x.max(step_y).max(step_z);
    let step_x = steps;
    let step_y = steps;
    let step_z = steps;
    let wp = |u: f64, v: f64, w: f64| corner_box_world(shape, u, v, w);
    let dir = |d: [f64; 3]| corner_box_dir(shape, d);

    // Face 0: x_min plane (local u = if sx>0 {a} else {0}), trimmed by C arc
    // (radius rx) in the (v,w) plane.
    {
        mesh.begin_face(SURFACE_PLANE);
        let u = if shape.signs[0] > 0.0 { a } else { 0.0 };
        let mut points = Vec::new();
        for i in 0..=step_x {
            let ang = -PI / 2.0 + PI / 2.0 * i as f64 / step_x as f64;
            let (sin, cos) = ang.sin_cos();
            let v = rx + rx * cos;
            let w = rx + rx * sin;
            points.push([v, w]);
        }
        // arc from (0, rx) around to (rx, 0): start angle pi down to pi/2? use explicit path
        points.clear();
        let arc = |i: usize| {
            let alpha = PI / 2.0 * i as f64 / step_x as f64;
            let (sin, cos) = alpha.sin_cos();
            [rx * (1.0 - cos), rx * (1.0 - sin)]
        };
        let mut boundary: Vec<[f64; 2]> = Vec::new();
        for i in 0..=step_x {
            boundary.push(arc(i));
        }
        // boundary now (0,rx) -> (rx,0); append rectangle loop (rx,0)->(b,0)->(b,c)->(0,c)->(0,rx)
        boundary.push([b, 0.0]);
        boundary.push([b, c]);
        boundary.push([0.0, c]);
        let world: Vec<[f64; 3]> = boundary.iter().map(|p| wp(u, p[0], p[1])).collect();
        let normal = dir([if shape.signs[0] > 0.0 { 1.0 } else { -1.0 }, 0.0, 0.0]);
        push_planar_polygon_exact(&mut mesh, &world, normal, deflection);
    }
    // Face 1: top plane z_max
    {
        mesh.begin_face(SURFACE_PLANE);
        let w = if shape.signs[2] > 0.0 { 0.0 } else { c };
        let corners = [
            wp(ry, rx, w),
            wp(a, rx, w),
            wp(a, b, w),
            wp(ry, b, w),
        ];
        let normal = dir([0.0, 0.0, -shape.signs[2]]);
        push_planar_triangle(&mut mesh, normal, [corners[0], corners[1], corners[2]]);
        push_planar_triangle(&mut mesh, normal, [corners[0], corners[2], corners[3]]);
    }
    // Face 2: cylinder along x, radius rx
    {
        mesh.begin_face(SURFACE_CYLINDER);
        let rings = step_x + 1;
        let mut grid = Vec::new();
        for ai in 0..=step_x {
            let alpha = PI / 2.0 * ai as f64 / step_x as f64;
            let v_vec = 1.0 - alpha.cos();
            let w_vec = 1.0 - alpha.sin();
            let v = rx * v_vec;
            let w = rx * w_vec;
            let normal = dir([0.0, -alpha.cos(), -alpha.sin()]);
            let u0 = rz + (ry - rz) * ai as f64 / step_x as f64;
            let p0 = wp(u0, v, w);
            let p1 = wp(a, v, w);
            grid.push((p0, p1, normal));
        }
        for i in 0..step_x {
            let (a0, b0, n0) = grid[i];
            let (a1, b1, n1) = grid[i + 1];
            push_wall_triangle(&mut mesh, [a0, a1, b1], [n0, n1, n1]);
            push_wall_triangle(&mut mesh, [a0, b1, b0], [n0, n1, n0]);
        }
        let _ = rings;
    }
    // Face 3: y_min plane (local v = if sy>0 {b} else {0}), trimmed by B arc radius ry
    {
        mesh.begin_face(SURFACE_PLANE);
        let v = if shape.signs[1] > 0.0 { b } else { 0.0 };
        let mut boundary = Vec::new();
        for i in 0..=step_y {
            let alpha = PI / 2.0 * i as f64 / step_y as f64;
            let (sin, cos) = alpha.sin_cos();
            boundary.push([ry * (1.0 - cos), ry * (1.0 - sin)]);
        }
        boundary.push([a, 0.0]);
        boundary.push([a, c]);
        boundary.push([0.0, c]);
        let world: Vec<[f64; 3]> = boundary.iter().map(|p| wp(p[0], v, p[1])).collect();
        let normal = dir([0.0, if shape.signs[1] > 0.0 { 1.0 } else { -1.0 }, 0.0]);
        push_planar_polygon_exact(&mut mesh, &world, normal, deflection);
    }
    // Face 4: y_max plane rectangle
    {
        mesh.begin_face(SURFACE_PLANE);
        let v = if shape.signs[1] > 0.0 { 0.0 } else { b };
        let corners = [
            wp(rz, v, rx),
            wp(a, v, rx),
            wp(a, v, c),
            wp(rz, v, c),
        ];
        let normal = dir([0.0, -shape.signs[1], 0.0]);
        push_planar_triangle(&mut mesh, normal, [corners[0], corners[1], corners[2]]);
        push_planar_triangle(&mut mesh, normal, [corners[0], corners[2], corners[3]]);
    }
    // Face 5: bottom plane (local w = if sz>0 {c} else {0}), trimmed by A arc radius rz
    {
        mesh.begin_face(SURFACE_PLANE);
        let w = if shape.signs[2] > 0.0 { c } else { 0.0 };
        let mut boundary = Vec::new();
        for i in 0..=step_z {
            let alpha = PI / 2.0 * i as f64 / step_z as f64;
            let (sin, cos) = alpha.sin_cos();
            boundary.push([rz * (1.0 - cos), rz * (1.0 - sin)]);
        }
        boundary.push([a, 0.0]);
        boundary.push([a, b]);
        boundary.push([0.0, b]);
        let world: Vec<[f64; 3]> = boundary.iter().map(|p| wp(p[0], p[1], w)).collect();
        let normal = dir([0.0, 0.0, if shape.signs[2] > 0.0 { 1.0 } else { -1.0 }]);
        push_planar_polygon_exact(&mut mesh, &world, normal, deflection);
    }
    // Face 6: cylinder along y, radius ry
    {
        mesh.begin_face(SURFACE_CYLINDER);
        let mut grid = Vec::new();
        for bi in 0..=step_y {
            let beta = PI / 2.0 * bi as f64 / step_y as f64;
            let u_vec = 1.0 - beta.cos();
            let w_vec = 1.0 - beta.sin();
            let u = ry * u_vec;
            let w = ry * w_vec;
            let normal = dir([-beta.cos(), 0.0, -beta.sin()]);
            let p0 = wp(u, rx, w);
            let p1 = wp(u, b, w);
            grid.push((p0, p1, normal));
        }
        for i in 0..step_y {
            let (a0, b0, n0) = grid[i];
            let (a1, b1, n1) = grid[i + 1];
            push_wall_triangle(&mut mesh, [a0, a1, b1], [n0, n1, n1]);
            push_wall_triangle(&mut mesh, [a0, b1, b0], [n0, n1, n0]);
        }
    }
    // Face 7: vertex patch (Coons patch over the four boundary curves).
    {
        mesh.begin_face(crate::fillet::SURFACE_BSPLINE);
        let n = steps;
        let p_curve = |s: f64| -> [f64; 3] {
            // plane x_max trim line from P1=(rz,? wait local (u=0,v=r_z? no))
            // Use local coordinates: P1=(v=rz,w=rx) -> P4=(v=rx,w=ry), u=0.
            let v = rz + (rx - rz) * s;
            let w = rx + (ry - rx) * s;
            wp(0.0, v, w)
        };
        let a_curve = |s: f64| -> [f64; 3] {
            // cylinder A end arc at w=rx: (u,v)=(rz(1-cosθ), rz(1-sinθ)), θ 0..pi/2
            let theta = PI / 2.0 * s;
            let (sin, cos) = theta.sin_cos();
            let u = rz * (1.0 - cos);
            let v = rz * (1.0 - sin);
            wp(u, v, rx)
        };
        let b_curve = |s: f64| -> [f64; 3] {
            // cylinder B end arc at v=rx: (u,w)=(ry(1-cosβ), ry(1-sinβ))
            let beta = PI / 2.0 * s;
            let (sin, cos) = beta.sin_cos();
            let u = ry * (1.0 - cos);
            let w = ry * (1.0 - sin);
            wp(u, rx, w)
        };
        let c_curve = |s: f64| -> [f64; 3] {
            // cylinder C boundary curve from P2 (u=rz,v=0,w=rx) to P3 (u=ry,v=rx,w=0)
            let alpha = PI / 2.0 * s;
            let (sin, cos) = alpha.sin_cos();
            let u = rz + (ry - rz) * s;
            let v = rx * (1.0 - cos);
            let w = rx * (1.0 - sin);
            wp(u, v, w)
        };
        // Corners: P1=(v=rz,w=rx), P2=(u=rz,v=0,w=rx), P3=(u=ry,v=rx,w=0), P4=(u=0,v=rx,w=ry)
        let p1 = wp(0.0, rz, rx);
        let p2 = wp(rz, 0.0, rx);
        let p3 = wp(ry, rx, 0.0);
        let p4 = wp(0.0, rx, ry);
        let point = |u_param: f64, v_param: f64| -> [f64; 3] {
            if v_param <= 1.0e-12 {
                return if u_param <= 1.0e-12 { p1 } else if u_param >= 1.0 - 1.0e-12 { p2 } else { a_curve(u_param) };
            }
            if u_param >= 1.0 - 1.0e-12 {
                return if v_param >= 1.0 - 1.0e-12 { p3 } else { c_curve(v_param) };
            }
            if v_param >= 1.0 - 1.0e-12 {
                return if u_param <= 1.0e-12 { p4 } else { b_curve(u_param) };
            }
            if u_param <= 1.0e-12 {
                return p_curve(v_param);
            }
            // Simple bilinear interior blend
            let bottom = a_curve(u_param);
            let top = b_curve(u_param);
            let left = p_curve(v_param);
            let right = c_curve(v_param);
            let mut out = [0.0; 3];
            for k in 0..3 {
                out[k] = (1.0 - v_param) * bottom[k]
                    + v_param * top[k]
                    + (1.0 - u_param) * left[k]
                    + u_param * right[k]
                    - ((1.0 - u_param) * (1.0 - v_param) * p1[k]
                        + u_param * (1.0 - v_param) * p2[k]
                        + u_param * v_param * p3[k]
                        + (1.0 - u_param) * v_param * p4[k]);
            }
            out
        };
        let _ = &c_curve;
        let grid: Vec<Vec<[f64; 3]>> = (0..=n)
            .map(|i| {
                (0..=n)
                    .map(|j| point(i as f64 / n as f64, j as f64 / n as f64))
                    .collect()
            })
            .collect();
        let box_center = [
            0.5 * (shape.base.min[0] + shape.base.max[0]),
            0.5 * (shape.base.min[1] + shape.base.max[1]),
            0.5 * (shape.base.min[2] + shape.base.max[2]),
        ];
        for i in 0..n {
            for j in 0..n {
                let p00 = grid[i][j];
                let p10 = grid[i + 1][j];
                let p11 = grid[i + 1][j + 1];
                let p01 = grid[i][j + 1];
                for tri in [[p00, p10, p11], [p00, p11, p01]] {
                    let centroid = [
                        (tri[0][0] + tri[1][0] + tri[2][0]) / 3.0,
                        (tri[0][1] + tri[1][1] + tri[2][1]) / 3.0,
                        (tri[0][2] + tri[1][2] + tri[2][2]) / 3.0,
                    ];
                    let desired = normalize(sub(centroid, box_center));
                    push_wall_triangle(&mut mesh, tri, [desired, desired, desired]);
                }
            }
        }
    }
    // Face 8: x_max plane (local u=0), pentagon with straight patch-trim line.
    {
        mesh.begin_face(SURFACE_PLANE);
        let u = if shape.signs[0] > 0.0 { 0.0 } else { a };
        let mut boundary = vec![[rz, c], [b, c], [b, ry], [rx, ry]];
        for k in 1..steps {
            let s = 1.0 - k as f64 / steps as f64;
            boundary.push([rz + (rx - rz) * s, rx + (ry - rx) * s]);
        }
        boundary.push([rz, rx]);
        let world: Vec<[f64; 3]> = boundary.iter().map(|p| wp(u, p[0], p[1])).collect();
        let normal = dir([-shape.signs[0], 0.0, 0.0]);
        push_planar_polygon_exact(&mut mesh, &world, normal, deflection);
    }
    // Face 9: cylinder along z, radius rz
    {
        mesh.begin_face(SURFACE_CYLINDER);
        let mut grid = Vec::new();
        for ci in 0..=step_z {
            let gamma = PI / 2.0 * ci as f64 / step_z as f64;
            let u_vec = 1.0 - gamma.cos();
            let v_vec = 1.0 - gamma.sin();
            let u = rz * u_vec;
            let v = rz * v_vec;
            let normal = dir([-gamma.cos(), -gamma.sin(), 0.0]);
            let p0 = wp(u, v, rx);
            let p1 = wp(u, v, c);
            grid.push((p0, p1, normal));
        }
        for i in 0..step_z {
            let (a0, b0, n0) = grid[i];
            let (a1, b1, n1) = grid[i + 1];
            push_wall_triangle(&mut mesh, [a0, a1, b1], [n0, n1, n1]);
            push_wall_triangle(&mut mesh, [a0, b1, b0], [n0, n1, n0]);
        }
    }
    mesh
}

fn build_filleted_cylinder_rim_local(
    shape: &crate::fillet::CylinderRimFilletShape,
    deflection: f64,
) -> LocalMesh {
    let mut mesh = LocalMesh::new();
    let big = shape.base.radius;
    let height = shape.base.height;
    let r = shape.radius;
    let d = shape.base.axis.direction();
    let (u, v, _) = shape.base.axis.basis();
    let segments = circle_segments(big, deflection).max(12);
    let beta_steps = arc_segment_count(r, PI / 2.0, deflection).max(2);
    let radial = |theta: f64| -> [f64; 3] {
        let (sin, cos) = theta.sin_cos();
        [
            u[0] * cos + v[0] * sin,
            u[1] * cos + v[1] * sin,
            u[2] * cos + v[2] * sin,
        ]
    };
    let point = |rad: f64, t: f64, theta: f64| -> [f64; 3] {
        add(shape.base.base, add(scale(d, t), scale(radial(theta), rad)))
    };
    // Face 0: side cylinder
    mesh.begin_face(SURFACE_CYLINDER);
    let mut bottom_half = Vec::with_capacity(segments);
    let mut top_half = Vec::with_capacity(segments);
    for index in 0..segments {
        let theta = 2.0 * PI * index as f64 / segments as f64;
        bottom_half.push(point(big, 0.0, theta));
        top_half.push(point(big, height - r, theta));
    }
    for index in 0..segments {
        let next = (index + 1) % segments;
        let theta0 = 2.0 * PI * index as f64 / segments as f64;
        let theta1 = 2.0 * PI * next as f64 / segments as f64;
        let n0 = radial(theta0);
        let n1 = radial(theta1);
        push_wall_triangle(
            &mut mesh,
            [bottom_half[index], bottom_half[next], top_half[next]],
            [n0, n1, n1],
        );
        push_wall_triangle(
            &mut mesh,
            [bottom_half[index], top_half[next], top_half[index]],
            [n0, n1, n0],
        );
    }
    // Face 1: quarter torus
    mesh.begin_face(SURFACE_TORUS);
    let mut rings: Vec<Vec<([f64; 3], [f64; 3])>> = Vec::new();
    for step in 0..=beta_steps {
        let beta = PI / 2.0 * step as f64 / beta_steps as f64;
        let (sin_b, cos_b) = beta.sin_cos();
        let rad = (big - r) + r * cos_b;
        let t = height - r + r * sin_b;
        let mut ring = Vec::with_capacity(segments);
        for index in 0..segments {
            let theta = 2.0 * PI * index as f64 / segments as f64;
            let n_rad = radial(theta);
            if step == 0 {
                ring.push((point(big, height - r, theta), n_rad));
            } else if step == beta_steps {
                ring.push((
                    point(big - r, height, theta),
                    normalize(add(scale(n_rad, cos_b), scale(d, sin_b))),
                ));
            } else {
                let normal = normalize(add(scale(n_rad, cos_b), scale(d, sin_b)));
                ring.push((point(rad, t, theta), normal));
            }
        }
        rings.push(ring);
    }
    for pair in rings.windows(2) {
        let lower = &pair[0];
        let upper = &pair[1];
        for index in 0..segments {
            let next = (index + 1) % segments;
            let l0 = lower[index];
            let l1 = lower[next];
            let u0 = upper[index];
            let u1 = upper[next];
            push_wall_triangle(&mut mesh, [l0.0, l1.0, u1.0], [l0.1, l1.1, u1.1]);
            push_wall_triangle(&mut mesh, [l0.0, u1.0, u0.0], [l0.1, u1.1, u0.1]);
        }
    }
    // Face 2: bottom disk
    mesh.begin_face(SURFACE_PLANE);
    let bottom_normal = scale(d, -1.0);
    let bottom_center = shape.base.base;
    for index in 0..segments {
        let next = (index + 1) % segments;
        push_planar_triangle(
            &mut mesh,
            bottom_normal,
            [bottom_center, bottom_half[index], bottom_half[next]],
        );
    }
    // Face 3: top disk
    mesh.begin_face(SURFACE_PLANE);
    let top_normal = d;
    let top_center = shape.base.top_center();
    let top_ring: Vec<[f64; 3]> = (0..segments)
        .map(|index| {
            let theta = 2.0 * PI * index as f64 / segments as f64;
            point(big - r, height, theta)
        })
        .collect();
    for index in 0..segments {
        let next = (index + 1) % segments;
        push_planar_triangle(
            &mut mesh,
            top_normal,
            [top_center, top_ring[index], top_ring[next]],
        );
    }
    // Edges: three boundary circles.
    for (t, radius) in [(0.0, big), (height - r, big), (height, big - r)] {
        let center = add(shape.base.base, scale(d, t));
        add_circle_edge(&mut mesh, center, radius, shape.base.axis, segments);
    }
    mesh
}

fn build_filleted_holed_box_rim_local(
    shape: &crate::fillet::HoledBoxRimFilletShape,
    deflection: f64,
) -> LocalMesh {
    let mut mesh = LocalMesh::new();
    let base = &shape.base;
    let box_shape = &base.base;
    let r_hole = base.hole.radius;
    let r = shape.radius;
    let height = base.hole_extent();
    let hole_center = base.hole.center_on_plane(box_shape, false);
    let cx = hole_center[0];
    let cy = hole_center[1];
    let [x0, y0, z0] = box_shape.min;
    let [x1, y1, z1] = box_shape.max;
    let opening = r_hole + r;
    let segments = circle_segments(opening, deflection).max(12);
    let beta_steps = arc_segment_count(r, PI / 2.0, deflection).max(2);
    let z_top = box_shape.max[2];
    let z_bottom = box_shape.min[2];
    let _ = (z0, z1);
    let circle_points = |radius: f64, z: f64| -> Vec<[f64; 3]> {
        (0..segments)
            .map(|index| {
                let theta = 2.0 * PI * index as f64 / segments as f64;
                [cx + radius * theta.cos(), cy + radius * theta.sin(), z]
            })
            .collect()
    };
    let top_hole = circle_points(opening, z_top);
    let bottom_hole = circle_points(r_hole, z_bottom);
    // Face 0: top plane z=max with enlarged opening
    mesh.begin_face(SURFACE_PLANE);
    let outer_top = vec![
        [x0, y0, z_top],
        [x1, y0, z_top],
        [x1, y1, z_top],
        [x0, y1, z_top],
    ];
    push_planar_polygon_with_hole_exact(
        &mut mesh,
        &outer_top,
        &top_hole,
        [0.0, 0.0, 1.0],
        deflection,
    );
    // Face 1: concave torus
    mesh.begin_face(SURFACE_TORUS);
    let mut rings: Vec<Vec<([f64; 3], [f64; 3])>> = Vec::new();
    for step in 0..=beta_steps {
        let beta = PI / 2.0 + PI / 2.0 * step as f64 / beta_steps as f64;
        let (sin_b, cos_b) = beta.sin_cos();
        let rho = opening + r * cos_b;
        let z = (height - r) + r * sin_b;
        let mut ring = Vec::with_capacity(segments);
        for index in 0..segments {
            let theta = 2.0 * PI * index as f64 / segments as f64;
            let (sin_t, cos_t) = theta.sin_cos();
            let radial = [cos_t, sin_t, 0.0];
            let point = if step == 0 {
                [cx + opening * cos_t, cy + opening * sin_t, z_top]
            } else if step == beta_steps {
                [cx + r_hole * cos_t, cy + r_hole * sin_t, z_top - r]
            } else {
                [cx + rho * cos_t, cy + rho * sin_t, z]
            };
            let normal = normalize([
                cos_b * radial[0],
                cos_b * radial[1],
                sin_b,
            ]);
            ring.push((point, normal));
        }
        rings.push(ring);
    }
    for pair in rings.windows(2) {
        let lower = &pair[0];
        let upper = &pair[1];
        for index in 0..segments {
            let next = (index + 1) % segments;
            let l0 = lower[index];
            let l1 = lower[next];
            let u0 = upper[index];
            let u1 = upper[next];
            push_wall_triangle(&mut mesh, [l0.0, l1.0, u1.0], [l0.1, l1.1, u1.1]);
            push_wall_triangle(&mut mesh, [l0.0, u1.0, u0.0], [l0.1, u1.1, u0.1]);
        }
    }
    // Faces 2..5: box side planes [x_min, y_max, y_min, x_max]
    for (face, &box_face) in [0usize, 3, 2, 1].iter().enumerate() {
        mesh.begin_face(SURFACE_PLANE);
        let normal = BoxShape::face_normals()[box_face];
        let corners = box_shape.face_corners(box_face);
        push_planar_triangle(&mut mesh, normal, [corners[0], corners[1], corners[2]]);
        push_planar_triangle(&mut mesh, normal, [corners[0], corners[2], corners[3]]);
        let _ = face;
    }
    // Face 6: hole wall cylinder radius r_hole, z from bottom to top-r
    mesh.begin_face(SURFACE_CYLINDER);
    let wall_top_z = z_top - r;
    let wall_bottom = circle_points(r_hole, z_bottom);
    let wall_top = circle_points(r_hole, wall_top_z);
    for index in 0..segments {
        let next = (index + 1) % segments;
        let theta0 = 2.0 * PI * index as f64 / segments as f64;
        let theta1 = 2.0 * PI * next as f64 / segments as f64;
        let n0 = [-theta0.cos(), -theta0.sin(), 0.0];
        let n1 = [-theta1.cos(), -theta1.sin(), 0.0];
        push_wall_triangle(
            &mut mesh,
            [wall_bottom[index], wall_bottom[next], wall_top[next]],
            [n0, n1, n1],
        );
        push_wall_triangle(
            &mut mesh,
            [wall_bottom[index], wall_top[next], wall_top[index]],
            [n0, n1, n0],
        );
    }
    // Face 7: bottom plane with hole radius r_hole
    mesh.begin_face(SURFACE_PLANE);
    let outer_bottom = vec![
        [x0, y0, z_bottom],
        [x1, y0, z_bottom],
        [x1, y1, z_bottom],
        [x0, y1, z_bottom],
    ];
    push_planar_polygon_with_hole_exact(
        &mut mesh,
        &outer_bottom,
        &bottom_hole,
        [0.0, 0.0, -1.0],
        deflection,
    );
    // Edges: 12 box edges and three circles.
    for index in 0..12 {
        let (a, b) = box_shape.edge_endpoints(index);
        mesh.edge_segments.push((a, b));
        mesh.segments_per_edge.push(1);
        mesh.edge_types.push(CURVE_LINE);
    }
    for (radius, z) in [(r_hole, z_bottom), (r_hole, wall_top_z), (opening, z_top)] {
        add_circle_edge(
            &mut mesh,
            [cx, cy, z],
            radius,
            base.hole.positive_axis(),
            segments,
        );
    }
    mesh
}

fn build_filleted_rim_extrude_local(
    shape: &crate::fillet::RimFilletedExtrudeShape,
    deflection: f64,
) -> LocalMesh {
    let mut mesh = LocalMesh::new();
    let extrude = &shape.extrude;
    let profile = &extrude.profile;
    let offset = &shape.offset_profile;
    let segments = &profile.outer.segments;
    let offset_segments = &offset.outer.segments;
    let count = segments.len();
    let at = extrude.at;
    let z0 = at[2] + extrude.start_offset;
    let height = extrude.height;
    let r = shape.radius;
    let z_side_top = z0 + height - r;
    let z_top = z0 + height;
    let map = |p: [f64; 2], z: f64| [at[0] + p[0], at[1] + p[1], z];
    let mut orig_samples: Vec<Vec<[f64; 2]>> = Vec::with_capacity(count);
    let mut offset_samples: Vec<Vec<[f64; 2]>> = Vec::with_capacity(count);
    for index in 0..count {
        let samples = segments[index].sample_points(deflection);
        let intervals = samples.len().saturating_sub(1).max(1);
        orig_samples.push(samples);
        let mut out = Vec::with_capacity(intervals + 1);
        match &offset_segments[index] {
            ProfileSegment::Line { start, end } => {
                for k in 0..=intervals {
                    let t = k as f64 / intervals as f64;
                    out.push([
                        start[0] + (end[0] - start[0]) * t,
                        start[1] + (end[1] - start[1]) * t,
                    ]);
                }
            }
            ProfileSegment::Arc {
                center,
                radius,
                start_angle,
                sweep,
                start,
                end,
            } => {
                for k in 0..=intervals {
                    if k == 0 {
                        out.push(*start);
                    } else if k == intervals {
                        out.push(*end);
                    } else {
                        let t = k as f64 / intervals as f64;
                        let angle = start_angle + sweep * t;
                        let (sin, cos) = angle.sin_cos();
                        out.push([center[0] + radius * cos, center[1] + radius * sin]);
                    }
                }
            }
        }
        offset_samples.push(out);
    }
    // Face 0: bottom cap using base profile boundary samples.
    mesh.begin_face(SURFACE_PLANE);
    let bottom_boundary: Vec<[f64; 3]> = orig_samples
        .iter()
        .flat_map(|samples| samples.iter().take(samples.len().saturating_sub(1)))
        .map(|point| map(*point, z0))
        .collect();
    push_planar_polygon_exact(&mut mesh, &bottom_boundary, [0.0, 0.0, -1.0], deflection);
    // Face 1: top cap using offset profile boundary samples.
    mesh.begin_face(SURFACE_PLANE);
    let top_boundary: Vec<[f64; 3]> = offset_samples
        .iter()
        .flat_map(|samples| samples.iter().take(samples.len().saturating_sub(1)))
        .map(|point| map(*point, z_top))
        .collect();
    push_planar_polygon_exact(&mut mesh, &top_boundary, [0.0, 0.0, 1.0], deflection);
    // Side faces 2..2+count-1
    for index in 0..count {
        let samples = &orig_samples[index];
        let intervals = samples.len().saturating_sub(1).max(1);
        let segment = &segments[index];
        mesh.begin_face(if segment.is_arc() { SURFACE_CYLINDER } else { SURFACE_PLANE });
        for k in 0..intervals {
            let t0 = k as f64 / intervals as f64;
            let t1 = (k + 1) as f64 / intervals as f64;
            let a2 = samples[k];
            let b2 = samples[k + 1];
            let normal2_a = segment.outward_normal_at(t0);
            let normal2_b = segment.outward_normal_at(t1);
            let normal_a = [normal2_a[0], normal2_a[1], 0.0];
            let normal_b = [normal2_b[0], normal2_b[1], 0.0];
            let bottom_a = map(a2, z0);
            let bottom_b = map(b2, z0);
            let top_a = map(a2, z_side_top);
            let top_b = map(b2, z_side_top);
            push_wall_triangle(&mut mesh, [bottom_a, bottom_b, top_b], [normal_a, normal_b, normal_b]);
            push_wall_triangle(&mut mesh, [bottom_a, top_b, top_a], [normal_a, normal_b, normal_a]);
        }
    }
    // Rim faces 2+count..2+2*count-1
    let tube_steps = arc_segment_count(r, PI / 2.0, deflection).max(2);
    for index in 0..count {
        let segment = &segments[index];
        let samples = &orig_samples[index];
        let offsets = &offset_samples[index];
        let intervals = samples.len().saturating_sub(1).max(1);
        mesh.begin_face(if segment.is_arc() { SURFACE_TORUS } else { SURFACE_CYLINDER });
        let mut grid: Vec<Vec<([f64; 3], [f64; 3])>> = Vec::with_capacity(intervals + 1);
        for k in 0..=intervals {
            let t = k as f64 / intervals as f64;
            let orig = samples[k];
            let off = offsets[k];
            let normal2 = segment.outward_normal_at(t);
            let wall_normal = [normal2[0], normal2[1], 0.0];
            let mut ring = Vec::with_capacity(tube_steps + 1);
            for step in 0..=tube_steps {
                let psi = PI / 2.0 * step as f64 / tube_steps as f64;
                let (sin_psi, cos_psi) = psi.sin_cos();
                let point = if step == 0 {
                    map(orig, z_side_top)
                } else if step == tube_steps {
                    map(off, z_top)
                } else {
                    let xy = [
                        off[0] + (orig[0] - off[0]) * cos_psi,
                        off[1] + (orig[1] - off[1]) * cos_psi,
                    ];
                    map(xy, z_side_top + r * sin_psi)
                };
                let normal = normalize([
                    wall_normal[0] * cos_psi,
                    wall_normal[1] * cos_psi,
                    sin_psi,
                ]);
                ring.push((point, normal));
            }
            grid.push(ring);
        }
        for k in 0..intervals {
            for step in 0..tube_steps {
                let a0 = grid[k][step];
                let a1 = grid[k + 1][step];
                let b0 = grid[k][step + 1];
                let b1 = grid[k + 1][step + 1];
                push_wall_triangle(&mut mesh, [a0.0, a1.0, b1.0], [a0.1, a1.1, b1.1]);
                push_wall_triangle(&mut mesh, [a0.0, b1.0, b0.0], [a0.1, b1.1, b0.1]);
            }
        }
    }
    // Edges: 3*count
    for index in 0..count {
        let samples = &orig_samples[index];
        let start = mesh.edge_segments.len();
        let mut segments_count = 0usize;
        for pair in samples.windows(2) {
            mesh.edge_segments.push((map(pair[0], z0), map(pair[1], z0)));
            segments_count += 1;
        }
        mesh.segments_per_edge.push(segments_count as u32);
        mesh.edge_types.push(if segments[index].is_arc() { CURVE_CIRCLE } else { CURVE_LINE });
        let _ = start;
    }
    for index in 0..count {
        let samples = &offset_samples[index];
        let mut segments_count = 0usize;
        for pair in samples.windows(2) {
            mesh.edge_segments.push((map(pair[0], z_top), map(pair[1], z_top)));
            segments_count += 1;
        }
        mesh.segments_per_edge.push(segments_count as u32);
        mesh.edge_types.push(if offset_segments[index].is_arc() { CURVE_CIRCLE } else { CURVE_LINE });
    }
    for index in 0..count {
        let start = segments[index].start();
        mesh.edge_segments
            .push((map(start, z0), map(start, z_side_top)));
        mesh.segments_per_edge.push(1);
        mesh.edge_types.push(CURVE_LINE);
    }
    mesh
}

fn build_filleted_local(
    shape: &crate::fillet::FilletedShape,
    deflection: f64,
) -> LocalMesh {
    use crate::fillet::FilletedShape;
    match shape {
        FilletedShape::SingleBoxEdge(shape) => {
            build_filleted_single_box_edge_local(shape, deflection)
        }
        FilletedShape::AllEdgesBox(shape) => {
            build_filleted_all_edges_box_local(shape, deflection)
        }
        FilletedShape::CornerBox(shape) => build_filleted_corner_box_local(shape, deflection),
        FilletedShape::CylinderRim(shape) => build_filleted_cylinder_rim_local(shape, deflection),
        FilletedShape::HoledBoxRim(shape) => {
            build_filleted_holed_box_rim_local(shape, deflection)
        }
        FilletedShape::RimExtrude(shape) => build_filleted_rim_extrude_local(shape, deflection),
    }
}

/// Tessellation of a shape in its own frame. Placements of one shape share it
/// through [`place_mesh`].
pub(crate) fn build_local_mesh(shape: &Shape, deflection: f64) -> LocalMesh {
    build_local_mesh_with(shape, deflection, crate::DEFAULT_ANGULAR_DEFLECTION)
}

/// [`build_local_mesh`] with an angular limit for the faces of B-rep shapes.
/// The analytic shapes follow the linear deflection alone.
fn build_local_mesh_with(shape: &Shape, deflection: f64, angular: f64) -> LocalMesh {
    match shape {
        Shape::Box(shape) => build_box_local(shape),
        Shape::BooleanBox(shape) => build_boolean_box_local(shape),
        Shape::BoxSphereIntersection(shape) => {
            build_box_sphere_intersection_local(shape, deflection)
        }
        Shape::CylinderIntersection(shape) => {
            build_cylinder_intersection_local(shape, deflection)
        }
        Shape::BoxWithHoles(shape) => build_holed_box_local(shape, deflection),
        Shape::FeatureBox(shape) => build_feature_box_local(shape, deflection),
        Shape::Cylinder(shape) => build_cylinder_local(shape, deflection),
        Shape::CylinderWithHole(shape) => build_cylinder_with_hole_local(shape, deflection),
        Shape::Sphere(shape) => build_sphere_local(shape, deflection),
        Shape::Cone(shape) => build_cone_local(shape, deflection),
        Shape::Extrude(shape) => build_extrude_local(shape, deflection),
        Shape::Revolve(shape) => build_revolve_local(shape, deflection),
        Shape::Sweep(shape) => build_sweep_local(shape, deflection),
        Shape::HelixSweep(shape) => build_helix_sweep_local(shape, deflection),
        Shape::ThreadedCylinder(shape) => build_threaded_cylinder_local(shape, deflection),
        Shape::Loft(shape) => match shape.general() {
            Some(loft) => build_section_loft_local(loft),
            None => build_loft_local(shape, deflection),
        },
        Shape::ChamferedBox(shape) => build_extrude_local(&shape.extrude, deflection),
        Shape::ChamferedHoledBox(shape) => build_chamfered_holed_box_local(shape, deflection),
        Shape::FilletedExtrude(shape) => build_extrude_local(&shape.extrude, deflection),
        Shape::Filleted(shape) => build_filleted_local(shape, deflection),
        Shape::ProfiledBox(shape) => build_extrude_local(&shape.extrude, deflection),
        Shape::ShellBox(shape) => build_shell_box_local(shape),
        Shape::ShellPrism(shape) => build_shell_prism_local(shape, deflection),
        Shape::Compound(shape) => {
            let parts = parallel_build_chunks(&shape.shapes, PARALLEL_MESH_THRESHOLD, |child| {
                build_local_mesh_with(child, deflection, angular)
            });
            merge_local_meshes_in_order(parts)
        }
        Shape::Transformed(shape) => transform_local_mesh(
            build_local_mesh_with(shape.inner.as_ref(), deflection, angular),
            shape.rotation,
            shape.translation,
        ),
        Shape::Rotor(shape) => build_extrude_local(&shape.extrude, deflection),
        Shape::CircularBlades(shape) => build_extrude_local(&shape.seed, deflection),
        Shape::Imported(shape) => build_imported_local(shape),
        Shape::Brep(shape) => build_brep_local(shape, deflection, angular),
    }
}

/// Tessellate a kernel B-rep: faces in kernel face order (triangles grouped
/// per face), edges in kernel edge order from the shared edge samples.
fn build_brep_local(shape: &crate::brep::BrepShape, deflection: f64, angular: f64) -> LocalMesh {
    use cadpad_kernel::meshing::Deflection;
    let mut mesh = LocalMesh::new();
    let topology_mesh = match cadpad_kernel::brep_mesh::mesh_topology(
        &shape.topology,
        shape.root,
        Deflection::new(deflection, angular),
    ) {
        Ok(result) => result,
        Err(_) => return mesh,
    };
    let point = |index: u32| {
        let p = topology_mesh.mesh.vertices[index as usize];
        [p.x, p.y, p.z]
    };
    let normal = |index: u32| {
        let n = topology_mesh.mesh.normals[index as usize];
        [n.x, n.y, n.z]
    };
    // Group triangles by face in the shape's own face order.
    let mut position = std::collections::BTreeMap::new();
    for (index, id) in shape.faces.iter().enumerate() {
        position.insert(*id, index);
    }
    let mut per_face: Vec<Vec<[u32; 3]>> = vec![Vec::new(); shape.faces.len()];
    for (triangle, face) in topology_mesh
        .mesh
        .triangles
        .iter()
        .zip(topology_mesh.mesh.face_ids.iter())
    {
        let Some(id) = topology_mesh.faces.get(*face as usize) else {
            continue;
        };
        if let Some(index) = position.get(id) {
            per_face[*index].push(*triangle);
        }
    }
    for (index, triangles) in per_face.iter().enumerate() {
        mesh.begin_face(shape.face_info(index).type_code);
        for triangle in triangles {
            let base = mesh.vertices.len() as u32;
            for corner in triangle {
                mesh.push_vertex(point(*corner), normal(*corner));
            }
            mesh.add_triangle(base, base + 1, base + 2);
        }
    }
    // Edges: prefer the mesh's shared polylines, fall back to direct sampling.
    let mut edge_position = std::collections::BTreeMap::new();
    for (index, id) in shape.edges.iter().enumerate() {
        edge_position.insert(*id, index);
    }
    let mut polylines: Vec<Option<Vec<[f64; 3]>>> = vec![None; shape.edges.len()];
    for (key, chain) in &topology_mesh.mesh.edge_polylines {
        if let Some(id) = topology_mesh.edges.get(*key as usize) {
            if let Some(index) = edge_position.get(id) {
                polylines[*index] = Some(chain.iter().map(|vertex| point(*vertex)).collect());
            }
        }
    }
    for (index, polyline) in polylines.into_iter().enumerate() {
        let points = polyline
            .filter(|points| points.len() >= 2)
            .unwrap_or_else(|| shape.edge_polyline(index, Mat3::IDENTITY, deflection));
        let start = mesh.edge_segments.len();
        for pair in points.windows(2) {
            if distance(pair[0], pair[1]) > 1.0e-12 {
                mesh.edge_segments.push((pair[0], pair[1]));
            }
        }
        let count = mesh.edge_segments.len() - start;
        mesh.segments_per_edge.push(count as u32);
        mesh.edge_types.push(shape.edge_info(index).type_code);
    }
    mesh
}

fn build_imported_local(shape: &crate::imported::ImportedShape) -> LocalMesh {
    let mut mesh = LocalMesh::new();
    for face in &shape.faces {
        mesh.begin_face(face.type_code);
        for triangle in &face.triangles {
            let normal = face
                .normal
                .or_else(|| triangle_normal(triangle[0], triangle[1], triangle[2]))
                .unwrap_or([0.0, 0.0, 1.0]);
            let base = mesh.vertices.len() as u32;
            for point in triangle {
                mesh.push_vertex(*point, normal);
            }
            mesh.add_oriented_triangle(base, base + 1, base + 2, normal);
        }
    }
    for edge in &shape.edges {
        let start = mesh.edge_segments.len();
        for pair in edge.points.windows(2) {
            if distance(pair[0], pair[1]) > 1.0e-12 {
                mesh.edge_segments.push((pair[0], pair[1]));
            }
        }
        let count = mesh.edge_segments.len().saturating_sub(start);
        mesh.segments_per_edge.push(count.max(1) as u32);
        if count == 0 {
            let point = *edge.points.first().unwrap_or(&[0.0; 3]);
            mesh.edge_segments.push((point, point));
        }
        mesh.edge_types.push(edge.type_code);
    }
    mesh
}

/// Build the display mesh buffers in the placed (rotation-only) frame.
pub fn build_mesh_data(shape: &Shape, rotation: Mat3, deflection: f64) -> MeshData {
    place_mesh(&build_local_mesh(shape, deflection), rotation)
}

/// Display buffers of a local tessellation turned by `rotation`.
pub(crate) fn place_mesh(local: &LocalMesh, rotation: Mat3) -> MeshData {
    let opposite = rotation.det() < 0.0;
    let mut vertices = Vec::with_capacity(local.vertices.len() * 3);
    for point in &local.vertices {
        let rotated = rotation.mul_vec(*point);
        vertices.extend_from_slice(&[rotated[0] as f32, rotated[1] as f32, rotated[2] as f32]);
    }
    let mut normals = Vec::with_capacity(local.normals.len() * 3);
    for normal in &local.normals {
        let rotated = normalize(rotation.mul_vec(*normal));
        normals.extend_from_slice(&[rotated[0] as f32, rotated[1] as f32, rotated[2] as f32]);
    }
    let mut triangles = Vec::with_capacity(local.triangles.len());
    for triangle in local.triangles.chunks_exact(3) {
        if opposite {
            triangles.extend_from_slice(&[triangle[0], triangle[2], triangle[1]]);
        } else {
            triangles.extend_from_slice(triangle);
        }
    }
    let mut edges = Vec::with_capacity(local.edge_segments.len() * 6);
    for (a, b) in &local.edge_segments {
        let a = rotation.mul_vec(*a);
        let b = rotation.mul_vec(*b);
        edges.extend_from_slice(&[
            a[0] as f32,
            a[1] as f32,
            a[2] as f32,
            b[0] as f32,
            b[1] as f32,
            b[2] as f32,
        ]);
    }
    MeshData {
        vertices,
        normals,
        triangles,
        triangles_per_face: local.triangles_per_face.clone(),
        face_types: local.face_types.clone(),
        edges,
        segments_per_edge: local.segments_per_edge.clone(),
        edge_types: local.edge_types.clone(),
    }
}

fn triangle_normal(a: [f64; 3], b: [f64; 3], c: [f64; 3]) -> Option<[f64; 3]> {
    let normal = cross(sub(b, a), sub(c, a));
    let length = dot(normal, normal).sqrt();
    if !length.is_finite() || length <= f64::EPSILON {
        return None;
    }
    Some([normal[0] / length, normal[1] / length, normal[2] / length])
}

/// Outward triangles in full world coordinates at the display deflection.
pub fn world_triangles(shape: &Shape, pose: Pose) -> Vec<([f64; 3], [[f64; 3]; 3])> {
    placed_triangles(shape, build_local_mesh(shape, DEFAULT_DEFLECTION), pose)
}

/// Outward triangles for mesh export in full world coordinates, at the finer
/// export deflection.
pub fn export_triangles(shape: &Shape, pose: Pose) -> Vec<([f64; 3], [[f64; 3]; 3])> {
    let local = build_local_mesh_with(
        shape,
        crate::EXPORT_DEFLECTION,
        crate::EXPORT_ANGULAR_DEFLECTION,
    );
    placed_triangles(shape, local, pose)
}

fn placed_triangles(
    shape: &Shape,
    local: LocalMesh,
    pose: Pose,
) -> Vec<([f64; 3], [[f64; 3]; 3])> {
    // Kernel B-rep tessellation is wound outward per face by construction.
    // Its vertices are shared across faces, so at a sharp corner the averaged
    // vertex normal can point away from a correctly wound triangle (a thread
    // flank meeting an end cap); re-orienting against it would flip it.
    // transform_local_mesh already reverses winding for reflections.
    let mut source = shape;
    while let Shape::Transformed(transform) = source {
        source = transform.inner.as_ref();
    }
    let trust_winding = matches!(source, Shape::Brep(_));
    let mut out = Vec::with_capacity(local.triangles.len() / 3);
    for triangle in local.triangles.chunks_exact(3) {
        let indices = [
            triangle[0] as usize,
            triangle[1] as usize,
            triangle[2] as usize,
        ];
        let mut corners = [
            pose.point(local.vertices[indices[0]]),
            pose.point(local.vertices[indices[1]]),
            pose.point(local.vertices[indices[2]]),
        ];
        let vertex_normal = normalize(add(
            add(
                pose.rotation.mul_vec(local.normals[indices[0]]),
                pose.rotation.mul_vec(local.normals[indices[1]]),
            ),
            pose.rotation.mul_vec(local.normals[indices[2]]),
        ));
        let mut normal = triangle_normal(corners[0], corners[1], corners[2]);
        if let Some(existing) = normal
            && !trust_winding
        {
            if dot(existing, vertex_normal) < 0.0 {
                corners.swap(1, 2);
                normal = triangle_normal(corners[0], corners[1], corners[2]);
            }
        }
        let normal = normal.unwrap_or(vertex_normal);
        out.push((normal, corners));
    }
    out
}

/// Polyline of an edge in the placed (rotation-only) frame.
pub fn edge_polyline(
    shape: &Shape,
    index: usize,
    rotation: Mat3,
    deflection: f64,
) -> Vec<[f64; 3]> {
    if let Shape::Brep(brep) = shape {
        return brep.edge_polyline(index, rotation, deflection);
    }
    if let Some(geometry) = shape.edge_geometry(index) {
        return geometry.polyline_rotated(rotation, deflection);
    }
    if let Some((a, b)) = shape.edge_line(index) {
        return vec![rotation.mul_vec(a), rotation.mul_vec(b)];
    }
    if let Some((center, radius, axis)) = shape.edge_circle(index) {
        let segments = circle_segments(radius, deflection);
        return (0..=segments)
            .map(|index| {
                let theta = 2.0 * PI * index as f64 / segments as f64;
                rotation.mul_vec(point_on_circle(center, radius, axis, theta))
            })
            .collect();
    }
    Vec::new()
}

/// Parse a binary STL and run Cadpad's closed-manifold edge analysis after
/// welding identical vertices by their exact f32 bit patterns.
pub fn stl_watertight_check(bytes: &[u8]) -> Option<cadpad_kernel::WatertightCheck> {
    use cadpad_kernel::{Mesh, Point3, Vector3};
    use std::collections::BTreeMap;

    if bytes.len() < 84 {
        return None;
    }
    let count = u32::from_le_bytes(bytes[80..84].try_into().ok()?) as usize;
    if bytes.len() < 84 + count * 50 {
        return None;
    }
    let mut vertices: Vec<Point3> = Vec::new();
    let mut lookup: BTreeMap<[u32; 3], u32> = BTreeMap::new();
    let mut triangles: Vec<[u32; 3]> = Vec::with_capacity(count);
    for triangle in 0..count {
        let facet = 84 + triangle * 50;
        let mut indices = [0u32; 3];
        for (corner, slot) in indices.iter_mut().enumerate() {
            let base = facet + 12 + corner * 12;
            let mut values = [0.0f32; 3];
            for (axis, value) in values.iter_mut().enumerate() {
                let start = base + axis * 4;
                *value = f32::from_le_bytes(bytes[start..start + 4].try_into().ok()?);
            }
            let values = values.map(|value| if value == 0.0 { 0.0 } else { value });
            let key = [
                values[0].to_bits(),
                values[1].to_bits(),
                values[2].to_bits(),
            ];
            let index = *lookup.entry(key).or_insert_with(|| {
                let index = vertices.len() as u32;
                vertices.push(Point3::new(
                    values[0] as f64,
                    values[1] as f64,
                    values[2] as f64,
                ));
                index
            });
            *slot = index;
        }
        triangles.push(indices);
    }
    let mesh = Mesh {
        vertices,
        normals: Vec::<Vector3>::new(),
        triangles,
        face_ids: Vec::new(),
        edge_polylines: BTreeMap::new(),
    };
    Some(mesh.watertight_check())
}
