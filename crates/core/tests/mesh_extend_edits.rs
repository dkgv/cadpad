//! extend_mesh_face: a face carried out to an edge or another face, with the
//! round, chamfer or ledge in between replaced by a sharp corner, and
//! make_mesh_flush closing a riser that collapses when a pad is lowered.
use crate::mesh_selection_edits::{
    Opened, actor, build_and_check, extruded_stl, find_edge, find_face, folded_faces, open,
    rotated, unrotated,
};
use crate::mesh_step_edits::triangles;
use glam::DVec3;
use serde_json::{Value, json};

type P2 = [f64; 2];

fn scaled(profile: &[P2], k: f64) -> Vec<P2> {
    profile.iter().map(|p| [p[0] * k, p[1] * k]).collect()
}

/// A deck at z = 5.0 for x < 10, a lip 0.1 above it (a 0.1 mm riser at x = 10)
/// out to x = 18, a 1 mm convex round (three chords) down to a 0.2 mm ledge at
/// z = 4.1, and a vertical side wall at x = 19.2. Swept along y over 0..10.
/// The first point sees every other corner.
fn lip() -> Vec<P2> {
    vec![
        [0.0, 0.0],
        [19.2, 0.0],
        [19.2, 4.1],
        [19.0, 4.1],
        [18.866, 4.6],
        [18.5, 4.966],
        [18.0, 5.1],
        [10.0, 5.1],
        [10.0, 5.0],
        [0.0, 5.0],
    ]
}

#[derive(Clone, Copy)]
enum Frame {
    Axis,
    Skew,
}

impl Frame {
    fn stl(self, profile: &[P2], k: f64) -> String {
        let stl = extruded_stl(&scaled(profile, k), 0.0, 10.0 * k);
        match self {
            Frame::Axis => stl,
            Frame::Skew => rotated(&stl),
        }
    }

    /// A point of the opened mesh in the profile's own frame.
    fn local(self, point: [f64; 3]) -> [f64; 3] {
        match self {
            Frame::Axis => point,
            Frame::Skew => unrotated(point),
        }
    }
}

fn near(a: f64, b: f64, k: f64) -> bool {
    (a - b).abs() < 1e-3 * k
}

/// The face whose normal is along `axis` (+1 / -1 on x, y or z) and whose
/// center is within a millimetre-scaled box of (x, z).
async fn face_at(
    opened: &Opened,
    frame: Frame,
    k: f64,
    axis: usize,
    sign: f64,
    x: f64,
    z: f64,
) -> Value {
    find_face(opened, |normal, center| {
        let local_normal = match frame {
            Frame::Axis => DVec3::from_array(normal),
            Frame::Skew => {
                let tip = unrotated([
                    center[0] + normal[0],
                    center[1] + normal[1],
                    center[2] + normal[2],
                ]);
                let root = unrotated(center);
                DVec3::from_array(tip) - DVec3::from_array(root)
            }
        };
        let c = frame.local(center);
        local_normal[axis] * sign > 0.99 && near(c[0], x * k, k) && near(c[2], z * k, k)
    })
    .await
}

async fn edge_at(opened: &Opened, frame: Frame, k: f64, x: f64, z: f64) -> Value {
    find_edge(opened, |a, b| {
        let (a, b) = (frame.local(a), frame.local(b));
        near(a[0], x * k, k)
            && near(b[0], x * k, k)
            && near(a[2], z * k, k)
            && near(b[2], z * k, k)
            && (a[1] - b[1]).abs() > 0.5 * k
    })
    .await
}

async fn extend(opened: &Opened, extra: Value) -> Result<Value, cadpad_core::Error> {
    let mut args = json!({"workspace_id": opened.tab, "expected_base_revision": opened.base});
    for (key, value) in extra.as_object().unwrap() {
        args[key] = value.clone();
    }
    opened
        .core
        .dispatch(&actor(), "extend_mesh_face", args)
        .await
}

/// The mesh of a revision in the profile's frame.
async fn mesh_of(opened: &Opened, revision: &str, frame: Frame) -> Vec<[[f64; 3]; 3]> {
    triangles(opened, revision)
        .await
        .into_iter()
        .map(|t| t.map(|p| frame.local(p)))
        .collect()
}

/// The result is a plain box of `size` (in profile units times `k`): its
/// bounds are the box's, every triangle faces along an axis, none is empty.
fn assert_box(mesh: &[[[f64; 3]; 3]], k: f64, size: [f64; 3]) {
    let tol = 2e-4 * k + 1e-5;
    let mut low = DVec3::splat(f64::MAX);
    let mut high = DVec3::splat(f64::MIN);
    for triangle in mesh {
        let [a, b, c] = triangle.map(DVec3::from_array);
        for p in [a, b, c] {
            low = low.min(p);
            high = high.max(p);
        }
        let cross = (b - a).cross(c - a);
        assert!(
            cross.length() > 1e-12 * k * k,
            "an empty triangle {triangle:?}"
        );
        let normal = cross.normalize();
        assert!(
            normal.abs().max_element() > 0.9999,
            "a face that is not along an axis: {normal:?} at {triangle:?}"
        );
    }
    for axis in 0..3 {
        assert!(low[axis].abs() < tol, "low {low:?}");
        assert!((high[axis] - size[axis] * k).abs() < tol, "high {high:?}");
    }
}

async fn carries_the_lip_to_the_ledge(k: f64, frame: Frame, by_edge: bool) {
    let opened = open(frame.stl(&lip(), k)).await;
    let lip_top = face_at(&opened, frame, k, 2, 1.0, 14.0, 5.1).await;
    let deck = face_at(&opened, frame, k, 2, 1.0, 5.0, 5.0).await;
    let stop = if by_edge {
        json!({"to_edge": edge_at(&opened, frame, k, 19.2, 4.1).await})
    } else {
        json!({"to_face": face_at(&opened, frame, k, 2, 1.0, 19.1, 4.1).await})
    };
    let mut args = json!({"face": lip_top, "level_with": deck});
    args.as_object_mut()
        .unwrap()
        .extend(stop.as_object().unwrap().clone());
    let staged = extend(&opened, args).await.unwrap();
    assert_eq!(staged["operation"]["kind"], "extend_face");
    let reading = staged["change"]["reading"].as_str().unwrap();
    assert!(reading.contains("Extended the face"), "{reading}");
    let revision = build_and_check(&opened, &staged).await;
    assert_eq!(folded_faces(&opened, &revision).await, 0);
    // Flat at the deck's height all the way to the wall: a plain box.
    let mesh = mesh_of(&opened, &revision, frame).await;
    assert_box(&mesh, k, [19.2, 10.0, 5.0]);
}

#[tokio::test]
async fn extend_mesh_face_carries_a_lip_at_the_deck_height_to_the_ledge_at_scale_one_tenth() {
    carries_the_lip_to_the_ledge(0.1, Frame::Axis, false).await;
}

#[tokio::test]
async fn extend_mesh_face_carries_a_lip_at_the_deck_height_to_the_ledge_at_scale_one() {
    carries_the_lip_to_the_ledge(1.0, Frame::Axis, false).await;
}

#[tokio::test]
async fn extend_mesh_face_carries_a_lip_at_the_deck_height_to_the_ledge_at_scale_ten() {
    carries_the_lip_to_the_ledge(10.0, Frame::Axis, false).await;
}

#[tokio::test]
async fn extend_mesh_face_carries_a_lip_to_the_ledge_in_a_skew_frame() {
    carries_the_lip_to_the_ledge(1.0, Frame::Skew, false).await;
}

#[tokio::test]
async fn extend_mesh_face_carries_a_lip_to_the_ledge_edge_picked_as_an_edge() {
    carries_the_lip_to_the_ledge(1.0, Frame::Axis, true).await;
}

/// A top face at z = 8 that ends in a 2 mm chamfer above a vertical wall.
fn chamfered() -> Vec<P2> {
    vec![
        [20.0, 0.0],
        [20.0, 6.0],
        [18.0, 8.0],
        [0.0, 8.0],
        [0.0, 0.0],
    ]
}

#[tokio::test]
async fn extend_mesh_face_replaces_a_chamfer_with_a_sharp_corner_against_a_wall_face() {
    for k in [1.0, 0.25, 8.0] {
        let opened = open(Frame::Axis.stl(&chamfered(), k)).await;
        let top = face_at(&opened, Frame::Axis, k, 2, 1.0, 9.0, 8.0).await;
        let wall = face_at(&opened, Frame::Axis, k, 0, 1.0, 20.0, 3.0).await;
        let staged = extend(&opened, json!({"face": top, "to_face": wall}))
            .await
            .unwrap();
        let reading = staged["change"]["reading"].as_str().unwrap();
        assert!(reading.contains("Added about"), "{reading}");
        let revision = build_and_check(&opened, &staged).await;
        assert_eq!(folded_faces(&opened, &revision).await, 0);
        assert_box(
            &mesh_of(&opened, &revision, Frame::Axis).await,
            k,
            [20.0, 10.0, 8.0],
        );
    }
}

#[tokio::test]
async fn extend_mesh_face_replaces_a_chamfer_with_a_sharp_corner_against_a_wall_edge_in_a_skew_frame()
 {
    let opened = open(Frame::Skew.stl(&chamfered(), 1.0)).await;
    let top = face_at(&opened, Frame::Skew, 1.0, 2, 1.0, 9.0, 8.0).await;
    let edge = edge_at(&opened, Frame::Skew, 1.0, 20.0, 6.0).await;
    let staged = extend(&opened, json!({"face": top, "to_edge": edge}))
        .await
        .unwrap();
    let revision = build_and_check(&opened, &staged).await;
    assert_eq!(folded_faces(&opened, &revision).await, 0);
    assert_box(
        &mesh_of(&opened, &revision, Frame::Skew).await,
        1.0,
        [20.0, 10.0, 8.0],
    );
}

/// A floor at z = 2 that rises through a 45 degree fillet into a wall at
/// x = 16: a concave corner. The first point sees every other corner.
fn filleted() -> Vec<P2> {
    vec![
        [20.0, 0.0],
        [20.0, 10.0],
        [16.0, 10.0],
        [16.0, 4.0],
        [14.0, 2.0],
        [0.0, 2.0],
        [0.0, 0.0],
    ]
}

#[tokio::test]
async fn extend_mesh_face_makes_a_concave_corner_sharp_by_removing_the_fillet_material() {
    let opened = open(Frame::Axis.stl(&filleted(), 1.0)).await;
    let floor = face_at(&opened, Frame::Axis, 1.0, 2, 1.0, 7.0, 2.0).await;
    let wall = face_at(&opened, Frame::Axis, 1.0, 0, -1.0, 16.0, 7.0).await;
    let staged = extend(&opened, json!({"face": floor, "to_face": wall}))
        .await
        .unwrap();
    let reading = staged["change"]["reading"].as_str().unwrap();
    assert!(reading.contains("Removed about"), "{reading}");
    let revision = build_and_check(&opened, &staged).await;
    assert_eq!(folded_faces(&opened, &revision).await, 0);
    let mesh = mesh_of(&opened, &revision, Frame::Axis).await;
    // The fillet is gone: the profile now has a 2 mm floor at x < 16 and the
    // full 10 mm wall above it; nothing is left at the fillet's old corner.
    assert!(mesh.iter().all(|t| {
        let [a, b, c] = t.map(DVec3::from_array);
        (b - a).cross(c - a).normalize().abs().max_element() > 0.9999
    }));
    let top = mesh.iter().flatten().map(|p| p[2]).fold(f64::MIN, f64::max);
    assert!((top - 10.0).abs() < 1e-3);
    assert!(
        !mesh
            .iter()
            .flatten()
            .any(|p| (p[0] - 16.0).abs() < 1e-3 && (p[2] - 4.0).abs() < 1e-3),
        "the wall's old foot is left"
    );
}

#[tokio::test]
async fn extend_mesh_face_refuses_a_stop_whose_wall_is_parallel_with_the_measured_reason() {
    // A flat top, then two faces tilted 1.5 degrees either way: the face
    // beyond the stop is parallel to the face, so no corner exists.
    let rise = 10.0 * 1.5f64.to_radians().tan();
    let profile = vec![
        [30.0, 0.0],
        [30.0, 5.0],
        [20.0, 5.0 + rise],
        [10.0, 5.0],
        [0.0, 5.0],
        [0.0, 0.0],
    ];
    let opened = open(Frame::Axis.stl(&profile, 1.0)).await;
    let top = face_at(&opened, Frame::Axis, 1.0, 2, 1.0, 5.0, 5.0).await;
    let slope = find_face(&opened, |normal, center| {
        normal[2] > 0.999 && normal[0] < -0.01 && (center[0] - 15.0).abs() < 1e-3
    })
    .await;
    let error = extend(&opened, json!({"face": top, "to_face": slope}))
        .await
        .unwrap_err();
    assert_eq!(error.code(), "UNSUPPORTED_EDIT");
    let message = format!("{error:?}");
    assert!(message.contains("parallel"), "{message}");
}

#[tokio::test]
async fn extend_mesh_face_needs_exactly_one_stop() {
    let opened = open(Frame::Axis.stl(&chamfered(), 1.0)).await;
    let top = face_at(&opened, Frame::Axis, 1.0, 2, 1.0, 9.0, 8.0).await;
    let wall = face_at(&opened, Frame::Axis, 1.0, 0, 1.0, 20.0, 3.0).await;
    let edge = edge_at(&opened, Frame::Axis, 1.0, 20.0, 6.0).await;
    for args in [
        json!({"face": top}),
        json!({"face": top, "to_face": wall, "to_edge": edge}),
    ] {
        let error = extend(&opened, args).await.unwrap_err();
        assert_eq!(error.code(), "INVALID_REQUEST");
    }
}

/// Lowering the lip onto the deck closes the 0.1 mm riser between them to zero
/// height: the riser is merged away rather than refused.
#[tokio::test]
async fn make_mesh_flush_lowers_a_lip_onto_a_deck_across_a_riser_that_closes() {
    for (k, frame) in [(1.0, Frame::Axis), (0.5, Frame::Axis), (1.0, Frame::Skew)] {
        let opened = open(frame.stl(&lip(), k)).await;
        let lip_top = face_at(&opened, frame, k, 2, 1.0, 14.0, 5.1).await;
        let deck = face_at(&opened, frame, k, 2, 1.0, 5.0, 5.0).await;
        let staged = opened
            .core
            .dispatch(
                &actor(),
                "make_mesh_flush",
                json!({"workspace_id": opened.tab, "expected_base_revision": opened.base,
                       "face": lip_top, "reference": deck}),
            )
            .await
            .unwrap();
        let revision = build_and_check(&opened, &staged).await;
        assert_eq!(folded_faces(&opened, &revision).await, 0);
        let mesh = mesh_of(&opened, &revision, frame).await;
        // No face is left at the old riser (x = 10, facing along x).
        let left = mesh.iter().any(|t| {
            let [a, b, c] = t.map(DVec3::from_array);
            let normal = (b - a).cross(c - a).normalize_or_zero();
            normal[0].abs() > 0.99 && t.iter().all(|p| near(p[0], 10.0 * k, k))
        });
        assert!(!left, "a face is left at the old riser");
        // The lip's top is at the deck's height where it used to be 0.1 higher.
        assert!(
            mesh.iter()
                .flatten()
                .all(|p| !(p[0] > 10.5 * k && p[0] < 17.5 * k && near(p[2], 5.1 * k, k))),
            "the lip is still 0.1 high"
        );
    }
}

/// The extension step persists its picked face alias, surface signature and its
/// stop region (I04), and reads back as a native `ExtendFace` feature.
#[tokio::test]
async fn extend_mesh_face_step_persists_its_face_signature_and_stop_region() {
    use cadpad_core::mesh_ops::features::{MeshFeatureKind, RegionRole, features_of_steps};
    let opened = open(Frame::Axis.stl(&chamfered(), 1.0)).await;
    let top = face_at(&opened, Frame::Axis, 1.0, 2, 1.0, 9.0, 8.0).await;
    let wall = face_at(&opened, Frame::Axis, 1.0, 0, 1.0, 20.0, 3.0).await;
    let top_alias = top["entity_id"].as_str().unwrap().to_owned();
    let inspect = |entity: &Value| {
        let core = &opened.core;
        let tab = opened.tab.clone();
        let entity = entity.clone();
        let base = opened.base.clone();
        async move {
            let reply = core
                .dispatch(
                    &actor(),
                    "inspect",
                    json!({"workspace_id": tab, "revision": base, "entities": [entity]}),
                )
                .await
                .unwrap();
            reply["entities"][0].clone()
        }
    };
    let top_face = inspect(&top).await;
    let wall_face = inspect(&wall).await;
    let staged = extend(&opened, json!({"face": top, "to_face": wall}))
        .await
        .unwrap();
    assert_eq!(staged["operation"]["kind"], "extend_face");
    let revision = build_and_check(&opened, &staged).await;
    opened
        .core
        .save_project_folder(&opened.tab, &revision, None)
        .await
        .unwrap();

    let root = opened._temp.path().join("project");
    let manifest: Value = serde_json::from_slice(
        &std::fs::read(root.join(".cadpad/project.json")).unwrap(),
    )
    .unwrap();
    let record = manifest["mesh_edits"]
        .as_object()
        .unwrap()
        .values()
        .next()
        .unwrap();
    let steps = record["steps"].as_array().unwrap();
    assert_eq!(steps.len(), 1);
    let regions = steps[0]["regions"]
        .as_array()
        .expect("the extension persists its regions");
    assert_eq!(regions.len(), 2, "{regions:?}");
    assert_eq!(regions[0]["role"], "face");
    assert_eq!(regions[0]["alias"], json!(top_alias));
    let signature = &regions[0]["signature"];
    assert!(signature["normal"][2].as_f64().unwrap() > 0.99, "{signature}");
    assert!(signature["normal"][0].as_f64().unwrap().abs() < 1e-6, "{signature}");
    assert!(signature["normal"][1].as_f64().unwrap().abs() < 1e-6, "{signature}");
    assert!(signature["area_mm2"].as_f64().unwrap() > 0.0, "{signature}");
    assert_eq!(signature["center_mm"], top_face["center"]);
    assert_eq!(regions[1]["role"], "stop");
    assert_eq!(regions[1]["point_mm"], wall_face["center"]);

    let features = features_of_steps(&record["steps"]);
    assert_eq!(features.len(), 1);
    assert_eq!(features[0].kind, MeshFeatureKind::ExtendFace);
    assert_eq!(features[0].regions.len(), 2);
    assert_eq!(features[0].regions[0].role, RegionRole::Face);
    assert_eq!(features[0].regions[0].alias.as_deref(), Some(top_alias.as_str()));
    assert_eq!(features[0].regions[1].role, RegionRole::Stop);
}
