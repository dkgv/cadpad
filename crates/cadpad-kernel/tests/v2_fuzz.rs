use std::f64::consts::{PI, TAU};
use std::sync::Arc;

use cadpad_kernel::boolean::{BooleanOp, BooleanResult, boolean_solids};
use cadpad_kernel::closest::closest_point_on_surface;
use cadpad_kernel::curves::Curve;
use cadpad_kernel::intersection::{
    AnalyticCurve, AnalyticSurface, GeneralSurfaceIntersection, SurfaceSurfaceIntersection,
    intersect_general_surfaces, intersect_surfaces,
};
use cadpad_kernel::math::{Direction3, Point2, Point3, Vector3};
use cadpad_kernel::stitching::{EdgeFragment, FaceFragment, Stitcher};
use cadpad_kernel::surfaces::{Cone, Cylinder, ParameterCurve, Plane, Sphere};
use cadpad_kernel::tolerance::LINEAR_TOLERANCE_MM;
use cadpad_kernel::topology::{PlanarSurface, Shape, SurfaceHandle, Topology};
use cadpad_kernel::validity::{ValidityChecker, signed_shell_volume};

struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn next_f64(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 * (1.0 / ((1u64 << 53) as f64))
    }

    fn range(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * self.next_f64()
    }

    fn next_usize(&mut self, bound: usize) -> usize {
        (self.next_u64() % (bound as u64)) as usize
    }

    fn unit_dir(&mut self) -> Direction3 {
        loop {
            let v = Vector3::new(
                self.range(-1.0, 1.0),
                self.range(-1.0, 1.0),
                self.range(-1.0, 1.0),
            );
            if v.length_squared() > 1e-4 {
                if let Some(d) = v.normalize() {
                    return d;
                }
            }
        }
    }
}

fn make_box_solid(topo: &mut Topology, min: Point3, max: Point3) -> Shape {
    let p000 = Point3::new(min.x, min.y, min.z);
    let p100 = Point3::new(max.x, min.y, min.z);
    let p110 = Point3::new(max.x, max.y, min.z);
    let p010 = Point3::new(min.x, max.y, min.z);
    let p001 = Point3::new(min.x, min.y, max.z);
    let p101 = Point3::new(max.x, min.y, max.z);
    let p111 = Point3::new(max.x, max.y, max.z);
    let p011 = Point3::new(min.x, max.y, max.z);

    let specs: [(Point3, Vector3, Vector3, [Point3; 4]); 6] = [
        (p000, Vector3::X, Vector3::new(0.0, -1.0, 0.0), [p000, p010, p110, p100]),
        (p001, Vector3::X, Vector3::Y, [p001, p101, p111, p011]),
        (p000, Vector3::X, Vector3::Z, [p000, p100, p101, p001]),
        (p010, Vector3::new(-1.0, 0.0, 0.0), Vector3::Z, [p010, p011, p111, p110]),
        (p000, Vector3::new(0.0, -1.0, 0.0), Vector3::Z, [p000, p001, p011, p010]),
        (p100, Vector3::Y, Vector3::Z, [p100, p110, p111, p101]),
    ];

    let mut faces = Vec::with_capacity(6);
    let stitcher = Stitcher::new();
    for (origin, u_axis, v_axis, corners) in specs {
        let surface: SurfaceHandle =
            Arc::new(PlanarSurface::new(origin, u_axis, v_axis).unwrap());
        let project = |p: Point3| {
            let d = p - origin;
            Point2::new(d.dot(u_axis), d.dot(v_axis))
        };
        let mut edges = Vec::with_capacity(4);
        for i in 0..4 {
            let a = corners[i];
            let b = corners[(i + 1) % 4];
            let pc = ParameterCurve::line(project(a), project(b));
            edges.push(EdgeFragment::line(a, b).with_pcurve(pc));
        }
        faces.push(stitcher.assemble_face(topo, &FaceFragment::new(surface, edges)).unwrap());
    }
    let shells = stitcher.sew_shells(topo, &faces).unwrap();
    stitcher.classify_solids(topo, &shells).unwrap()[0]
}

fn result_volume(res: &BooleanResult) -> f64 {
    res.shells
        .iter()
        .map(|&s| signed_shell_volume(&res.topology, s))
        .sum()
}

fn assert_t5_valid(res: &BooleanResult, seed: usize, op: &str) {
    let pcurves = res.topology.validity_pcurves();
    if let Err(err) = ValidityChecker::with_pcurves(&res.topology, &pcurves).validate() {
        panic!("seed {seed} ({op}) failed T5 validity: {err}");
    }
}

#[test]
fn v2_fuzz_booleans_240_seeds() {
    let mut rng = SplitMix64::new(0xCADE_B001_0000_0001);

    for seed in 0..240usize {
        // Snap coordinates to 0.5 mm grid so we naturally hit overlapping,
        // disjoint, face-contact, edge-contact, and coplanar sub-cases without
        // sub-tolerance slivers.
        let mut grid = |lo: i32, hi: i32| -> f64 {
            let span = (hi - lo + 1) as usize;
            (lo + rng.next_usize(span) as i32) as f64 * 0.5
        };

        let ax0 = grid(-10, 0);
        let ay0 = grid(-10, 0);
        let az0 = grid(-10, 0);
        let ax1 = ax0 + grid(4, 16);
        let ay1 = ay0 + grid(4, 16);
        let az1 = az0 + grid(4, 16);

        let (bx0, by0, bz0, bx1, by1, bz1) = match seed % 4 {
            // Strictly overlapping in all 3 axes
            0 => {
                let x0 = ax0 + grid(-6, (ax1 - ax0 - 1.0).round() as i32 * 2);
                let y0 = ay0 + grid(-6, (ay1 - ay0 - 1.0).round() as i32 * 2);
                let z0 = az0 + grid(-6, (az1 - az0 - 1.0).round() as i32 * 2);
                (
                    x0,
                    y0,
                    z0,
                    (x0 + grid(4, 14)).max(ax0 + 0.5),
                    (y0 + grid(4, 14)).max(ay0 + 0.5),
                    (z0 + grid(4, 14)).max(az0 + 0.5),
                )
            }
            // Disjoint
            1 => {
                let x0 = ax1 + grid(2, 10);
                let y0 = grid(-6, 6);
                let z0 = grid(-6, 6);
                (x0, y0, z0, x0 + grid(4, 12), y0 + grid(4, 12), z0 + grid(4, 12))
            }
            // Face-touching (sharing 2D face on x = ax1)
            2 => {
                let x0 = ax1;
                let y0 = ay0 + grid(-2, (ay1 - ay0 - 1.0).round() as i32 * 2);
                let z0 = az0 + grid(-2, (az1 - az0 - 1.0).round() as i32 * 2);
                (
                    x0,
                    y0,
                    z0,
                    x0 + grid(4, 12),
                    (y0 + grid(4, 12)).max(ay0 + 0.5),
                    (z0 + grid(4, 12)).max(az0 + 0.5),
                )
            }
            // Nested / partial coplanar
            _ => {
                let x0 = ax0 + grid(1, 3);
                let y0 = ay0 + grid(1, 3);
                let z0 = az0 + grid(1, 3);
                (
                    x0,
                    y0,
                    z0,
                    (x0 + grid(2, 6)).min(ax1 - 0.5).max(x0 + 1.0),
                    (y0 + grid(2, 6)).min(ay1 - 0.5).max(y0 + 1.0),
                    (z0 + grid(2, 6)).min(az1 - 0.5).max(z0 + 1.0),
                )
            }
        };

        let va = (ax1 - ax0) * (ay1 - ay0) * (az1 - az0);
        let vb = (bx1 - bx0) * (by1 - by0) * (bz1 - bz0);

        let mut topo = Topology::new();
        let a = make_box_solid(&mut topo, Point3::new(ax0, ay0, az0), Point3::new(ax1, ay1, az1));
        let b = make_box_solid(&mut topo, Point3::new(bx0, by0, bz0), Point3::new(bx1, by1, bz1));

        let fuse = boolean_solids(&topo, a, b, BooleanOp::Fuse)
            .unwrap_or_else(|e| panic!("seed {seed} Fuse failed: {e}"));
        assert_t5_valid(&fuse, seed, "Fuse");

        let common = boolean_solids(&topo, a, b, BooleanOp::Common)
            .unwrap_or_else(|e| panic!("seed {seed} Common failed: {e}"));
        assert_t5_valid(&common, seed, "Common");

        let cut = boolean_solids(&topo, a, b, BooleanOp::Cut)
            .unwrap_or_else(|e| panic!("seed {seed} Cut failed: {e}"));
        assert_t5_valid(&cut, seed, "Cut");

        let v_fuse = result_volume(&fuse);
        let v_common = result_volume(&common);
        let v_cut = result_volume(&cut);

        assert!(
            (v_fuse + v_common - (va + vb)).abs() <= 1e-4,
            "seed {seed}: V(A∪B)+V(A∩B)={} != V(A)+V(B)={}",
            v_fuse + v_common,
            va + vb
        );
        assert!(
            (v_cut + v_common - va).abs() <= 1e-4,
            "seed {seed}: V(A\\B)+V(A∩B)={} != V(A)={}",
            v_cut + v_common,
            va
        );
    }
}

fn eval_analytic_surface_distance(surf: &AnalyticSurface, p: Point3) -> f64 {
    match surf {
        AnalyticSurface::Plane(pl) => (p - pl.origin).dot(pl.normal.as_vector()).abs(),
        AnalyticSurface::Cylinder(cyl) => closest_point_on_surface(cyl, p).map_or(f64::INFINITY, |c| c.distance),
        AnalyticSurface::Sphere(sph) => ((p - sph.center).length() - sph.radius).abs(),
        AnalyticSurface::Cone(cone) => {
            let d = p - cone.apex;
            let axis = cone.axis.as_vector();
            let h = d.dot(axis);
            let radial = (d - axis * h).length();
            ((radial - h.abs() * cone.half_angle.tan()) * cone.half_angle.cos()).abs()
        }
    }
}

fn check_analytic_curve_residual(
    curve: &AnalyticCurve,
    s1: &AnalyticSurface,
    s2: &AnalyticSurface,
    seed: usize,
) {
    let params = [-2.0, -0.5, 0.0, 0.7, 1.5, 3.0];
    let circle_params = [0.0, 0.7, 1.5, 2.3, 3.8, 5.1];
    match curve {
        AnalyticCurve::Line(line) => {
            for &t in &params {
                let p = line.point_at(t);
                let d1 = eval_analytic_surface_distance(s1, p);
                let d2 = eval_analytic_surface_distance(s2, p);
                assert!(
                    d1 <= LINEAR_TOLERANCE_MM && d2 <= LINEAR_TOLERANCE_MM,
                    "seed {seed} line residual too large: d1={d1:e}, d2={d2:e}"
                );
            }
        }
        AnalyticCurve::Circle(circle) => {
            for &t in &circle_params {
                let p = circle.eval(t);
                let d1 = eval_analytic_surface_distance(s1, p);
                let d2 = eval_analytic_surface_distance(s2, p);
                assert!(
                    d1 <= LINEAR_TOLERANCE_MM && d2 <= LINEAR_TOLERANCE_MM,
                    "seed {seed} circle residual too large: d1={d1:e}, d2={d2:e}"
                );
            }
        }
        AnalyticCurve::Ellipse(ellipse) => {
            for &t in &circle_params {
                let p = ellipse.eval(t);
                let d1 = eval_analytic_surface_distance(s1, p);
                let d2 = eval_analytic_surface_distance(s2, p);
                assert!(
                    d1 <= LINEAR_TOLERANCE_MM && d2 <= LINEAR_TOLERANCE_MM,
                    "seed {seed} ellipse residual too large: d1={d1:e}, d2={d2:e}"
                );
            }
        }
        AnalyticCurve::Parabola(para) => {
            for &t in &[-1.0, 0.0, 1.0] {
                let x = t * t / (4.0 * para.focal_parameter);
                let p = para.vertex + para.axis.as_vector() * x + para.y_axis() * t;
                let d1 = eval_analytic_surface_distance(s1, p);
                let d2 = eval_analytic_surface_distance(s2, p);
                assert!(
                    d1 <= LINEAR_TOLERANCE_MM * 100.0 && d2 <= LINEAR_TOLERANCE_MM * 100.0,
                    "seed {seed} parabola residual too large: d1={d1:e}, d2={d2:e}"
                );
            }
        }
        AnalyticCurve::Hyperbola(hyp) => {
            for &t in &[-0.6_f64, 0.0, 0.6] {
                let p = hyp.center
                    + hyp.x_axis.as_vector() * (hyp.semi_transverse * t.cosh())
                    + hyp.y_axis() * (hyp.semi_conjugate * t.sinh());
                let d1 = eval_analytic_surface_distance(s1, p);
                let d2 = eval_analytic_surface_distance(s2, p);
                assert!(
                    d1 <= LINEAR_TOLERANCE_MM * 100.0 && d2 <= LINEAR_TOLERANCE_MM * 100.0,
                    "seed {seed} hyperbola residual too large: d1={d1:e}, d2={d2:e}"
                );
            }
        }
    }
}

fn random_analytic_surface(rng: &mut SplitMix64, kind: usize) -> AnalyticSurface {
    let origin = Point3::new(rng.range(-5.0, 5.0), rng.range(-5.0, 5.0), rng.range(-5.0, 5.0));
    let dir = rng.unit_dir();
    match kind % 4 {
        0 => AnalyticSurface::Plane(Plane::new(origin, dir)),
        1 => AnalyticSurface::Cylinder(Cylinder::new(origin, dir, rng.range(1.0, 8.0)).unwrap()),
        2 => AnalyticSurface::Sphere(Sphere::new(origin, dir, rng.range(1.5, 8.0)).unwrap()),
        _ => AnalyticSurface::Cone(
            Cone::new(origin, dir, rng.range(0.15, PI * 0.35)).unwrap(),
        ),
    }
}

#[test]
fn v2_fuzz_surface_intersections_520_seeds() {
    let mut rng = SplitMix64::new(0x5A1F_1C75_0000_0520);

    // 420 analytic surface-surface pairs
    for seed in 0..420usize {
        let s1 = random_analytic_surface(&mut rng, seed);
        let s2 = random_analytic_surface(&mut rng, seed / 4 + 1);
        match intersect_surfaces(&s1, &s2) {
            SurfaceSurfaceIntersection::Curve(c)
            | SurfaceSurfaceIntersection::TangentCurve(c) => {
                check_analytic_curve_residual(&c, &s1, &s2, seed);
            }
            SurfaceSurfaceIntersection::Curves(cs) => {
                for c in &cs {
                    check_analytic_curve_residual(c, &s1, &s2, seed);
                }
            }
            SurfaceSurfaceIntersection::TangentPoint(pt)
            | SurfaceSurfaceIntersection::DegeneratePoint(pt) => {
                let d1 = eval_analytic_surface_distance(&s1, pt);
                let d2 = eval_analytic_surface_distance(&s2, pt);
                assert!(
                    d1 <= LINEAR_TOLERANCE_MM * 100.0 && d2 <= LINEAR_TOLERANCE_MM * 100.0,
                    "seed {seed} point residual too large: d1={d1:e}, d2={d2:e}"
                );
            }
            SurfaceSurfaceIntersection::DegenerateLines(lines) => {
                for line in &lines {
                    let c = AnalyticCurve::Line(*line);
                    check_analytic_curve_residual(&c, &s1, &s2, seed);
                }
            }
            SurfaceSurfaceIntersection::Empty
            | SurfaceSurfaceIntersection::Overlap(_)
            | SurfaceSurfaceIntersection::Unsupported => {}
        }
    }

    // 100 general parametric surface-surface pairs (zero panics + bounded residual)
    for seed in 420..520usize {
        let p1 = Plane::new(
            Point3::new(rng.range(-2.0, 2.0), rng.range(-2.0, 2.0), rng.range(-2.0, 2.0)),
            rng.unit_dir(),
        );
        let s2 = Sphere::new(
            Point3::new(rng.range(-2.0, 2.0), rng.range(-2.0, 2.0), rng.range(-2.0, 2.0)),
            Direction3::Z,
            rng.range(2.0, 6.0),
        )
        .unwrap();
        let res = intersect_general_surfaces(&p1, &s2);
        if let GeneralSurfaceIntersection::Branches(branches) = res {
            for b in &branches {
                let (t0, t1) = b.curve.domain();
                for k in 0..=4 {
                    let t = t0 + (t1 - t0) * (k as f64 / 4.0);
                    let pt = b.curve.eval(t);
                    let d1 = (pt - p1.origin).dot(p1.normal.as_vector()).abs();
                    let d2 = ((pt - s2.center).length() - s2.radius).abs();
                    assert!(
                        d1 <= LINEAR_TOLERANCE_MM && d2 <= LINEAR_TOLERANCE_MM,
                        "seed {seed} general branch residual too large: d1={d1:e}, d2={d2:e}"
                    );
                }
            }
        }
    }
    let _ = TAU;
}
