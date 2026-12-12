//! remove_mesh_step: a small face where two surfaces that run through it fail
//! to line up is closed by moving one side onto the other's profile.
use crate::mesh_selection_edits::{
    Opened, actor, build_and_check, find_face, folded_faces, open, rotated,
};
use cadpad_core::{Core, portable, worker::WorkerConfig};
use glam::{DQuat, DVec3};
use serde_json::{Value, json};

type P2 = [f64; 2];

/// A solid made of a lip (a profile swept along y over `y[0]..y[1]`) and a
/// body (a profile swept over `y[1]..y[2]`) with the step face between them.
struct Stepped {
    lip: Vec<P2>,
    body: Vec<P2>,
    /// The step face as triangles in (x, z).
    face: Vec<[P2; 3]>,
    /// +1 when the step face looks toward +y.
    face_dir: f64,
    y: [f64; 3],
}

fn cross2(a: P2, b: P2, c: P2) -> f64 {
    (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
}

/// Ear clipping of a counter-clockwise polygon, collinear vertices allowed.
fn ears(polygon: &[P2]) -> Vec<[P2; 3]> {
    let mut ring: Vec<P2> = polygon.to_vec();
    let mut out = Vec::new();
    while ring.len() > 3 {
        let n = ring.len();
        let found =
            (0..n).find(|&i| cross2(ring[(i + n - 1) % n], ring[i], ring[(i + 1) % n]) > 1e-9);
        let Some(i) = found else { break };
        out.push([ring[(i + n - 1) % n], ring[i], ring[(i + 1) % n]]);
        ring.remove(i);
    }
    out.push([ring[0], ring[1], ring[2]]);
    out
}

impl Stepped {
    fn stl(&self, scale: f64) -> String {
        let at = |p: P2, y: f64| [p[0] * scale, y * scale, p[1] * scale];
        let mut facets: Vec<[[f64; 3]; 3]> = Vec::new();
        let mut push = |tri: [[f64; 3]; 3], outward: [f64; 3]| {
            let [a, b, c] = tri;
            let u = DVec3::from_array(b) - DVec3::from_array(a);
            let v = DVec3::from_array(c) - DVec3::from_array(a);
            let area = u.cross(v);
            if area.length() <= 1e-12 * scale * scale {
                return;
            }
            facets.push(if area.dot(DVec3::from_array(outward)) >= 0.0 {
                [a, b, c]
            } else {
                [a, c, b]
            });
        };
        for (polygon, ya, yb) in [
            (&self.lip, self.y[0], self.y[1]),
            (&self.body, self.y[1], self.y[2]),
        ] {
            let n = polygon.len();
            let centre = [
                polygon.iter().map(|p| p[0]).sum::<f64>() / n as f64,
                polygon.iter().map(|p| p[1]).sum::<f64>() / n as f64,
            ];
            for k in 0..n {
                let (q, r) = (polygon[k], polygon[(k + 1) % n]);
                let out = [
                    (q[0] + r[0]) / 2.0 - centre[0],
                    0.0,
                    (q[1] + r[1]) / 2.0 - centre[1],
                ];
                push([at(q, ya), at(r, ya), at(r, yb)], out);
                push([at(q, ya), at(r, yb), at(q, yb)], out);
            }
        }
        for t in ears(&self.lip) {
            push(t.map(|p| at(p, self.y[0])), [0.0, -1.0, 0.0]);
        }
        for t in ears(&self.body) {
            push(t.map(|p| at(p, self.y[2])), [0.0, 1.0, 0.0]);
        }
        for t in &self.face {
            push(t.map(|p| at(p, self.y[1])), [0.0, self.face_dir, 0.0]);
        }
        let mut stl = String::from("solid part\n");
        for [a, b, c] in facets {
            stl.push_str("facet normal 0 0 0\nouter loop\n");
            for [x, y, z] in [a, b, c] {
                stl.push_str(&format!("vertex {x} {y} {z}\n"));
            }
            stl.push_str("endloop\nendfacet\n");
        }
        stl.push_str("endsolid part\n");
        stl
    }
}

/// A quarter ellipse from (w, h) to (0, top) in `n` segments, pulled toward its
/// corner (w, h-top) by up to `inset` of its size in between.
fn ellipse(w: f64, h: f64, top: f64, n: usize, inset: f64) -> Vec<P2> {
    (0..=n)
        .map(|i| {
            if i == 0 {
                return [w, h];
            }
            if i == n {
                return [0.0, top];
            }
            let theta = i as f64 / n as f64 * std::f64::consts::FRAC_PI_2;
            let f = 1.0 - inset * (2.0 * theta).sin();
            [w * theta.cos() * f, h + (top - h) * theta.sin() * f]
        })
        .collect()
}

/// Triangles between two polylines that start and end together.
fn zipper(a: &[P2], b: &[P2]) -> Vec<[P2; 3]> {
    let share = |p: &[P2]| -> Vec<f64> {
        let mut total = vec![0.0];
        for k in 1..p.len() {
            let d = ((p[k][0] - p[k - 1][0]).powi(2) + (p[k][1] - p[k - 1][1]).powi(2)).sqrt();
            total.push(total[k - 1] + d);
        }
        let last = total[total.len() - 1];
        total.iter().map(|t| t / last).collect()
    };
    let (la, lb) = (share(a), share(b));
    let (mut i, mut j) = (0, 0);
    let mut out = Vec::new();
    while i + 1 < a.len() || j + 1 < b.len() {
        let advance_a = j + 1 >= b.len() || (i + 1 < a.len() && la[i + 1] <= lb[j + 1]);
        if advance_a {
            out.push([a[i], a[i + 1], b[j]]);
            i += 1;
        } else {
            out.push([a[i], b[j + 1], b[j]]);
            j += 1;
        }
    }
    out
}

/// A rounded edge swept along y: a dense lip over y 4..5 and a coarse body
/// over y 5..10.6 whose profile sits slightly inside the lip's. `overshoot` is
/// how far the lip's round runs on up the wall past the body's.
fn rounded(overshoot: f64) -> Stepped {
    let (w, h, top) = (6.0, 4.0, 9.0);
    let dense = ellipse(w, h, top + overshoot, 24, 0.0);
    let coarse = ellipse(w, h, top, 7, 0.03);
    let mut lip = vec![[0.0, 0.0], [w, 0.0]];
    lip.extend(dense.iter().copied());
    let mut upper = dense.clone();
    if overshoot > 0.0 {
        lip.push([0.0, top]);
        upper.push([0.0, top]);
    }
    let mut body = vec![[0.0, 0.0], [w, 0.0]];
    body.extend(coarse.iter().copied());
    Stepped {
        face: zipper(&upper, &coarse),
        lip,
        body,
        face_dir: 1.0,
        y: [4.0, 5.0, 10.6],
    }
}

/// Two flats of different height: a lip of height 4 and a body of height 6.
fn flat(y: [f64; 3]) -> Stepped {
    let (w, low, high) = (8.0, 4.0, 6.0);
    Stepped {
        lip: vec![[0.0, 0.0], [w, 0.0], [w, low], [0.0, low]],
        body: vec![
            [0.0, 0.0],
            [w, 0.0],
            [w, low],
            [w, high],
            [0.0, high],
            [0.0, low],
        ],
        face: vec![
            [[0.0, low], [w, low], [w, high]],
            [[0.0, low], [w, high], [0.0, high]],
        ],
        face_dir: -1.0,
        y,
    }
}

fn turn() -> DQuat {
    DQuat::from_axis_angle(DVec3::new(1.0, 2.0, 3.0).normalize(), 37f64.to_radians())
}

fn unrotate(point: [f64; 3]) -> [f64; 3] {
    (turn().inverse() * (DVec3::from_array(point) - DVec3::new(5.0, -3.0, 11.0))).to_array()
}

async fn open_file(path: &str) -> Option<Opened> {
    let Ok(bytes) = std::fs::read(path) else {
        eprintln!("skipping: {path} missing");
        return None;
    };
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("part.stl"), bytes).unwrap();
    portable::initialize_project_browser(&root).unwrap();
    let core = Core::open(
        temp.path().join("app"),
        WorkerConfig::bundled("unused".into()),
    )
    .await
    .unwrap();
    let project = core.open_project(root, "user").await.unwrap();
    let (tab, model) = core
        .open_project_model(
            &project.workspace_id,
            &project.base_revision,
            "part.stl",
            "$file",
            "user",
        )
        .await
        .unwrap();
    let base = model.resulting_revision.unwrap();
    Some(Opened {
        _temp: temp,
        core,
        tab,
        base,
    })
}

/// Every triangle of a revision's mesh.
pub(crate) async fn triangles(opened: &Opened, revision: &str) -> Vec<[[f64; 3]; 3]> {
    let reply = opened
        .core
        .dispatch(
            &actor(),
            "inspect",
            json!({"workspace_id": opened.tab, "revision": revision,
                   "entities": [{"revision": revision, "instance_id": "model", "entity_id": "part:0"}]}),
        )
        .await
        .unwrap();
    let digest = reply["entities"][0]["geometry_fingerprint"]["sha256"]
        .as_str()
        .unwrap()
        .to_owned();
    let bytes = std::fs::read(opened._temp.path().join("app/blobs").join(digest)).unwrap();
    if bytes.starts_with(b"solid") {
        let corners: Vec<[f64; 3]> = String::from_utf8(bytes)
            .unwrap()
            .lines()
            .filter_map(|line| line.trim().strip_prefix("vertex "))
            .map(|rest| {
                let c: Vec<f64> = rest
                    .split_whitespace()
                    .map(|v| v.parse().unwrap())
                    .collect();
                [c[0], c[1], c[2]]
            })
            .collect();
        return corners.chunks(3).map(|t| [t[0], t[1], t[2]]).collect();
    }
    let count = u32::from_le_bytes(bytes[80..84].try_into().unwrap()) as usize;
    (0..count)
        .map(|i| {
            let at = 84 + i * 50 + 12;
            std::array::from_fn(|corner| {
                std::array::from_fn(|axis| {
                    let o = at + corner * 12 + axis * 4;
                    f32::from_le_bytes(bytes[o..o + 4].try_into().unwrap()) as f64
                })
            })
        })
        .collect()
}

fn area(t: &[[f64; 3]; 3]) -> f64 {
    let [a, b, c] = t.map(DVec3::from_array);
    (b - a).cross(c - a).length() / 2.0
}

async fn remove_step(opened: &Opened, extra: Value) -> Result<Value, cadpad_core::Error> {
    let mut args = json!({"workspace_id": opened.tab, "expected_base_revision": opened.base});
    args.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    opened
        .core
        .dispatch(&actor(), "remove_mesh_step", args)
        .await
}

/// The step face of a synthetic part: the face lying in the seam plane.
async fn seam_face(opened: &Opened, scale: f64, frame: Frame) -> Value {
    find_face(opened, |normal, centre| {
        let (axis, along) = match frame {
            Frame::Axis => (DVec3::Y, centre[1]),
            Frame::Skew => (turn() * DVec3::Y, unrotate(centre)[1]),
        };
        DVec3::from_array(normal).dot(axis).abs() > 0.99
            && (along - 5.0 * scale).abs() < 1e-3 * scale
    })
    .await
}

#[derive(Clone, Copy)]
enum Frame {
    Axis,
    Skew,
}

/// How much of the seam plane is covered by triangles.
fn seam_area(triangles: &[[[f64; 3]; 3]], scale: f64, frame: Frame) -> f64 {
    triangles
        .iter()
        .filter(|t| {
            t.iter().all(|p| {
                let y = match frame {
                    Frame::Axis => p[1],
                    Frame::Skew => unrotate(*p)[1],
                };
                (y - 5.0 * scale).abs() < 1e-4 * scale
            })
        })
        .map(area)
        .sum()
}

async fn closes_the_rounded_step(scale: f64, overshoot: f64, frame: Frame) {
    let stl = rounded(overshoot).stl(scale);
    let opened = open(match frame {
        Frame::Axis => stl,
        Frame::Skew => rotated(&stl),
    })
    .await;
    let face = seam_face(&opened, scale, frame).await;
    let before = triangles(&opened, &opened.base).await;
    assert!(seam_area(&before, scale, frame) > 0.0);
    let staged = remove_step(&opened, json!({"face": face})).await.unwrap();
    let reading = staged["change"]["reading"].as_str().unwrap();
    assert!(reading.contains("Closed the step"), "{reading}");
    let deviation = staged["change"]["max_deviation_mm"].as_f64().unwrap();
    assert!(deviation > 0.0 && deviation < 1.0 * scale, "{deviation}");
    let revision = build_and_check(&opened, &staged).await;
    assert_eq!(folded_faces(&opened, &revision).await, 0);
    let after = triangles(&opened, &revision).await;
    assert!(
        seam_area(&after, scale, frame) <= 1e-9 * scale * scale,
        "{} mm² left at the seam",
        seam_area(&after, scale, frame)
    );
    assert!(after.iter().all(|t| area(t) > 0.0));
}

#[tokio::test]
async fn remove_mesh_step_closes_a_rounded_edge_whose_profile_changes_at_three_scales() {
    for scale in [0.1, 1.0, 10.0] {
        closes_the_rounded_step(scale, 0.0, Frame::Axis).await;
    }
}

#[tokio::test]
async fn remove_mesh_step_slides_the_lip_end_down_a_wall_it_overshoots() {
    closes_the_rounded_step(1.0, 0.4, Frame::Axis).await;
}

#[tokio::test]
async fn remove_mesh_step_closes_a_step_in_a_skew_frame() {
    closes_the_rounded_step(1.0, 0.0, Frame::Skew).await;
    closes_the_rounded_step(1.0, 0.4, Frame::Skew).await;
}

#[tokio::test]
async fn the_reading_of_a_step_face_names_the_step_and_has_no_section() {
    let opened = open(rounded(0.0).stl(1.0)).await;
    let face = seam_face(&opened, 1.0, Frame::Axis).await;
    let reply = opened
        .core
        .dispatch(
            &actor(),
            "inspect",
            json!({"workspace_id": opened.tab, "revision": opened.base, "entities": [face]}),
        )
        .await
        .unwrap();
    let entity = &reply["entities"][0];
    let reading = entity["reading"].as_str().unwrap();
    assert!(reading.contains("Step between two surfaces"), "{reading}");
    assert!(reading.contains("remove_mesh_step"), "{reading}");
    assert!(reading.contains("Spans"), "{reading}");
    assert!(entity.get("section").is_none(), "{entity}");
    assert!(entity.get("fitted_round").is_none(), "{entity}");
}

#[tokio::test]
async fn remove_mesh_step_flushes_two_parallel_flats() {
    let opened = open(flat([4.0, 5.0, 10.6]).stl(1.0)).await;
    let face = seam_face(&opened, 1.0, Frame::Axis).await;
    let staged = remove_step(&opened, json!({"face": face})).await.unwrap();
    // The 1 mm lip is the shorter side: it is raised onto the body's flat.
    let top = staged["change"]["changed_bounds_max_mm"][2]
        .as_f64()
        .unwrap();
    assert!((top - 6.0).abs() < 1e-6, "{staged}");
    let revision = build_and_check(&opened, &staged).await;
    let after = triangles(&opened, &revision).await;
    assert!(seam_area(&after, 1.0, Frame::Axis) < 1e-9);
    assert!(after.iter().all(|t| t.iter().all(|p| p[2] <= 6.0 + 1e-6)));
    assert_eq!(folded_faces(&opened, &revision).await, 0);
}

#[tokio::test]
async fn remove_mesh_step_flushes_flats_of_a_huge_step_in_a_skew_frame() {
    // A step of 20 mm: no cap on the distance.
    let mut step = flat([4.0, 5.0, 10.6]);
    step.body = vec![
        [0.0, 0.0],
        [8.0, 0.0],
        [8.0, 4.0],
        [8.0, 24.0],
        [0.0, 24.0],
        [0.0, 4.0],
    ];
    step.face = vec![
        [[0.0, 4.0], [8.0, 4.0], [8.0, 24.0]],
        [[0.0, 4.0], [8.0, 24.0], [0.0, 24.0]],
    ];
    let opened = open(rotated(&step.stl(1.0))).await;
    let face = seam_face(&opened, 1.0, Frame::Skew).await;
    let staged = remove_step(&opened, json!({"face": face})).await.unwrap();
    let revision = build_and_check(&opened, &staged).await;
    let after = triangles(&opened, &revision).await;
    assert!(seam_area(&after, 1.0, Frame::Skew) < 1e-9);
    assert_eq!(folded_faces(&opened, &revision).await, 0);
}

#[tokio::test]
async fn remove_mesh_step_asks_for_keep_when_the_sides_run_alike_then_takes_it() {
    let opened = open(flat([0.0, 5.0, 10.0]).stl(1.0)).await;
    let face = seam_face(&opened, 1.0, Frame::Axis).await;
    let error = remove_step(&opened, json!({"face": face}))
        .await
        .unwrap_err();
    assert_eq!(error.code(), "INVALID_REQUEST");
    let message = format!("{error:?}");
    assert!(message.contains("5.00 mm"), "{message}");
    assert!(message.contains("keep"), "{message}");
    // The tall side's top (z = 6) stays: the lip is raised onto it.
    let tall = find_face(&opened, |n, c| n[2] > 0.99 && (c[2] - 6.0).abs() < 1e-6).await;
    let staged = remove_step(&opened, json!({"face": face, "keep": tall}))
        .await
        .unwrap();
    assert!(
        (staged["change"]["changed_bounds_max_mm"][2]
            .as_f64()
            .unwrap()
            - 6.0)
            .abs()
            < 1e-6
    );
    let revision = build_and_check(&opened, &staged).await;
    assert!(
        triangles(&opened, &revision)
            .await
            .iter()
            .all(|t| t.iter().all(|p| p[2] <= 6.0 + 1e-6))
    );
    // The low side's top (z = 4) stays: the tall side is lowered onto it.
    let opened = open(flat([0.0, 5.0, 10.0]).stl(1.0)).await;
    let face = seam_face(&opened, 1.0, Frame::Axis).await;
    let low = find_face(&opened, |n, c| n[2] > 0.99 && (c[2] - 4.0).abs() < 1e-6).await;
    let staged = remove_step(&opened, json!({"face": face, "keep": low}))
        .await
        .unwrap();
    let revision = build_and_check(&opened, &staged).await;
    let after = triangles(&opened, &revision).await;
    assert!(after.iter().all(|t| t.iter().all(|p| p[2] <= 4.0 + 1e-6)));
    assert!(seam_area(&after, 1.0, Frame::Axis) < 1e-9);
}

#[tokio::test]
async fn remove_mesh_step_refuses_a_face_that_is_not_a_step() {
    let opened = open(flat([4.0, 5.0, 10.6]).stl(1.0)).await;
    let cap = find_face(&opened, |n, c| n[1] > 0.99 && c[1] > 10.0).await;
    let error = remove_step(&opened, json!({"face": cap}))
        .await
        .unwrap_err();
    assert_eq!(error.code(), "UNSUPPORTED_EDIT");
    assert!(format!("{error:?}").contains("is not a step"), "{error:?}");
}

#[tokio::test]
async fn other_mesh_tools_name_remove_mesh_step_for_a_step_face() {
    let opened = open(rounded(0.0).stl(1.0)).await;
    let face = seam_face(&opened, 1.0, Frame::Axis).await;
    let error = opened
        .core
        .dispatch(
            &actor(),
            "round_mesh_corner",
            json!({"workspace_id": opened.tab, "expected_base_revision": opened.base, "face": face}),
        )
        .await
        .unwrap_err();
    let message = format!("{error:?}");
    assert!(message.contains("step between two surfaces"), "{message}");
    assert!(message.contains("remove_mesh_step"), "{message}");
    let reply = opened
        .core
        .dispatch(
            &actor(),
            "inspect",
            json!({"workspace_id": opened.tab, "revision": opened.base, "entities": [face]}),
        )
        .await
        .unwrap();
    let (centre, normal) = (
        &reply["entities"][0]["center"],
        &reply["entities"][0]["normal"],
    );
    let error = opened
        .core
        .dispatch(
            &actor(),
            "stage_mesh_edit",
            json!({"workspace_id": opened.tab, "expected_base_revision": opened.base,
                   "instance_id": "model",
                   "operations": [{"kind": "continue_cylinder", "axis_point": [0.0, 0.0, 4.0],
                                   "axis_direction": [0.0, 1.0, 0.0], "radius_mm": 6.0,
                                   "region_point": centre, "region_normal": normal}]}),
        )
        .await
        .unwrap_err();
    assert!(
        format!("{error:?}").contains("remove_mesh_step"),
        "{error:?}"
    );
}

#[tokio::test]
async fn make_mesh_flush_without_a_reference_closes_a_step_face() {
    let opened = open(flat([4.0, 5.0, 10.6]).stl(1.0)).await;
    let face = seam_face(&opened, 1.0, Frame::Axis).await;
    let staged = opened
        .core
        .dispatch(
            &actor(),
            "make_mesh_flush",
            json!({"workspace_id": opened.tab, "expected_base_revision": opened.base, "face": face}),
        )
        .await
        .unwrap();
    assert_eq!(staged["operation"]["kind"], "remove_step");
    // A face that is not a step still asks for a reference.
    let cap = find_face(&opened, |n, c| n[1] > 0.99 && c[1] > 10.0).await;
    let error = opened
        .core
        .dispatch(
            &actor(),
            "make_mesh_flush",
            json!({"workspace_id": opened.tab, "expected_base_revision": opened.base, "face": cap}),
        )
        .await
        .unwrap_err();
    assert!(format!("{error:?}").contains("Say what the face should be level with"));
}

const STEP_MESH: &str = "/Users/gustavvalentinyde/Code/stringer/.cadpad/mesh-edits/3da9e1b46b6eef16dc67cfd61afb9e748237ba1afc2225bfc3f91b445c2def38.stl";

/// The real part: face:172 is a 0.025 mm² sliver at Y = 5 where a 1 mm lip of a
/// rounded edge meets the body behind it with a profile 0.04 mm off.
#[tokio::test]
async fn remove_mesh_step_closes_the_real_sliver_at_the_lip() {
    let Some(opened) = open_file(STEP_MESH).await else {
        return;
    };
    let face = json!({"revision": opened.base, "instance_id": "model", "entity_id": "face:172"});
    let reply = opened
        .core
        .dispatch(
            &actor(),
            "inspect",
            json!({"workspace_id": opened.tab, "revision": opened.base, "entities": [face]}),
        )
        .await
        .unwrap();
    let entity = &reply["entities"][0];
    let near = |value: &Value, expect: f64| (value.as_f64().unwrap() - expect).abs() < 0.01;
    assert!(near(&entity["normal"][1], -1.0), "{entity}");
    assert!(near(&entity["bounds"]["min"][1], 5.0) && near(&entity["bounds"]["max"][1], 5.0));
    assert!(near(&entity["bounds"]["min"][2], 32.13) && near(&entity["bounds"]["max"][2], 33.0));
    let reading = entity["reading"].as_str().unwrap();
    assert!(reading.contains("Step between two surfaces"), "{reading}");
    assert!(entity.get("section").is_none());
    let staged = remove_step(&opened, json!({"face": face})).await.unwrap();
    eprintln!("{}", staged["change"]["reading"]);
    let revision = build_and_check(&opened, &staged).await;
    assert_eq!(folded_faces(&opened, &revision).await, 0);
    let after = triangles(&opened, &revision).await;
    let left: f64 = after
        .iter()
        .filter(|t| {
            t.iter().all(|p| {
                (p[1] - 5.0).abs() < 1e-4
                    && (-0.01..0.52).contains(&p[0])
                    && (32.1..33.01).contains(&p[2])
            })
        })
        .map(area)
        .sum();
    assert!(left < 1e-9, "{left} mm² left at Y = 5");
}
