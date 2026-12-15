use super::*;
use crate::mates::test_meshes::*;
use crate::mates::types::Pose;
use glam::DQuat;
use std::f64::consts::PI;

// -- helpers -------------------------------------------------------------

fn fit(mesh: &Mesh) -> Vec<Feature> {
    fit_features(mesh, &FitOptions::default())
}

fn of_kind<'a>(f: &'a [Feature], kind: &str) -> Vec<&'a Feature> {
    f.iter()
        .filter(|x| x.id.starts_with(&format!("{kind}_")))
        .collect()
}

fn flip_all(m: &Mesh) -> Mesh {
    Mesh {
        vertices: m.vertices.clone(),
        triangles: m.triangles.iter().map(|t| [t[0], t[2], t[1]]).collect(),
    }
}

fn flip_some(m: &Mesh) -> Mesh {
    Mesh {
        vertices: m.vertices.clone(),
        triangles: m
            .triangles
            .iter()
            .enumerate()
            .map(|(i, t)| {
                if (i * 7 + i / 3) % 3 == 0 {
                    [t[0], t[2], t[1]]
                } else {
                    *t
                }
            })
            .collect(),
    }
}

fn assert_close(a: f64, b: f64, tol: f64, what: &str) {
    assert!((a - b).abs() <= tol, "{what}: {a} vs {b} (tol {tol})");
}

/// Parallel check for axes (sign free).
fn parallel(a: [f64; 3], b: [f64; 3]) -> bool {
    arr(a).dot(arr(b)).abs() > 1.0 - 1e-6
}

fn cyl_params(f: &Feature) -> ([f64; 3], [f64; 3], f64, Side, Option<Thread>) {
    match &f.surface {
        Surface::Cylinder {
            axis_point,
            axis,
            radius,
            side,
            thread,
        } => (*axis_point, *axis, *radius, *side, *thread),
        s => panic!("not a cylinder: {s:?}"),
    }
}

// -- tests ---------------------------------------------------------------

#[test]
fn box_gives_six_planes() {
    let f = fit(&cuboid(10.0, 20.0, 30.0));
    assert_eq!(f.len(), 6, "{f:#?}");
    assert_eq!(of_kind(&f, "plane").len(), 6);
    let mut areas: Vec<f64> = f.iter().map(|x| x.area).collect();
    areas.sort_by(f64::total_cmp);
    assert_close(areas[5], 600.0, 1e-9, "largest face");
    for x in &f {
        assert_eq!(x.triangles.len(), 2);
    }
}

#[test]
fn capped_cylinder_fine_and_coarse() {
    for m in [12, 64] {
        let mesh = cylinder(m, 5.0, 20.0);
        let f = fit(&mesh);
        assert_eq!(f.len(), 3, "m={m}: {f:#?}");
        assert_eq!(of_kind(&f, "plane").len(), 2);
        let c = of_kind(&f, "cylinder");
        assert_eq!(c.len(), 1);
        let (p, a, r, side, thread) = cyl_params(c[0]);
        assert_close(
            r,
            5.0,
            0.01 * 5.0 * (1.0 - (PI / m as f64).cos()) + 1e-6,
            "radius",
        );
        assert!(parallel(a, [0.0, 0.0, 1.0]));
        assert!(p[0].abs() < 1e-6 && p[1].abs() < 1e-6);
        assert_eq!(side, Side::Outward);
        assert!(thread.is_none());
        let span = c[0].axial_span.unwrap();
        assert_close(span[1] - span[0], 20.0, 1e-9, "span");
        for pl in of_kind(&f, "plane") {
            assert!(pl.rms_error < 1e-9);
        }
    }
}

#[test]
fn bore_is_inward() {
    for m in [12, 64] {
        let f = fit(&tube(m, 4.0, 8.0, 10.0));
        let c = of_kind(&f, "cylinder");
        assert_eq!(c.len(), 2, "m={m}: {f:#?}");
        assert_eq!(of_kind(&f, "plane").len(), 2);
        let mut sides: Vec<(f64, Side)> = c
            .iter()
            .map(|x| {
                let (_, _, r, s, _) = cyl_params(x);
                (r, s)
            })
            .collect();
        sides.sort_by(|a, b| a.0.total_cmp(&b.0));
        assert_close(sides[0].0, 4.0, 1e-6, "bore radius");
        assert_eq!(sides[0].1, Side::Inward);
        assert_close(sides[1].0, 8.0, 1e-6, "outer radius");
        assert_eq!(sides[1].1, Side::Outward);
    }
}

#[test]
fn cone_is_recovered() {
    for m in [12, 64] {
        let f = fit(&cone(m, 6.0, 10.0));
        assert_eq!(f.len(), 2, "m={m}: {f:#?}");
        let c = of_kind(&f, "cone");
        assert_eq!(c.len(), 1);
        match &c[0].surface {
            Surface::Cone {
                apex,
                axis,
                half_angle,
                side,
            } => {
                assert_close(*half_angle, (6.0f64 / 10.0).atan(), 1e-6, "half angle");
                assert!(arr(*apex).distance(DVec3::new(0.0, 0.0, 10.0)) < 1e-6);
                // From the apex into the cone: down along -z.
                assert!(arr(*axis).dot(DVec3::NEG_Z) > 1.0 - 1e-9);
                assert_eq!(*side, Side::Outward);
            }
            s => panic!("{s:?}"),
        }
        let span = c[0].axial_span.unwrap();
        assert_close(span[0], 0.0, 1e-9, "span lo");
        assert_close(span[1], 10.0, 1e-9, "span hi");
    }
}

#[test]
fn sphere_is_recovered() {
    for m in [12, 64] {
        let mut mesh = sphere(m, 7.0);
        for v in &mut mesh.vertices {
            *v += DVec3::new(1.0, -2.0, 3.0);
        }
        let f = fit(&mesh);
        assert_eq!(f.len(), 1, "m={m}: {f:#?}");
        match &f[0].surface {
            Surface::Sphere {
                center,
                radius,
                side,
            } => {
                assert_close(*radius, 7.0, 1e-6, "radius");
                assert!(arr(*center).distance(DVec3::new(1.0, -2.0, 3.0)) < 1e-6);
                assert_eq!(*side, Side::Outward);
            }
            s => panic!("{s:?}"),
        }
    }
}

#[test]
fn torus_is_recovered() {
    for m in [12, 48] {
        let f = fit(&torus(m, 10.0, 3.0));
        assert_eq!(f.len(), 1, "m={m}: {f:#?}");
        match &f[0].surface {
            Surface::Torus {
                center,
                axis,
                major_radius,
                minor_radius,
                side,
            } => {
                assert_close(*major_radius, 10.0, 1e-6, "major");
                assert_close(*minor_radius, 3.0, 1e-6, "minor");
                assert!(arr(*center).length() < 1e-6);
                assert!(parallel(*axis, [0.0, 0.0, 1.0]));
                assert_eq!(*side, Side::Outward);
            }
            s => panic!("{s:?}"),
        }
    }
}

#[test]
fn winding_does_not_matter() {
    let meshes = [
        cylinder(32, 5.0, 12.0),
        tube(24, 3.0, 6.0, 8.0),
        sphere(24, 4.0),
        cuboid(3.0, 4.0, 5.0),
        hex_nut(24, 4, Some((1.5, 3.5, 4.0)), 0.0),
        iso_screw(48, 0.9),
        iso_nut(48, 0.9),
        washer(48),
    ];
    for mesh in meshes {
        let base = fit(&mesh);
        assert!(!base.is_empty());
        assert_moved(&base, &fit(&flip_all(&mesh)), &Pose::IDENTITY);
        assert_moved(&base, &fit(&flip_some(&mesh)), &Pose::IDENTITY);
    }
}

#[test]
fn screw_thread_is_one_cylinder() {
    let (pitch, minor, major) = (1.5, 3.5, 4.0);
    let mesh = screw(32, 6, pitch, minor, major);
    let f = fit(&mesh);
    let c = of_kind(&f, "cylinder");
    assert_eq!(c.len(), 1, "{f:#?}");
    assert_eq!(of_kind(&f, "plane").len(), 2, "{f:#?}");
    assert_eq!(f.len(), 3, "{f:#?}");
    let (p, a, r, side, thread) = cyl_params(c[0]);
    let th = thread.expect("thread");
    assert_eq!(side, Side::Outward);
    assert_close(th.major_radius, major, 0.02, "major");
    assert_close(th.minor_radius, minor, 0.02, "minor");
    assert_close(th.pitch.unwrap(), pitch, 0.05 * pitch, "pitch");
    assert_close(r, th.major_radius, 1e-12, "radius is major");
    assert!(parallel(a, [0.0, 0.0, 1.0]));
    assert!(p[0].abs() < 0.02 && p[1].abs() < 0.02);
}

#[test]
fn nut_with_threaded_bore() {
    let (pitch, minor, major) = (1.5, 3.5, 4.0);
    let mesh = hex_nut(24, 4, Some((pitch, minor, major)), 0.0);
    let f = fit(&mesh);
    let c = of_kind(&f, "cylinder");
    assert_eq!(c.len(), 1, "{f:#?}");
    assert_eq!(of_kind(&f, "plane").len(), 8, "{f:#?}");
    let (_, _, r, side, thread) = cyl_params(c[0]);
    let th = thread.expect("thread");
    assert_eq!(side, Side::Inward);
    assert_close(r, th.minor_radius, 1e-12, "radius is minor");
    assert_close(th.minor_radius, minor, 0.02, "minor");
    assert_close(th.major_radius, major, 0.02, "major");
    assert_close(th.pitch.unwrap(), pitch, 0.05 * pitch, "pitch");
}

#[test]
fn nut_with_plain_bore() {
    let f = fit(&hex_nut(24, 0, None, 4.2));
    let c = of_kind(&f, "cylinder");
    assert_eq!(c.len(), 1, "{f:#?}");
    assert_eq!(of_kind(&f, "plane").len(), 8, "{f:#?}");
    let (_, a, r, side, thread) = cyl_params(c[0]);
    assert!(thread.is_none());
    assert_eq!(side, Side::Inward);
    assert_close(r, 4.2, 1e-6, "bore radius");
    assert!(parallel(a, [0.0, 0.0, 1.0]));
}

/// Features of `b` equal those of `a` moved by `pose` (axes up to sign).
fn assert_moved(a: &[Feature], b: &[Feature], pose: &Pose) {
    assert_eq!(a.len(), b.len());
    for (x, y) in a.iter().zip(b) {
        assert_eq!(x.id, y.id);
        assert_eq!(x.triangles, y.triangles);
        match (&x.surface, &y.surface) {
            (
                Surface::Plane {
                    point: p1,
                    normal: n1,
                },
                Surface::Plane {
                    point: p2,
                    normal: n2,
                },
            ) => {
                assert!(pose.apply_vector(arr(*n1)).distance(arr(*n2)) < 1e-6);
                let d = (pose.apply(arr(*p1)) - arr(*p2)).dot(arr(*n2));
                assert!(d.abs() < 1e-6);
            }
            (
                Surface::Cylinder {
                    axis: a1,
                    radius: r1,
                    side: s1,
                    thread: t1,
                    ..
                },
                Surface::Cylinder {
                    axis: a2,
                    radius: r2,
                    side: s2,
                    thread: t2,
                    ..
                },
            ) => {
                assert!(pose.apply_vector(arr(*a1)).dot(arr(*a2)).abs() > 1.0 - 1e-6);
                assert_close(*r1, *r2, 1e-6, "radius");
                assert_eq!(s1, s2);
                assert_eq!(t1.is_some(), t2.is_some());
                if let (Some(t1), Some(t2)) = (t1, t2) {
                    assert_close(t1.pitch.unwrap(), t2.pitch.unwrap(), 1e-3, "pitch");
                }
            }
            (
                Surface::Cone {
                    apex: p1,
                    axis: a1,
                    half_angle: h1,
                    ..
                },
                Surface::Cone {
                    apex: p2,
                    axis: a2,
                    half_angle: h2,
                    ..
                },
            ) => {
                assert!(pose.apply(arr(*p1)).distance(arr(*p2)) < 1e-6);
                assert!(pose.apply_vector(arr(*a1)).distance(arr(*a2)) < 1e-6);
                assert_close(*h1, *h2, 1e-6, "half angle");
            }
            (
                Surface::Sphere {
                    center: c1,
                    radius: r1,
                    ..
                },
                Surface::Sphere {
                    center: c2,
                    radius: r2,
                    ..
                },
            ) => {
                assert!(pose.apply(arr(*c1)).distance(arr(*c2)) < 1e-6);
                assert_close(*r1, *r2, 1e-6, "radius");
            }
            (
                Surface::Torus {
                    center: c1,
                    major_radius: m1,
                    minor_radius: n1,
                    ..
                },
                Surface::Torus {
                    center: c2,
                    major_radius: m2,
                    minor_radius: n2,
                    ..
                },
            ) => {
                assert!(pose.apply(arr(*c1)).distance(arr(*c2)) < 1e-6);
                assert_close(*m1, *m2, 1e-6, "major");
                assert_close(*n1, *n2, 1e-6, "minor");
            }
            (s, t) => panic!("kind changed: {s:?} vs {t:?}"),
        }
    }
}

#[test]
fn rigid_transform_moves_features() {
    let pose = Pose::new(
        DQuat::from_axis_angle(DVec3::new(1.0, 2.0, -0.5).normalize(), 0.9),
        DVec3::new(30.0, -12.0, 7.0),
    );
    for mesh in [
        hex_nut(24, 0, None, 4.2),
        cylinder(32, 5.0, 12.0),
        cone(32, 5.0, 12.0),
        torus(24, 8.0, 2.0),
        sphere(24, 4.0),
        cuboid(3.0, 4.0, 5.0),
        screw(32, 5, 1.5, 3.5, 4.0),
        iso_screw(48, 0.9),
        iso_nut(48, 0.9),
        washer(48),
    ] {
        assert_moved(&fit(&mesh), &fit(&mesh.transformed(&pose)), &pose);
    }
}

#[test]
fn deterministic() {
    let mesh = hex_nut(24, 4, Some((1.5, 3.5, 4.0)), 0.0);
    assert_eq!(fit(&mesh), fit(&mesh));
}

#[test]
fn ids_are_numbered_by_descending_area() {
    let f = fit(&cuboid(10.0, 20.0, 30.0));
    let ids: Vec<&str> = f.iter().map(|x| x.id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "plane_0", "plane_1", "plane_2", "plane_3", "plane_4", "plane_5"
        ]
    );
    assert!(f.windows(2).all(|w| w[0].area >= w[1].area - 1e-9));
}

#[test]
fn free_form_regions_are_left_out() {
    let mesh = bumpy_sheet(40);
    let covered: usize = fit(&mesh).iter().map(|f| f.triangles.len()).sum();
    assert!(covered < mesh.triangles.len() / 2, "covered {covered}");
}

#[test]
fn large_free_form_mesh_is_fast() {
    let mesh = bumpy_sheet(if cfg!(debug_assertions) { 100 } else { 316 });
    let start = std::time::Instant::now();
    let f = fit(&mesh);
    eprintln!(
        "{} free-form triangles: {:?}, {} features",
        mesh.triangles.len(),
        start.elapsed(),
        f.len()
    );
}

#[test]
fn large_mesh_is_fast() {
    let mesh = tube(50_000, 4.0, 8.0, 10.0);
    assert!(mesh.triangles.len() > 190_000);
    let start = std::time::Instant::now();
    let f = fit(&mesh);
    eprintln!("200k triangles: {:?}", start.elapsed());
    assert_eq!(f.len(), 4);
}

#[test]
fn tangent_blend_is_split_into_planes_and_cylinders() {
    let f = fit(&stadium(16, 3.0, 5.0, 4.0));
    let cyl = of_kind(&f, "cylinder");
    assert_eq!(cyl.len(), 2, "{f:#?}");
    for c in cyl {
        let (_, a, r, side, _) = cyl_params(c);
        assert_close(r, 3.0, 1e-6, "radius");
        assert!(parallel(a, [0.0, 0.0, 1.0]));
        assert_eq!(side, Side::Outward);
    }
    // Two caps and the two flats.
    assert_eq!(of_kind(&f, "plane").len(), 4, "{f:#?}");
    let covered: usize = f.iter().map(|x| x.triangles.len()).sum();
    assert_eq!(covered, stadium(16, 3.0, 5.0, 4.0).triangles.len());
}

#[test]
fn open_ribbon_keeps_its_winding() {
    // A screw without end caps: not a closed solid.
    let mut mesh = screw(32, 6, 1.5, 3.5, 4.0);
    mesh.triangles.retain(|t| {
        let z = |i: u32| mesh.vertices[i as usize].z;
        t.iter()
            .any(|&i| z(i) > 0.0123 + 1e-9 && z(i) < 0.0123 + 6.0 * 1.5 - 1e-9)
    });
    let f = fit(&mesh);
    let th = f
        .iter()
        .find_map(|x| match &x.surface {
            Surface::Cylinder {
                side,
                thread: Some(_),
                ..
            } => Some(*side),
            _ => None,
        })
        .expect("thread");
    assert_eq!(th, Side::Outward);
}

#[test]
fn beam_fixture() {
    let bytes = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../fixtures/requirements/mounting/beam.stl"
    ))
    .unwrap();
    let mesh = Mesh::from_binary_stl(&bytes).unwrap();
    let f = fit(&mesh);
    for x in &f {
        eprintln!(
            "{} area {:.2} tris {} rms {:.2e} {:?}",
            x.id,
            x.area,
            x.triangles.len(),
            x.rms_error,
            x.surface
        );
    }
    assert!(!of_kind(&f, "plane").is_empty());
}

// -- ISO metric fasteners ---------------------------------------------

fn thread_params(f: &Feature) -> (DVec3, DVec3, f64, Thread) {
    let (p, a, r, _, th) = cyl_params(f);
    (arr(p), arr(a), r, th.expect("thread"))
}

fn the_thread(f: &[Feature]) -> &Feature {
    let t: Vec<_> = of_kind(f, "cylinder")
        .into_iter()
        .filter(|x| cyl_params(x).4.is_some())
        .collect();
    assert_eq!(t.len(), 1, "{f:#?}");
    t[0]
}

fn planes_facing(f: &[Feature], n: DVec3) -> Vec<&Feature> {
    of_kind(f, "plane")
        .into_iter()
        .filter(|x| match &x.surface {
            Surface::Plane { normal, .. } => arr(*normal).dot(n) > 0.999,
            _ => false,
        })
        .collect()
}

/// Axial position (mod the pitch) where the thread's helix crosses the
/// half-plane spanned by its axis and `dir`, by the doc-comment rule.
fn crossing(f: &Feature, dir: DVec3) -> f64 {
    let (p, a, _, th) = thread_params(f);
    let (pitch, hand, phase) = (th.pitch.unwrap(), th.hand.unwrap(), th.phase.unwrap());
    let r = arr(phase.reference);
    assert!(r.dot(a).abs() < 1e-3 && (r.length() - 1.0).abs() < 1e-9);
    let theta = dir.dot(a.cross(r)).atan2(dir.dot(r));
    let h = if hand == Hand::Right { 1.0 } else { -1.0 };
    (p.dot(a) + phase.offset + h * pitch * theta / std::f64::consts::TAU).rem_euclid(pitch)
}

/// Signed difference of two positions modulo `pitch`, in `[-pitch/2, pitch/2)`.
fn wrap_diff(a: f64, b: f64, pitch: f64) -> f64 {
    (a - b + pitch / 2.0).rem_euclid(pitch) - pitch / 2.0
}

#[test]
fn iso_screw_is_recovered() {
    let mesh = iso_screw(48, 0.7);
    let f = fit(&mesh);
    let thread = the_thread(&f);
    let (_, a, r, th) = thread_params(thread);
    assert!(a.dot(DVec3::Z) > 0.999);
    assert_eq!(cyl_params(thread).3, Side::Outward);
    assert_close(th.major_radius, 4.0, 0.02, "major");
    assert_close(th.minor_radius, 3.2332, 0.02, "minor");
    assert_close(th.pitch.unwrap(), 1.25, 0.005, "pitch");
    assert_close(r, th.major_radius, 1e-12, "radius is major");
    assert_eq!(th.hand, Some(Hand::Right));
    assert!(th.phase.is_some());
    // Chamfer cone: 45 degrees about the same axis, outward.
    let cones = of_kind(&f, "cone");
    assert_eq!(cones.len(), 1, "{f:#?}");
    match &cones[0].surface {
        Surface::Cone {
            axis,
            half_angle,
            side,
            ..
        } => {
            assert_close(*half_angle, PI / 4.0, 0.03, "chamfer angle");
            assert!(parallel(*axis, [0.0, 0.0, 1.0]));
            assert_eq!(*side, Side::Outward);
        }
        s => panic!("{s:?}"),
    }
    // Head underside, head top, tip face, six hex flats.
    let z1 = 0.0123 + M8_SCREW_LENGTH;
    let under = planes_facing(&f, DVec3::NEG_Z);
    assert_eq!(under.len(), 2, "{f:#?}");
    let heights: Vec<f64> = under
        .iter()
        .map(|x| match &x.surface {
            Surface::Plane { point, .. } => point[2],
            _ => unreachable!(),
        })
        .collect();
    assert!(
        heights.iter().any(|z| (z - z1).abs() < 1e-6),
        "underside {heights:?}"
    );
    assert!(
        heights.iter().any(|z| (z - 0.0123).abs() < 1e-6),
        "tip face {heights:?}"
    );
    let top = planes_facing(&f, DVec3::Z);
    assert_eq!(top.len(), 1);
    match &top[0].surface {
        Surface::Plane { point, .. } => {
            assert_close(point[2], z1 + M8_HEAD_HEIGHT, 1e-6, "head top")
        }
        _ => unreachable!(),
    }
    assert_eq!(of_kind(&f, "plane").len(), 9, "{f:#?}");
    assert_eq!(of_kind(&f, "cylinder").len(), 1);
}

#[test]
fn iso_nut_is_recovered() {
    let f = fit(&iso_nut(48, 0.7));
    let thread = the_thread(&f);
    let (_, a, r, th) = thread_params(thread);
    assert!(a.dot(DVec3::Z) > 0.999);
    assert_eq!(cyl_params(thread).3, Side::Inward);
    assert_close(r, th.minor_radius, 1e-12, "radius is minor");
    assert_close(th.minor_radius, M8_NUT_MINOR_R, 0.02, "minor");
    assert_close(th.major_radius, M8_MAJOR_R + M8_CLEARANCE, 0.02, "major");
    assert_close(th.pitch.unwrap(), 1.25, 0.005, "pitch");
    assert_eq!(th.hand, Some(Hand::Right));
    assert!(th.phase.is_some());
    let cones = of_kind(&f, "cone");
    assert_eq!(cones.len(), 2, "{f:#?}");
    for c in cones {
        match &c.surface {
            Surface::Cone {
                half_angle, side, ..
            } => {
                assert_close(*half_angle, 60f64.to_radians(), 0.03, "countersink");
                assert_eq!(*side, Side::Inward);
            }
            s => panic!("{s:?}"),
        }
    }
    // Two end faces and six hex flats.
    assert_eq!(of_kind(&f, "plane").len(), 8, "{f:#?}");
    assert_eq!(planes_facing(&f, DVec3::Z).len(), 1);
    assert_eq!(planes_facing(&f, DVec3::NEG_Z).len(), 1);
    assert_eq!(of_kind(&f, "cylinder").len(), 1);
}

#[test]
fn washer_is_recovered() {
    let f = fit(&washer(96));
    assert_eq!(f.len(), 4, "{f:#?}");
    assert_eq!(of_kind(&f, "plane").len(), 2);
    let mut c: Vec<(f64, Side)> = of_kind(&f, "cylinder")
        .iter()
        .map(|x| {
            let (_, _, r, s, t) = cyl_params(x);
            assert!(t.is_none());
            (r, s)
        })
        .collect();
    c.sort_by(|a, b| a.0.total_cmp(&b.0));
    assert_close(c[0].0, 4.2, 1e-6, "ID");
    assert_eq!(c[0].1, Side::Inward);
    assert_close(c[1].0, 8.0, 1e-6, "OD");
    assert_eq!(c[1].1, Side::Outward);
}

#[test]
fn meshed_screw_and_nut_agree_in_phase() {
    let phase = 2.1;
    let screw = fit(&iso_screw(48, phase));
    let nut = fit(&iso_nut(48, phase));
    let (s, n) = (the_thread(&screw), the_thread(&nut));
    let pitch = thread_params(s).3.pitch.unwrap();
    for k in 0..8 {
        let ang = k as f64 * 0.8;
        let dir = DVec3::new(ang.cos(), ang.sin(), 0.0);
        let d = wrap_diff(crossing(s, dir), crossing(n, dir), pitch);
        assert!(d.abs() < 0.04, "angle {ang}: {d}");
    }
    // The nut turned by 1 rad with no advance: the crossings differ by
    // that turn's share of the pitch.
    let turn = 1.0;
    let turned = fit(&rotate_z(&iso_nut(48, phase), turn));
    let t = the_thread(&turned);
    let expect = -pitch * turn / std::f64::consts::TAU;
    for k in 0..8 {
        let ang = k as f64 * 0.8;
        let dir = DVec3::new(ang.cos(), ang.sin(), 0.0);
        let d = wrap_diff(crossing(t, dir), crossing(s, dir), pitch);
        assert!(
            wrap_diff(d, expect, pitch).abs() < 0.04,
            "angle {ang}: {d} vs {expect}"
        );
    }
    // A phase set differently in the generator moves the crossing too.
    let other = fit(&iso_nut(48, phase + 1.0));
    let d = wrap_diff(
        crossing(the_thread(&other), DVec3::X),
        crossing(n, DVec3::X),
        pitch,
    );
    assert_close(d, -pitch / std::f64::consts::TAU, 0.04, "generator phase");
}

#[test]
fn hand_flips_under_mirroring() {
    let right = iso_screw(48, 0.3);
    let left = mirror_y(&right);
    let (fr, fl) = (fit(&right), fit(&left));
    let (tr, tl) = (
        thread_params(the_thread(&fr)).3,
        thread_params(the_thread(&fl)).3,
    );
    assert_eq!(tr.hand, Some(Hand::Right));
    assert_eq!(tl.hand, Some(Hand::Left));
    assert_close(tr.pitch.unwrap(), tl.pitch.unwrap(), 1e-3, "pitch");
    assert!(tl.phase.is_some());
    let nut = fit(&mirror_y(&iso_nut(48, 0.3)));
    assert_eq!(thread_params(the_thread(&nut)).3.hand, Some(Hand::Left));
    // The simple sawtooth thread too.
    let saw = fit(&mirror_y(&screw(32, 6, 1.5, 3.5, 4.0)));
    assert_eq!(thread_params(the_thread(&saw)).3.hand, Some(Hand::Left));
}

#[test]
fn thread_phase_follows_rigid_transforms() {
    let pose = Pose::new(
        DQuat::from_axis_angle(DVec3::new(0.3, -1.0, 0.8).normalize(), 2.3),
        DVec3::new(-12.0, 40.0, 5.0),
    );
    for mesh in [
        iso_screw(48, 0.4),
        iso_nut(48, 0.4),
        mirror_y(&iso_screw(48, 0.4)),
    ] {
        let (a, b) = (fit(&mesh), fit(&mesh.transformed(&pose)));
        let (ta, tb) = (the_thread(&a), the_thread(&b));
        let ((pa, aa, ra, tha), (pb, ab, _, thb)) = (thread_params(ta), thread_params(tb));
        assert_eq!(tha.hand, thb.hand);
        let (qa, qb) = (tha.phase.unwrap(), thb.phase.unwrap());
        let pitch = tha.pitch.unwrap();
        // The reference moves with the mesh.
        assert!(
            pose.apply_vector(arr(qa.reference))
                .distance(arr(qb.reference))
                < 1e-3
        );
        // The crest point where the helix crosses the half-plane.
        let point =
            |p: DVec3, a: DVec3, ph: ThreadPhase| p + a * ph.offset + arr(ph.reference) * ra;
        let moved = pose.apply(point(pa, aa, qa));
        let d = moved - point(pb, ab, qb);
        assert!(wrap_diff(d.dot(ab), 0.0, pitch).abs() < 0.02, "axial {d:?}");
        assert!((d - ab * d.dot(ab)).length() < 0.02, "radial {d:?}");
    }
}
