//! Bores that cross inside a part, checked against volumes integrated
//! independently of the kernel.
use cadpad_candidate_worker::{
    brep::brep_boolean,
    geometry::BoxShape,
    primitives::{Axis, CylinderShape, Shape},
};
use cadpad_kernel::boolean::BooleanOp;
use std::f64::consts::PI;

const BLOCK: [f64; 3] = [40., 30., 20.];

/// Volume shared by a z-bore (radius `a`) and an x-bore (radius `b`) whose
/// axes pass at distance `offset`, both running through the overlap.
fn shared_volume(a: f64, b: f64, offset: f64) -> f64 {
    // Integrate over y with y = lo + (hi-lo)(1-cos t)/2, smooth at both ends.
    let (lo, hi) = ((-a).max(offset - b), a.min(offset + b));
    if hi <= lo {
        return 0.;
    }
    let n = 200_000;
    let half = 0.5 * (hi - lo);
    (0..n)
        .map(|i| {
            let t = PI * (i as f64 + 0.5) / n as f64;
            let y = lo + half * (1. - t.cos());
            let x = (a * a - y * y).max(0.).sqrt();
            let z = (b * b - (y - offset) * (y - offset)).max(0.).sqrt();
            4. * x * z * half * t.sin() * PI / n as f64
        })
        .sum()
}

fn check(a: f64, b: f64, offset: f64) -> Result<(), String> {
    let block = Shape::Box(BoxShape {
        min: [0.; 3],
        max: BLOCK,
        feature_id: "block".into(),
    });
    let z = Shape::Cylinder(CylinderShape::new([20., 15., -5.], a, 30., Axis::Z, "z"));
    let x = Shape::Cylinder(CylinderShape::new([-5., 15. + offset, 10.], b, 50., Axis::X, "x"));
    let expected = BLOCK.iter().product::<f64>() - PI * a * a * BLOCK[2] - PI * b * b * BLOCK[0]
        + shared_volume(a, b, offset);
    for (first, second) in [(&z, &x), (&x, &z)] {
        let cut = brep_boolean(&block, first, BooleanOp::Cut, "first")
            .and_then(|part| brep_boolean(&part, second, BooleanOp::Cut, "second"))
            .map_err(|e| format!("a={a} b={b} offset={offset}: {e:?}"))?;
        let error = (cut.volume() - expected).abs() / expected;
        if error > 1e-6 {
            return Err(format!(
                "a={a} b={b} offset={offset}: volume {} expected {expected}",
                cut.volume()
            ));
        }
    }
    Ok(())
}

fn check_all(cases: &[(f64, f64, f64)]) {
    let failures: Vec<String> = cases
        .iter()
        .filter_map(|&(a, b, offset)| check(a, b, offset).err())
        .collect();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn a_smaller_bore_through_a_larger_one() {
    check_all(&[(5., 4., 0.), (4., 5., 0.), (4., 1.5, 0.), (5., 1., 2.)]);
}

#[test]
fn a_bore_leaving_the_side_of_another() {
    check_all(&[(5., 4., 3.), (5., 4., -6.), (3., 6., 5.)]);
}

#[test]
fn nearly_equal_and_equal_bores() {
    check_all(&[(5., 4.9, 0.), (5., 4.99, 0.), (5., 5., 0.), (5., 5., 0.5)]);
}

#[test]
fn bores_that_touch_or_almost_touch_from_within() {
    check_all(&[(5., 4., 1.), (5., 4., -1.), (5., 4., 0.95), (5., 4., 1.05)]);
}

#[test]
fn crossing_rods_join_and_intersect() {
    let z = Shape::Cylinder(CylinderShape::new([0., 0., -20.], 5., 40., Axis::Z, "z"));
    for offset in [0., 1., 3.] {
        let x = Shape::Cylinder(CylinderShape::new([-20., offset, 0.], 4., 40., Axis::X, "x"));
        let shared = shared_volume(5., 4., offset);
        let common = brep_boolean(&z, &x, BooleanOp::Common, "common").unwrap();
        assert!((common.volume() - shared).abs() < 1e-5 * shared, "offset {offset}");
        let joined = brep_boolean(&z, &x, BooleanOp::Fuse, "fuse").unwrap();
        let expected = PI * 40. * (25. + 16.) - shared;
        assert!((joined.volume() - expected).abs() < 1e-6 * expected, "offset {offset}");
    }
}
