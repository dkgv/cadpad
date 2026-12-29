//! Placement tests on real geometry: an M8 screw, nut and washer are fitted,
//! mated, then their files are renamed, re-exported, edited and deleted.
use super::assembly::{Fixed, PlacedPartner, solutions};
use super::geometry::{FeatureSource, FileFeatureSource, PartGeometry};
use super::hint::{PoseHint, context_of};
use super::reconcile::{ChangeKind, CurrentFiles, reconcile, world_poses};
use super::signature::{Resolved, resolve};
use super::store::{current_files, load_all, reconcile_project, remove, save};
use super::types::*;
use crate::mates::measure::{PreparedMesh, min_clearance, overlap, surface_deviation};
use crate::mates::test_meshes::{cuboid, iso_nut, iso_screw, mirror_y, rotate_z, tube, washer};
use crate::mates::types::{Freedom, Mesh, Pose, Surface};
use glam::{DQuat, DVec3};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Geometry by fingerprint, counting how often it is asked for.
#[derive(Default)]
struct Lab {
    geometries: HashMap<String, Arc<PartGeometry>>,
    calls: AtomicUsize,
}

impl Lab {
    fn add(&mut self, fingerprint: &str, mesh: Mesh) -> Arc<PartGeometry> {
        let g = Arc::new(PartGeometry::fit(mesh, &Default::default()));
        self.geometries.insert(fingerprint.to_string(), g.clone());
        g
    }
}

impl FeatureSource for Lab {
    fn geometry(&self, _path: &str, fingerprint: &str) -> Option<Arc<PartGeometry>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.geometries.get(fingerprint).cloned()
    }
}

fn elsewhere() -> Pose {
    Pose::new(
        DQuat::from_euler(glam::EulerRot::XYZ, 1.1, -0.4, 2.3),
        DVec3::new(57.0, -31.5, 12.25),
    )
}

fn other_frame() -> Pose {
    Pose::new(
        DQuat::from_euler(glam::EulerRot::XYZ, -0.3, 0.8, 0.5),
        DVec3::new(-4.0, 22.0, 9.5),
    )
}

fn part(fingerprint: &str, path: &str) -> PartRef {
    PartRef {
        fingerprint: fingerprint.to_string(),
        last_path: path.to_string(),
    }
}

fn files(entries: &[(&str, &str)]) -> CurrentFiles {
    entries
        .iter()
        .map(|(p, f)| (p.to_string(), f.to_string()))
        .collect()
}

fn thread_of(g: &PartGeometry) -> usize {
    g.features
        .iter()
        .position(|f| {
            matches!(
                f.surface,
                Surface::Cylinder {
                    thread: Some(_),
                    ..
                }
            )
        })
        .expect("a thread")
}

fn bore_of(g: &PartGeometry) -> usize {
    g.features
        .iter()
        .position(|f| {
            matches!(
                f.surface,
                Surface::Cylinder {
                    side: crate::mates::types::Side::Inward,
                    ..
                }
            )
        })
        .expect("a bore")
}

/// The plane with a normal along z (sign given) and, among those, the one
/// with the largest (`highest`) or smallest z.
fn z_plane(g: &PartGeometry, up: bool, highest: bool) -> usize {
    let mut planes: Vec<(usize, f64)> = g
        .features
        .iter()
        .enumerate()
        .filter_map(|(i, f)| match f.surface {
            Surface::Plane { point, normal }
                if (normal[2] > 0.99) == up && normal[2].abs() > 0.99 =>
            {
                Some((i, point[2]))
            }
            _ => None,
        })
        .collect();
    planes.sort_by(|a, b| a.1.total_cmp(&b.1));
    if highest {
        planes.last()
    } else {
        planes.first()
    }
    .expect("a plane")
    .0
}

fn mate(kind: MateKind, m: (&PartGeometry, usize), f: (&PartGeometry, usize)) -> StoredMate {
    StoredMate {
        kind,
        moving: key_of(m.0, m.1),
        fixed: key_of(f.0, f.1),
    }
}

fn partner(of: &Placement, g: &PartGeometry, mates: Vec<StoredMate>) -> Partner {
    let _ = g;
    Partner {
        instance: of.instance.clone(),
        part_fingerprint: of.part.fingerprint.clone(),
        mates,
    }
}

enum Motion {
    Default,
    /// Along the free helix, mm.
    Advance(f64),
    /// About the free spin, radians.
    Spin(f64),
}

struct Approved {
    record: Placement,
    pose: Pose,
    /// The candidate's representative pose, before the motion.
    baseline: Pose,
}

/// What a user does in the preview: take the first candidate of the mates,
/// move it along its free motion, and approve it. Returns the record with
/// the pose hint captured from that pose. The earlier placements of `all`
/// must already be approved.
fn approve(
    all: &[Placement],
    index: usize,
    lab: &Lab,
    files: &CurrentFiles,
    motion: Motion,
) -> Approved {
    let record = &all[index];
    let Anchor::Mated { partners } = &record.anchor else {
        panic!("mated")
    };
    let poses = world_poses(all, files, lab);
    let moving = lab.geometries[&record.part.fingerprint].clone();
    let infos: Vec<(Arc<PartGeometry>, Pose)> = partners
        .iter()
        .map(|p| {
            let owner = all.iter().find(|q| q.instance == p.instance).unwrap();
            (
                lab.geometries[&owner.part.fingerprint].clone(),
                poses[&p.instance].clone().expect("partner pose"),
            )
        })
        .collect();
    let placed: Vec<PlacedPartner> = partners
        .iter()
        .zip(&infos)
        .map(|(p, (g, pose))| PlacedPartner {
            instance: &p.instance,
            pose: *pose,
            geometry: g,
            mates: p
                .mates
                .iter()
                .map(|m| {
                    (
                        m.kind,
                        moving.index_of(&m.moving.id).unwrap(),
                        g.index_of(&m.fixed.id).unwrap(),
                    )
                })
                .collect(),
        })
        .collect();
    let fixed = Fixed::new(&moving, &placed);
    let candidates = solutions(&moving, &fixed, &placed).expect("solutions");
    let c = &candidates[0];
    let pose = match motion {
        Motion::Default => c.pose,
        Motion::Advance(d) => {
            let (point, axis, lead) = c
                .free
                .iter()
                .find_map(|f| match f {
                    Freedom::Helix {
                        axis_point,
                        axis,
                        lead,
                        ..
                    } => Some((
                        DVec3::from_array(*axis_point),
                        DVec3::from_array(*axis).normalize(),
                        *lead,
                    )),
                    _ => None,
                })
                .expect("a helix");
            let q = DQuat::from_axis_angle(axis, std::f64::consts::TAU * d / lead);
            Pose::new(q, point - q * point + axis * d).then_after(&c.pose)
        }
        Motion::Spin(angle) => {
            let (point, axis) = c
                .free
                .iter()
                .find_map(|f| match f {
                    Freedom::Spin {
                        axis_point, axis, ..
                    } => Some((
                        DVec3::from_array(*axis_point),
                        DVec3::from_array(*axis).normalize(),
                    )),
                    _ => None,
                })
                .expect("a spin");
            let q = DQuat::from_axis_angle(axis, angle);
            Pose::new(q, point - q * point).then_after(&c.pose)
        }
    };
    let mut record = record.clone();
    record.hint = Some(PoseHint::capture(
        &moving.mesh,
        &pose,
        context_of(all, &record.instance),
        &fixed.mesh,
    ));
    record.status = Status::Ok;
    Approved {
        record,
        pose,
        baseline: c.pose,
    }
}

/// How far apart the surfaces of two posed parts are.
fn deviation(a: &Mesh, pose_a: &Pose, b: &Mesh, pose_b: &Pose) -> f64 {
    surface_deviation(
        &PreparedMesh::new(a).unwrap(),
        pose_a,
        &PreparedMesh::new(b).unwrap(),
        pose_b,
    )
}

fn pose_gap(a: &Pose, b: &Pose) -> f64 {
    let t = (a.offset() - b.offset()).length();
    let r = 1.0 - a.quat().dot(b.quat()).abs();
    t.max(r)
}

/// A ground screw with a nut threaded on it (the nut exported in another frame).
struct Scene {
    lab: Lab,
    screw: Placement,
    nut: Placement,
    /// The pose the user approved for the nut: advanced 2 mm along the
    /// helix from the candidate's representative pose.
    nut_pose: Pose,
    nut_baseline: Pose,
    screw_geometry: Arc<PartGeometry>,
    nut_geometry: Arc<PartGeometry>,
}

impl Scene {
    fn new() -> Scene {
        let mut lab = Lab::default();
        let screw_geometry = lab.add("screw", iso_screw(48, 0.0));
        let nut_geometry = lab.add("nut", iso_nut(48, 0.7).transformed(&elsewhere()));
        let screw = Placement::ground(part("screw", "screw.stl"), ChosenBy::User);
        let thread = mate(
            MateKind::Concentric,
            (&nut_geometry, thread_of(&nut_geometry)),
            (&screw_geometry, thread_of(&screw_geometry)),
        );
        let nut = Placement::mated(
            part("nut", "nut.stl"),
            vec![partner(&screw, &screw_geometry, vec![thread])],
            ChosenBy::User,
        );
        let all = vec![screw.clone(), nut];
        let approved = approve(
            &all,
            1,
            &lab,
            &files(&[("screw.stl", "screw"), ("nut.stl", "nut")]),
            Motion::Advance(2.0),
        );
        lab.calls.store(0, Ordering::SeqCst);
        Scene {
            lab,
            screw,
            nut: approved.record,
            nut_pose: approved.pose,
            nut_baseline: approved.baseline,
            screw_geometry,
            nut_geometry,
        }
    }

    fn placements(&self) -> Vec<Placement> {
        vec![self.screw.clone(), self.nut.clone()]
    }

    fn files(&self) -> CurrentFiles {
        files(&[("screw.stl", "screw"), ("nut.stl", "nut")])
    }
}

fn assert_no_overlap(moving: &Mesh, pose: &Pose, fixed: &Mesh) {
    let a = PreparedMesh::new(moving).expect("closed");
    let b = PreparedMesh::new(fixed).expect("closed");
    let o = overlap(&a, pose, &b, &Pose::IDENTITY).expect("overlap");
    assert!(!o.overlaps() || o.depth < 0.01, "overlap {o:?}");
}

fn status_reason(p: &Placement) -> &str {
    match &p.status {
        Status::NeedsReview { reason } | Status::Dormant { reason } => reason,
        Status::Ok => "",
    }
}

#[test]
fn an_unchanged_project_reconciles_to_nothing() {
    let scene = Scene::new();
    let before = scene.placements();
    let out = reconcile(&before, &scene.files(), &scene.lab);
    assert_eq!(out.placements, before);
    assert!(out.changes.is_empty(), "{:?}", out.changes);
    // Nothing needed solving, so nothing was loaded.
    assert_eq!(scene.lab.calls.load(Ordering::SeqCst), 0);
    // But the pose is available on request, and the nut sits on the screw.
    let poses = world_poses(&before, &scene.files(), &scene.lab);
    let nut_pose = poses[&scene.nut.instance].clone().expect("nut pose");
    assert_no_overlap(
        &scene.nut_geometry.mesh,
        &nut_pose,
        &scene.screw_geometry.mesh,
    );
}

#[test]
fn rename_updates_only_the_path_and_loads_nothing() {
    let scene = Scene::new();
    let before = scene.placements();
    let moved = files(&[("hardware/screw.stl", "screw"), ("nut.stl", "nut")]);
    let out = reconcile(&before, &moved, &scene.lab);
    let mut expected = before.clone();
    expected[0].part.last_path = "hardware/screw.stl".to_string();
    assert_eq!(out.placements, expected);
    assert!(out.placements.iter().all(|p| p.status.is_ok()));
    assert_eq!(out.changes.len(), 1);
    assert_eq!(out.changes[0].kind, ChangeKind::PathUpdated);
    assert_eq!(
        scene.lab.calls.load(Ordering::SeqCst),
        0,
        "no refit for a rename"
    );
    // Ids never change.
    assert_eq!(out.placements[0].id, before[0].id);
    assert_eq!(out.placements[0].instance, before[0].instance);
}

#[test]
fn a_re_export_with_another_tessellation_and_frame_is_remapped_by_signature() {
    let mut scene = Scene::new();
    let before = scene.placements();
    // Same nut: 72 facets instead of 48, in a different frame.
    let new_geometry = scene
        .lab
        .add("nut2", iso_nut(72, 0.7).transformed(&other_frame()));
    let out = reconcile(
        &before,
        &files(&[("screw.stl", "screw"), ("nut.stl", "nut2")]),
        &scene.lab,
    );
    let nut = &out.placements[1];
    assert_eq!(nut.status, Status::Ok, "{:?}", nut.status);
    assert_eq!(nut.part.fingerprint, "nut2");
    assert!(out.changes.iter().any(|c| c.kind == ChangeKind::Refitted));
    // The stored key now points at the thread of the NEW fit.
    let Anchor::Mated { partners } = &nut.anchor else {
        panic!("mated")
    };
    assert_eq!(
        partners[0].mates[0].moving.id,
        new_geometry.features[thread_of(&new_geometry)].id
    );
    // The pose was re-solved: the new nut sits on the screw, without overlap
    // and with its axis on the screw's.
    let pose = out.poses[&nut.instance];
    assert_no_overlap(&new_geometry.mesh, &pose, &scene.screw_geometry.mesh);
    let Surface::Cylinder {
        axis_point, axis, ..
    } = new_geometry.features[thread_of(&new_geometry)].surface
    else {
        panic!("cylinder")
    };
    let axis = pose.apply_vector(DVec3::from_array(axis));
    assert!(axis.cross(DVec3::Z).length() < 0.01, "axis {axis}");
    let p = pose.apply(DVec3::from_array(axis_point));
    assert!(DVec3::new(p.x, p.y, 0.0).length() < 0.05, "off axis {p}");
    let clearance = min_clearance(
        &PreparedMesh::new(&new_geometry.mesh).unwrap(),
        &pose,
        &PreparedMesh::new(&scene.screw_geometry.mesh).unwrap(),
        &Pose::IDENTITY,
    )
    .unwrap();
    assert!(
        clearance.distance < 0.2,
        "floats {} mm off",
        clearance.distance
    );
    // Idempotent.
    let again = reconcile(
        &out.placements,
        &files(&[("screw.stl", "screw"), ("nut.stl", "nut2")]),
        &scene.lab,
    );
    assert_eq!(again.placements, out.placements);
    assert!(again.changes.is_empty(), "{:?}", again.changes);
}

#[test]
fn a_re_export_of_the_ground_part_in_the_same_frame_carries_its_dependents() {
    let mut scene = Scene::new();
    let before = scene.placements();
    // The screw with 60 facets instead of 48, still at the same place.
    let new_screw = scene.lab.add("screw2", iso_screw(60, 0.0));
    let out = reconcile(
        &before,
        &files(&[("screw.stl", "screw2"), ("nut.stl", "nut")]),
        &scene.lab,
    );
    assert!(
        out.placements.iter().all(|p| p.status.is_ok()),
        "{:?}",
        out.placements
    );
    assert_eq!(out.placements[0].part.fingerprint, "screw2");
    // The nut's stored view of the screw moved on to the new fingerprint,
    // and the nut is where the user put it.
    let Anchor::Mated { partners } = &out.placements[1].anchor else {
        panic!("mated")
    };
    assert_eq!(partners[0].part_fingerprint, "screw2");
    let pose = out.poses[&scene.nut.instance];
    let gap = deviation(
        &scene.nut_geometry.mesh,
        &scene.nut_pose,
        &scene.nut_geometry.mesh,
        &pose,
    );
    assert!(gap < 0.1, "nut moved {gap} mm");
    assert_no_overlap(&scene.nut_geometry.mesh, &pose, &new_screw.mesh);
}

#[test]
fn a_ground_part_re_exported_in_another_frame_cannot_resolve_the_nuts_alternatives() {
    // The approved placement lives in the old world; the screw turned about
    // its own axis changes that world, so the hint is not used, and a nut
    // threaded on either way round is not provably the same placement.
    let mut scene = Scene::new();
    let before = scene.placements();
    scene.lab.add("screw2", rotate_z(&iso_screw(48, 0.0), 0.9));
    let out = reconcile(
        &before,
        &files(&[("screw.stl", "screw2"), ("nut.stl", "nut")]),
        &scene.lab,
    );
    assert_eq!(out.placements[0].status, Status::Ok);
    let reason = status_reason(&out.placements[1]);
    assert!(
        matches!(out.placements[1].status, Status::NeedsReview { .. }),
        "{reason}"
    );
    assert!(
        reason.contains("moved") || reason.contains("differently"),
        "{reason}"
    );
    assert_eq!(out.placements[1].anchor, scene.nut.anchor);
}

#[test]
fn stale_feature_ids_are_repaired_by_signature() {
    let scene = Scene::new();
    let mut nut = scene.nut.clone();
    let Anchor::Mated { partners } = &mut nut.anchor else {
        panic!("mated")
    };
    partners[0].mates[0].moving.id = "cylinder_99".to_string();
    partners[0].mates[0].fixed.id = "cylinder_77".to_string();
    nut.status = Status::NeedsReview {
        reason: "pending".to_string(),
    };
    let out = reconcile(&[scene.screw.clone(), nut], &scene.files(), &scene.lab);
    assert_eq!(out.placements[1].status, Status::Ok);
    assert_eq!(out.placements[1].anchor, scene.nut.anchor);
}

#[test]
fn an_edit_that_breaks_the_mate_needs_review_and_keeps_the_users_mates() {
    let mut scene = Scene::new();
    let before = scene.placements();
    // The nut re-exported without its thread: a plain bore.
    scene.lab.add("plain", tube(48, 3.4, 6.5, 6.8));
    let broken = files(&[("screw.stl", "screw"), ("nut.stl", "plain")]);
    let out = reconcile(&before, &broken, &scene.lab);
    let nut = &out.placements[1];
    let Status::NeedsReview { reason } = &nut.status else {
        panic!("{:?}", nut.status)
    };
    assert!(reason.contains("no feature matches"), "{reason}");
    assert!(reason.contains("threaded"), "{reason}");
    // The record is as the user chose it, fingerprint included.
    assert_eq!(nut.anchor, scene.nut.anchor);
    assert_eq!(nut.part, scene.nut.part);
    assert!(
        out.changes
            .iter()
            .any(|c| c.kind == ChangeKind::NeedsReview)
    );
    // Idempotent: same reason, no further change.
    let again = reconcile(&out.placements, &broken, &scene.lab);
    assert_eq!(again.placements, out.placements);
    assert!(again.changes.is_empty());
    // Putting the old file back recovers it without anyone's help.
    let back = reconcile(&out.placements, &scene.files(), &scene.lab);
    assert_eq!(back.placements, before);
    assert_eq!(back.changes.len(), 1);
    assert_eq!(back.changes[0].kind, ChangeKind::Recovered);
}

#[test]
fn deleting_a_file_makes_the_placement_dormant_and_restoring_it_recovers() {
    let scene = Scene::new();
    let before = scene.placements();
    let gone = files(&[("screw.stl", "screw")]);
    let out = reconcile(&before, &gone, &scene.lab);
    let nut = &out.placements[1];
    assert!(
        matches!(nut.status, Status::Dormant { .. }),
        "{:?}",
        nut.status
    );
    assert_eq!(nut.anchor, scene.nut.anchor, "the record is kept");
    assert_eq!(out.placements[0].status, Status::Ok);
    assert!(out.changes.iter().any(|c| c.kind == ChangeKind::Dormant));

    // Restoring the same bytes (anywhere) brings it back.
    let restored = files(&[("screw.stl", "screw"), ("spare/nut.stl", "nut")]);
    let back = reconcile(&out.placements, &restored, &scene.lab);
    assert_eq!(back.placements[1].status, Status::Ok);
    assert_eq!(back.placements[1].part.last_path, "spare/nut.stl");
    assert_eq!(back.placements[1].anchor, scene.nut.anchor);
}

#[test]
fn deleting_the_screw_sends_the_nut_to_review() {
    let scene = Scene::new();
    let out = reconcile(
        &scene.placements(),
        &files(&[("nut.stl", "nut")]),
        &scene.lab,
    );
    assert!(matches!(out.placements[0].status, Status::Dormant { .. }));
    let nut = &out.placements[1];
    assert!(
        matches!(nut.status, Status::NeedsReview { .. }),
        "{:?}",
        nut.status
    );
    let reason = status_reason(nut);
    assert!(reason.contains(&scene.screw.instance), "{reason}");
    assert!(reason.contains("dormant"), "{reason}");
    assert_eq!(nut.anchor, scene.nut.anchor);
    let again = reconcile(&out.placements, &files(&[("nut.stl", "nut")]), &scene.lab);
    assert_eq!(again.placements, out.placements);
    // And the screw coming back restores both.
    let back = reconcile(&out.placements, &scene.files(), &scene.lab);
    assert_eq!(back.placements, scene.placements());
}

/// Two identical washers in one file: its bore matches either one.
fn twin() -> Mesh {
    let one = washer(48);
    let mut mesh = one.clone();
    let base = mesh.vertices.len() as u32;
    mesh.vertices
        .extend(one.vertices.iter().map(|v| *v + DVec3::new(30.0, 0.0, 0.0)));
    mesh.triangles
        .extend(one.triangles.iter().map(|t| t.map(|i| i + base)));
    mesh
}

/// The twin plus a block beside it, on its mirror plane (x = 15): the bores
/// still look the same from the part's centroid, but turning the part to put
/// the other bore on the screw moves the block to the other side.
fn lopsided() -> Mesh {
    let mut mesh = twin();
    let block = cuboid(10.0, 10.0, 6.0);
    let base = mesh.vertices.len() as u32;
    mesh.vertices.extend(
        block
            .vertices
            .iter()
            .map(|v| *v + DVec3::new(15.0, 40.0, 0.0)),
    );
    mesh.triangles
        .extend(block.triangles.iter().map(|t| t.map(|i| i + base)));
    mesh
}

/// A screw and a two-bore part with its first bore on the shank.
fn two_bores(mesh: Mesh, with_hint: bool) -> (Lab, Vec<Placement>, Arc<PartGeometry>, Pose) {
    let mut lab = Lab::default();
    let screw_geometry = lab.add("screw", iso_screw(48, 0.0));
    let geometry = lab.add("twin", mesh);
    let screw = Placement::ground(part("screw", "screw.stl"), ChosenBy::User);
    let shank = mate(
        MateKind::Concentric,
        (&geometry, bore_of(&geometry)),
        (&screw_geometry, thread_of(&screw_geometry)),
    );
    let placed = Placement::mated(
        part("twin", "twin.stl"),
        vec![partner(&screw, &screw_geometry, vec![shank])],
        ChosenBy::User,
    );
    let mut all = vec![screw, placed];
    let approved = approve(
        &all,
        1,
        &lab,
        &files(&[("screw.stl", "screw"), ("twin.stl", "twin")]),
        Motion::Default,
    );
    if with_hint {
        all[1] = approved.record;
    }
    (lab, all, geometry, approved.pose)
}

#[test]
fn identical_bores_without_an_approved_pose_are_ambiguous_not_a_guess() {
    let (mut lab, before, _, _) = two_bores(lopsided(), false);
    // Unchanged: the stored ids still identify the bore, nothing to decide.
    let same = files(&[("screw.stl", "screw"), ("twin.stl", "twin")]);
    let out = reconcile(&before, &same, &lab);
    assert_eq!(out.placements, before);

    // Re-exported in another frame: the stored signature fits both bores,
    // and the two placements put the lopsided part in different places.
    let Anchor::Mated { partners } = &before[1].anchor else {
        panic!("mated")
    };
    let current = lab.add("twin2", lopsided().transformed(&other_frame()));
    assert!(matches!(
        resolve(&partners[0].mates[0].moving.signature, &current.signatures),
        Resolved::Ambiguous(ref hits) if hits.len() == 2
    ));
    let moved = files(&[("screw.stl", "screw"), ("twin.stl", "twin2")]);
    let out = reconcile(&before, &moved, &lab);
    let reason = status_reason(&out.placements[1]);
    assert!(matches!(
        out.placements[1].status,
        Status::NeedsReview { .. }
    ));
    assert!(reason.contains("place the part differently"), "{reason}");
    assert_eq!(out.placements[1].anchor, before[1].anchor);
}

#[test]
fn the_approved_pose_picks_the_bore_the_user_chose() {
    let (mut lab, before, geometry, approved) = two_bores(lopsided(), true);
    let current = lab.add("twin2", lopsided().transformed(&other_frame()));
    let moved = files(&[("screw.stl", "screw"), ("twin.stl", "twin2")]);
    let out = reconcile(&before, &moved, &lab);
    let placed = &out.placements[1];
    assert_eq!(placed.status, Status::Ok, "{:?}", placed.status);
    let pose = out.poses[&placed.instance];
    assert!(
        deviation(&geometry.mesh, &approved, &current.mesh, &pose) < 0.05,
        "not where the user put it"
    );
    // The other bore would have put the block somewhere else entirely.
    let block_before = geometry.mesh.vertices.last().copied().unwrap();
    let block_now = pose.apply(current.mesh.vertices.last().copied().unwrap());
    assert!((approved.apply(block_before) - block_now).length() < 0.05);
    // Unchanged, the exact pose comes back to the last digit.
    let same = files(&[("screw.stl", "screw"), ("twin.stl", "twin")]);
    let poses = world_poses(&before, &same, &lab);
    assert!(pose_gap(&poses[&before[1].instance].clone().unwrap(), &approved) < 1e-6);
}

#[test]
fn a_symmetric_part_re_exported_is_accepted_because_the_alternatives_coincide() {
    // Two identical washers in one file: either bore gives the same place.
    let (mut lab, before, geometry, approved) = two_bores(twin(), true);
    // An exact axis permutation keeps the two bores symmetric across platforms.
    let frame = Pose::new(DQuat::from_xyzw(0.5, 0.5, 0.5, 0.5), DVec3::new(-4.0, 22.0, 9.5));
    let current = lab.add("twin2", twin().transformed(&frame));
    let moved = files(&[("screw.stl", "screw"), ("twin.stl", "twin2")]);
    let out = reconcile(&before, &moved, &lab);
    let placed = &out.placements[1];
    assert_eq!(placed.status, Status::Ok, "{:?}", placed.status);
    assert!(
        out.changes
            .iter()
            .any(|c| c.kind == ChangeKind::SymmetricAlternatives
                && c.reason.contains("symmetric alternatives were equivalent")),
        "{:?}",
        out.changes
    );
    let pose = out.poses[&placed.instance];
    assert!(deviation(&geometry.mesh, &approved, &current.mesh, &pose) < 0.05);
}

/// Screw (ground), nut on it, and a washer with the given mates.
struct Stack {
    scene: Scene,
    washer_geometry: Arc<PartGeometry>,
    nut_pose: Pose,
}

impl Stack {
    fn new() -> Stack {
        let mut scene = Scene::new();
        let washer_geometry = scene.lab.add("washer", washer(48));
        let nut_pose = scene.nut_pose;
        Stack {
            scene,
            washer_geometry,
            nut_pose,
        }
    }

    /// The nut's face whose world normal points toward the screw head.
    fn nut_top(&self) -> usize {
        let g = &self.scene.nut_geometry;
        let axis = match g.features[thread_of(g)].surface {
            Surface::Cylinder { axis, .. } => DVec3::from_array(axis),
            _ => unreachable!(),
        };
        let mut faces: Vec<usize> = g
            .features
            .iter()
            .enumerate()
            .filter_map(|(i, f)| match f.surface {
                Surface::Plane { normal, .. }
                    if DVec3::from_array(normal).dot(axis).abs() > 0.99
                        && self.nut_pose.apply_vector(DVec3::from_array(normal)).z > 0.5 =>
                {
                    Some(i)
                }
                _ => None,
            })
            .collect();
        assert_eq!(faces.len(), 1);
        faces.pop().unwrap()
    }

    /// `hinted`: the washer's first candidate is approved (as a user would),
    /// without its exact pose, so the solver has to pick by the hint.
    fn washer_with(
        &self,
        screw_mates: Vec<StoredMate>,
        nut_mates: Vec<StoredMate>,
        hinted: bool,
    ) -> Placement {
        let s = &self.scene;
        let mut placed = Placement::mated(
            part("washer", "washer.stl"),
            vec![
                partner(&s.screw, &s.screw_geometry, screw_mates),
                partner(&s.nut, &s.nut_geometry, nut_mates),
            ],
            ChosenBy::User,
        );
        if hinted {
            let mut all = s.placements();
            all.push(placed);
            let mut approved = approve(&all, 2, &s.lab, &self.files(), Motion::Default).record;
            if let Some(h) = &mut approved.hint {
                h.exact = None;
            }
            placed = approved;
        }
        placed.status = Status::NeedsReview {
            reason: "new".to_string(),
        };
        placed
    }

    fn files(&self) -> CurrentFiles {
        files(&[
            ("screw.stl", "screw"),
            ("nut.stl", "nut"),
            ("washer.stl", "washer"),
        ])
    }
}

#[test]
fn a_washer_is_solved_against_two_partners_jointly() {
    let stack = Stack::new();
    let s = &stack.scene;
    let w = &stack.washer_geometry;
    let shank = mate(
        MateKind::Concentric,
        (w, bore_of(w)),
        (&s.screw_geometry, thread_of(&s.screw_geometry)),
    );
    // The washer's underside against the nut's top face.
    let on_nut = mate(
        MateKind::Coincident,
        (w, z_plane(w, false, true)),
        (&s.nut_geometry, stack.nut_top()),
    );
    let washer = stack.washer_with(vec![shank], vec![on_nut], true);
    let mut all = s.placements();
    all.push(washer);
    let out = reconcile(&all, &stack.files(), &s.lab);
    let placed = &out.placements[2];
    assert_eq!(placed.status, Status::Ok, "{:?}", placed.status);
    let pose = out.poses[&placed.instance];
    // Round the shank, resting on the nut, clear of everything.
    let nut_in_world = s.nut_geometry.mesh.transformed(&stack.nut_pose);
    let screw_and_nut = {
        let mut m = s.screw_geometry.mesh.clone();
        let base = m.vertices.len() as u32;
        m.vertices.extend(nut_in_world.vertices.iter().copied());
        m.triangles
            .extend(nut_in_world.triangles.iter().map(|t| t.map(|i| i + base)));
        m
    };
    assert_no_overlap(&w.mesh, &pose, &screw_and_nut);
    let touching = min_clearance(
        &PreparedMesh::new(&w.mesh).unwrap(),
        &pose,
        &PreparedMesh::new(&nut_in_world).unwrap(),
        &Pose::IDENTITY,
    )
    .unwrap();
    assert!(
        touching.distance < 0.05,
        "washer {} mm off the nut",
        touching.distance
    );
    let centre = pose.apply(DVec3::ZERO);
    assert!(
        DVec3::new(centre.x, centre.y, 0.0).length() < 0.05,
        "off the shank: {centre}"
    );
    // The washer sits above the nut, below the head.
    assert!(centre.z > 5.0 && centre.z < 20.0, "z {}", centre.z);
}

#[test]
fn mates_that_cannot_all_hold_name_the_partners_and_the_residual() {
    let stack = Stack::new();
    let s = &stack.scene;
    let w = &stack.washer_geometry;
    let shank = mate(
        MateKind::Concentric,
        (w, bore_of(w)),
        (&s.screw_geometry, thread_of(&s.screw_geometry)),
    );
    // Against the head underside AND on the nut: the nut does not sit
    // 1.6 mm below the head, so the two partners disagree.
    let under_head = mate(
        MateKind::Coincident,
        (w, z_plane(w, true, true)),
        (&s.screw_geometry, z_plane(&s.screw_geometry, false, true)),
    );
    let on_nut = mate(
        MateKind::Coincident,
        (w, z_plane(w, false, true)),
        (&s.nut_geometry, stack.nut_top()),
    );
    let washer = stack.washer_with(vec![shank, under_head], vec![on_nut], false);
    let mut all = s.placements();
    all.push(washer.clone());
    let out = reconcile(&all, &stack.files(), &s.lab);
    let placed = &out.placements[2];
    let reason = status_reason(placed);
    assert!(
        matches!(placed.status, Status::NeedsReview { .. }),
        "{:?}",
        placed.status
    );
    assert!(reason.contains("cannot all hold"), "{reason}");
    assert!(reason.contains("off by"), "{reason}");
    assert!(
        reason.contains(&s.screw.instance) || reason.contains(&s.nut.instance),
        "{reason}"
    );
    // Nothing was chosen for the user.
    assert_eq!(placed.anchor, washer.anchor);

    // Only the head and the shank: the washer seats under the head, fine.
    let washer = stack.washer_with(
        vec![
            mate(
                MateKind::Concentric,
                (w, bore_of(w)),
                (&s.screw_geometry, thread_of(&s.screw_geometry)),
            ),
            mate(
                MateKind::Coincident,
                (w, z_plane(w, true, true)),
                (&s.screw_geometry, z_plane(&s.screw_geometry, false, true)),
            ),
        ],
        vec![],
        false,
    );
    let Anchor::Mated { partners } = &washer.anchor else {
        panic!("mated")
    };
    let mut seated = washer.clone();
    seated.anchor = Anchor::Mated {
        partners: vec![partners[0].clone()],
    };
    let mut all = s.placements();
    all.push(seated);
    let out = reconcile(&all, &stack.files(), &s.lab);
    assert_eq!(
        out.placements[2].status,
        Status::Ok,
        "{:?}",
        out.placements[2].status
    );
    let z = out.poses[&out.placements[2].instance].apply(DVec3::ZERO).z;
    assert!(z > 18.0 && z < 20.1, "washer under the head at z {z}");
}

#[test]
fn partner_cycles_are_rejected_and_reviewed() {
    let scene = Scene::new();
    let key = |p: &Placement| {
        let Anchor::Mated { partners } = &p.anchor else {
            panic!("mated")
        };
        partners[0].mates.clone()
    };
    let mut a = Placement::mated(part("nut", "nut.stl"), vec![], ChosenBy::User);
    let mut b = Placement::mated(part("nut", "nut.stl"), vec![], ChosenBy::User);
    a.anchor = Anchor::Mated {
        partners: vec![Partner {
            instance: b.instance.clone(),
            part_fingerprint: "nut".into(),
            mates: key(&scene.nut),
        }],
    };
    b.anchor = Anchor::Mated {
        partners: vec![Partner {
            instance: a.instance.clone(),
            part_fingerprint: "nut".into(),
            mates: key(&scene.nut),
        }],
    };
    let both = vec![a, b];
    let error = validate(&both).unwrap_err().to_string();
    assert!(error.contains("cycle"), "{error}");
    // Reconcile still answers: both need review.
    let out = reconcile(&both, &files(&[("nut.stl", "nut")]), &scene.lab);
    assert!(
        out.placements
            .iter()
            .all(|p| matches!(p.status, Status::NeedsReview { .. }))
    );
    // A partner that is not placed, and a part mated to itself, are errors too.
    assert!(
        validate(&both[..1])
            .unwrap_err()
            .to_string()
            .contains("not placed")
    );
    let mut selfish = both[0].clone();
    selfish.anchor = Anchor::Mated {
        partners: vec![Partner {
            instance: selfish.instance.clone(),
            part_fingerprint: "nut".into(),
            mates: key(&scene.nut),
        }],
    };
    assert!(validate(&[selfish]).is_err());
}

fn stl(mesh: &Mesh) -> Vec<u8> {
    let mut bytes = vec![0u8; 80];
    bytes.extend((mesh.triangles.len() as u32).to_le_bytes());
    for t in 0..mesh.triangles.len() {
        bytes.extend([0u8; 12]);
        for corner in mesh.corners(t) {
            for c in corner.to_array() {
                bytes.extend((c as f32).to_le_bytes());
            }
        }
        bytes.extend([0u8; 2]);
    }
    bytes
}

#[test]
fn files_round_trip_keep_their_names_and_survive_a_rename_on_disk() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir_all(root.join(".cadpad")).unwrap();
    std::fs::write(root.join("screw.stl"), stl(&iso_screw(48, 0.0))).unwrap();
    std::fs::write(root.join("nut.stl"), stl(&iso_nut(48, 0.7))).unwrap();
    let source = FileFeatureSource::new(root);
    let files = current_files(root).unwrap();
    assert_eq!(files.len(), 2);
    let (sf, nf) = (files["screw.stl"].clone(), files["nut.stl"].clone());
    let sg = source.geometry("screw.stl", &sf).expect("screw geometry");
    let ng = source.geometry("nut.stl", &nf).expect("nut geometry");

    let screw = Placement::ground(part(&sf, "screw.stl"), ChosenBy::User);
    let thread = mate(
        MateKind::Concentric,
        (&ng, thread_of(&ng)),
        (&sg, thread_of(&sg)),
    );
    let nut = Placement::mated(
        part(&nf, "nut.stl"),
        vec![partner(&screw, &sg, vec![thread])],
        ChosenBy::Engine,
    );
    // Dependents cannot be saved before their partner.
    assert!(save(root, &nut).is_err());
    assert!(save(root, &screw).unwrap());
    assert!(save(root, &nut).unwrap());
    assert!(!save(root, &nut).unwrap(), "same content is not rewritten");
    let loaded = load_all(root).unwrap();
    assert_eq!(loaded.len(), 2);
    assert!(loaded.contains(&screw) && loaded.contains(&nut));
    let names = |dir: &std::path::Path| {
        let mut n: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        n.sort();
        n
    };
    let folder = root.join(".cadpad/placements");
    let names_before = names(&folder);
    assert_eq!(names_before.len(), 2);
    assert!(
        names_before
            .iter()
            .all(|n| n.starts_with("pl_") && n.ends_with(".json"))
    );
    // A record left in the project folder is taken back into .cadpad.
    let stranded = root.join("placements");
    std::fs::create_dir_all(&stranded).unwrap();
    std::fs::rename(
        folder.join(&names_before[0]),
        stranded.join(&names_before[0]),
    )
    .unwrap();
    assert_eq!(load_all(root).unwrap().len(), 2);
    assert!(folder.join(&names_before[0]).is_file());
    assert!(!stranded.exists());

    // Nothing changed on disk: nothing rewritten.
    let out = reconcile_project(root, &source).unwrap();
    assert!(out.changes.is_empty(), "{:?}", out.changes);

    // Rename the nut on disk.
    std::fs::create_dir_all(root.join("parts")).unwrap();
    std::fs::rename(root.join("nut.stl"), root.join("parts/hex nut.stl")).unwrap();
    let out = reconcile_project(root, &source).unwrap();
    assert_eq!(out.changes.len(), 1);
    assert_eq!(out.changes[0].kind, ChangeKind::PathUpdated);
    let stored = load_all(root).unwrap();
    let stored_nut = stored.iter().find(|p| p.id == nut.id).unwrap();
    assert_eq!(stored_nut.part.last_path, "parts/hex nut.stl");
    assert_eq!(stored_nut.part.fingerprint, nf);
    assert_eq!(stored_nut.anchor, nut.anchor);
    assert_eq!(names(&folder), names_before, "file names never change");
    let again = reconcile_project(root, &source).unwrap();
    assert!(again.changes.is_empty());

    // The nut file edited on disk (different bytes, same place).
    std::fs::write(
        root.join("parts/hex nut.stl"),
        stl(&tube(48, 3.4, 6.5, 6.8)),
    )
    .unwrap();
    let out = reconcile_project(root, &source).unwrap();
    let stored = load_all(root).unwrap();
    assert!(matches!(
        stored.iter().find(|p| p.id == nut.id).unwrap().status,
        Status::NeedsReview { .. }
    ));
    assert!(
        out.changes
            .iter()
            .any(|c| c.kind == ChangeKind::NeedsReview)
    );

    // The dependent cannot be removed from under its partner; the leaf can.
    assert!(remove(root, &screw.id).is_err());
    remove(root, &nut.id).unwrap();
    remove(root, &screw.id).unwrap();
    assert!(load_all(root).unwrap().is_empty());
}

#[test]
fn a_cycle_is_a_validation_error_on_save() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join(".cadpad")).unwrap();
    let scene = Scene::new();
    let Anchor::Mated { partners } = &scene.nut.anchor else {
        panic!("mated")
    };
    let mates = partners[0].mates.clone();
    let ground = scene.screw.clone();
    save(dir.path(), &ground).unwrap();
    let mut a = Placement::mated(
        part("nut", "nut.stl"),
        vec![Partner {
            instance: ground.instance.clone(),
            part_fingerprint: "screw".into(),
            mates: mates.clone(),
        }],
        ChosenBy::User,
    );
    let b = Placement::mated(
        part("nut", "nut.stl"),
        vec![Partner {
            instance: a.instance.clone(),
            part_fingerprint: "nut".into(),
            mates: mates.clone(),
        }],
        ChosenBy::User,
    );
    save(dir.path(), &a).unwrap();
    save(dir.path(), &b).unwrap();
    // Re-pointing `a` at `b` closes the loop.
    a.anchor = Anchor::Mated {
        partners: vec![Partner {
            instance: b.instance.clone(),
            part_fingerprint: "nut".into(),
            mates,
        }],
    };
    let error = save(dir.path(), &a).unwrap_err().to_string();
    assert!(error.contains("cycle"), "{error}");
    // Nothing was written: `a` still points at the ground part.
    let stored = load_all(dir.path()).unwrap();
    let kept = stored.iter().find(|p| p.id == a.id).unwrap();
    assert_eq!(kept.partners()[0].instance, ground.instance);
}

#[test]
fn records_serialize_with_a_format_and_stable_shape() {
    let scene = Scene::new();
    let json = serde_json::to_value(&scene.nut).unwrap();
    assert_eq!(json["format"], "cadpad-placement-v1");
    assert_eq!(json["anchor"]["kind"], "mated");
    assert_eq!(json["status"]["state"], "ok");
    assert!(json.get("pin").is_none());
    assert!(valid_placement_id(&scene.nut.id) && valid_instance_id(&scene.nut.instance));
    let back: Placement = serde_json::from_value(json).unwrap();
    assert_eq!(back, scene.nut);
    assert_ne!(
        Placement::ground(part("a", "a.stl"), ChosenBy::User).id,
        scene.screw.id
    );
}

#[test]
fn an_approved_non_default_pose_is_reproduced_exactly_and_after_a_re_export() {
    let mut scene = Scene::new();
    let before = scene.placements();
    // The approved nut is not the candidate's representative pose.
    assert!(
        (scene.nut_pose.offset() - scene.nut_baseline.offset()).length() > 1.5,
        "advance not applied"
    );
    // Nothing changed: the same pose, to the last digit, free motion included.
    let poses = world_poses(&before, &scene.files(), &scene.lab);
    let again = poses[&scene.nut.instance].clone().unwrap();
    assert!(pose_gap(&again, &scene.nut_pose) < 1e-6, "{again:?}");
    // Even when the solver must run (the record is not trusted as Ok): the
    // hint alone, without the exact pose, chooses the same advance.
    let mut hinted = before.clone();
    if let Some(h) = &mut hinted[1].hint {
        h.exact = None;
    }
    hinted[1].status = Status::NeedsReview {
        reason: "check".to_string(),
    };
    let out = reconcile(&hinted, &scene.files(), &scene.lab);
    assert_eq!(out.placements[1].status, Status::Ok);
    let solved = out.poses[&scene.nut.instance];
    assert!(
        deviation(
            &scene.nut_geometry.mesh,
            &scene.nut_pose,
            &scene.nut_geometry.mesh,
            &solved
        ) < 0.05,
        "the hint did not reproduce the approved advance"
    );
    // Re-exported in a new frame with another tessellation: the same place.
    let new_geometry = scene
        .lab
        .add("nut2", iso_nut(72, 0.7).transformed(&other_frame()));
    let out = reconcile(
        &before,
        &files(&[("screw.stl", "screw"), ("nut.stl", "nut2")]),
        &scene.lab,
    );
    let nut = &out.placements[1];
    assert_eq!(nut.status, Status::Ok, "{:?}", nut.status);
    let pose = out.poses[&nut.instance];
    let gap = deviation(
        &scene.nut_geometry.mesh,
        &scene.nut_pose,
        &new_geometry.mesh,
        &pose,
    );
    assert!(
        gap < 0.1,
        "re-exported nut is {gap} mm from the approved place"
    );
    // The hint now describes the new export.
    assert_ne!(nut.hint, scene.nut.hint);
}

#[test]
fn a_seated_washer_spun_37_degrees_keeps_its_spin_and_survives_a_re_export() {
    let mut scene = Scene::new();
    let w = scene.lab.add("washer", washer(48));
    let s = &scene;
    let shank = mate(
        MateKind::Concentric,
        (&w, bore_of(&w)),
        (&s.screw_geometry, thread_of(&s.screw_geometry)),
    );
    let under_head = mate(
        MateKind::Coincident,
        (&w, z_plane(&w, true, true)),
        (&s.screw_geometry, z_plane(&s.screw_geometry, false, true)),
    );
    let mut placed = Placement::mated(
        part("washer", "washer.stl"),
        vec![partner(
            &s.screw,
            &s.screw_geometry,
            vec![shank, under_head],
        )],
        ChosenBy::User,
    );
    placed.status = Status::NeedsReview {
        reason: "new".to_string(),
    };
    let mut all = s.placements();
    all.push(placed);
    let all_files = files(&[
        ("screw.stl", "screw"),
        ("nut.stl", "nut"),
        ("washer.stl", "washer"),
    ]);
    let approved = approve(
        &all,
        2,
        &s.lab,
        &all_files,
        Motion::Spin(37.0_f64.to_radians()),
    );
    assert!(
        approved.pose.quat().dot(approved.baseline.quat()).abs() < 0.99999,
        "spin not applied"
    );
    all[2] = approved.record.clone();

    let out = reconcile(&all, &all_files, &s.lab);
    assert_eq!(out.placements, all);
    let poses = world_poses(&all, &all_files, &s.lab);
    let pose = poses[&all[2].instance].clone().unwrap();
    assert!(
        pose_gap(&pose, &approved.pose) < 1e-6,
        "spin lost: {pose:?}"
    );

    // Re-exported in a new frame with more facets: still seated, no review.
    let mut lab = Lab::default();
    lab.geometries = s.lab.geometries.clone();
    let new_washer = lab.add("washer2", washer(72).transformed(&other_frame()));
    let moved = files(&[
        ("screw.stl", "screw"),
        ("nut.stl", "nut"),
        ("washer.stl", "washer2"),
    ]);
    let out = reconcile(&all, &moved, &lab);
    let washer_now = &out.placements[2];
    assert_eq!(washer_now.status, Status::Ok, "{:?}", washer_now.status);
    assert!(
        out.changes
            .iter()
            .any(|c| c.kind == ChangeKind::SymmetricAlternatives)
    );
    let pose = out.poses[&washer_now.instance];
    assert!(deviation(&w.mesh, &approved.pose, &new_washer.mesh, &pose) < 0.1);
    assert_no_overlap(&new_washer.mesh, &pose, &s.screw_geometry.mesh);
}

#[test]
fn a_mirrored_re_export_of_the_nut_still_goes_to_review() {
    let mut scene = Scene::new();
    scene.lab.add(
        "mirrored",
        mirror_y(&iso_nut(48, 0.7)).transformed(&elsewhere()),
    );
    let out = reconcile(
        &scene.placements(),
        &files(&[("screw.stl", "screw"), ("nut.stl", "mirrored")]),
        &scene.lab,
    );
    let reason = status_reason(&out.placements[1]);
    assert!(matches!(
        out.placements[1].status,
        Status::NeedsReview { .. }
    ));
    assert!(reason.contains("no feature matches"), "{reason}");
    assert_eq!(out.placements[1].part, scene.nut.part);
}

#[test]
fn solving_cost_and_alternatives_of_the_nut_and_the_washer() {
    use std::time::Instant;
    let mut scene = Scene::new();
    scene
        .lab
        .add("nut2", iso_nut(72, 0.7).transformed(&other_frame()));
    let t = Instant::now();
    let out = reconcile(
        &scene.placements(),
        &files(&[("screw.stl", "screw"), ("nut.stl", "nut2")]),
        &scene.lab,
    );
    eprintln!(
        "COST nut re-export reconcile: {:?} ({:?})",
        t.elapsed(),
        out.placements[1].status
    );
    let Anchor::Mated { partners } = &scene.nut.anchor else {
        panic!("mated")
    };
    let nut = scene.lab.geometries["nut"].clone();
    let screw = scene.screw_geometry.clone();
    let placed = vec![PlacedPartner {
        instance: &scene.screw.instance,
        pose: Pose::IDENTITY,
        geometry: &screw,
        mates: partners[0]
            .mates
            .iter()
            .map(|m| {
                (
                    m.kind,
                    nut.index_of(&m.moving.id).unwrap(),
                    screw.index_of(&m.fixed.id).unwrap(),
                )
            })
            .collect(),
    }];
    let fixed = Fixed::new(&nut, &placed);
    let t = Instant::now();
    let found = solutions(&nut, &fixed, &placed).unwrap();
    eprintln!("COST nut solutions: {} in {:?}", found.len(), t.elapsed());

    let w = scene.lab.add("washer", washer(48));
    let shank = mate(
        MateKind::Concentric,
        (&w, bore_of(&w)),
        (&screw, thread_of(&screw)),
    );
    let under_head = mate(
        MateKind::Coincident,
        (&w, z_plane(&w, true, true)),
        (&screw, z_plane(&screw, false, true)),
    );
    let mates = [shank, under_head];
    let placed = vec![PlacedPartner {
        instance: &scene.screw.instance,
        pose: Pose::IDENTITY,
        geometry: &screw,
        mates: mates
            .iter()
            .map(|m| {
                (
                    m.kind,
                    w.index_of(&m.moving.id).unwrap(),
                    screw.index_of(&m.fixed.id).unwrap(),
                )
            })
            .collect(),
    }];
    let fixed = Fixed::new(&w, &placed);
    let t = Instant::now();
    let found = solutions(&w, &fixed, &placed).unwrap();
    eprintln!(
        "COST washer solutions: {} in {:?}",
        found.len(),
        t.elapsed()
    );
}
