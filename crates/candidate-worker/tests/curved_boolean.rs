use cadpad_candidate_worker::{
    brep::brep_boolean,
    geometry::{BoxShape, Mat3},
    primitives::{Axis, CylinderShape, Shape},
    sweep_loft::HelixSweepShape,
};
use cadpad_kernel::boolean::BooleanOp;
use std::f64::consts::PI;

#[test]
fn unequal_cylinders_sharing_an_end_disk() {
    for axis in [Axis::X, Axis::Z] {
        let start = if axis == Axis::X {
            [-4., 0., 0.]
        } else {
            [0., 0., -4.]
        };
        let a = Shape::Cylinder(CylinderShape::new([0.; 3], 3., 10., axis, "a"));
        let b = Shape::Cylinder(CylinderShape::new(start, 2., 4., axis, "b"));
        let result = brep_boolean(&a, &b, BooleanOp::Fuse, "join").unwrap();
        assert!((result.volume() - PI * 106.).abs() < 1e-8 * PI * 106.);
    }
}

#[test]
fn clip_helical_sweep_and_fuse_coaxial_cylinder() {
    let helix = HelixSweepShape::new_polygon(
        [0.; 3],
        Axis::X,
        5.5,
        2.,
        9.,
        1.,
        PI / 2.,
        vec![[-0.3, 0.], [-0.3, 1.44], [2.5, 0.96], [2.5, 0.48]],
        "profile",
    )
    .unwrap();
    let mut solid = Shape::HelixSweep(helix);
    for (lo, hi) in [(-2., 2.), (7., 12.)] {
        let cutter = Shape::Box(BoxShape {
            min: [lo, -12., -12.],
            max: [hi, 12., 12.],
            feature_id: "box".into(),
        });
        solid = brep_boolean(&solid, &cutter, BooleanOp::Cut, "trim").unwrap();
    }
    let shaft = Shape::Cylinder(CylinderShape::new([0.; 3], 5.5, 10., Axis::X, "shaft"));
    let result = brep_boolean(&solid, &shaft, BooleanOp::Fuse, "join").unwrap();
    // At each radius, the fraction of a turn filled equals profile width / lead.
    // Simpson's rule is exact for the resulting quadratic radial integrand.
    let f = |r: f64| r * (1.44 - 0.96 * (r - 5.2) / 2.8);
    let extra = PI * 5. * 2.5 / 6. * (f(5.5) + 4. * f(6.75) + f(8.));
    assert!((result.volume() - shaft.volume() - extra).abs() < 1e-4);
    let journal = Shape::Cylinder(CylinderShape::new(
        [7., 0., 0.],
        6.9,
        3.,
        Axis::X,
        "journal",
    ));
    let joined = brep_boolean(&result, &journal, BooleanOp::Fuse, "shoulder").unwrap();
    let added = 3. * PI * (6.9_f64.powi(2) - 5.5_f64.powi(2));
    assert!((joined.volume() - result.volume() - added).abs() < 1e-4);
}

#[test]
fn mirrored_reliefs_intersect_a_narrow_helical_crest() {
    fn block(min: [f64; 3], max: [f64; 3]) -> Shape {
        Shape::Box(BoxShape {
            min,
            max,
            feature_id: "block".into(),
        })
    }
    let blank = block([2., -14.3, 0.9], [10., 14.3, 12.]);
    let groove = HelixSweepShape::new_polygon(
        [0.; 3],
        Axis::X,
        6.4,
        2.,
        12.,
        1.,
        PI / 2.,
        vec![
            [-0.15, -0.02],
            [-0.15, 1.46],
            [2.1, 1.07429],
            [2.1, 0.36571],
        ],
        "groove",
    )
    .unwrap();
    let mut solid =
        brep_boolean(&blank, &Shape::HelixSweep(groove), BooleanOp::Cut, "groove").unwrap();
    let bore = Shape::Cylinder(CylinderShape::new([1., 0., 0.], 6.4, 10., Axis::X, "bore"));
    solid = brep_boolean(&solid, &bore, BooleanOp::Cut, "bore").unwrap();
    for (a, b) in [(-20., -8.45), (8.45, 20.)] {
        solid = brep_boolean(
            &solid,
            &block([4.4, a, -0.2], [15., b, 16.]),
            BooleanOp::Cut,
            "relief",
        )
        .unwrap();
    }
    // The grooves cannot touch the top slab above the outer radius.
    let remaining = solid.volume();
    assert!(
        remaining > (12. - 8.5) * 8. * 16.9 && remaining < blank.volume() - 2. * 5.6 * 5.8 * 11.
    );
}

#[test]
fn long_helix_sweep_brep_volume_matches_pappus_without_timeout() {
    use cadpad_candidate_worker::brep_build::to_brep;
    let ridge = vec![
        [-0.05, -0.7116],
        [1.02015, -0.09375],
        [1.02015, 0.09375],
        [-0.05, 0.7116],
    ];
    let (radius, lead) = (2.87985, 1.5);
    let (mut twice_area, mut cx_sum) = (0.0_f64, 0.0_f64);
    for i in 0..ridge.len() {
        let a = ridge[i];
        let b = ridge[(i + 1) % ridge.len()];
        let cross = a[0] * b[1] - b[0] * a[1];
        twice_area += cross;
        cx_sum += (a[0] + b[0]) * cross;
    }
    let area = twice_area.abs() / 2.0;
    let centroid_x = cx_sum / (3.0 * twice_area);
    for (turns, axis, handed) in [(8.0, Axis::Z, 1.0), (72.0, Axis::Z, 1.0), (72.25, Axis::X, -1.0)] {
        let shape = HelixSweepShape::new_polygon(
            [0.0; 3],
            axis,
            radius,
            lead,
            lead * turns,
            handed,
            0.0,
            ridge.clone(),
            "helix",
        )
        .unwrap();
        let brep = to_brep(&Shape::HelixSweep(shape)).unwrap();
        assert_eq!(brep.face_count(), 6);
        assert!(brep.solid_count() >= 1);
        let (closed, loose) = brep.topology_status();
        assert!(closed && loose == 0);
        let expected = area * std::f64::consts::TAU * (radius + centroid_x) * turns;
        assert!(
            (brep.volume() - expected).abs() <= 1e-7 * expected,
            "turns={turns} axis={axis:?} handed={handed}: {} vs {expected}",
            brep.volume()
        );
    }
}

fn polygon_area_and_centroid_x(polygon: &[[f64; 2]]) -> (f64, f64) {
    let mut twice_area = 0.0;
    let mut cx_sum = 0.0;
    for i in 0..polygon.len() {
        let a = polygon[i];
        let b = polygon[(i + 1) % polygon.len()];
        let cross = a[0] * b[1] - b[0] * a[1];
        twice_area += cross;
        cx_sum += (a[0] + b[0]) * cross;
    }
    (twice_area.abs() * 0.5, cx_sum / (3.0 * twice_area))
}

fn adaptive_simpson<F: Fn(f64) -> f64>(f: &F, a: f64, b: f64, tol: f64) -> f64 {
    fn simpson<F: Fn(f64) -> f64>(f: &F, a: f64, b: f64, fa: f64, fm: f64, fb: f64) -> f64 {
        (b - a) / 6.0 * (fa + 4.0 * fm + fb)
    }
    fn recurse<F: Fn(f64) -> f64>(
        f: &F,
        a: f64,
        b: f64,
        fa: f64,
        fm: f64,
        fb: f64,
        whole: f64,
        tol: f64,
        depth: usize,
    ) -> f64 {
        let mid = 0.5 * (a + b);
        let lm = 0.5 * (a + mid);
        let rm = 0.5 * (mid + b);
        let flm = f(lm);
        let frm = f(rm);
        let left = simpson(f, a, mid, fa, flm, fm);
        let right = simpson(f, mid, b, fm, frm, fb);
        if depth == 0 || (left + right - whole).abs() <= 15.0 * tol {
            left + right + (left + right - whole) / 15.0
        } else {
            recurse(f, a, mid, fa, flm, fm, left, tol * 0.5, depth - 1)
                + recurse(f, mid, b, fm, frm, fb, right, tol * 0.5, depth - 1)
        }
    }
    let m = 0.5 * (a + b);
    let fa = f(a);
    let fm = f(m);
    let fb = f(b);
    let whole = simpson(f, a, b, fa, fm, fb);
    recurse(f, a, b, fa, fm, fb, whole, tol, 40)
}

#[test]
fn lengthwise_plane_cuts_many_disconnected_turns_and_near_tangent_plane() {
    // X-axis helix, right handed, 6 turns, rectangle profile r in [5.1, 6.1].
    let (radius, lead, height) = (5.5, 2.0, 12.0);
    let (x_min, x_max) = (-0.4, 0.6);
    let (y_min, y_max) = (-0.5, 0.5);
    let helix = HelixSweepShape::new_polygon(
        [0.0; 3],
        Axis::X,
        radius,
        lead,
        height,
        1.0,
        0.0,
        vec![[x_min, y_min], [x_max, y_min], [x_max, y_max], [x_min, y_max]],
        "long",
    )
    .unwrap();
    let removed_plane = 5.12; // just outside the inner radius 5.1, near tangent
    let cutter = Shape::Box(BoxShape {
        min: [-1.0, removed_plane, -20.0],
        max: [height + 2.0, 20.0, 20.0],
        feature_id: "lengthwise_plane".into(),
    });
    let clipped =
        brep_boolean(&Shape::HelixSweep(helix), &cutter, BooleanOp::Cut, "clip").unwrap();
    assert!(clipped.topology_status().0);
    assert_eq!(clipped.topology_status().1, 0);
    let r_lo = radius + x_min;
    let r_hi = radius + x_max;
    let fraction_kept = |r: f64| -> f64 {
        if r <= removed_plane {
            1.0
        } else {
            1.0 - (removed_plane / r).clamp(-1.0, 1.0).acos() / PI
        }
    };
    let radial_integral = adaptive_simpson(
        &|r| r * fraction_kept(r),
        r_lo,
        r_hi,
        1.0e-11,
    );
    let expected = std::f64::consts::TAU / lead * height * (y_max - y_min) * radial_integral;
    assert!(
        (clipped.volume() - expected).abs() <= 1.0e-5 * expected,
        "clipped volume {} vs section integral {expected}",
        clipped.volume()
    );
}

#[test]
fn coincident_tangent_and_near_parallel_boolean_fallbacks() {
    // Coincident helical wall and cylinder wall: the ridge profile starts at
    // exactly the core radius. The general marcher must not fabricate seams.
    let core = Shape::Cylinder(CylinderShape::new([0.0; 3], 3.5, 35.0, Axis::Z, "core"));
    let profile = vec![[0.0, -1.3], [1.5, -0.65], [1.5, 0.65], [0.0, 1.3]];
    let ridge = HelixSweepShape::new_polygon(
        [0.0; 3],
        Axis::Z,
        3.5,
        4.0,
        35.0,
        -1.0,
        0.0,
        profile.clone(),
        "ridge",
    )
    .unwrap();
    let fused =
        brep_boolean(&core, &Shape::HelixSweep(ridge), BooleanOp::Fuse, "coincident").unwrap();
    let (area, cx) = polygon_area_and_centroid_x(&profile);
    let extra = area * std::f64::consts::TAU * (3.5 + cx) * (35.0 / 4.0);
    let expected = core.volume() + extra;
    assert!(
        (fused.volume() - expected).abs() <= 1.0e-6 * expected,
        "coincident union volume {} vs {expected}",
        fused.volume()
    );
    assert_eq!(fused.topology_status(), (true, 0));

    // Plane tangent to a cylinder must leave the volume unchanged.
    let cylinder = Shape::Cylinder(CylinderShape::new([0.0; 3], 3.0, 10.0, Axis::Z, "cyl"));
    let tangent_box = Shape::Box(BoxShape {
        min: [-10.0, 3.0, -10.0],
        max: [10.0, 10.0, 20.0],
        feature_id: "tangent".into(),
    });
    let untouched =
        brep_boolean(&cylinder, &tangent_box, BooleanOp::Cut, "tangent_cut").unwrap();
    assert!(
        (untouched.volume() - cylinder.volume()).abs() <= 1.0e-5 * cylinder.volume(),
        "tangent cut volume {} vs cylinder {}",
        untouched.volume(),
        cylinder.volume()
    );
    assert_eq!(untouched.topology_status(), (true, 0));

    // Nearly parallel box side faces via a tiny rotation; inclusion-exclusion
    // still has to hold and both results must remain closed solids.
    use cadpad_candidate_worker::geometry::Mat3;
    use cadpad_candidate_worker::transform::TransformedShape;
    let a = Shape::Box(BoxShape {
        min: [-1.0, -1.0, -1.0],
        max: [1.0, 1.0, 1.0],
        feature_id: "a".into(),
    });
    let tilted_inner = Shape::Box(BoxShape {
        min: [-1.0, -1.0, -1.0],
        max: [1.0, 1.0, 1.0],
        feature_id: "b".into(),
    });
    let rotation = Mat3::from_euler_degrees([0.00001, 0.00002, 0.0]);
    let b = Shape::Transformed(Box::new(TransformedShape::wrap(
        tilted_inner,
        rotation,
        [1.5, 0.0, 0.0],
    )));
    let fuse = brep_boolean(&a, &b, BooleanOp::Fuse, "near_parallel_fuse").unwrap();
    let common = brep_boolean(&a, &b, BooleanOp::Common, "near_parallel_common").unwrap();
    let total = a.volume() + b.volume();
    assert!(
        (fuse.volume() + common.volume() - total).abs() <= 1.0e-5 * total,
        "inclusion-exclusion {} + {} vs {total}",
        fuse.volume(),
        common.volume()
    );
    assert_eq!(fuse.topology_status(), (true, 0));
    assert_eq!(common.topology_status(), (true, 0));
}

#[derive(Clone, Copy)]
struct ReferenceProperties {
    volume: f64,
    centroid: [f64; 3],
    inertia: [[f64; 3]; 3],
}

fn gauss_legendre8() -> ([f64; 8], [f64; 8]) {
    (
        [
            -0.9602898564975363,
            -0.7966664774136267,
            -0.5255324099163290,
            -0.1834346424956498,
            0.1834346424956498,
            0.5255324099163290,
            0.7966664774136267,
            0.9602898564975363,
        ],
        [
            0.1012285362903763,
            0.2223810344533745,
            0.3137066458778873,
            0.3626837833783620,
            0.3626837833783620,
            0.3137066458778873,
            0.2223810344533745,
            0.1012285362903763,
        ],
    )
}

fn helix_reference_properties(
    center: [f64; 3],
    axis: Axis,
    radius: f64,
    lead: f64,
    height: f64,
    handed: f64,
    start_angle: f64,
    polygon: &[[f64; 2]],
    rotation: Option<Mat3>,
    translation: [f64; 3],
) -> ReferenceProperties {
    let (u_axis, v_axis, w_axis) = axis.basis();
    let rate = handed * std::f64::consts::TAU / lead;
    let jacobian_rate = rate.abs();
    let (nodes, weights) = gauss_legendre8();
    let mut volume = 0.0;
    let mut first = [0.0; 3];
    let mut second = [[0.0; 3]; 3];
    let map = |point: [f64; 3]| -> [f64; 3] {
        let rotated = match rotation {
            Some(matrix) => matrix.mul_vec(point),
            None => point,
        };
        [
            rotated[0] + translation[0],
            rotated[1] + translation[1],
            rotated[2] + translation[2],
        ]
    };
    let triangles: Vec<([f64; 2], [f64; 2], [f64; 2])> = (1..polygon.len() - 1)
        .map(|i| (polygon[0], polygon[i], polygon[i + 1]))
        .collect();
    // Composite Gauss quadrature over the axial parameter: 8 intervals per turn.
    let intervals = ((height / lead).abs() * 8.0).ceil().max(1.0) as usize;
    for interval in 0..intervals {
        let t0 = height * interval as f64 / intervals as f64;
        let t1 = height * (interval + 1) as f64 / intervals as f64;
        for (node, weight) in nodes.iter().zip(weights) {
            let t = 0.5 * (t0 + t1) + 0.5 * (t1 - t0) * node;
            let wt = 0.5 * (t1 - t0) * weight;
            let angle = start_angle + rate * t;
            let (sin, cos) = angle.sin_cos();
            let radial = [
                u_axis[0] * cos + v_axis[0] * sin,
                u_axis[1] * cos + v_axis[1] * sin,
                u_axis[2] * cos + v_axis[2] * sin,
            ];
            for (a, b, c) in &triangles {
                let twice_area = (b[0] - a[0]) * (c[1] - a[1])
                    - (c[0] - a[0]) * (b[1] - a[1]);
                let triangle_area = 0.5 * twice_area.abs();
                if triangle_area <= 0.0 {
                    continue;
                }
                for (sn, sw) in nodes.iter().zip(weights) {
                    let s = 0.5 * (1.0 + sn);
                    for (tn, tw) in nodes.iter().zip(weights) {
                        let tt = 0.5 * (1.0 + tn);
                        // Duffy map onto the triangle: A + s(B-A) + s*t(C-A).
                        let x = a[0] + s * (b[0] - a[0]) + s * tt * (c[0] - b[0]);
                        let y = a[1] + s * (b[1] - a[1]) + s * tt * (c[1] - b[1]);
                        let w_profile = 2.0 * triangle_area * 0.5 * sw * 0.5 * tw * s;
                        let radial_x = radius + x;
                        let w = wt * w_profile * jacobian_rate * radial_x.abs();
                        let local = [
                            center[0] + radial[0] * radial_x + w_axis[0] * (t + y),
                            center[1] + radial[1] * radial_x + w_axis[1] * (t + y),
                            center[2] + radial[2] * radial_x + w_axis[2] * (t + y),
                        ];
                        let point = map(local);
                        volume += w;
                        for i in 0..3 {
                            first[i] += w * point[i];
                            for j in 0..3 {
                                second[i][j] += w * point[i] * point[j];
                            }
                        }
                    }
                }
            }
        }
    }
    let centroid = [first[0] / volume, first[1] / volume, first[2] / volume];
    let mut central = [[0.0; 3]; 3];
    for i in 0..3 {
        for j in 0..3 {
            central[i][j] = second[i][j] - volume * centroid[i] * centroid[j];
        }
    }
    let mut inertia = [[0.0; 3]; 3];
    for i in 0..3 {
        for j in 0..3 {
            inertia[i][j] = if i == j {
                central[(i + 1) % 3][(i + 1) % 3] + central[(i + 2) % 3][(i + 2) % 3]
            } else {
                -central[i][j]
            };
        }
    }
    ReferenceProperties {
        volume,
        centroid,
        inertia,
    }
}

#[test]
fn swept_volume_moments_and_tessellation_match_independent_references() {
    use cadpad_candidate_worker::brep_build::to_brep;
    use cadpad_candidate_worker::geometry::Mat3;
    use cadpad_candidate_worker::sweep_loft::HelixSweepShape;
    use cadpad_candidate_worker::transform::TransformedShape;
    use cadpad_kernel::brep_mesh::mesh_topology;
    use cadpad_kernel::meshing::Deflection;

    let narrow = vec![[0.0, -0.1], [1.2, -0.1], [1.2, 0.1], [0.0, 0.1]];
    let polygon = vec![[-0.15, -0.4], [0.7, -0.22], [0.7, 0.22], [-0.15, 0.4]];
    let cases: Vec<(&str, Axis, f64, f64, f64, f64, Vec<[f64; 2]>, Option<Mat3>, [f64; 3])> = vec![
        ("right fractional", Axis::Z, 4.0, 2.0, 9.0, 1.0, polygon.clone(), None, [0.0; 3]),
        ("left fractional", Axis::X, 4.0, 2.0, 7.5, -1.0, polygon.clone(), None, [0.0; 3]),
        ("narrow strip", Axis::Y, 3.2, 1.5, 5.25, 1.0, narrow.clone(), None, [0.0; 3]),
        (
            "tilted axis",
            Axis::Z,
            3.7,
            2.0,
            6.5,
            1.0,
            polygon,
            Some(Mat3::from_euler_degrees([23.0, 37.0, 11.0])),
            [5.0, -3.0, 2.0],
        ),
    ];
    for (label, axis, radius, lead, height, handed, profile, rotation, translation) in cases {
        let shape = HelixSweepShape::new_polygon(
            [0.0; 3],
            axis,
            radius,
            lead,
            height,
            handed,
            0.4,
            profile.clone(),
            label,
        )
        .unwrap();
        let base = Shape::HelixSweep(shape);
        let wrapped = match rotation {
            Some(matrix) => Shape::Transformed(Box::new(TransformedShape::wrap(
                base,
                matrix,
                translation,
            ))),
            None => base,
        };
        let brep = to_brep(&wrapped).unwrap_or_else(|| panic!("{label}: no brep"));
        let reference = helix_reference_properties(
            [0.0; 3],
            axis,
            radius,
            lead,
            height,
            handed,
            0.4,
            &profile,
            rotation,
            translation,
        );
        let properties = brep.mass_properties();
        assert!(
            (properties.volume - reference.volume).abs() <= 1.0e-5 * reference.volume,
            "{label}: volume {} vs {}",
            properties.volume,
            reference.volume
        );
        for i in 0..3 {
            assert!(
                (properties.centroid[i] - reference.centroid[i]).abs()
                    <= 1.0e-4 * reference.volume.cbrt().max(1.0),
                "{label}: centroid[{i}] {} vs {}",
                properties.centroid[i],
                reference.centroid[i]
            );
            for j in 0..3 {
                assert!(
                    (properties.inertia[i][j] - reference.inertia[i][j]).abs()
                        <= 2.0e-3 * reference.inertia[i][i].abs().max(1.0),
                    "{label}: inertia[{i}][{j}] {} vs {}",
                    properties.inertia[i][j],
                    reference.inertia[i][j]
                );
            }
        }
        let mesh = mesh_topology(
            &brep.topology,
            brep.root,
            Deflection::new(0.01, 0.1),
        )
        .unwrap_or_else(|error| panic!("{label}: mesh failed {error}"));
        assert!(mesh.mesh.watertight_check().is_watertight(), "{label}: mesh not watertight");
        let mut mesh_volume = 0.0;
        let mut mesh_first = [0.0; 3];
        for tri in &mesh.mesh.triangles {
            let a = mesh.mesh.vertices[tri[0] as usize];
            let b = mesh.mesh.vertices[tri[1] as usize];
            let c = mesh.mesh.vertices[tri[2] as usize];
            let tetra = (a.x * (b.y * c.z - b.z * c.y)
                + a.y * (b.z * c.x - b.x * c.z)
                + a.z * (b.x * c.y - b.y * c.x))
                / 6.0;
            mesh_volume += tetra;
            for i in 0..3 {
                let pa = [a.x, a.y, a.z][i];
                let pb = [b.x, b.y, b.z][i];
                let pc = [c.x, c.y, c.z][i];
                mesh_first[i] += tetra * (pa + pb + pc) / 4.0;
            }
        }
        assert!(
            (mesh_volume - reference.volume).abs() <= 0.02 * reference.volume,
            "{label}: mesh volume {mesh_volume} vs {}",
            reference.volume
        );
        let mesh_centroid = [
            mesh_first[0] / mesh_volume,
            mesh_first[1] / mesh_volume,
            mesh_first[2] / mesh_volume,
        ];
        for i in 0..3 {
            assert!(
                (mesh_centroid[i] - reference.centroid[i]).abs()
                    <= 0.02 * reference.volume.cbrt().max(1.0),
                "{label}: mesh centroid[{i}] {} vs {}",
                mesh_centroid[i],
                reference.centroid[i]
            );
        }
    }
}

/// Trimmed cylinder and cone faces export as strips along their rulings: a
/// shaft with flats milled over part of its length has a boundary that is not
/// a rectangle in `(u, v)`, which used to give a crumpled surface.
#[test]
fn trimmed_ruled_faces_export_as_smooth_strips() {
    use cadpad_candidate_worker::geometry::{ConeShape, Pose, export_triangles, world_triangles};
    let half = 6.0;
    let shaft = Shape::Cylinder(CylinderShape::new([0.; 3], 6.9, 52., Axis::X, "shaft"));
    let cone = Shape::Cone(ConeShape::new([0.; 3], 6.9, 9.5, 52., Axis::X, "cone"));
    for (label, blank, slope) in [("shaft", shaft, 0.0), ("cone", cone, 2.6 / 52.)] {
        let mut solid = blank;
        for (lo, hi) in [
            ([-1., half, -20.], [18., 20., 20.]),
            ([-1., -20., -20.], [18., -half, 20.]),
            ([-1., -20., half], [18., 20., 20.]),
            ([-1., -20., -20.], [18., 20., -half]),
        ] {
            let cutter = Shape::Box(BoxShape {
                min: lo,
                max: hi,
                feature_id: "flat".into(),
            });
            solid = brep_boolean(&solid, &cutter, BooleanOp::Cut, "flat").unwrap();
        }
        for (triangles, linear) in [
            (export_triangles(&solid, Pose::IDENTITY), 0.025),
            (world_triangles(&solid, Pose::IDENTITY), 0.1),
        ] {
            let radius = |x: f64| 6.9 + slope * x;
            let mut curved = 0;
            for (_, p) in &triangles {
                let on_surface = p
                    .iter()
                    .all(|q| (q[1].hypot(q[2]) - radius(q[0])).abs() < 1e-6);
                let x = p.map(|q| q[0]);
                // The corners of the flats lie on the surface too.
                let flat = [1, 2]
                    .iter()
                    .any(|&k| p.iter().all(|q| (q[k].abs() - half).abs() < 1e-6));
                // Skip the flats, their shoulders and the end caps.
                if !on_surface || flat || x.iter().all(|v| (v - x[0]).abs() < 1e-6) {
                    continue;
                }
                curved += 1;
                let mid = [0, 1, 2].map(|k| (p[0][k] + p[1][k] + p[2][k]) / 3.);
                let sag = radius(mid[0]) - mid[1].hypot(mid[2]);
                assert!(sag.abs() <= linear, "{label}: facet {p:?} is {sag} mm off");
                let [a, b] = [1, 2].map(|i| [0, 1, 2].map(|k| p[i][k] - p[0][k]));
                let n = [
                    a[1] * b[2] - a[2] * b[1],
                    a[2] * b[0] - a[0] * b[2],
                    a[0] * b[1] - a[1] * b[0],
                ];
                let length = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
                // The surface normal leans along the axis by its slope only.
                let lean = n[0] / length + slope / slope.hypot(1.);
                assert!(lean.abs() < 0.02, "{label}: facet leans {lean} along the axis");
            }
            assert!((50..1000).contains(&curved), "{label}: {curved} curved facets");
        }
    }
}

/// A channel that removes part of a bore's wall leaves a notch in the wall's
/// trim. Points in the notch are not on the wall, whichever side of the seam
/// each trim edge is read from.
#[test]
fn overlap_beside_a_notched_bore_wall() {
    fn block(min: [f64; 3], max: [f64; 3]) -> Shape {
        Shape::Box(BoxShape {
            min,
            max,
            feature_id: "block".into(),
        })
    }
    let bore = Shape::Cylinder(CylinderShape::new([0., -1., 0.], 4., 12., Axis::Y, "bore"));
    let mut part = block([-10., 0., -10.], [10., 10., 10.]);
    part = brep_boolean(&part, &bore, BooleanOp::Cut, "bore").unwrap();
    let channel = block([2., 5., -20.], [20., 20., 20.]);
    part = brep_boolean(&part, &channel, BooleanOp::Cut, "channel").unwrap();

    // Only the slab below the channel floor and outside the bore is shared.
    for half in [0.5_f64, 1., 1.5] {
        let probe = block([2.5, 4., -half], [9., 7., half]);
        let shared = brep_boolean(&part, &probe, BooleanOp::Common, "overlap").unwrap();
        let bored = half * (16. - half * half).sqrt() + 16. * (half / 4.).asin();
        let expected = 9. * 2. * half - bored;
        assert!(
            (shared.volume() - expected).abs() < 1e-6,
            "half {half}: {} instead of {expected}",
            shared.volume()
        );
    }
}
