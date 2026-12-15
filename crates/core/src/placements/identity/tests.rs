use super::*;
use crate::mates::fit::FitOptions;
use crate::mates::test_meshes::{Builder, sphere, tube};
use crate::mates::types::Mesh;
use glam::DQuat;
use std::collections::HashSet;

fn fit(mesh: Mesh) -> PartGeometry {
    PartGeometry::fit(mesh, &FitOptions::default())
}

fn quad(soup: &mut Vec<[[f32; 3]; 3]>, pts: [DVec3; 4], want: DVec3) {
    let n = (pts[1] - pts[0]).cross(pts[2] - pts[0]);
    let p = if n.dot(want) < 0.0 {
        [pts[0], pts[3], pts[2], pts[1]]
    } else {
        pts
    };
    let f = |v: DVec3| [v.x as f32, v.y as f32, v.z as f32];
    soup.push([f(p[0]), f(p[1]), f(p[2])]);
    soup.push([f(p[0]), f(p[2]), f(p[3])]);
}

/// A solid made of rectangular columns on a grid, from `z0` up to the
/// height of each cell (none: no column).
fn grid_solid(
    xs: &[f64],
    ys: &[f64],
    top: &dyn Fn(usize, usize) -> Option<f64>,
    z0: f64,
) -> Mesh {
    let (nx, ny) = ((xs.len() - 1) as isize, (ys.len() - 1) as isize);
    let height = |i: isize, j: isize| {
        if i < 0 || j < 0 || i >= nx || j >= ny {
            z0
        } else {
            top(i as usize, j as usize).unwrap_or(z0)
        }
    };
    let mut soup = Vec::new();
    for i in 0..nx {
        for j in 0..ny {
            let Some(h) = top(i as usize, j as usize) else {
                continue;
            };
            let (x0, x1, y0, y1) = (
                xs[i as usize],
                xs[i as usize + 1],
                ys[j as usize],
                ys[j as usize + 1],
            );
            for (z, want) in [(h, DVec3::Z), (z0, -DVec3::Z)] {
                quad(
                    &mut soup,
                    [
                        DVec3::new(x0, y0, z),
                        DVec3::new(x1, y0, z),
                        DVec3::new(x1, y1, z),
                        DVec3::new(x0, y1, z),
                    ],
                    want,
                );
            }
            for (di, dj) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                let low = height(i + di, j + dj);
                if low >= h - 1e-9 {
                    continue;
                }
                let pts = if di != 0 {
                    let x = if di > 0 { x1 } else { x0 };
                    [
                        DVec3::new(x, y0, low),
                        DVec3::new(x, y1, low),
                        DVec3::new(x, y1, h),
                        DVec3::new(x, y0, h),
                    ]
                } else {
                    let y = if dj > 0 { y1 } else { y0 };
                    [
                        DVec3::new(x0, y, low),
                        DVec3::new(x1, y, low),
                        DVec3::new(x1, y, h),
                        DVec3::new(x0, y, h),
                    ]
                };
                quad(&mut soup, pts, DVec3::new(di as f64, dj as f64, 0.0));
            }
        }
    }
    Mesh::from_soup(&soup)
}

/// A 40 x 30 x 20 block with an L-shaped pocket 10 deep (six walls of
/// six different sizes and a floor), nothing about it symmetric.
#[derive(Clone, Copy)]
struct LBlock {
    xmax: f64,
    dx: f64,
    dy: f64,
    wider: f64,
    pocket: bool,
}

const L: LBlock = LBlock {
    xmax: 20.0,
    dx: 0.0,
    dy: 0.0,
    wider: 0.0,
    pocket: true,
};

fn l_block(p: LBlock) -> Mesh {
    let xs = [-20.0, -8.0 + p.dx, 1.0 + p.dx, 6.0 + p.dx + p.wider, p.xmax];
    let ys = [-15.0, -5.0 + p.dy, 3.0 + p.dy, 10.5 + p.dy, 15.0];
    let top = |i: usize, j: usize| {
        let pocket = p.pocket && matches!((i, j), (1, 1) | (2, 1) | (1, 2));
        Some(if pocket { 0.0 } else { 10.0 })
    };
    grid_solid(&xs, &ys, &top, -10.0)
}

fn centre(g: &PartGeometry, i: usize) -> DVec3 {
    let (mut sum, mut weight) = (DVec3::ZERO, 0.0);
    for &t in &g.features[i].triangles {
        let [a, b, c] = g.mesh.corners(t as usize);
        let w = g.mesh.area(t as usize);
        sum += (a + b + c) / 3.0 * w;
        weight += w;
    }
    sum / weight
}

/// The floor and six walls of the L pocket.
fn pocket_faces(g: &PartGeometry) -> Vec<usize> {
    (0..g.features.len())
        .filter(|&i| {
            let c = centre(g, i);
            matches!(g.features[i].surface, Surface::Plane { .. })
                && g.features[i].area < 200.0
                && c.x > -9.0
                && c.x < 8.0
                && c.y > -6.0
                && c.y < 12.0
                && c.z > -0.1
                && c.z < 10.1
        })
        .collect()
}

fn nearest(g: &PartGeometry, point: DVec3) -> usize {
    (0..g.features.len())
        .min_by(|a, b| {
            (centre(g, *a) - point)
                .length()
                .total_cmp(&(centre(g, *b) - point).length())
        })
        .unwrap()
}

fn moved(mesh: &Mesh, f: impl Fn(DVec3) -> DVec3) -> Mesh {
    Mesh {
        vertices: mesh.vertices.iter().map(|v| f(*v)).collect(),
        triangles: mesh.triangles.clone(),
    }
}

fn unique(results: &[Reidentified]) -> Vec<usize> {
    results
        .iter()
        .map(|r| match r {
            Reidentified::Unique { index } => *index,
            other => panic!("not unique: {results:#?} ({other:?})"),
        })
        .collect()
}

fn distinct(results: &[Reidentified]) {
    let mut seen = HashSet::new();
    for r in results {
        if let Reidentified::Unique { index } = r {
            assert!(seen.insert(*index), "one face twice: {results:#?}");
        }
    }
}

#[test]
fn the_pocket_is_found_by_the_fit() {
    let g = fit(l_block(L));
    assert_eq!(
        pocket_faces(&g).len(),
        7,
        "{:#?}",
        g.features
            .iter()
            .map(|f| (&f.id, f.area))
            .collect::<Vec<_>>()
    );
}

#[test]
fn the_same_geometry_gives_every_face_back() {
    let g = fit(l_block(L));
    let all: Vec<usize> = (0..g.features.len()).collect();
    let ids = capture(&g, &all);
    let found = reidentify(&ids, &g);
    distinct(&found);
    // Opposite outer sides of the block are mirror twins of each other
    // only if nothing else is captured; together they are told apart.
    assert_eq!(unique(&found), all, "{found:#?}");
}

#[test]
fn a_rigid_motion_of_the_whole_part_is_followed() {
    let g = fit(l_block(L));
    let rotation = DQuat::from_axis_angle(DVec3::new(1.0, 2.0, 3.0).normalize(), 1.1);
    let shift = DVec3::new(100.0, -50.0, 30.0);
    let h = fit(moved(&g.mesh, |v| rotation * v + shift));
    let faces = pocket_faces(&g);
    let found = unique(&reidentify(&capture(&g, &faces), &h));
    for (i, c) in faces.iter().zip(&found) {
        let expect = nearest(&h, rotation * centre(&g, *i) + shift);
        assert_eq!(*c, expect, "{} -> {}", g.features[*i].id, h.features[*c].id);
    }
    // And a single wall alone, with nothing else to lean on.
    let wall = faces
        .iter()
        .copied()
        .find(|&i| g.features[i].area > 100.0)
        .unwrap();
    let one = unique(&reidentify(&capture(&g, &[wall]), &h));
    assert_eq!(one[0], nearest(&h, rotation * centre(&g, wall) + shift));
}

#[test]
fn a_part_that_grows_elsewhere_keeps_its_pocket() {
    let g = fit(l_block(L));
    let grown = fit(l_block(LBlock { xmax: 41.0, ..L }));
    assert_ne!(g.features.len(), 0);
    let faces = pocket_faces(&g);
    let ids = capture(&g, &faces);
    let found = unique(&reidentify(&ids, &grown));
    for (i, c) in faces.iter().zip(&found) {
        assert!(
            (centre(&g, *i) - centre(&grown, *c)).length() < 1e-6,
            "{} -> {}",
            g.features[*i].id,
            grown.features[*c].id
        );
    }
    // Each face on its own: never a wrong answer. Walls whose
    // neighbourhood is the same (two corners of one kind) may be
    // ambiguous alone, the floor is not.
    for (k, i) in faces.iter().enumerate() {
        let r = reidentify(&ids[k..=k], &grown);
        let wanted = nearest(&grown, centre(&g, *i));
        match &r[0] {
            Reidentified::Unique { index } => assert_eq!(*index, wanted, "{r:?}"),
            Reidentified::Ambiguous { candidates, .. } => {
                assert!(candidates.contains(&wanted), "{r:?}")
            }
            other => panic!("{other:?}"),
        }
        if g.features[*i].area > 140.0 && centre(&g, *i).z < 1.0 {
            assert_eq!(r[0], Reidentified::Unique { index: wanted }, "floor");
        }
    }
}

#[test]
fn a_pocket_moved_and_resized_a_little_is_still_found() {
    let g = fit(l_block(L));
    let h = fit(l_block(LBlock {
        dx: 0.8,
        dy: -0.6,
        wider: 1.0,
        ..L
    }));
    let faces = pocket_faces(&g);
    let found = unique(&reidentify(&capture(&g, &faces), &h));
    assert_eq!(found.iter().collect::<HashSet<_>>().len(), 7);
    for (i, c) in faces.iter().zip(&found) {
        let d = (centre(&g, *i) - centre(&h, *c)).length();
        assert!(
            d < 3.0,
            "{} -> {} moved {d}",
            g.features[*i].id,
            h.features[*c].id
        );
        assert_eq!(*c, nearest(&h, centre(&g, *i)));
    }
}

#[test]
fn a_deleted_pocket_is_missing_with_a_reason() {
    let g = fit(l_block(L));
    let h = fit(l_block(LBlock { pocket: false, ..L }));
    let faces = pocket_faces(&g);
    let found = reidentify(&capture(&g, &faces), &h);
    for r in &found {
        match r {
            Reidentified::Missing { reason } => assert!(reason.starts_with("no "), "{reason}"),
            other => panic!("{other:?}"),
        }
    }
    if let Reidentified::Missing { reason } = &found[0] {
        assert!(reason.contains("flat face of about"), "{reason}");
    }
}

fn two_bores(spacing: f64, bore: f64) -> Mesh {
    let tube = tube(48, bore, 6.0, 10.0);
    let at = |x: f64| moved(&tube, move |v| v + DVec3::new(x, 0.0, 0.0));
    let mut all = at(-spacing);
    merge(&mut all, &at(spacing));
    all
}

fn merge(into: &mut Mesh, other: &Mesh) {
    let base = into.vertices.len() as u32;
    into.vertices.extend(other.vertices.iter().copied());
    into.triangles
        .extend(other.triangles.iter().map(|t| t.map(|i| i + base)));
}

fn bores(g: &PartGeometry) -> Vec<usize> {
    (0..g.features.len())
        .filter(|&i| {
            matches!(
                g.features[i].surface,
                Surface::Cylinder {
                    side: Side::Inward,
                    ..
                }
            )
        })
        .collect()
}

#[test]
fn symmetric_twins_are_ambiguous_unless_something_tells_them_apart() {
    let g = fit(two_bores(15.0, 3.0));
    let b = bores(&g);
    assert_eq!(b.len(), 2);
    // One alone.
    let r = reidentify(&capture(&g, &b[..1]), &g);
    match &r[0] {
        Reidentified::Ambiguous { candidates, reason } => {
            assert_eq!(candidates.len(), 2, "{reason}");
            assert!(
                reason.contains("cylinder_") || reason.contains("symmetric"),
                "{reason}"
            );
            assert!(reason.contains("symmetric"), "{reason}");
        }
        other => panic!("{other:?}"),
    }
    // Both together: still interchangeable, and never the same face.
    let both = reidentify(&capture(&g, &b), &g);
    assert!(
        both.iter()
            .all(|r| matches!(r, Reidentified::Ambiguous { .. })),
        "{both:#?}"
    );

    let set = reidentify_with_pins(&capture(&g, &b), &g, &[], true);
    assert_eq!(
        unique(&set).into_iter().collect::<BTreeSet<_>>(),
        b.iter().copied().collect()
    );
    assert!(matches!(
        reidentify_with_pins(&capture(&g, &b[..1]), &g, &[], true)[0],
        Reidentified::Ambiguous { .. }
    ));

    // With a ball off to one side, the pair of faces has a handedness.
    let mut mesh = two_bores(15.0, 3.0);
    merge(
        &mut mesh,
        &moved(&sphere(24, 3.0), |v| v + DVec3::new(40.0, 0.0, 0.0)),
    );
    let g = fit(mesh);
    let b = bores(&g);
    let ball = (0..g.features.len())
        .find(|&i| matches!(g.features[i].surface, Surface::Sphere { .. }))
        .unwrap();
    for &bore in &b {
        let r = reidentify(&capture(&g, &[bore, ball]), &g);
        distinct(&r);
        assert_eq!(unique(&r), vec![bore, ball], "{r:#?}");
    }
    // The bore alone is still a coin toss.
    let alone = reidentify(&capture(&g, &b[..1]), &g);
    assert!(
        matches!(alone[0], Reidentified::Ambiguous { .. }),
        "{alone:#?}"
    );
}

#[test]
fn two_stored_faces_never_resolve_to_one_current_face() {
    let g = fit(two_bores(15.0, 3.0));
    let b = bores(&g);
    for ids in [capture(&g, &[b[0], b[0]]), capture(&g, &[b[0], b[1]])] {
        let r = reidentify(&ids, &g);
        distinct(&r);
        assert!(
            r.iter().all(|r| !matches!(r, Reidentified::Unique { .. })),
            "{r:#?}"
        );
    }
    let h = fit(l_block(L));
    let faces = pocket_faces(&h);
    let twice: Vec<usize> = faces.iter().chain(&faces).copied().collect();
    let r = reidentify(&capture(&h, &twice), &h);
    distinct(&r);
}

#[test]
fn a_bore_of_another_size_is_missing() {
    let g = fit(two_bores(15.0, 3.0));
    let h = fit(two_bores(15.0, 4.5));
    let b = bores(&g);
    let r = reidentify(&capture(&g, &b[..1]), &h);
    match &r[0] {
        Reidentified::Missing { reason } => {
            assert!(reason.contains("bore of radius 3.0 mm"), "{reason}")
        }
        other => panic!("{other:?}"),
    }
}

fn boss(segments: usize) -> Mesh {
    let mut b = Builder::default();
    let rings = vec![
        b.pole(DVec3::ZERO),
        b.circle(segments, 10.0, 0.0),
        b.circle(segments, 10.0, 10.0),
        b.circle(segments, 6.0, 10.0),
        b.circle(segments, 6.0, 20.0),
        b.pole(DVec3::new(0.0, 0.0, 20.0)),
    ];
    b.loft(&rings, false);
    b.mesh
}

#[test]
fn another_tessellation_and_renumbered_faces_are_followed() {
    let g = fit(boss(48));
    assert_eq!(
        g.features.len(),
        5,
        "{:#?}",
        g.features.iter().map(|f| &f.id).collect::<Vec<_>>()
    );
    let all: Vec<usize> = (0..5).collect();
    let ids = capture(&g, &all);
    let finer = fit(boss(72));
    assert_eq!(unique(&reidentify(&ids, &finer)), all);
    // Triangles and vertices in another order, in another frame.
    let m = &g.mesh;
    let n = m.vertices.len() as u32;
    let rotation = DQuat::from_rotation_x(0.7);
    let shuffled = Mesh {
        vertices: m.vertices.iter().rev().map(|v| rotation * *v).collect(),
        triangles: m
            .triangles
            .iter()
            .rev()
            .map(|t| [n - 1 - t[0], n - 1 - t[1], n - 1 - t[2]])
            .collect(),
    };
    let h = fit(shuffled);
    let found = unique(&reidentify(&ids, &h));
    for (i, c) in all.iter().zip(&found) {
        assert_eq!(*c, nearest(&h, rotation * centre(&g, *i)));
    }
    // One face alone, in the finer tessellation: the flat step.
    let step = (0..5)
        .find(|&i| {
            matches!(g.features[i].surface, Surface::Plane { .. })
                && (g.features[i].area - 201.0).abs() < 8.0
        })
        .unwrap();
    let r = reidentify(&capture(&g, &[step]), &finer);
    assert_eq!(unique(&r)[0], nearest(&finer, centre(&g, step)));
}

#[test]
fn identities_round_trip_and_matching_is_deterministic() {
    let g = fit(l_block(L));
    let faces = pocket_faces(&g);
    let ids = capture(&g, &faces);
    let json = serde_json::to_string(&ids).unwrap();
    let back: Vec<FaceIdentity> = serde_json::from_str(&json).unwrap();
    assert_eq!(ids, back);
    assert_eq!(ids, capture(&g, &faces));
    let hashed: HashSet<&FaceIdentity> = ids.iter().chain(back.iter()).collect();
    assert_eq!(hashed.len(), ids.len());
    let h = fit(l_block(LBlock { xmax: 30.0, ..L }));
    assert_eq!(reidentify(&back, &h), reidentify(&ids, &h));
    assert!(
        ids.iter()
            .all(|i| i.version == VERSION && i.set.id < (1 << 48))
    );
}

#[test]
fn an_index_the_geometry_does_not_have_never_matches() {
    let g = fit(l_block(L));
    let floor = pocket_faces(&g)
        .into_iter()
        .find(|&i| centre(&g, i).z < 1.0)
        .unwrap();
    let ids = capture(&g, &[floor, 9999]);
    assert_eq!(ids.len(), 2);
    let r = reidentify(&ids, &g);
    assert_eq!(r[0], Reidentified::Unique { index: floor });
    assert!(matches!(r[1], Reidentified::Missing { .. }));
}

#[test]
fn a_part_with_hundreds_of_faces_is_matched_quickly() {
    let xs: Vec<f64> = (0..=16).map(|i| f64::from(i) * 5.0).collect();
    let top = |i: usize, j: usize| Some(5.0 + ((i * 37 + j * 11 + i * j * 3) % 7) as f64);
    let g = fit(grid_solid(&xs, &xs, &top, 0.0));
    let all: Vec<usize> = (0..g.features.len()).collect();
    let started = std::time::Instant::now();
    let ids = capture(&g, &all);
    let r = reidentify(&ids, &g);
    eprintln!("{} faces in {:?}", all.len(), started.elapsed());
    distinct(&r);
    assert_eq!(r.len(), all.len());
    assert!(started.elapsed().as_secs() < 20);
}

#[test]
fn mirror_image_twins_are_told_apart_by_chirality() {
    // Two L-shaped pockets on the same block: one left-handed, one
    // mirror-image right-handed (reflected across x = 0).
    let xs = [-40.0, -30.0, -22.0, -16.0, 16.0, 22.0, 30.0, 40.0];
    let ys = [-15.0, -5.0, 3.0, 10.5, 15.0];
    let top = |i: usize, j: usize| {
        // Left L-pocket: (1,1), (2,1), (1,2)
        // Right mirror L-pocket: (5,1), (4,1), (5,2)
        let left = matches!((i, j), (1, 1) | (2, 1) | (1, 2));
        let right = matches!((i, j), (5, 1) | (4, 1) | (5, 2));
        Some(if left || right { 0.0 } else { 10.0 })
    };
    let g = fit(grid_solid(&xs, &ys, &top, -10.0));
    // Left pocket faces (all have centre.x < 0 and z in 0..10).
    let left_faces: Vec<usize> = (0..g.features.len())
        .filter(|&i| {
            let c = centre(&g, i);
            matches!(g.features[i].surface, Surface::Plane { .. })
                && g.features[i].area < 250.0
                && c.x < -15.0
                && c.x > -31.0
                && c.z > -0.1
                && c.z < 10.1
        })
        .collect();
    assert_eq!(left_faces.len(), 7);
    // Capturing the left pocket resolves uniquely to the left pocket,
    // never confused with its right-handed mirror twin.
    let found = unique(&reidentify(&capture(&g, &left_faces), &g));
    assert_eq!(found, left_faces);
    // Even the left floor alone (whose neighbours are mirror-chiral) is unique!
    let left_floor = left_faces
        .iter()
        .copied()
        .find(|&i| centre(&g, i).z < 1.0)
        .unwrap();
    let floor_res = unique(&reidentify(&capture(&g, &[left_floor]), &g));
    assert_eq!(floor_res, vec![left_floor]);
}

#[test]
fn name_anchors_survive_large_edits_and_seed_unnamed_faces() {
    let g0 = fit(l_block(L));
    let floor0 = pocket_faces(&g0)
        .into_iter()
        .find(|&i| centre(&g0, i).z < 1.0)
        .unwrap();
    let mut names0 = vec![Vec::new(); g0.features.len()];
    names0[floor0].push("explicit:slab:pocket_floor".into());
    let g0 = g0.with_face_names(names0);

    // Grow the pocket dramatically (more than 4x area, beyond AREA_FACTOR).
    let xs = [-60.0, -30.0, 10.0, 30.0, 60.0];
    let ys = [-50.0, -20.0, 15.0, 35.0, 50.0];
    let top = |i: usize, j: usize| {
        let pocket = matches!((i, j), (1, 1) | (2, 1) | (1, 2));
        Some(if pocket { 0.0 } else { 10.0 })
    };
    let g1 = fit(grid_solid(&xs, &ys, &top, -10.0));
    let floor1 = (0..g1.features.len())
        .find(|&i| centre(&g1, i).z.abs() < 0.1 && g1.features[i].area > 1000.0)
        .unwrap();
    let mut names1 = vec![Vec::new(); g1.features.len()];
    names1[floor1].push("explicit:slab:pocket_floor".into());
    let g1 = g1.with_face_names(names1);

    let ids = capture(&g0, &[floor0]);
    let found = unique(&reidentify(&ids, &g1));
    assert_eq!(found, vec![floor1]);
}

#[test]
fn second_ring_neighbours_distinguish_single_walls() {
    let g = fit(l_block(L));
    let faces = pocket_faces(&g);
    // Every wall of the L-pocket has a distinct 2-ring neighbourhood
    // (or distinct area/convexity). Capturing any single wall and
    // re-identifying after a rigid motion should never return a wrong face,
    // and the inner-corner walls resolve uniquely.
    let rotation = DQuat::from_axis_angle(DVec3::new(0.3, 0.7, 0.6).normalize(), 0.9);
    let h = fit(moved(&g.mesh, |v| rotation * v));
    let ids = capture(&g, &faces);
    let mut unique_count = 0;
    for (k, &i) in faces.iter().enumerate() {
        let r = reidentify(&ids[k..=k], &h);
        let want = nearest(&h, rotation * centre(&g, i));
        match &r[0] {
            Reidentified::Unique { index } => {
                assert_eq!(*index, want);
                unique_count += 1;
            }
            Reidentified::Ambiguous { candidates, .. } => {
                assert!(candidates.contains(&want));
            }
            other => panic!("{other:?}"),
        }
    }
    assert!(
        unique_count >= 5,
        "expected most single walls unique with 2-ring, got {unique_count}"
    );
}

#[test]
fn edge_and_axis_identities_follow_rigid_motion_and_growth() {
    let g = fit(l_block(L));
    let floor = pocket_faces(&g)
        .into_iter()
        .find(|&i| centre(&g, i).z < 1.0)
        .unwrap();
    let wall = pocket_faces(&g)
        .into_iter()
        .find(|&i| i != floor && g.features[i].area > 100.0)
        .unwrap();
    let edge_id = capture_edge(&g, floor, wall).expect("floor and wall share an edge");
    let edge_axis_id = capture_edge_axis(&g, floor, wall).expect("planar edge has axis");
    let face_axis_id = capture_face_axis(&g, floor).expect("plane has normal axis");

    let rotation = DQuat::from_axis_angle(DVec3::new(0.4, 0.8, 0.5).normalize(), 0.8);
    let shift = DVec3::new(15.0, -25.0, 10.0);
    let h = fit(moved(&g.mesh, |v| rotation * v + shift));

    let expect_floor = nearest(&h, rotation * centre(&g, floor) + shift);
    let expect_wall = nearest(&h, rotation * centre(&g, wall) + shift);
    assert_eq!(
        reidentify_edge(&edge_id, &h),
        ReidentifiedEdge::Unique {
            face_a: expect_floor,
            face_b: expect_wall,
        }
    );
    match reidentify_axis(&face_axis_id, &h) {
        ReidentifiedAxis::Unique {
            direction,
            feature_index,
            ..
        } => {
            assert_eq!(feature_index, Some(expect_floor));
            let want_dir = rotation * DVec3::Z;
            assert!(DVec3::from_array(direction).dot(want_dir).abs() > 0.999);
        }
        other => panic!("expected unique face axis, got {other:?}"),
    }
    match reidentify_axis(&edge_axis_id, &h) {
        ReidentifiedAxis::Unique { direction, .. } => {
            assert!(DVec3::from_array(direction).length() > 0.999);
        }
        other => panic!("expected unique edge axis, got {other:?}"),
    }
}
