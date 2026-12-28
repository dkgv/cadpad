//! Unrelated mechanisms, all through the same connections and one solver.
use super::*;

const X: DVec3 = DVec3::X;
const Y: DVec3 = DVec3::Y;
const Z: DVec3 = DVec3::Z;

fn at(x: f64, y: f64, z: f64) -> DVec3 {
    DVec3::new(x, y, z)
}
fn poses(parts: &[&str]) -> Poses {
    parts
        .iter()
        .map(|part| ((*part).to_owned(), DAffine3::IDENTITY))
        .collect()
}
fn line(point: DVec3, direction: DVec3) -> Axis {
    Axis { point, direction }
}
fn pair(a: &str, b: &str) -> [String; 2] {
    [a.to_owned(), b.to_owned()]
}
fn names(parts: &[&str]) -> BTreeSet<String> {
    parts.iter().map(|part| (*part).to_owned()).collect()
}
fn turn(part: &str, axis: Axis, degrees: f64) -> Drive {
    Drive {
        parts: vec![part.into()],
        axis,
        turn_rad: degrees.to_radians(),
        slide_mm: 0.,
    }
}
/// A flat rectangle around `center`, facing along `u` x `v`.
fn flat(center: DVec3, u: DVec3, v: DVec3) -> Vec<DVec3> {
    let [a, b, c, d] = [
        center - u - v,
        center + u - v,
        center + u + v,
        center - u + v,
    ];
    vec![a, b, c, a, c, d]
}
/// The side of a cylinder from one angle to another; hollow faces look inward.
fn round(
    base: DVec3,
    axis: DVec3,
    radius: f64,
    height: f64,
    degrees: [f64; 2],
    hollow: bool,
) -> Vec<DVec3> {
    let u = if axis.dot(X).abs() > 0.9 { Y } else { X };
    let v = axis.cross(u);
    let p = |i: usize, h: f64| {
        let share = i as f64 / 48.;
        let angle = (degrees[0] + (degrees[1] - degrees[0]) * share).to_radians();
        base + (u * angle.cos() + v * angle.sin()) * radius + axis * h
    };
    (0..48)
        .flat_map(|i| {
            let [a, b, c, d] = [p(i, 0.), p(i + 1, 0.), p(i + 1, height), p(i, height)];
            if hollow {
                [a, c, b, a, d, c]
            } else {
                [a, b, c, a, c, d]
            }
        })
        .collect()
}
fn surface(corners: Vec<DVec3>) -> Surface {
    Surface::measure(&corners).expect("a measurable face")
}
type Frames = Vec<(f64, Poses)>;
fn play(
    linkage: &mut Linkage,
    start: &Poses,
    drive: Drive,
    samples: usize,
) -> Result<(Frames, Option<Stop>)> {
    let mut frames = Vec::new();
    let stop = linkage.run(start, &BTreeMap::new(), &[drive], samples, |f, poses| {
        frames.push((f, poses.clone()))
    })?;
    Ok((frames, stop))
}
fn linkage(
    links: Vec<([String; 2], Link)>,
    fixed: Vec<Vec<String>>,
    still: &[&str],
    start: &Poses,
) -> Linkage {
    Linkage::new(links, fixed, names(still), start).unwrap()
}

#[test]
fn a_crank_turns_a_four_bar_linkage_all_the_way_round() {
    let start = poses(&["frame", "crank", "coupler", "rocker"]);
    // Crank 20, coupler 50, rocker 40 on a 60 base, tilted out of every plane.
    let tilt = DQuat::from_euler(glam::EulerRot::XYZ, 0.4, -0.7, 1.1);
    let p = |x: f64, y: f64| tilt * at(x, y, 3.);
    let (a, d) = (p(0., 0.), p(60., 0.));
    let b = p(0., 20.);
    let (bx, by, dx) = (0_f64, 20_f64, 60_f64);
    let base = ((dx - bx).powi(2) + by * by).sqrt();
    let along = (50_f64.powi(2) - 40_f64.powi(2) + base * base) / (2. * base);
    let up = (50_f64.powi(2) - along * along).sqrt();
    let (ux, uy) = ((dx - bx) / base, -by / base);
    let c = p(bx + ux * along - uy * up, by + uy * along + ux * up);
    let axis = tilt * Z;
    let hinge = |x: DVec3| Link::Turns(line(x, axis));
    let mut four_bar = linkage(
        vec![
            (pair("frame", "crank"), hinge(a)),
            (pair("crank", "coupler"), hinge(b)),
            (pair("coupler", "rocker"), hinge(c)),
            (pair("rocker", "frame"), hinge(d)),
        ],
        vec![],
        &["frame"],
        &start,
    );
    let (frames, stop) = play(
        &mut four_bar,
        &start,
        turn("crank", line(a, axis), 360.),
        72,
    )
    .unwrap();
    assert!(stop.is_none(), "{stop:?}");
    let mut widest = 0_f64;
    for (fraction, poses) in &frames {
        let b_now = poses["crank"].transform_point3(b);
        let expected = a + DQuat::from_axis_angle(axis, TAU * fraction) * (b - a);
        assert!(b_now.distance(expected) < 1e-3);
        let c_now = poses["rocker"].transform_point3(c);
        assert!((b_now.distance(c_now) - 50.).abs() < 1e-3);
        assert!((c_now.distance(d) - 40.).abs() < 1e-3);
        assert!(poses["coupler"].transform_point3(c).distance(c_now) < 1e-3);
        widest = widest.max(c_now.distance(c));
    }
    assert!(widest > 10., "the rocker swings");
    let last = &frames.last().unwrap().1;
    assert!(last["rocker"].abs_diff_eq(DAffine3::IDENTITY, 1e-3));
}
#[test]
fn a_crank_pushes_a_piston_and_a_piston_turns_a_crank() {
    let start = poses(&["block", "crank", "rod", "piston"]);
    let build = || {
        linkage(
            vec![
                (pair("block", "crank"), Link::Turns(line(at(0., 0., 0.), Y))),
                (pair("crank", "rod"), Link::Turns(line(at(0., 0., 10.), Y))),
                (pair("rod", "piston"), Link::Turns(line(at(24., 0., 0.), Y))),
                (
                    pair("piston", "block"),
                    Link::Slides(line(at(24., 0., 0.), X)),
                ),
            ],
            vec![],
            &["block"],
            &start,
        )
    };
    // The rod is 26 long; a right-handed turn about +Y takes +Z towards +X.
    let piston =
        |angle: f64| 10. * angle.sin() + (26_f64.powi(2) - (10. * angle.cos()).powi(2)).sqrt();
    let (frames, stop) = play(
        &mut build(),
        &start,
        turn("crank", line(DVec3::ZERO, Y), 720.),
        144,
    )
    .unwrap();
    assert!(stop.is_none(), "{stop:?}");
    for (fraction, poses) in &frames {
        let moved = poses["piston"].translation;
        let expected = piston(2. * TAU * fraction) - 24.;
        assert!((moved.x - expected).abs() < 1e-3, "{moved} {expected}");
    }
    let push = Drive {
        parts: vec!["piston".into()],
        axis: line(DVec3::ZERO, X),
        turn_rad: 0.,
        slide_mm: 8.,
    };
    let (frames, stop) = play(&mut build(), &start, push, 16).unwrap();
    assert!(stop.is_none(), "{stop:?}");
    let pin = frames.last().unwrap().1["crank"].transform_point3(at(0., 0., 10.));
    assert!((pin.x - at(32., 0., 0.).x).hypot(pin.z) - 26. < 1e-3);
    assert!((pin.length() - 10.).abs() < 1e-3);
    // Pulled past its dead point it stops there instead of coming apart.
    let far = Drive {
        parts: vec!["piston".into()],
        axis: line(DVec3::ZERO, X),
        turn_rad: 0.,
        slide_mm: 20.,
    };
    let (_, stop) = play(&mut build(), &start, far, 20).unwrap();
    let reached = stop.unwrap().fraction * 20.;
    assert!((reached - 12.).abs() < 0.1, "{reached}");
}
#[test]
fn an_off_center_cam_lifts_its_follower_and_stops_where_its_face_ends() {
    let start = poses(&["frame", "cam", "follower"]);
    // A 10 mm disc turning 4 mm from its middle, under a flat follower.
    let build = |degrees| {
        let disc = surface(round(at(4., -5., 0.), Y, 10., 10., degrees, false));
        let plate = surface(flat(at(0., 0., 10.), Y * 20., X * 20.));
        assert!(plate.direction.z < -0.99, "the follower faces down");
        linkage(
            vec![
                (pair("frame", "cam"), Link::Turns(line(DVec3::ZERO, Y))),
                (
                    pair("frame", "follower"),
                    Link::Slides(line(DVec3::ZERO, Z)),
                ),
                (
                    pair("cam", "follower"),
                    Link::Rests(Box::new([disc, plate])),
                ),
            ],
            vec![],
            &["frame"],
            &start,
        )
    };
    let spin = |degrees| turn("cam", line(DVec3::ZERO, Y), degrees);
    let (frames, stop) = play(&mut build([0., 360.]), &start, spin(360.), 72).unwrap();
    assert!(stop.is_none(), "{stop:?}");
    for (fraction, poses) in &frames {
        let lift = -4. * (TAU * fraction).sin();
        assert!((poses["follower"].translation.z - lift).abs() < 1e-3);
    }
    // Only the upper half of the disc is round: it can turn a quarter at most.
    let (_, stop) = play(&mut build([180., 360.]), &start, spin(180.), 36).unwrap();
    let stop = stop.unwrap();
    assert!((stop.fraction * 180. - 90.).abs() < 5., "{stop:?}");
    assert!(stop.reason.contains("past the end"), "{stop:?}");
}
#[test]
fn a_wedge_lifts_a_block_by_its_slope() {
    let start = poses(&["floor", "wedge", "block"]);
    let slope = 0.25_f64;
    let along = at(1., 0., slope).normalize();
    let up = Y.cross(along) * -1.;
    let top = surface(flat(at(0., 0., 5.), along * 40., Y * 5.));
    let under = surface(flat(at(0., 0., 5.), Y * 5., along * 10.));
    assert!(top.direction.dot(up).abs() > 0.99 && top.direction.dot(under.direction) < -0.99);
    let mut wedge = linkage(
        vec![
            (pair("floor", "wedge"), Link::Slides(line(DVec3::ZERO, X))),
            (pair("floor", "block"), Link::Slides(line(DVec3::ZERO, Z))),
            (pair("wedge", "block"), Link::Rests(Box::new([top, under]))),
        ],
        vec![],
        &["floor"],
        &start,
    );
    let push = Drive {
        parts: vec!["wedge".into()],
        axis: line(DVec3::ZERO, X),
        turn_rad: 0.,
        slide_mm: -20.,
    };
    let (frames, stop) = play(&mut wedge, &start, push, 10).unwrap();
    assert!(stop.is_none(), "{stop:?}");
    let lift = frames.last().unwrap().1["block"].translation;
    assert!(lift.abs_diff_eq(at(0., 0., 5.), 1e-3), "{lift}");
}
#[test]
fn a_screw_carries_what_is_fixed_to_its_nut_over_several_turns_and_steps() {
    let start = poses(&["frame", "screw", "nut", "table"]);
    let mut drive = linkage(
        vec![
            (pair("frame", "screw"), Link::Turns(line(DVec3::ZERO, Z))),
            (pair("screw", "nut"), Link::Screws(line(DVec3::ZERO, Z), 2.)),
            (pair("frame", "nut"), Link::Slides(line(DVec3::ZERO, Z))),
        ],
        vec![vec!["nut".into(), "table".into()]],
        &["frame"],
        &start,
    );
    let mut now = start.clone();
    for step in 1..=2 {
        let spin = turn("screw", line(DVec3::ZERO, Z), 1080.);
        let (frames, stop) = play(&mut drive, &now, spin, 216).unwrap();
        assert!(stop.is_none(), "{stop:?}");
        now.extend(frames.last().unwrap().1.clone());
        let moved = now["table"].translation.z.abs();
        assert!((moved - 6. * f64::from(step)).abs() < 1e-3, "{moved}");
    }
}
#[test]
fn a_ball_joint_swivels_and_unclear_or_impossible_connections_are_refused() {
    let start = poses(&["frame", "arm", "rod"]);
    let hinge = |a: &str, b: &str, p| (pair(a, b), Link::Turns(line(p, Y)));
    let swing = || turn("arm", line(DVec3::ZERO, Y), 30.);
    // Nothing says where the rod's far end goes.
    let mut open = linkage(
        vec![
            hinge("frame", "arm", DVec3::ZERO),
            (pair("arm", "rod"), Link::Swivels(at(20., 0., 0.))),
        ],
        vec![],
        &["frame"],
        &start,
    );
    let centers = BTreeMap::from([("rod".to_owned(), at(50., 0., 0.))]);
    let error = open
        .run(&start, &centers, &[swing()], 6, |_, _| {})
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("`rod`") && error.contains("still"),
        "{error}"
    );
    // Two hinges side by side hold the arm.
    let mut held = linkage(
        vec![
            hinge("frame", "arm", DVec3::ZERO),
            hinge("frame", "arm", at(20., 0., 0.)),
        ],
        vec![],
        &["frame"],
        &start,
    );
    let error = play(&mut held, &start, swing(), 6).unwrap_err().to_string();
    assert!(error.contains("do not let the part move"), "{error}");
    let mut carried = linkage(
        vec![hinge("frame", "arm", DVec3::ZERO)],
        vec![vec!["frame".into(), "arm".into()]],
        &["frame"],
        &start,
    );
    assert!(play(&mut carried, &start, swing(), 6).is_err());
    let gap = Linkage::new(
        vec![(
            pair("arm", "rod"),
            Link::Rests(Box::new([
                surface(flat(DVec3::ZERO, X, Y)),
                surface(flat(at(0., 0., 5.), Y, X)),
            ])),
        )],
        vec![],
        names(&["frame"]),
        &start,
    );
    assert!(gap.err().unwrap().to_string().contains("5.00 mm apart"));
}
#[test]
fn touching_faces_suggest_how_parts_are_joined() {
    let body = |faces: Vec<Vec<DVec3>>| {
        let named: Vec<_> = faces
            .into_iter()
            .enumerate()
            .map(|(i, corners)| (format!("face:{i}"), corners))
            .collect();
        Body::new(DAffine3::IDENTITY, &named)
    };
    let full = [0., 360.];
    // A pin drawn as two halves, in a hole with some clearance.
    let pin = body(vec![
        round(at(0., -5., 0.), Y, 4., 10., [0., 180.], false),
        round(at(0., -5., 0.), Y, 4., 10., [180., 360.], false),
    ]);
    assert_eq!(pin.surfaces.len(), 1, "the halves are one surface");
    let hole = body(vec![round(at(0., -3., 0.), Y, 4.2, 6., full, true)]);
    let turns = Suggestion::Turns {
        part: 0,
        face: "face:0".into(),
    };
    // Nothing keeps the pin from sliding out, so that is the alternative.
    let slides = Suggestion::Slides {
        part: 0,
        face: "face:0".into(),
    };
    assert_eq!(suggest(&pin, &hole), [turns, slides]);
    let wide = body(vec![round(at(0., -3., 0.), Y, 6., 6., full, true)]);
    assert_eq!(suggest(&pin, &wide), []);

    // A bar in a channel: held by its floor and a side, free along X only.
    let bar = body(vec![
        flat(DVec3::ZERO, Y * 5., X * 20.),
        flat(at(0., 5., 5.), Z * 5., X * 20.),
        flat(at(20., 0., 5.), Y * 5., Z * 5.),
    ]);
    let channel = vec![
        flat(DVec3::ZERO, X * 40., Y * 5.),
        flat(at(0., 5.1, 5.), X * 40., Z * 5.),
    ];
    let slides = suggest(&bar, &body(channel.clone()));
    assert_eq!(
        slides,
        [Suggestion::Slides {
            part: 0,
            face: "face:2".into()
        }]
    );
    let mut closed = channel;
    closed.push(flat(at(20., 0., 5.), Z * 5., Y * 5.));
    // Up, sideways and back are all ways out, so none of them stands out.
    assert_eq!(suggest(&bar, &body(closed.clone())), [Suggestion::Fixed]);
    // With a lid and both sides the only way out is back along X.
    let bar = body(vec![
        flat(DVec3::ZERO, Y * 5., X * 20.),
        flat(at(0., 0., 10.), X * 20., Y * 5.),
        flat(at(0., 5., 5.), Z * 5., X * 20.),
        flat(at(0., -5., 5.), X * 20., Z * 5.),
        flat(at(20., 0., 5.), Y * 5., Z * 5.),
    ]);
    closed.push(flat(at(0., 0., 10.), Y * 5., X * 40.));
    closed.push(flat(at(0., -5., 5.), Z * 5., X * 40.));
    assert_eq!(
        suggest(&bar, &body(closed)),
        [
            Suggestion::Fixed,
            Suggestion::Slides {
                part: 0,
                face: "face:4".into()
            }
        ]
    );

    let nose = body(vec![round(at(0., -5., 3.), Y, 3., 10., full, false)]);
    let table = body(vec![flat(DVec3::ZERO, X * 20., Y * 20.)]);
    assert_eq!(
        suggest(&nose, &table),
        [Suggestion::Rests {
            faces: ["face:0".into(), "face:0".into()]
        }]
    );
    let far = body(vec![flat(at(60., 0., 0.), X * 20., Y * 20.)]);
    assert_eq!(suggest(&nose, &far), []);
}
