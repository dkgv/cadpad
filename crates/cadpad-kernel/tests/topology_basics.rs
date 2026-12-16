use std::collections::BTreeMap;
use std::sync::Arc;

use cadpad_kernel::math::{
    Direction3, Point3, Quaternion, Transform3, Vector3,
};
use cadpad_kernel::tolerance::CONFUSION_TOLERANCE_MM;
use cadpad_kernel::topology::{
    IndexedMap, Orientation, PlanarSurface, Shape, ShapeId, ShapeKind, SurfaceHandle, Topology,
    TopologyError,
};

struct Plate {
    topo: Topology,
    solid: Shape,
    faces: Vec<Shape>,
    top_face: Shape,
    bottom_face: Shape,
    sample_edge: Shape,
}

fn add_vertices(topo: &mut Topology, points: &[Point3]) -> Vec<Shape> {
    points.iter().map(|point| topo.add_vertex(*point)).collect()
}

fn add_loop_edges(topo: &mut Topology, vertices: &[Shape]) -> Vec<Shape> {
    (0..vertices.len())
        .map(|index| {
            let next = (index + 1) % vertices.len();
            topo.add_line_edge(vertices[index], vertices[next]).unwrap()
        })
        .collect()
}

/// Closed plate topology: 100 × 60 × 5 mm outer box with a 10 × 10 through-hole
/// and 10 correctly oriented faces sharing 24 edges.
fn build_plate() -> Plate {
    let mut topo = Topology::new();

    let outer_bottom_pts = [
        Point3::new(0.0, 0.0, 0.0),
        Point3::new(100.0, 0.0, 0.0),
        Point3::new(100.0, 60.0, 0.0),
        Point3::new(0.0, 60.0, 0.0),
    ];
    let outer_top_pts = [
        Point3::new(0.0, 0.0, 5.0),
        Point3::new(100.0, 0.0, 5.0),
        Point3::new(100.0, 60.0, 5.0),
        Point3::new(0.0, 60.0, 5.0),
    ];
    let hole_bottom_pts = [
        Point3::new(40.0, 20.0, 0.0),
        Point3::new(50.0, 20.0, 0.0),
        Point3::new(50.0, 30.0, 0.0),
        Point3::new(40.0, 30.0, 0.0),
    ];
    let hole_top_pts = [
        Point3::new(40.0, 20.0, 5.0),
        Point3::new(50.0, 20.0, 5.0),
        Point3::new(50.0, 30.0, 5.0),
        Point3::new(40.0, 30.0, 5.0),
    ];

    let outer_bottom = add_vertices(&mut topo, &outer_bottom_pts);
    let outer_top = add_vertices(&mut topo, &outer_top_pts);
    let hole_bottom = add_vertices(&mut topo, &hole_bottom_pts);
    let hole_top = add_vertices(&mut topo, &hole_top_pts);

    let outer_bottom_edges = add_loop_edges(&mut topo, &outer_bottom);
    let outer_top_edges = add_loop_edges(&mut topo, &outer_top);
    let hole_bottom_edges = add_loop_edges(&mut topo, &hole_bottom);
    let hole_top_edges = add_loop_edges(&mut topo, &hole_top);

    let outer_vertical: Vec<Shape> = (0..4)
        .map(|index| {
            topo.add_line_edge(outer_bottom[index], outer_top[index])
                .unwrap()
        })
        .collect();
    let hole_vertical: Vec<Shape> = (0..4)
        .map(|index| {
            topo.add_line_edge(hole_bottom[index], hole_top[index])
                .unwrap()
        })
        .collect();

    let top_outer_wire = topo.add_wire(&outer_top_edges).unwrap();
    let top_inner_edges = [
        hole_top_edges[3].reversed(),
        hole_top_edges[2].reversed(),
        hole_top_edges[1].reversed(),
        hole_top_edges[0].reversed(),
    ];
    let top_inner_wire = topo.add_wire(&top_inner_edges).unwrap();

    let bottom_outer_edges = [
        outer_bottom_edges[3].reversed(),
        outer_bottom_edges[2].reversed(),
        outer_bottom_edges[1].reversed(),
        outer_bottom_edges[0].reversed(),
    ];
    let bottom_outer_wire = topo.add_wire(&bottom_outer_edges).unwrap();
    let bottom_inner_wire = topo.add_wire(&hole_bottom_edges).unwrap();

    let top_surface: SurfaceHandle = Arc::new(
        PlanarSurface::new(Point3::new(0.0, 0.0, 5.0), Vector3::X, Vector3::Y).unwrap(),
    );
    let bottom_surface: SurfaceHandle = Arc::new(
        PlanarSurface::new(
            Point3::new(0.0, 0.0, 0.0),
            Vector3::X,
            Vector3::new(0.0, -1.0, 0.0),
        )
        .unwrap(),
    );

    let mut faces = Vec::new();
    let top_face = topo
        .add_face(Some(top_surface), top_outer_wire, &[top_inner_wire])
        .unwrap();
    faces.push(top_face);
    let bottom_face = topo
        .add_face(Some(bottom_surface), bottom_outer_wire, &[bottom_inner_wire])
        .unwrap();
    faces.push(bottom_face);

    let outer_side_loops = [
        [
            outer_bottom_edges[0],
            outer_vertical[1],
            outer_top_edges[0].reversed(),
            outer_vertical[0].reversed(),
        ],
        [
            outer_bottom_edges[1],
            outer_vertical[2],
            outer_top_edges[1].reversed(),
            outer_vertical[1].reversed(),
        ],
        [
            outer_bottom_edges[2],
            outer_vertical[3],
            outer_top_edges[2].reversed(),
            outer_vertical[2].reversed(),
        ],
        [
            outer_bottom_edges[3],
            outer_vertical[0],
            outer_top_edges[3].reversed(),
            outer_vertical[3].reversed(),
        ],
    ];
    for loop_edges in outer_side_loops {
        let wire = topo.add_wire(&loop_edges).unwrap();
        faces.push(topo.add_face(None, wire, &[]).unwrap());
    }

    let inner_side_loops = [
        [
            hole_bottom_edges[0].reversed(),
            hole_vertical[0],
            hole_top_edges[0],
            hole_vertical[1].reversed(),
        ],
        [
            hole_bottom_edges[1].reversed(),
            hole_vertical[1],
            hole_top_edges[1],
            hole_vertical[2].reversed(),
        ],
        [
            hole_bottom_edges[2].reversed(),
            hole_vertical[2],
            hole_top_edges[2],
            hole_vertical[3].reversed(),
        ],
        [
            hole_bottom_edges[3].reversed(),
            hole_vertical[3],
            hole_top_edges[3],
            hole_vertical[0].reversed(),
        ],
    ];
    for loop_edges in inner_side_loops {
        let wire = topo.add_wire(&loop_edges).unwrap();
        faces.push(topo.add_face(None, wire, &[]).unwrap());
    }

    let shell = topo.add_shell(&faces).unwrap();
    let solid = topo.add_solid(&[shell]).unwrap();

    Plate {
        topo,
        solid,
        faces,
        top_face,
        bottom_face,
        sample_edge: outer_top_edges[0],
    }
}

fn loop_normal(topo: &Topology, wire: Shape) -> Option<Vector3> {
    let edges = topo.wire_edges(wire)?;
    if edges.len() < 3 {
        return None;
    }
    let mut points = Vec::with_capacity(edges.len());
    for edge in edges {
        let (start, _) = topo.edge_endpoints(*edge)?;
        points.push(start);
    }
    let origin = points[0];
    let mut normal = Vector3::ZERO;
    for index in 0..points.len() {
        let a = points[index] - origin;
        let b = points[(index + 1) % points.len()] - origin;
        normal += a.cross(b);
    }
    Some(normal)
}

#[test]
fn indexed_map_preserves_insertion_order_and_dedupes() {
    let mut map: IndexedMap<u32> = IndexedMap::new();
    assert_eq!(map.add(30), 0);
    assert_eq!(map.add(10), 1);
    assert_eq!(map.add(30), 0);
    assert_eq!(map.add(20), 2);

    assert_eq!(map.entries(), &[30, 10, 20]);
    assert_eq!(map.index_of(&10), Some(1));
    assert_eq!(map.index_of(&99), None);
    assert!(map.contains(&20));
    assert_eq!(map.get(2), Some(&20));
    assert_eq!(map.len(), 3);

    let collected: IndexedMap<u32> = [4u32, 1, 4, 2].into_iter().collect();
    assert_eq!(collected.into_vec(), vec![4, 1, 2]);
}

#[test]
fn plate_topology_counts_shared_edges_and_orientation() {
    let plate = build_plate();
    let traversal = plate.topo.traverse(plate.solid).unwrap();

    assert_eq!(traversal.vertices.len(), 16);
    assert_eq!(traversal.edges.len(), 24);
    assert_eq!(traversal.wires.len(), 12);
    assert_eq!(traversal.faces.len(), 10);
    assert_eq!(traversal.shells.len(), 1);
    assert_eq!(traversal.solids.len(), 1);
    assert_eq!(traversal.compounds.len(), 0);
    assert_eq!(plate.topo.shape_count(), 64);

    assert_eq!(plate.topo.face_inner_wires(plate.top_face).unwrap().len(), 1);
    assert_eq!(
        plate.topo.face_inner_wires(plate.bottom_face).unwrap().len(),
        1
    );

    // Every edge is shared by exactly two face loops.
    let shared = plate.topo.shared_edge_ids();
    assert_eq!(shared, traversal.edges);
    for edge_id in &shared {
        assert_eq!(plate.topo.reference_count(*edge_id), Some(2));
    }

    // Every face loop edge is used once forward and once reversed across the
    // closed shell.
    let mut edge_uses: BTreeMap<ShapeId, Vec<Orientation>> = BTreeMap::new();
    for face in &plate.faces {
        assert_eq!(plate.topo.kind(face.id()), Some(ShapeKind::Face));
        let outer = plate.topo.face_outer_wire(*face).unwrap();
        let inner = plate.topo.face_inner_wires(*face).unwrap();
        for wire in std::iter::once(outer).chain(inner.iter().copied()) {
            let wire_orientation = face.orientation().compose(wire.orientation());
            for edge in plate.topo.wire_edges(wire).unwrap() {
                let effective = wire_orientation.compose(edge.orientation());
                edge_uses.entry(edge.id()).or_default().push(effective);
            }
        }
    }
    assert_eq!(edge_uses.len(), 24);
    for uses in edge_uses.values() {
        assert_eq!(uses.len(), 2);
        assert_ne!(uses[0], uses[1]);
        assert!(uses.iter().any(|orientation| orientation.is_forward()));
        assert!(uses.iter().any(|orientation| orientation.is_reversed()));
    }

    // Orientation helpers and placement-aware face normals.
    assert_eq!(Orientation::Forward.flip(), Orientation::Reversed);
    assert_eq!(Orientation::Internal.flip(), Orientation::External);
    assert_eq!(
        Orientation::Reversed.compose(Orientation::Forward),
        Orientation::Reversed
    );
    assert_eq!(
        Orientation::Forward.compose(Orientation::Reversed),
        Orientation::Reversed
    );

    let top_normal = plate.topo.face_normal(plate.top_face).unwrap();
    let bottom_normal = plate.topo.face_normal(plate.bottom_face).unwrap();
    assert!(top_normal.dot(Vector3::Z) > 0.0);
    assert!(bottom_normal.dot(Vector3::Z) < 0.0);
    let flipped_top = plate
        .topo
        .face_normal(plate.top_face.reversed())
        .unwrap();
    assert!((flipped_top + top_normal).length() <= CONFUSION_TOLERANCE_MM);

    let (start, end) = plate.topo.edge_endpoints(plate.sample_edge).unwrap();
    let (reversed_start, reversed_end) = plate
        .topo
        .edge_endpoints(plate.sample_edge.reversed())
        .unwrap();
    assert!((start - reversed_end).length() <= CONFUSION_TOLERANCE_MM);
    assert!((end - reversed_start).length() <= CONFUSION_TOLERANCE_MM);

    let outer_top_normal = loop_normal(
        &plate.topo,
        plate.topo.face_outer_wire(plate.top_face).unwrap(),
    )
    .unwrap();
    let top_inner = plate.topo.face_inner_wires(plate.top_face).unwrap()[0];
    let inner_top_normal = loop_normal(&plate.topo, top_inner).unwrap();
    assert!(outer_top_normal.dot(top_normal) > 0.0);
    assert!(inner_top_normal.dot(top_normal) < 0.0);

    let bottom_outer_normal = loop_normal(
        &plate.topo,
        plate.topo.face_outer_wire(plate.bottom_face).unwrap(),
    )
    .unwrap();
    let bottom_inner = plate.topo.face_inner_wires(plate.bottom_face).unwrap()[0];
    let bottom_inner_normal = loop_normal(&plate.topo, bottom_inner).unwrap();
    assert!(bottom_outer_normal.dot(bottom_normal) > 0.0);
    assert!(bottom_inner_normal.dot(bottom_normal) < 0.0);
}

#[test]
fn traversal_is_deterministic_and_transform_preserves_it() {
    let mut plate = build_plate();
    let compound = plate
        .topo
        .add_compound(&[plate.solid])
        .unwrap();
    let base = plate.topo.traverse(compound).unwrap();
    let base_order = plate.topo.topological_sort(compound).unwrap();

    assert_eq!(base.compounds.len(), 1);
    assert_eq!(base.solids.len(), 1);
    assert_eq!(plate.topo.reference_count(plate.solid.id()), Some(1));

    // Buckets are ascending construction ids.
    for bucket in [
        &base.vertices,
        &base.edges,
        &base.wires,
        &base.faces,
        &base.shells,
        &base.solids,
        &base.compounds,
    ] {
        assert!(bucket.windows(2).all(|pair| pair[0] < pair[1]));
    }
    // Topological order is rank-first, then construction id.
    for pair in base_order.windows(2) {
        let left = (
            plate.topo.kind(pair[0]).unwrap().rank(),
            pair[0],
        );
        let right = (
            plate.topo.kind(pair[1]).unwrap().rank(),
            pair[1],
        );
        assert!(left < right);
    }

    for _ in 0..100 {
        let traversal = plate.topo.traverse(compound).unwrap();
        assert_eq!(traversal, base);
        let order = plate.topo.topological_sort(compound).unwrap();
        assert_eq!(order, base_order);
    }

    let axis = Direction3::new(Vector3::new(1.0, 2.0, 3.0)).unwrap();
    let transform = Transform3::from_translation_rotation(
        Vector3::new(10_000.0, -10_000.0, 10_000.0),
        Quaternion::from_axis_angle(axis, 37.0_f64.to_radians()),
    );

    let original_vertex = base.vertices[0];
    let original_point = plate
        .topo
        .located_vertex(plate.solid, original_vertex)
        .unwrap();

    let (copy_topo, copy_root) = plate
        .topo
        .copy_transformed(plate.solid, transform);
    let copied = copy_topo.traverse(copy_root).unwrap();
    let original_traversal = plate.topo.traverse(plate.solid).unwrap();
    assert_eq!(copied, original_traversal);
    assert_eq!(
        copy_topo.topological_sort(copy_root).unwrap(),
        plate.topo.topological_sort(plate.solid).unwrap()
    );
    assert_eq!(
        copy_topo.traverse(copy_root).unwrap(),
        plate.topo.traverse(plate.solid).unwrap()
    );
    assert_eq!(copy_topo.shape_count(), plate.topo.shape_count());

    // Shared topology and reference counts are invariant under copy and
    // transform.
    let original_shared = plate.topo.shared_edge_ids();
    assert_eq!(copy_topo.shared_edge_ids(), original_shared);
    assert_eq!(original_shared.len(), 24);
    for id in copy_topo.ids_with_kind(ShapeKind::Edge) {
        assert_eq!(copy_topo.reference_count(id), Some(2));
        assert_eq!(copy_topo.reference_count(id), plate.topo.reference_count(id));
    }
    for id in copy_topo.ids_with_kind(ShapeKind::Vertex) {
        assert_eq!(copy_topo.reference_count(id), Some(3));
        assert_eq!(copy_topo.reference_count(id), plate.topo.reference_count(id));
    }

    // Geometry is transformed only in the copy; shared ids remain the same.
    let copied_point = copy_topo
        .located_vertex(copy_root, original_vertex)
        .unwrap();
    let expected_point = transform.transform_point(original_point);
    assert!(copied_point.distance(expected_point) <= CONFUSION_TOLERANCE_MM);
    assert!(copied_point.distance(original_point) > CONFUSION_TOLERANCE_MM);
    assert!(
        plate
            .topo
            .located_vertex(plate.solid, original_vertex)
            .unwrap()
            .distance(original_point)
            <= CONFUSION_TOLERANCE_MM
    );
    assert_eq!(copy_root.placement(), transform);
}

#[test]
fn edge_wire_face_and_polygon_construction_basics() {
    let mut topo = Topology::new();

    // Edge from a curve callable over an explicit range.
    let callable_edge = topo
        .add_edge_from_fn(|t| Point3::new(t, t * t, 0.0), (0.0, 2.0))
        .unwrap();
    assert_eq!(topo.kind(callable_edge.id()), Some(ShapeKind::Edge));
    assert_eq!(topo.edge_parameter_range(callable_edge), Some((0.0, 2.0)));
    let curve = topo.edge_curve(callable_edge).unwrap();
    assert!(curve.point_at(1.0).distance(Point3::new(1.0, 1.0, 0.0)) <= CONFUSION_TOLERANCE_MM);

    // Ordered edges form a closed wire and a face.
    let v0 = topo.add_vertex(Point3::new(0.0, 0.0, 0.0));
    let v1 = topo.add_vertex(Point3::new(10.0, 0.0, 0.0));
    let v2 = topo.add_vertex(Point3::new(10.0, 10.0, 0.0));
    let v3 = topo.add_vertex(Point3::new(0.0, 10.0, 0.0));
    let e0 = topo.add_line_edge(v0, v1).unwrap();
    let e1 = topo.add_line_edge(v1, v2).unwrap();
    let e2 = topo.add_line_edge(v2, v3).unwrap();
    let e3 = topo.add_line_edge(v3, v0).unwrap();

    let wire = topo.add_wire(&[e0, e1, e2, e3]).unwrap();
    assert_eq!(topo.wire_is_closed(wire), Some(true));
    assert_eq!(topo.wire_edges(wire).unwrap().len(), 4);
    let face = topo.add_face_from_edges(None, &[e0, e1, e2, e3], &[]).unwrap();
    assert_eq!(topo.kind(face.id()), Some(ShapeKind::Face));
    assert_ne!(topo.face_outer_wire(face).unwrap().id(), wire.id());

    // Disconnected edges are rejected.
    let far_v = topo.add_vertex(Point3::new(50.0, 50.0, 0.0));
    let far_e = topo.add_line_edge(v0, far_v).unwrap();
    assert_eq!(
        topo.add_wire(&[e0, far_e]).unwrap_err(),
        TopologyError::WireDisconnected { index: 1 }
    );
    let open_wire = topo.add_wire(&[e0]).unwrap();
    assert_eq!(
        topo.add_face(None, open_wire, &[]).unwrap_err(),
        TopologyError::WireNotClosed
    );

    // Polygon face with a polygonal hole: inner loop is oriented oppositely.
    let outer = [
        Point3::new(0.0, 0.0, 0.0),
        Point3::new(20.0, 0.0, 0.0),
        Point3::new(20.0, 20.0, 0.0),
        Point3::new(0.0, 20.0, 0.0),
    ];
    let hole = [
        Point3::new(5.0, 5.0, 0.0),
        Point3::new(5.0, 15.0, 0.0),
        Point3::new(15.0, 15.0, 0.0),
        Point3::new(15.0, 5.0, 0.0),
    ];
    let holed_face = topo.add_polygon_face_with_holes(&outer, &[&hole]).unwrap();
    assert_eq!(topo.face_inner_wires(holed_face).unwrap().len(), 1);
    let face_normal = topo.face_normal(holed_face).unwrap();
    let outer_normal = loop_normal(
        &topo,
        topo.face_outer_wire(holed_face).unwrap(),
    )
    .unwrap();
    let inner_normal = loop_normal(
        &topo,
        topo.face_inner_wires(holed_face).unwrap()[0],
    )
    .unwrap();
    assert!(outer_normal.dot(face_normal) > 0.0);
    assert!(inner_normal.dot(face_normal) < 0.0);

    let triangle = topo
        .add_polygon_face(&[
            Point3::new(0.0, 0.0, 0.0),
            Point3::new(4.0, 0.0, 0.0),
            Point3::new(0.0, 4.0, 0.0),
        ])
        .unwrap();
    assert_eq!(topo.traverse(triangle).unwrap().faces.len(), 1);

    // Degenerate and non-planar polygons are rejected.
    let collinear = [
        Point3::new(0.0, 0.0, 0.0),
        Point3::new(1.0, 0.0, 0.0),
        Point3::new(2.0, 0.0, 0.0),
    ];
    assert_eq!(
        topo.add_polygon_face(&collinear).unwrap_err(),
        TopologyError::DegeneratePolygon
    );
    let non_planar = [
        Point3::new(0.0, 0.0, 0.0),
        Point3::new(4.0, 0.0, 0.0),
        Point3::new(4.0, 4.0, 1.0),
        Point3::new(0.0, 4.0, 0.0),
    ];
    assert_eq!(
        topo.add_polygon_face(&non_planar).unwrap_err(),
        TopologyError::NonPlanarPolygon
    );
}
