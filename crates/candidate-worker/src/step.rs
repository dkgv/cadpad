//! Deterministic AP214 Part 21 STEP writer (X2.2 & X2.3).
//!
//! Uses `cadpad_core::native::step_writer::StepModel` for canonical post-order
//! traversal, shortest round-trip reals, and deterministic AP214 headers.
//! Emits exact BRep geometry (`PLANE`, `CYLINDRICAL_SURFACE`, `CONICAL_SURFACE`,
//! `SPHERICAL_SURFACE`, `TOROIDAL_SURFACE`, `DEGENERATE_TOROIDAL_SURFACE`,
//! `B_SPLINE_SURFACE_WITH_KNOTS`, `LINE`, `CIRCLE`) for analytic primitives,
//! extrusions, revolves, profiled boxes, shells, and fillets, falling back to
//! shared-vertex tessellated solids only for arbitrary unsupported mesh shapes.
//!
//! Multi-part assemblies emit one `PRODUCT` / `PRODUCT_DEFINITION_SHAPE` per
//! unique part and `NEXT_ASSEMBLY_USAGE_OCCURRENCE` +
//! `ITEM_DEFINED_TRANSFORMATION` per occurrence, plus `STYLED_ITEM` /
//! `COLOUR_RGB` for part/occurrence colours.

use crate::brep::{BrepShape, transform_curve, transform_surface};
use crate::fillet::{CylinderRimFilletShape, FilletedShape};
use crate::geometry::{
    BoxShape, HoledBoxShape, Mat3, Pose, Shape, normalize, sub, world_triangles,
};
use crate::primitives::{ConeShape, CylinderShape, CylinderWithHoleShape, SphereShape};
use crate::profile::{ExtrudeShape, ProfileLoop, ProfileSegment, RevolveShape};
use crate::shell::{ShellBoxShape, ShellPrismFaceKind, ShellPrismShape};
use cadpad_core::native::step_assembly::{RgbColor, RigidTransform};
use cadpad_core::native::step_roundtrip::add_mm_unit_context;
use cadpad_core::native::step_writer::{EntityId, StepHeader, StepModel, StepValue};
use cadpad_kernel::geom::{CurveGeom, SurfaceGeom, edge_curve_geom, face_surface_geom};
use cadpad_kernel::topology::{Orientation, Shape as KShape, ShapeId, ShapeKind, Topology};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::f64::consts::FRAC_PI_2;

pub struct StepOccurrence<'a> {
    pub name: &'a str,
    pub occurrence_id: &'a str,
    pub parent: Option<&'a str>,
    pub shape: &'a Shape,
    pub pose: Pose,
    pub color: Option<Value>,
}

// ---------------------------------------------------------------------------
// Vector / Pose helpers
// ---------------------------------------------------------------------------

fn key(point: [f64; 3]) -> [i64; 3] {
    let scale = 1.0e7;
    [
        (point[0] * scale).round() as i64,
        (point[1] * scale).round() as i64,
        (point[2] * scale).round() as i64,
    ]
}

fn normalize_local(vector: [f64; 3]) -> [f64; 3] {
    let length = (vector[0] * vector[0] + vector[1] * vector[1] + vector[2] * vector[2]).sqrt();
    if length <= 0.0 {
        [0.0, 0.0, 1.0]
    } else {
        [vector[0] / length, vector[1] / length, vector[2] / length]
    }
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn add(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn scale(a: [f64; 3], factor: f64) -> [f64; 3] {
    [a[0] * factor, a[1] * factor, a[2] * factor]
}

fn norm(a: [f64; 3]) -> f64 {
    dot(a, a).sqrt()
}

fn pose_inverse(pose: Pose) -> Pose {
    let r = pose.rotation.0;
    let rt = Mat3([
        [r[0][0], r[1][0], r[2][0]],
        [r[0][1], r[1][1], r[2][1]],
        [r[0][2], r[1][2], r[2][2]],
    ]);
    let neg_t = rt.mul_vec([-pose.translation[0], -pose.translation[1], -pose.translation[2]]);
    Pose {
        rotation: rt,
        translation: neg_t,
    }
}

fn pose_to_rigid_transform(pose: Pose) -> RigidTransform {
    let r = pose.rotation.0;
    let t = pose.translation;
    RigidTransform {
        matrix: [
            [r[0][0], r[0][1], r[0][2], t[0]],
            [r[1][0], r[1][1], r[1][2], t[1]],
            [r[2][0], r[2][1], r[2][2], t[2]],
            [0.0, 0.0, 0.0, 1.0],
        ],
    }
}

fn parse_rgb_color(value: &Value) -> Option<RgbColor> {
    if let Some(arr) = value.as_array() {
        if arr.len() >= 3 {
            let r = arr[0].as_f64()?;
            let g = arr[1].as_f64()?;
            let b = arr[2].as_f64()?;
            if r.is_finite() && g.is_finite() && b.is_finite() {
                return Some(RgbColor::new(r, g, b));
            }
        }
    } else if let Some(obj) = value.as_object() {
        let r = obj.get("r")?.as_f64()?;
        let g = obj.get("g")?.as_f64()?;
        let b = obj.get("b")?.as_f64()?;
        if r.is_finite() && g.is_finite() && b.is_finite() {
            return Some(RgbColor::new(r, g, b));
        }
    }
    None
}

// ---------------------------------------------------------------------------
// StepModel BRep Builder
// ---------------------------------------------------------------------------

struct BrepBuilder<'a> {
    model: &'a mut StepModel,
    /// Map quantized 3D point -> (cartesian_point_id, vertex_point_id, exact_coords)
    vertices: BTreeMap<[i64; 3], (EntityId, EntityId, [f64; 3])>,
    /// Map ordered vertex key pair (low <= high) -> line EDGE_CURVE id
    line_edges: BTreeMap<([i64; 3], [i64; 3]), EntityId>,
}

impl<'a> BrepBuilder<'a> {
    fn new(model: &'a mut StepModel) -> Self {
        Self {
            model,
            vertices: BTreeMap::new(),
            line_edges: BTreeMap::new(),
        }
    }

    fn intern_vertex(&mut self, point: [f64; 3]) -> [i64; 3] {
        let vk = key(point);
        if !self.vertices.contains_key(&vk) {
            let pt = self.model.add_cartesian_point("", point);
            let vp = self.model.add_vertex_point("", pt);
            self.vertices.insert(vk, (pt, vp, point));
        }
        vk
    }

    fn vertex_id(&self, vk: [i64; 3]) -> EntityId {
        self.vertices.get(&vk).unwrap().1
    }

    fn point_id(&self, vk: [i64; 3]) -> EntityId {
        self.vertices.get(&vk).unwrap().0
    }

    fn oriented_line(&mut self, a: [i64; 3], b: [i64; 3]) -> EntityId {
        let (low, high, forward) = if a <= b { (a, b, true) } else { (b, a, false) };
        let edge_id = if let Some(&id) = self.line_edges.get(&(low, high)) {
            id
        } else {
            let (start_pt, start_vp, start_coords) = *self.vertices.get(&low).unwrap();
            let (_, end_vp, end_coords) = *self.vertices.get(&high).unwrap();
            let vec = sub(end_coords, start_coords);
            let length = norm(vec);
            let dir = self.model.add_direction("", normalize_local(vec));
            let vec_ent = self.model.add_vector("", dir, length);
            let line = self.model.add_line("", start_pt, vec_ent);
            let edge = self
                .model
                .add_edge_curve("", line, true, start_vp, end_vp);
            self.line_edges.insert((low, high), edge);
            edge
        };
        self.model.add_oriented_edge("", edge_id, forward)
    }

    fn plane_surface_at(
        &mut self,
        origin_pt: EntityId,
        normal: [f64; 3],
        reference: [f64; 3],
    ) -> EntityId {
        let axis = self.model.add_direction("", normalize_local(normal));
        let ref_dir = self.model.add_direction("", normalize_local(reference));
        let placement = self
            .model
            .add_axis2_placement_3d("", origin_pt, Some(axis), Some(ref_dir));
        self.model.add_plane("", placement)
    }

    fn plane_surface(
        &mut self,
        origin: [f64; 3],
        normal: [f64; 3],
        reference: [f64; 3],
    ) -> EntityId {
        let pt = self.model.add_cartesian_point("", origin);
        self.plane_surface_at(pt, normal, reference)
    }

    fn cylindrical_surface(
        &mut self,
        origin: [f64; 3],
        axis: [f64; 3],
        reference: [f64; 3],
        radius: f64,
    ) -> EntityId {
        let pt = self.model.add_cartesian_point("", origin);
        let axis_id = self.model.add_direction("", normalize_local(axis));
        let ref_id = self.model.add_direction("", normalize_local(reference));
        let placement = self
            .model
            .add_axis2_placement_3d("", pt, Some(axis_id), Some(ref_id));
        self.model.add_cylindrical_surface("", placement, radius)
    }

    fn conical_surface(
        &mut self,
        origin: [f64; 3],
        axis: [f64; 3],
        reference: [f64; 3],
        radius: f64,
        semi_angle: f64,
    ) -> EntityId {
        let pt = self.model.add_cartesian_point("", origin);
        let axis_id = self.model.add_direction("", normalize_local(axis));
        let ref_id = self.model.add_direction("", normalize_local(reference));
        let placement = self
            .model
            .add_axis2_placement_3d("", pt, Some(axis_id), Some(ref_id));
        self.model.add_entity(
            "CONICAL_SURFACE",
            vec![
                StepValue::String(String::new()),
                StepValue::Ref(placement),
                StepValue::Real(radius),
                StepValue::Real(semi_angle),
            ],
        )
    }

    fn spherical_surface(
        &mut self,
        center: [f64; 3],
        axis: [f64; 3],
        reference: [f64; 3],
        radius: f64,
    ) -> EntityId {
        let pt = self.model.add_cartesian_point("", center);
        let axis_id = self.model.add_direction("", normalize_local(axis));
        let ref_id = self.model.add_direction("", normalize_local(reference));
        let placement = self
            .model
            .add_axis2_placement_3d("", pt, Some(axis_id), Some(ref_id));
        self.model.add_entity(
            "SPHERICAL_SURFACE",
            vec![
                StepValue::String(String::new()),
                StepValue::Ref(placement),
                StepValue::Real(radius),
            ],
        )
    }

    fn toroidal_surface(
        &mut self,
        center: [f64; 3],
        axis: [f64; 3],
        reference: [f64; 3],
        major_radius: f64,
        minor_radius: f64,
    ) -> EntityId {
        let pt = self.model.add_cartesian_point("", center);
        let axis_id = self.model.add_direction("", normalize_local(axis));
        let ref_id = self.model.add_direction("", normalize_local(reference));
        let placement = self
            .model
            .add_axis2_placement_3d("", pt, Some(axis_id), Some(ref_id));
        if major_radius > minor_radius {
            self.model.add_entity(
                "TOROIDAL_SURFACE",
                vec![
                    StepValue::String(String::new()),
                    StepValue::Ref(placement),
                    StepValue::Real(major_radius),
                    StepValue::Real(minor_radius),
                ],
            )
        } else {
            self.model.add_entity(
                "DEGENERATE_TOROIDAL_SURFACE",
                vec![
                    StepValue::String(String::new()),
                    StepValue::Ref(placement),
                    StepValue::Real(major_radius),
                    StepValue::Real(minor_radius),
                    StepValue::Enumeration("T".to_string()),
                ],
            )
        }
    }

    /// Full circle `EDGE_CURVE` with seam vertex at `center + reference * radius`.
    fn full_circle_edge(
        &mut self,
        center: [f64; 3],
        axis: [f64; 3],
        reference: [f64; 3],
        radius: f64,
    ) -> EntityId {
        let axis_n = normalize_local(axis);
        let ref_n = normalize_local(reference);
        let pt = self.model.add_cartesian_point("", center);
        let axis_id = self.model.add_direction("", axis_n);
        let ref_id = self.model.add_direction("", ref_n);
        let placement = self
            .model
            .add_axis2_placement_3d("", pt, Some(axis_id), Some(ref_id));
        let circle = self.model.add_circle("", placement, radius);
        let seam_vk = self.intern_vertex(add(center, scale(ref_n, radius)));
        let seam_vp = self.vertex_id(seam_vk);
        self.model
            .add_edge_curve("", circle, true, seam_vp, seam_vp)
    }

    /// Circular arc `EDGE_CURVE` from `start_pt` to `end_pt` around `center`
    /// with `axis` pointing along the right-hand rotation from `start_pt` to `end_pt`.
    fn arc_edge(
        &mut self,
        center: [f64; 3],
        axis: [f64; 3],
        radius: f64,
        start_vk: [i64; 3],
        end_vk: [i64; 3],
    ) -> EntityId {
        let start_coords = self.vertices.get(&start_vk).unwrap().2;
        let ref_dir = normalize_local(sub(start_coords, center));
        let pt = self.model.add_cartesian_point("", center);
        let axis_id = self.model.add_direction("", normalize_local(axis));
        let ref_id = self.model.add_direction("", ref_dir);
        let placement = self
            .model
            .add_axis2_placement_3d("", pt, Some(axis_id), Some(ref_id));
        let circle = self.model.add_circle("", placement, radius);
        let start_vp = self.vertex_id(start_vk);
        let end_vp = self.vertex_id(end_vk);
        self.model
            .add_edge_curve("", circle, true, start_vp, end_vp)
    }

    fn circle_bound(&mut self, edge: EntityId, forward: bool, outer: bool) -> EntityId {
        let oe = self.model.add_oriented_edge("", edge, forward);
        let loop_id = self.model.add_edge_loop("", &[oe]);
        if outer {
            self.model.add_face_outer_bound("", loop_id, true)
        } else {
            self.model.add_face_bound("", loop_id, true)
        }
    }

    fn finish_solid(&mut self, name: &str, faces: &[EntityId]) -> EntityId {
        let shell = self.model.add_closed_shell("", faces);
        self.model.add_manifold_solid_brep(name, shell)
    }
}

// ---------------------------------------------------------------------------
// Analytic solid emitters
// ---------------------------------------------------------------------------

fn write_box_solid(model: &mut StepModel, name: &str, shape: &BoxShape, pose: Pose) -> EntityId {
    let mut b = BrepBuilder::new(model);
    for corner in shape.corners() {
        b.intern_vertex(pose.point(corner));
    }
    let mut face_ids = Vec::with_capacity(6);
    for index in 0..6 {
        let corners = shape.face_corners(index);
        let keys: [[i64; 3]; 4] =
            std::array::from_fn(|slot| b.intern_vertex(pose.point(corners[slot])));
        let oriented: Vec<EntityId> = (0..4)
            .map(|slot| b.oriented_line(keys[slot], keys[(slot + 1) % 4]))
            .collect();
        let loop_id = b.model.add_edge_loop("", &oriented);
        let bound = b.model.add_face_outer_bound("", loop_id, true);
        let p0 = pose.point(corners[0]);
        let p1 = pose.point(corners[1]);
        let normal = normalize(pose.rotation.mul_vec(BoxShape::face_normals()[index]));
        let reference = normalize(sub(p1, p0));
        let plane = b.plane_surface_at(b.point_id(keys[0]), normal, reference);
        face_ids.push(b.model.add_advanced_face("", &[bound], plane, true));
    }
    b.finish_solid(name, &face_ids)
}

fn write_holed_box_solid(
    model: &mut StepModel,
    name: &str,
    shape: &HoledBoxShape,
    pose: Pose,
) -> EntityId {
    let base = &shape.base;
    let hole = &shape.hole;
    let mut b = BrepBuilder::new(model);
    for corner in base.corners() {
        b.intern_vertex(pose.point(corner));
    }
    let axis = hole.axis_index();
    let positive = hole.positive_axis();
    let (u_local, _v_local, d_local) = positive.basis();
    let u_world = normalize(pose.rotation.mul_vec(u_local));
    let d_world = normalize(pose.rotation.mul_vec(d_local));
    let bottom_center = pose.point(hole.center_on_plane(base, false));
    let top_center = pose.point(hole.center_on_plane(base, true));
    let radius = hole.radius;
    let bottom_circle = b.full_circle_edge(bottom_center, d_world, u_world, radius);
    let top_circle = b.full_circle_edge(top_center, d_world, u_world, radius);

    let mut face_ids = Vec::with_capacity(7);
    for index in 0..6 {
        let corners = base.face_corners(index);
        let keys: [[i64; 3]; 4] =
            std::array::from_fn(|slot| b.intern_vertex(pose.point(corners[slot])));
        let oriented: Vec<EntityId> = (0..4)
            .map(|slot| b.oriented_line(keys[slot], keys[(slot + 1) % 4]))
            .collect();
        let outer_loop = b.model.add_edge_loop("", &oriented);
        let outer_bound = b.model.add_face_outer_bound("", outer_loop, true);
        let mut bounds = vec![outer_bound];
        if index == 2 * axis {
            bounds.push(b.circle_bound(bottom_circle, true, false));
        } else if index == 2 * axis + 1 {
            bounds.push(b.circle_bound(top_circle, false, false));
        }
        let p0 = pose.point(corners[0]);
        let p1 = pose.point(corners[1]);
        let normal = normalize(pose.rotation.mul_vec(BoxShape::face_normals()[index]));
        let reference = normalize(sub(p1, p0));
        let plane = b.plane_surface_at(b.point_id(keys[0]), normal, reference);
        face_ids.push(b.model.add_advanced_face("", &bounds, plane, true));
    }

    let cyl = b.cylindrical_surface(bottom_center, d_world, u_world, radius);
    let top_bound = b.circle_bound(top_circle, true, true);
    let bottom_bound = b.circle_bound(bottom_circle, false, false);
    face_ids.push(
        b.model
            .add_advanced_face("", &[top_bound, bottom_bound], cyl, false),
    );
    b.finish_solid(name, &face_ids)
}

fn write_cylinder_solid(
    model: &mut StepModel,
    name: &str,
    shape: &CylinderShape,
    pose: Pose,
) -> EntityId {
    let mut b = BrepBuilder::new(model);
    let (u_local, _v_local, d_local) = shape.axis.basis();
    let u_world = normalize(pose.rotation.mul_vec(u_local));
    let d_world = normalize(pose.rotation.mul_vec(d_local));
    let bottom_center = pose.point(shape.base);
    let top_center = pose.point(shape.top_center());
    let radius = shape.radius;

    let bottom_circle = b.full_circle_edge(bottom_center, d_world, u_world, radius);
    let top_circle = b.full_circle_edge(top_center, d_world, u_world, radius);

    let bottom_plane = b.plane_surface(bottom_center, scale(d_world, -1.0), u_world);
    let bottom_bound = b.circle_bound(bottom_circle, false, true);
    let bottom_face = b
        .model
        .add_advanced_face("", &[bottom_bound], bottom_plane, true);

    let top_plane = b.plane_surface(top_center, d_world, u_world);
    let top_bound = b.circle_bound(top_circle, true, true);
    let top_face = b.model.add_advanced_face("", &[top_bound], top_plane, true);

    let cyl = b.cylindrical_surface(bottom_center, d_world, u_world, radius);
    let wall_top = b.circle_bound(top_circle, false, true);
    let wall_bottom = b.circle_bound(bottom_circle, true, false);
    let wall_face = b
        .model
        .add_advanced_face("", &[wall_top, wall_bottom], cyl, true);

    b.finish_solid(name, &[bottom_face, top_face, wall_face])
}

fn write_cylinder_with_hole_solid(
    model: &mut StepModel,
    name: &str,
    shape: &CylinderWithHoleShape,
    pose: Pose,
) -> EntityId {
    let mut b = BrepBuilder::new(model);
    let (u_local, _v_local, d_local) = shape.cylinder.axis.basis();
    let u_world = normalize(pose.rotation.mul_vec(u_local));
    let d_world = normalize(pose.rotation.mul_vec(d_local));

    let outer_bot = pose.point(shape.cylinder.base);
    let outer_top = pose.point(shape.cylinder.top_center());
    let outer_r = shape.cylinder.radius;
    let hole_bot = pose.point(shape.hole_base());
    let hole_top = pose.point(shape.hole_top_center());
    let hole_r = shape.hole.radius;

    let outer_bot_c = b.full_circle_edge(outer_bot, d_world, u_world, outer_r);
    let outer_top_c = b.full_circle_edge(outer_top, d_world, u_world, outer_r);
    let hole_bot_c = b.full_circle_edge(hole_bot, d_world, u_world, hole_r);
    let hole_top_c = b.full_circle_edge(hole_top, d_world, u_world, hole_r);

    let bot_plane = b.plane_surface(outer_bot, scale(d_world, -1.0), u_world);
    let bot_outer = b.circle_bound(outer_bot_c, false, true);
    let bot_inner = b.circle_bound(hole_bot_c, true, false);
    let bot_face = b
        .model
        .add_advanced_face("", &[bot_outer, bot_inner], bot_plane, true);

    let top_plane = b.plane_surface(outer_top, d_world, u_world);
    let top_outer = b.circle_bound(outer_top_c, true, true);
    let top_inner = b.circle_bound(hole_top_c, false, false);
    let top_face = b
        .model
        .add_advanced_face("", &[top_outer, top_inner], top_plane, true);

    let outer_cyl = b.cylindrical_surface(outer_bot, d_world, u_world, outer_r);
    let ow_top = b.circle_bound(outer_top_c, false, true);
    let ow_bot = b.circle_bound(outer_bot_c, true, false);
    let outer_wall = b
        .model
        .add_advanced_face("", &[ow_top, ow_bot], outer_cyl, true);

    let hole_cyl = b.cylindrical_surface(hole_bot, d_world, u_world, hole_r);
    let hw_top = b.circle_bound(hole_top_c, true, true);
    let hw_bot = b.circle_bound(hole_bot_c, false, false);
    let hole_wall = b
        .model
        .add_advanced_face("", &[hw_top, hw_bot], hole_cyl, false);

    b.finish_solid(name, &[bot_face, top_face, outer_wall, hole_wall])
}

fn emit_sphere_faces(
    b: &mut BrepBuilder<'_>,
    center: [f64; 3],
    z_dir: [f64; 3],
    x_dir: [f64; 3],
    r: f64,
    same_sense: bool,
    face_ids: &mut Vec<EntityId>,
) {
    let y_dir = normalize_local(cross(z_dir, x_dir));
    let eq_dirs = [x_dir, y_dir, scale(x_dir, -1.0), scale(y_dir, -1.0)];
    let eq_vks: [_; 4] = std::array::from_fn(|i| b.intern_vertex(add(center, scale(eq_dirs[i], r))));
    let south_vk = b.intern_vertex(add(center, scale(z_dir, -r)));
    let north_vk = b.intern_vertex(add(center, scale(z_dir, r)));

    let eq_edges: [EntityId; 4] = std::array::from_fn(|i| {
        b.arc_edge(center, z_dir, r, eq_vks[i], eq_vks[(i + 1) % 4])
    });
    let south_edges: [EntityId; 4] = std::array::from_fn(|i| {
        let axis = cross(scale(z_dir, -1.0), eq_dirs[i]);
        b.arc_edge(center, axis, r, south_vk, eq_vks[i])
    });
    let north_edges: [EntityId; 4] = std::array::from_fn(|i| {
        let axis = cross(eq_dirs[i], z_dir);
        b.arc_edge(center, axis, r, eq_vks[i], north_vk)
    });

    for i in 0..4 {
        let next = (i + 1) % 4;
        // Center the quadrant's u-parameterization away from the 0 / 2*PI seam.
        let quad_x = normalize_local(sub(eq_dirs[i], scale(eq_dirs[next], 0.5)));
        let sphere_surf = b.spherical_surface(center, z_dir, quad_x, r);

        // Northern octant
        let (n0, n1, n2) = if same_sense {
            (
                b.model.add_oriented_edge("", eq_edges[i], true),
                b.model.add_oriented_edge("", north_edges[next], true),
                b.model.add_oriented_edge("", north_edges[i], false),
            )
        } else {
            (
                b.model.add_oriented_edge("", eq_edges[i], false),
                b.model.add_oriented_edge("", north_edges[i], true),
                b.model.add_oriented_edge("", north_edges[next], false),
            )
        };
        let n_loop = b.model.add_edge_loop("", &[n0, n1, n2]);
        let n_bound = b.model.add_face_outer_bound("", n_loop, true);
        face_ids.push(
            b.model
                .add_advanced_face("", &[n_bound], sphere_surf, same_sense),
        );

        // Southern octant
        let (s0, s1, s2) = if same_sense {
            (
                b.model.add_oriented_edge("", eq_edges[i], false),
                b.model.add_oriented_edge("", south_edges[i], false),
                b.model.add_oriented_edge("", south_edges[next], true),
            )
        } else {
            (
                b.model.add_oriented_edge("", eq_edges[i], true),
                b.model.add_oriented_edge("", south_edges[next], false),
                b.model.add_oriented_edge("", south_edges[i], true),
            )
        };
        let s_loop = b.model.add_edge_loop("", &[s0, s1, s2]);
        let s_bound = b.model.add_face_outer_bound("", s_loop, true);
        face_ids.push(
            b.model
                .add_advanced_face("", &[s_bound], sphere_surf, same_sense),
        );
    }
}

fn write_sphere_solid(
    model: &mut StepModel,
    name: &str,
    shape: &SphereShape,
    pose: Pose,
) -> EntityId {
    let mut b = BrepBuilder::new(model);
    let center = pose.point(shape.center);
    let r = shape.radius;
    let x_dir = normalize(pose.rotation.mul_vec([1.0, 0.0, 0.0]));
    let z_dir = normalize(pose.rotation.mul_vec([0.0, 0.0, 1.0]));

    let mut face_ids = Vec::with_capacity(8);
    emit_sphere_faces(&mut b, center, z_dir, x_dir, r, true, &mut face_ids);
    b.finish_solid(name, &face_ids)
}

fn write_cone_solid(model: &mut StepModel, name: &str, shape: &ConeShape, pose: Pose) -> EntityId {
    let r0 = shape.bottom_radius;
    let r1 = shape.top_radius;
    if (r0 - r1).abs() <= 1.0e-12 {
        let cyl = CylinderShape::new(shape.base, r0, shape.height, shape.axis, &shape.feature_id);
        return write_cylinder_solid(model, name, &cyl, pose);
    }

    let mut b = BrepBuilder::new(model);
    let (u_local, v_local, d_local) = shape.axis.basis();
    let u_world = normalize(pose.rotation.mul_vec(u_local));
    let v_world = normalize(pose.rotation.mul_vec(v_local));
    let d_world = normalize(pose.rotation.mul_vec(d_local));
    let bottom_center = pose.point(shape.base);
    let top_center = pose.point(shape.top_center());

    let (cone_origin, cone_axis, cone_radius, semi_angle) = if r1 > r0 {
        (
            bottom_center,
            d_world,
            r0,
            (r1 - r0).atan2(shape.height),
        )
    } else {
        (
            top_center,
            scale(d_world, -1.0),
            r1,
            (r0 - r1).atan2(shape.height),
        )
    };
    let semi_angle = semi_angle.clamp(1.0e-9, FRAC_PI_2 - 1.0e-9);
    let cone_surf = b.conical_surface(cone_origin, cone_axis, u_world, cone_radius, semi_angle);

    if r0 > 1.0e-9 && r1 > 1.0e-9 {
        let bottom_circle = b.full_circle_edge(bottom_center, d_world, u_world, r0);
        let top_circle = b.full_circle_edge(top_center, d_world, u_world, r1);

        let bottom_plane = b.plane_surface(bottom_center, scale(d_world, -1.0), u_world);
        let bottom_bound = b.circle_bound(bottom_circle, false, true);
        let bottom_face = b
            .model
            .add_advanced_face("", &[bottom_bound], bottom_plane, true);

        let top_plane = b.plane_surface(top_center, d_world, u_world);
        let top_bound = b.circle_bound(top_circle, true, true);
        let top_face = b.model.add_advanced_face("", &[top_bound], top_plane, true);

        let wall_top = b.circle_bound(top_circle, false, true);
        let wall_bot = b.circle_bound(bottom_circle, true, false);
        let wall_face = b
            .model
            .add_advanced_face("", &[wall_top, wall_bot], cone_surf, true);

        b.finish_solid(name, &[bottom_face, top_face, wall_face])
    } else if r1 <= 1.0e-9 {
        // Pointed cone with apex at top_center and base at bottom_center (radius r0)
        let p_pos = add(bottom_center, scale(u_world, r0));
        let p_neg = add(bottom_center, scale(u_world, -r0));
        let vk_pos = b.intern_vertex(p_pos);
        let vk_neg = b.intern_vertex(p_neg);
        let vk_apex = b.intern_vertex(top_center);

        let arc0 = b.arc_edge(bottom_center, d_world, r0, vk_pos, vk_neg);
        let arc1 = b.arc_edge(bottom_center, d_world, r0, vk_neg, vk_pos);

        // Bottom planar cap (normal -d_world -> CW viewed from +d_world)
        let bot_oe1 = b.model.add_oriented_edge("", arc1, false);
        let bot_oe0 = b.model.add_oriented_edge("", arc0, false);
        let bot_loop = b.model.add_edge_loop("", &[bot_oe1, bot_oe0]);
        let bot_bound = b.model.add_face_outer_bound("", bot_loop, true);
        let bot_plane = b.plane_surface(bottom_center, scale(d_world, -1.0), u_world);
        let bot_face = b.model.add_advanced_face("", &[bot_bound], bot_plane, true);

        // Two half-cone faces
        let f1_arc = b.model.add_oriented_edge("", arc0, true);
        let f1_up = b.oriented_line(vk_neg, vk_apex);
        let f1_dn = b.oriented_line(vk_apex, vk_pos);
        let f1_loop = b.model.add_edge_loop("", &[f1_arc, f1_up, f1_dn]);
        let f1_bound = b.model.add_face_outer_bound("", f1_loop, true);
        let f1 = b.model.add_advanced_face("", &[f1_bound], cone_surf, true);

        let f2_arc = b.model.add_oriented_edge("", arc1, true);
        let f2_up = b.oriented_line(vk_pos, vk_apex);
        let f2_dn = b.oriented_line(vk_apex, vk_neg);
        let f2_loop = b.model.add_edge_loop("", &[f2_arc, f2_up, f2_dn]);
        let f2_bound = b.model.add_face_outer_bound("", f2_loop, true);
        let f2 = b.model.add_advanced_face("", &[f2_bound], cone_surf, true);

        let _ = v_world;
        b.finish_solid(name, &[bot_face, f1, f2])
    } else {
        // Pointed cone with apex at bottom_center and base at top_center (radius r1)
        let p_pos = add(top_center, scale(u_world, r1));
        let p_neg = add(top_center, scale(u_world, -r1));
        let vk_pos = b.intern_vertex(p_pos);
        let vk_neg = b.intern_vertex(p_neg);
        let vk_apex = b.intern_vertex(bottom_center);

        let arc0 = b.arc_edge(top_center, d_world, r1, vk_pos, vk_neg);
        let arc1 = b.arc_edge(top_center, d_world, r1, vk_neg, vk_pos);

        // Top planar cap (normal +d_world -> CCW viewed from +d_world)
        let top_oe0 = b.model.add_oriented_edge("", arc0, true);
        let top_oe1 = b.model.add_oriented_edge("", arc1, true);
        let top_loop = b.model.add_edge_loop("", &[top_oe0, top_oe1]);
        let top_bound = b.model.add_face_outer_bound("", top_loop, true);
        let top_plane = b.plane_surface(top_center, d_world, u_world);
        let top_face = b.model.add_advanced_face("", &[top_bound], top_plane, true);

        let f1_arc = b.model.add_oriented_edge("", arc0, false);
        let f1_dn = b.oriented_line(vk_pos, vk_apex);
        let f1_up = b.oriented_line(vk_apex, vk_neg);
        let f1_loop = b.model.add_edge_loop("", &[f1_arc, f1_dn, f1_up]);
        let f1_bound = b.model.add_face_outer_bound("", f1_loop, true);
        let f1 = b.model.add_advanced_face("", &[f1_bound], cone_surf, true);

        let f2_arc = b.model.add_oriented_edge("", arc1, false);
        let f2_dn = b.oriented_line(vk_neg, vk_apex);
        let f2_up = b.oriented_line(vk_apex, vk_pos);
        let f2_loop = b.model.add_edge_loop("", &[f2_arc, f2_dn, f2_up]);
        let f2_bound = b.model.add_face_outer_bound("", f2_loop, true);
        let f2 = b.model.add_advanced_face("", &[f2_bound], cone_surf, true);

        let _ = v_world;
        b.finish_solid(name, &[top_face, f1, f2])
    }
}

// ---------------------------------------------------------------------------
// ExtrudeShape (planar caps + planar/cylindrical side faces)
// ---------------------------------------------------------------------------

struct ExtrudeLoopEdges {
    /// For each segment: (bottom_edge, top_edge, is_full_circle)
    /// `bottom_edge` and `top_edge` are oriented along the loop's forward direction.
    segments: Vec<(EntityId, EntityId, bool)>,
}

fn emit_extrude_loop_edges(
    b: &mut BrepBuilder<'_>,
    extrude: &ExtrudeShape,
    pose: Pose,
    profile_loop: &ProfileLoop,
    s0: f64,
    s1: f64,
    d_world: [f64; 3],
    handedness: bool,
) -> ExtrudeLoopEdges {
    let mut segments = Vec::with_capacity(profile_loop.segments.len());
    for seg in &profile_loop.segments {
        match seg {
            ProfileSegment::Line { start, end } => {
                let b0 = b.intern_vertex(pose.point(extrude.map_point(*start, s0)));
                let b1 = b.intern_vertex(pose.point(extrude.map_point(*end, s0)));
                let t0 = b.intern_vertex(pose.point(extrude.map_point(*start, s1)));
                let t1 = b.intern_vertex(pose.point(extrude.map_point(*end, s1)));
                // Store raw EDGE_CURVE ids? We use oriented_line directly in faces,
                // wait: for caps we can also use oriented_line!
                let _ = (b0, b1, t0, t1);
                segments.push((EntityId::index_dummy(), EntityId::index_dummy(), false));
            }
            ProfileSegment::Arc {
                center,
                radius,
                sweep,
                start,
                end,
                ..
            } => {
                let c_bot = pose.point(extrude.map_point(*center, s0));
                let c_top = pose.point(extrude.map_point(*center, s1));
                let arc_axis = if (*sweep >= 0.0) == handedness {
                    d_world
                } else {
                    scale(d_world, -1.0)
                };
                if seg.is_full_circle() {
                    let ref_dir = normalize_local(sub(
                        pose.point(extrude.map_point(*start, s0)),
                        c_bot,
                    ));
                    let bot_c = b.full_circle_edge(c_bot, arc_axis, ref_dir, *radius);
                    let top_c = b.full_circle_edge(c_top, arc_axis, ref_dir, *radius);
                    segments.push((bot_c, top_c, true));
                } else {
                    let b0 = b.intern_vertex(pose.point(extrude.map_point(*start, s0)));
                    let b1 = b.intern_vertex(pose.point(extrude.map_point(*end, s0)));
                    let t0 = b.intern_vertex(pose.point(extrude.map_point(*start, s1)));
                    let t1 = b.intern_vertex(pose.point(extrude.map_point(*end, s1)));
                    let bot_arc = b.arc_edge(c_bot, arc_axis, *radius, b0, b1);
                    let top_arc = b.arc_edge(c_top, arc_axis, *radius, t0, t1);
                    segments.push((bot_arc, top_arc, false));
                }
            }
        }
    }
    ExtrudeLoopEdges { segments }
}

trait DummyEntityId {
    fn index_dummy() -> Self;
}

impl DummyEntityId for EntityId {
    fn index_dummy() -> Self {
        // Never emitted; only used as placeholder for Line segments which use b.oriented_line().
        unsafe { std::mem::transmute::<usize, EntityId>(usize::MAX) }
    }
}

fn build_extrude_cap_loop(
    b: &mut BrepBuilder<'_>,
    extrude: &ExtrudeShape,
    pose: Pose,
    profile_loop: &ProfileLoop,
    edges: &ExtrudeLoopEdges,
    s: f64,
    is_top: bool,
    forward: bool,
) -> EntityId {
    let mut oriented = Vec::with_capacity(profile_loop.segments.len());
    let iter: Box<dyn Iterator<Item = usize>> = if forward {
        Box::new(0..profile_loop.segments.len())
    } else {
        Box::new((0..profile_loop.segments.len()).rev())
    };
    for idx in iter {
        let seg = &profile_loop.segments[idx];
        let (bot_e, top_e, _is_full) = edges.segments[idx];
        match seg {
            ProfileSegment::Line { start, end } => {
                let (p_a, p_b) = if forward { (*start, *end) } else { (*end, *start) };
                let vk_a = b.intern_vertex(pose.point(extrude.map_point(p_a, s)));
                let vk_b = b.intern_vertex(pose.point(extrude.map_point(p_b, s)));
                oriented.push(b.oriented_line(vk_a, vk_b));
            }
            ProfileSegment::Arc { .. } => {
                let edge = if is_top { top_e } else { bot_e };
                oriented.push(b.model.add_oriented_edge("", edge, forward));
            }
        }
    }
    b.model.add_edge_loop("", &oriented)
}

fn emit_extrude_side_faces(
    b: &mut BrepBuilder<'_>,
    extrude: &ExtrudeShape,
    pose: Pose,
    profile_loop: &ProfileLoop,
    edges: &ExtrudeLoopEdges,
    s0: f64,
    s1: f64,
    d_world: [f64; 3],
    handedness: bool,
    invert_normal: bool,
    face_ids: &mut Vec<EntityId>,
) {
    for (idx, seg) in profile_loop.segments.iter().enumerate() {
        let (bot_e, top_e, is_full) = edges.segments[idx];
        match seg {
            ProfileSegment::Line { start, end } => {
                let b0 = b.intern_vertex(pose.point(extrude.map_point(*start, s0)));
                let b1 = b.intern_vertex(pose.point(extrude.map_point(*end, s0)));
                let t0 = b.intern_vertex(pose.point(extrude.map_point(*start, s1)));
                let t1 = b.intern_vertex(pose.point(extrude.map_point(*end, s1)));

                let (e_bot, e_r, e_top, e_l) = if handedness != invert_normal {
                    (
                        b.oriented_line(b0, b1),
                        b.oriented_line(b1, t1),
                        b.oriented_line(t1, t0),
                        b.oriented_line(t0, b0),
                    )
                } else {
                    (
                        b.oriented_line(b1, b0),
                        b.oriented_line(b0, t0),
                        b.oriented_line(t0, t1),
                        b.oriented_line(t1, b1),
                    )
                };
                let loop_id = b.model.add_edge_loop("", &[e_bot, e_r, e_top, e_l]);
                let bound = b.model.add_face_outer_bound("", loop_id, true);
                let p_b0 = pose.point(extrude.map_point(*start, s0));
                let p_b1 = pose.point(extrude.map_point(*end, s0));
                let tangent = normalize_local(sub(p_b1, p_b0));
                let mut normal = normalize_local(cross(tangent, d_world));
                if !handedness {
                    normal = scale(normal, -1.0);
                }
                if invert_normal {
                    normal = scale(normal, -1.0);
                }
                let plane = b.plane_surface_at(b.point_id(b0), normal, tangent);
                face_ids.push(b.model.add_advanced_face("", &[bound], plane, true));
            }
            ProfileSegment::Arc {
                center,
                radius,
                sweep,
                start,
                end,
                ..
            } => {
                let c_bot = pose.point(extrude.map_point(*center, s0));
                let p_b0 = pose.point(extrude.map_point(*start, s0));
                let ref_dir = normalize_local(sub(p_b0, c_bot));
                let cyl = b.cylindrical_surface(c_bot, d_world, ref_dir, *radius);
                let base_same_sense = (*sweep > 0.0) == handedness;
                let same_sense = if invert_normal {
                    !base_same_sense
                } else {
                    base_same_sense
                };
                if is_full {
                    // Two circular bounds: top and bottom
                    let top_fwd = if invert_normal { handedness } else { !handedness };
                    let bot_fwd = !top_fwd;
                    let top_bound = b.circle_bound(top_e, top_fwd, true);
                    let bot_bound = b.circle_bound(bot_e, bot_fwd, false);
                    face_ids.push(
                        b.model
                            .add_advanced_face("", &[top_bound, bot_bound], cyl, same_sense),
                    );
                } else {
                    let b0 = b.intern_vertex(p_b0);
                    let b1 = b.intern_vertex(pose.point(extrude.map_point(*end, s0)));
                    let t0 = b.intern_vertex(pose.point(extrude.map_point(*start, s1)));
                    let t1 = b.intern_vertex(pose.point(extrude.map_point(*end, s1)));
                    let (oe_bot, oe_r, oe_top, oe_l) = if handedness != invert_normal {
                        (
                            b.model.add_oriented_edge("", bot_e, true),
                            b.oriented_line(b1, t1),
                            b.model.add_oriented_edge("", top_e, false),
                            b.oriented_line(t0, b0),
                        )
                    } else {
                        (
                            b.model.add_oriented_edge("", bot_e, false),
                            b.oriented_line(b0, t0),
                            b.model.add_oriented_edge("", top_e, true),
                            b.oriented_line(t1, b1),
                        )
                    };
                    let loop_id = b.model.add_edge_loop("", &[oe_bot, oe_r, oe_top, oe_l]);
                    let bound = b.model.add_face_outer_bound("", loop_id, true);
                    face_ids.push(b.model.add_advanced_face("", &[bound], cyl, same_sense));
                }
            }
        }
    }
}

fn write_extrude_solid(
    model: &mut StepModel,
    name: &str,
    extrude: &ExtrudeShape,
    pose: Pose,
) -> EntityId {
    let mut b = BrepBuilder::new(model);
    let (u_local, v_local, d_local) = extrude.frame();
    let u_world = normalize(pose.rotation.mul_vec(u_local));
    let v_world = normalize(pose.rotation.mul_vec(v_local));
    let d_world = normalize(pose.rotation.mul_vec(d_local));
    let handedness = dot(cross(u_world, v_world), d_world) >= 0.0;
    let (s0, s1) = extrude.s_range();

    let outer_edges = emit_extrude_loop_edges(
        &mut b,
        extrude,
        pose,
        &extrude.profile.outer,
        s0,
        s1,
        d_world,
        handedness,
    );
    let hole_edges: Vec<ExtrudeLoopEdges> = extrude
        .profile
        .holes
        .iter()
        .map(|hole| {
            emit_extrude_loop_edges(&mut b, extrude, pose, hole, s0, s1, d_world, handedness)
        })
        .collect();

    let mut face_ids = Vec::new();

    // Bottom cap (normal = -d_world)
    let bot_outer_loop = build_extrude_cap_loop(
        &mut b,
        extrude,
        pose,
        &extrude.profile.outer,
        &outer_edges,
        s0,
        false,
        !handedness,
    );
    let mut bot_bounds = vec![b.model.add_face_outer_bound("", bot_outer_loop, true)];
    for (hole, h_edges) in extrude.profile.holes.iter().zip(&hole_edges) {
        let h_loop = build_extrude_cap_loop(
            &mut b,
            extrude,
            pose,
            hole,
            h_edges,
            s0,
            false,
            !handedness,
        );
        bot_bounds.push(b.model.add_face_bound("", h_loop, true));
    }
    let bot_plane = b.plane_surface(
        pose.point(extrude.map_point([0.0, 0.0], s0)),
        scale(d_world, -1.0),
        u_world,
    );
    face_ids.push(b.model.add_advanced_face("", &bot_bounds, bot_plane, true));

    // Top cap (normal = +d_world)
    let top_outer_loop = build_extrude_cap_loop(
        &mut b,
        extrude,
        pose,
        &extrude.profile.outer,
        &outer_edges,
        s1,
        true,
        handedness,
    );
    let mut top_bounds = vec![b.model.add_face_outer_bound("", top_outer_loop, true)];
    for (hole, h_edges) in extrude.profile.holes.iter().zip(&hole_edges) {
        let h_loop = build_extrude_cap_loop(
            &mut b,
            extrude,
            pose,
            hole,
            h_edges,
            s1,
            true,
            handedness,
        );
        top_bounds.push(b.model.add_face_bound("", h_loop, true));
    }
    let top_plane = b.plane_surface(
        pose.point(extrude.map_point([0.0, 0.0], s1)),
        d_world,
        u_world,
    );
    face_ids.push(b.model.add_advanced_face("", &top_bounds, top_plane, true));

    // Side faces for outer and holes
    emit_extrude_side_faces(
        &mut b,
        extrude,
        pose,
        &extrude.profile.outer,
        &outer_edges,
        s0,
        s1,
        d_world,
        handedness,
        false,
        &mut face_ids,
    );
    for (hole, h_edges) in extrude.profile.holes.iter().zip(&hole_edges) {
        emit_extrude_side_faces(
            &mut b,
            extrude,
            pose,
            hole,
            h_edges,
            s0,
            s1,
            d_world,
            handedness,
            false,
            &mut face_ids,
        );
    }

    b.finish_solid(name, &face_ids)
}

// ---------------------------------------------------------------------------
// RevolveShape (PLANE / CYLINDRICAL / CONICAL / SPHERICAL / TOROIDAL)
// ---------------------------------------------------------------------------

fn write_revolve_solid(
    model: &mut StepModel,
    name: &str,
    revolve: &RevolveShape,
    pose: Pose,
) -> EntityId {
    let mut b = BrepBuilder::new(model);
    let origin = pose.point(revolve.at);
    let axial = normalize(pose.rotation.mul_vec(revolve.axial()));
    let radial = normalize(pose.rotation.mul_vec(revolve.radial()));
    let _tangential = cross(axial, radial);

    // Cache full-circle EDGE_CURVEs by quantized (r, z) in profile space.
    let mut ring_cache: BTreeMap<(i64, i64), EntityId> = BTreeMap::new();
    let mut get_ring = |b: &mut BrepBuilder<'_>, r: f64, z: f64| -> EntityId {
        let rk = (r * 1.0e7).round() as i64;
        let zk = (z * 1.0e7).round() as i64;
        if let Some(&edge) = ring_cache.get(&(rk, zk)) {
            edge
        } else {
            let center = add(origin, scale(axial, z));
            let edge = b.full_circle_edge(center, axial, radial, r);
            ring_cache.insert((rk, zk), edge);
            edge
        }
    };

    let mut face_ids = Vec::new();
    for (loop_val, _is_hole) in revolve.profile.loops() {
        for seg in &loop_val.segments {
            match seg {
                ProfileSegment::Line {
                    start: [r0, z0],
                    end: [r1, z1],
                } => {
                    let dr = r1 - r0;
                    let dz = z1 - z0;
                    if (dr * dr + dz * dz).sqrt() <= 1.0e-9 {
                        continue;
                    }
                    if *r0 <= 1.0e-9 && *r1 <= 1.0e-9 {
                        continue;
                    }
                    if dr.abs() <= 1.0e-9 {
                        // Cylinder
                        let r = 0.5 * (r0 + r1);
                        let e0 = get_ring(&mut b, r, *z0);
                        let e1 = get_ring(&mut b, r, *z1);
                        let (c_bot, c_top, same_sense) = if dz > 0.0 {
                            (e0, e1, true)
                        } else {
                            (e1, e0, false)
                        };
                        let z_min = z0.min(*z1);
                        let cyl = b.cylindrical_surface(
                            add(origin, scale(axial, z_min)),
                            axial,
                            radial,
                            r,
                        );
                        let top_b = b.circle_bound(c_top, !same_sense, true);
                        let bot_b = b.circle_bound(c_bot, same_sense, false);
                        face_ids.push(
                            b.model
                                .add_advanced_face("", &[top_b, bot_b], cyl, same_sense),
                        );
                    } else if dz.abs() <= 1.0e-9 {
                        // Planar disk or annulus
                        let z = 0.5 * (z0 + z1);
                        let center = add(origin, scale(axial, z));
                        // In CCW profile, dr < 0 (going inward) -> normal is +axial;
                        // dr > 0 (going outward) -> normal is -axial.
                        let normal = if dr < 0.0 { axial } else { scale(axial, -1.0) };
                        let plane = b.plane_surface(center, normal, radial);
                        if *r0 <= 1.0e-9 || *r1 <= 1.0e-9 {
                            let r = r0.max(*r1);
                            let edge = get_ring(&mut b, r, z);
                            let fwd = dr < 0.0;
                            let bound = b.circle_bound(edge, fwd, true);
                            face_ids.push(b.model.add_advanced_face("", &[bound], plane, true));
                        } else {
                            let (r_out, r_in, out_fwd) = if r0 > r1 {
                                (*r0, *r1, dr < 0.0)
                            } else {
                                (*r1, *r0, dr < 0.0)
                            };
                            let e_out = get_ring(&mut b, r_out, z);
                            let e_in = get_ring(&mut b, r_in, z);
                            let b_out = b.circle_bound(e_out, out_fwd, true);
                            let b_in = b.circle_bound(e_in, !out_fwd, false);
                            face_ids.push(
                                b.model
                                    .add_advanced_face("", &[b_out, b_in], plane, true),
                            );
                        }
                    } else if *r0 <= 1.0e-9 || *r1 <= 1.0e-9 {
                        // Pointed cone segment
                        let (r_base, z_base, z_apex) = if *r0 > 1.0e-9 {
                            (*r0, *z0, *z1)
                        } else {
                            (*r1, *z1, *z0)
                        };
                        let base_c = add(origin, scale(axial, z_base));
                        let apex = add(origin, scale(axial, z_apex));
                        let cone_axis = if z_base > z_apex {
                            axial
                        } else {
                            scale(axial, -1.0)
                        };
                        let semi_angle = r_base
                            .atan2((z_base - z_apex).abs())
                            .clamp(1.0e-9, FRAC_PI_2 - 1.0e-9);
                        let cone_surf = b.conical_surface(apex, cone_axis, radial, 0.0, semi_angle);

                        let vk_pos = b.intern_vertex(add(base_c, scale(radial, r_base)));
                        let vk_neg = b.intern_vertex(add(base_c, scale(radial, -r_base)));
                        let vk_apex = b.intern_vertex(apex);

                        let arc0 = b.arc_edge(base_c, axial, r_base, vk_pos, vk_neg);
                        let arc1 = b.arc_edge(base_c, axial, r_base, vk_neg, vk_pos);

                        // Outward normal check: in CCW profile, going from (r_base, z_base) to apex
                        // with z_apex > z_base has outward normal pointing +r/+z (same_sense = true).
                        let same_sense = if *r0 > 1.0e-9 { dz > 0.0 } else { dz < 0.0 };
                        for (arc, va, vb) in [(arc0, vk_neg, vk_pos), (arc1, vk_pos, vk_neg)] {
                            let (oe_arc, oe_1, oe_2) = if same_sense {
                                (
                                    b.model.add_oriented_edge("", arc, true),
                                    b.oriented_line(va, vk_apex),
                                    b.oriented_line(vk_apex, vb),
                                )
                            } else {
                                (
                                    b.model.add_oriented_edge("", arc, false),
                                    b.oriented_line(vb, vk_apex),
                                    b.oriented_line(vk_apex, va),
                                )
                            };
                            let loop_id = b.model.add_edge_loop("", &[oe_arc, oe_1, oe_2]);
                            let bound = b.model.add_face_outer_bound("", loop_id, true);
                            face_ids.push(b.model.add_advanced_face(
                                "",
                                &[bound],
                                cone_surf,
                                same_sense,
                            ));
                        }
                    } else {
                        // Conical frustum
                        let e0 = get_ring(&mut b, *r0, *z0);
                        let e1 = get_ring(&mut b, *r1, *z1);
                        let (cone_origin, cone_axis, cone_r) = if r1 > r0 {
                            (add(origin, scale(axial, *z0)), axial, *r0)
                        } else {
                            (
                                add(origin, scale(axial, *z1)),
                                scale(axial, -1.0),
                                *r1,
                            )
                        };
                        let semi_angle = (r1 - r0)
                            .abs()
                            .atan2(dz.abs())
                            .clamp(1.0e-9, FRAC_PI_2 - 1.0e-9);
                        let cone_surf =
                            b.conical_surface(cone_origin, cone_axis, radial, cone_r, semi_angle);
                        // In CCW profile, dz > 0 means outward normal points outward (+r).
                        let same_sense = dz > 0.0;
                        let (c_top, c_bot) = if dz > 0.0 { (e1, e0) } else { (e0, e1) };
                        let top_b = b.circle_bound(c_top, !same_sense, true);
                        let bot_b = b.circle_bound(c_bot, same_sense, false);
                        face_ids.push(b.model.add_advanced_face(
                            "",
                            &[top_b, bot_b],
                            cone_surf,
                            same_sense,
                        ));
                    }
                }
                ProfileSegment::Arc {
                    center: [cr, cz],
                    radius,
                    start_angle,
                    sweep,
                    start,
                    end,
                } => {
                    if cr.abs() <= 1.0e-9 {
                        // Sphere (or spherical zone)
                        let s_center = add(origin, scale(axial, *cz));
                        let same_sense = *sweep > 0.0;
                        if start[0] <= 1.0e-9 && end[0] <= 1.0e-9 {
                            // Full sphere
                            emit_sphere_faces(
                                &mut b,
                                s_center,
                                axial,
                                radial,
                                *radius,
                                same_sense,
                                &mut face_ids,
                            );
                        } else if start[0] > 1.0e-9 && end[0] > 1.0e-9 {
                            let sphere_surf =
                                b.spherical_surface(s_center, axial, radial, *radius);
                            let e0 = get_ring(&mut b, start[0], start[1]);
                            let e1 = get_ring(&mut b, end[0], end[1]);
                            let (c_top, c_bot) = if end[1] >= start[1] {
                                (e1, e0)
                            } else {
                                (e0, e1)
                            };
                            let top_b = b.circle_bound(c_top, !same_sense, true);
                            let bot_b = b.circle_bound(c_bot, same_sense, false);
                            face_ids.push(b.model.add_advanced_face(
                                "",
                                &[top_b, bot_b],
                                sphere_surf,
                                same_sense,
                            ));
                        }
                    } else {
                        // Torus
                        let t_center = add(origin, scale(axial, *cz));
                        let torus_surf = b.toroidal_surface(t_center, axial, radial, *cr, *radius);
                        let same_sense = *sweep > 0.0;
                        if seg.is_full_circle() {
                            // Split full circle into 4 quarter-torus strips in v so each strip
                            // is bounded by 2 parallel circles and encloses positive volume.
                            let rings: [EntityId; 4] = std::array::from_fn(|k| {
                                let angle = *start_angle + FRAC_PI_2 * (k as f64);
                                let r_k = cr + radius * angle.cos();
                                let z_k = cz + radius * angle.sin();
                                get_ring(&mut b, r_k, z_k)
                            });
                            let torus_neg =
                                b.toroidal_surface(t_center, scale(axial, -1.0), radial, *cr, *radius);
                            for k in 0..4 {
                                let next = (k + 1) % 4;
                                let surf = if k == 3 { torus_neg } else { torus_surf };
                                let b_a = b.circle_bound(rings[k], !same_sense, true);
                                let b_b = b.circle_bound(rings[next], same_sense, false);
                                face_ids.push(b.model.add_advanced_face(
                                    "",
                                    &[b_a, b_b],
                                    surf,
                                    same_sense,
                                ));
                            }
                        } else {
                            let e0 = get_ring(&mut b, start[0], start[1]);
                            let e1 = get_ring(&mut b, end[0], end[1]);
                            let b_top = b.circle_bound(e1, !same_sense, true);
                            let b_bot = b.circle_bound(e0, same_sense, false);
                            face_ids.push(b.model.add_advanced_face(
                                "",
                                &[b_top, b_bot],
                                torus_surf,
                                same_sense,
                            ));
                        }
                    }
                }
            }
        }
    }
    b.finish_solid(name, &face_ids)
}

// ---------------------------------------------------------------------------
// ShellBoxShape & ShellPrismShape
// ---------------------------------------------------------------------------

fn write_shell_box_solid(
    model: &mut StepModel,
    name: &str,
    shell: &ShellBoxShape,
    pose: Pose,
) -> EntityId {
    let mut b = BrepBuilder::new(model);
    let mut face_ids = Vec::with_capacity(shell.faces.len());
    for face in &shell.faces {
        if face.outer.len() < 3 {
            continue;
        }
        let outer_keys: Vec<[i64; 3]> = face
            .outer
            .iter()
            .map(|p| b.intern_vertex(pose.point(*p)))
            .collect();
        let outer_oe: Vec<EntityId> = (0..outer_keys.len())
            .map(|i| b.oriented_line(outer_keys[i], outer_keys[(i + 1) % outer_keys.len()]))
            .collect();
        let outer_loop = b.model.add_edge_loop("", &outer_oe);
        let mut bounds = vec![b.model.add_face_outer_bound("", outer_loop, true)];
        for hole in &face.holes {
            if hole.len() < 3 {
                continue;
            }
            let h_keys: Vec<[i64; 3]> = hole
                .iter()
                .map(|p| b.intern_vertex(pose.point(*p)))
                .collect();
            let h_oe: Vec<EntityId> = (0..h_keys.len())
                .map(|i| b.oriented_line(h_keys[i], h_keys[(i + 1) % h_keys.len()]))
                .collect();
            let h_loop = b.model.add_edge_loop("", &h_oe);
            bounds.push(b.model.add_face_bound("", h_loop, true));
        }
        let p0 = pose.point(face.outer[0]);
        let p1 = pose.point(face.outer[1]);
        let normal = normalize(pose.rotation.mul_vec(face.normal));
        let reference = normalize_local(sub(p1, p0));
        let plane = b.plane_surface_at(b.point_id(outer_keys[0]), normal, reference);
        face_ids.push(b.model.add_advanced_face("", &bounds, plane, true));
    }
    b.finish_solid(name, &face_ids)
}

fn write_shell_prism_solid(
    model: &mut StepModel,
    name: &str,
    shell: &ShellPrismShape,
    pose: Pose,
) -> EntityId {
    // Only if outer and inner have no extra holes in their profiles, we can emit exact faces
    // from `shell.faces`. Otherwise fall back to tessellation.
    if !shell.outer.profile.holes.is_empty() || !shell.inner.profile.holes.is_empty() {
        return write_tessellated_solid(model, name, &world_triangles(&Shape::ShellPrism(shell.clone()), pose));
    }
    let mut b = BrepBuilder::new(model);
    let (u_local, v_local, d_local) = shell.outer.frame();
    let u_world = normalize(pose.rotation.mul_vec(u_local));
    let v_world = normalize(pose.rotation.mul_vec(v_local));
    let d_world = normalize(pose.rotation.mul_vec(d_local));
    let handedness = dot(cross(u_world, v_world), d_world) >= 0.0;

    let (os0, os1) = shell.outer.s_range();
    let (is0, is1) = shell.inner.s_range();

    let outer_edges = emit_extrude_loop_edges(
        &mut b,
        &shell.outer,
        pose,
        &shell.outer.profile.outer,
        os0,
        os1,
        d_world,
        handedness,
    );
    let inner_edges = emit_extrude_loop_edges(
        &mut b,
        &shell.inner,
        pose,
        &shell.inner.profile.outer,
        is0,
        is1,
        d_world,
        handedness,
    );

    let mut face_ids = Vec::new();
    let mut has_outer_sides = false;
    let mut has_inner_sides = false;
    for kind in &shell.faces {
        match kind {
            ShellPrismFaceKind::OuterSide(_) => {
                if !has_outer_sides {
                    emit_extrude_side_faces(
                        &mut b,
                        &shell.outer,
                        pose,
                        &shell.outer.profile.outer,
                        &outer_edges,
                        os0,
                        os1,
                        d_world,
                        handedness,
                        false,
                        &mut face_ids,
                    );
                    has_outer_sides = true;
                }
            }
            ShellPrismFaceKind::InnerSide(_) => {
                if !has_inner_sides {
                    emit_extrude_side_faces(
                        &mut b,
                        &shell.inner,
                        pose,
                        &shell.inner.profile.outer,
                        &inner_edges,
                        is0,
                        is1,
                        d_world,
                        handedness,
                        true,
                        &mut face_ids,
                    );
                    has_inner_sides = true;
                }
            }
            ShellPrismFaceKind::OuterBottom => {
                let lp = build_extrude_cap_loop(
                    &mut b,
                    &shell.outer,
                    pose,
                    &shell.outer.profile.outer,
                    &outer_edges,
                    os0,
                    false,
                    !handedness,
                );
                let bnd = b.model.add_face_outer_bound("", lp, true);
                let pl = b.plane_surface(
                    pose.point(shell.outer.map_point([0.0, 0.0], os0)),
                    scale(d_world, -1.0),
                    u_world,
                );
                face_ids.push(b.model.add_advanced_face("", &[bnd], pl, true));
            }
            ShellPrismFaceKind::OuterTop => {
                let lp = build_extrude_cap_loop(
                    &mut b,
                    &shell.outer,
                    pose,
                    &shell.outer.profile.outer,
                    &outer_edges,
                    os1,
                    true,
                    handedness,
                );
                let bnd = b.model.add_face_outer_bound("", lp, true);
                let pl = b.plane_surface(
                    pose.point(shell.outer.map_point([0.0, 0.0], os1)),
                    d_world,
                    u_world,
                );
                face_ids.push(b.model.add_advanced_face("", &[bnd], pl, true));
            }
            ShellPrismFaceKind::InnerFloor => {
                let lp = build_extrude_cap_loop(
                    &mut b,
                    &shell.inner,
                    pose,
                    &shell.inner.profile.outer,
                    &inner_edges,
                    is0,
                    false,
                    handedness,
                );
                let bnd = b.model.add_face_outer_bound("", lp, true);
                let pl = b.plane_surface(
                    pose.point(shell.inner.map_point([0.0, 0.0], is0)),
                    d_world,
                    u_world,
                );
                face_ids.push(b.model.add_advanced_face("", &[bnd], pl, true));
            }
            ShellPrismFaceKind::InnerCeiling => {
                let lp = build_extrude_cap_loop(
                    &mut b,
                    &shell.inner,
                    pose,
                    &shell.inner.profile.outer,
                    &inner_edges,
                    is1,
                    true,
                    !handedness,
                );
                let bnd = b.model.add_face_outer_bound("", lp, true);
                let pl = b.plane_surface(
                    pose.point(shell.inner.map_point([0.0, 0.0], is1)),
                    scale(d_world, -1.0),
                    u_world,
                );
                face_ids.push(b.model.add_advanced_face("", &[bnd], pl, true));
            }
            ShellPrismFaceKind::TopRim => {
                let ol = build_extrude_cap_loop(
                    &mut b,
                    &shell.outer,
                    pose,
                    &shell.outer.profile.outer,
                    &outer_edges,
                    os1,
                    true,
                    handedness,
                );
                let il = build_extrude_cap_loop(
                    &mut b,
                    &shell.inner,
                    pose,
                    &shell.inner.profile.outer,
                    &inner_edges,
                    is1,
                    true,
                    !handedness,
                );
                let ob = b.model.add_face_outer_bound("", ol, true);
                let ib = b.model.add_face_bound("", il, true);
                let pl = b.plane_surface(
                    pose.point(shell.outer.map_point([0.0, 0.0], os1)),
                    d_world,
                    u_world,
                );
                face_ids.push(b.model.add_advanced_face("", &[ob, ib], pl, true));
            }
            ShellPrismFaceKind::BottomRim => {
                let ol = build_extrude_cap_loop(
                    &mut b,
                    &shell.outer,
                    pose,
                    &shell.outer.profile.outer,
                    &outer_edges,
                    os0,
                    false,
                    !handedness,
                );
                let il = build_extrude_cap_loop(
                    &mut b,
                    &shell.inner,
                    pose,
                    &shell.inner.profile.outer,
                    &inner_edges,
                    is0,
                    false,
                    handedness,
                );
                let ob = b.model.add_face_outer_bound("", ol, true);
                let ib = b.model.add_face_bound("", il, true);
                let pl = b.plane_surface(
                    pose.point(shell.outer.map_point([0.0, 0.0], os0)),
                    scale(d_world, -1.0),
                    u_world,
                );
                face_ids.push(b.model.add_advanced_face("", &[ob, ib], pl, true));
            }
        }
    }
    b.finish_solid(name, &face_ids)
}

// ---------------------------------------------------------------------------
// CylinderRimFilletShape (PLANE + CYLINDRICAL_SURFACE + TOROIDAL_SURFACE)
// ---------------------------------------------------------------------------

fn write_cylinder_rim_fillet_solid(
    model: &mut StepModel,
    name: &str,
    shape: &CylinderRimFilletShape,
    pose: Pose,
) -> EntityId {
    let mut b = BrepBuilder::new(model);
    let (u_local, _v_local, d_local) = shape.base.axis.basis();
    let u_world = normalize(pose.rotation.mul_vec(u_local));
    let d_world = normalize(pose.rotation.mul_vec(d_local));
    let cyl_r = shape.base.radius;
    let fr = shape.radius;
    let h = shape.base.height;
    let bot_c = pose.point(shape.base.base);
    let top_c = pose.point(shape.base.top_center());

    if shape.at_max {
        let mid_c = add(top_c, scale(d_world, -fr));
        let e_bot = b.full_circle_edge(bot_c, d_world, u_world, cyl_r);
        let e_mid = b.full_circle_edge(mid_c, d_world, u_world, cyl_r);
        let e_top = b.full_circle_edge(top_c, d_world, u_world, cyl_r - fr);

        let bot_pl = b.plane_surface(bot_c, scale(d_world, -1.0), u_world);
        let bot_b = b.circle_bound(e_bot, false, true);
        let bot_f = b.model.add_advanced_face("", &[bot_b], bot_pl, true);

        let cyl = b.cylindrical_surface(bot_c, d_world, u_world, cyl_r);
        let cyl_b1 = b.circle_bound(e_mid, false, true);
        let cyl_b2 = b.circle_bound(e_bot, true, false);
        let cyl_f = b
            .model
            .add_advanced_face("", &[cyl_b1, cyl_b2], cyl, true);

        let torus = b.toroidal_surface(mid_c, d_world, u_world, cyl_r - fr, fr);
        let tor_b1 = b.circle_bound(e_top, false, true);
        let tor_b2 = b.circle_bound(e_mid, true, false);
        let tor_f = b
            .model
            .add_advanced_face("", &[tor_b1, tor_b2], torus, true);

        let top_pl = b.plane_surface(top_c, d_world, u_world);
        let top_b = b.circle_bound(e_top, true, true);
        let top_f = b.model.add_advanced_face("", &[top_b], top_pl, true);

        b.finish_solid(name, &[bot_f, cyl_f, tor_f, top_f])
    } else {
        let mid_c = add(bot_c, scale(d_world, fr));
        let e_bot = b.full_circle_edge(bot_c, d_world, u_world, cyl_r - fr);
        let e_mid = b.full_circle_edge(mid_c, d_world, u_world, cyl_r);
        let e_top = b.full_circle_edge(top_c, d_world, u_world, cyl_r);

        let bot_pl = b.plane_surface(bot_c, scale(d_world, -1.0), u_world);
        let bot_b = b.circle_bound(e_bot, false, true);
        let bot_f = b.model.add_advanced_face("", &[bot_b], bot_pl, true);

        let torus = b.toroidal_surface(mid_c, d_world, u_world, cyl_r - fr, fr);
        let tor_b1 = b.circle_bound(e_mid, false, true);
        let tor_b2 = b.circle_bound(e_bot, true, false);
        let tor_f = b
            .model
            .add_advanced_face("", &[tor_b1, tor_b2], torus, true);

        let cyl = b.cylindrical_surface(mid_c, d_world, u_world, cyl_r);
        let cyl_b1 = b.circle_bound(e_top, false, true);
        let cyl_b2 = b.circle_bound(e_mid, true, false);
        let cyl_f = b
            .model
            .add_advanced_face("", &[cyl_b1, cyl_b2], cyl, true);

        let top_pl = b.plane_surface(top_c, d_world, u_world);
        let top_b = b.circle_bound(e_top, true, true);
        let top_f = b.model.add_advanced_face("", &[top_b], top_pl, true);

        let _ = h;
        b.finish_solid(name, &[bot_f, tor_f, cyl_f, top_f])
    }
}

// ---------------------------------------------------------------------------
// Tessellated fallback
// ---------------------------------------------------------------------------

fn write_tessellated_solid(
    model: &mut StepModel,
    name: &str,
    triangles: &[([f64; 3], [[f64; 3]; 3])],
) -> EntityId {
    let mut b = BrepBuilder::new(model);
    let mut faces_input: Vec<([[i64; 3]; 3], [f64; 3], [f64; 3])> = Vec::new();
    for (_, corners) in triangles {
        let ab = sub(corners[1], corners[0]);
        let ac = sub(corners[2], corners[0]);
        let normal = cross(ab, ac);
        if norm(normal) <= 1.0e-12 {
            continue;
        }
        let keys = [
            b.intern_vertex(corners[0]),
            b.intern_vertex(corners[1]),
            b.intern_vertex(corners[2]),
        ];
        if keys[0] == keys[1] || keys[1] == keys[2] || keys[2] == keys[0] {
            continue;
        }
        faces_input.push((keys, normal, normalize_local(ab)));
    }
    let mut face_ids = Vec::with_capacity(faces_input.len());
    for (keys, normal, ref_dir) in faces_input {
        let oriented: Vec<EntityId> = (0..3)
            .map(|i| b.oriented_line(keys[i], keys[(i + 1) % 3]))
            .collect();
        let loop_id = b.model.add_edge_loop("", &oriented);
        let bound_id = b.model.add_face_outer_bound("", loop_id, true);
        let plane = b.plane_surface_at(b.point_id(keys[0]), normal, ref_dir);
        face_ids.push(b.model.add_advanced_face("", &[bound_id], plane, true));
    }
    b.finish_solid(name, &face_ids)
}

// ---------------------------------------------------------------------------
// ThreadedCylinderShape (tessellated + analytic markers)
// ---------------------------------------------------------------------------

fn thread_world_triangles(
    shape: &crate::thread::ThreadedCylinderShape,
    pose: Pose,
) -> Vec<([f64; 3], [[f64; 3]; 3])> {
    let mut out = Vec::new();
    for face in shape.mesh_faces() {
        for triangle in &face.triangles {
            let mut corners = [
                pose.point(face.vertices[triangle[0] as usize]),
                pose.point(face.vertices[triangle[1] as usize]),
                pose.point(face.vertices[triangle[2] as usize]),
            ];
            let ab = sub(corners[1], corners[0]);
            let ac = sub(corners[2], corners[0]);
            let normal_vec = cross(ab, ac);
            let length = norm(normal_vec);
            if length <= 1.0e-12 {
                continue;
            }
            let normal = scale(normal_vec, 1.0 / length);
            let vertex_normal = normalize(add(
                add(
                    pose.rotation.mul_vec(face.normals[triangle[0] as usize]),
                    pose.rotation.mul_vec(face.normals[triangle[1] as usize]),
                ),
                pose.rotation.mul_vec(face.normals[triangle[2] as usize]),
            ));
            if dot(normal, vertex_normal) < 0.0 {
                corners.swap(1, 2);
            }
            out.push((normal, corners));
        }
    }
    out
}

fn write_threaded_cylinder_solids(
    model: &mut StepModel,
    name: &str,
    shape: &crate::thread::ThreadedCylinderShape,
    pose: Pose,
) -> Vec<EntityId> {
    let cyl = &shape.cylinder;
    let radius = cyl.radius.max(1.0);
    let origin = pose.point(cyl.base);
    let top = pose.point(cyl.top_center());
    let axis = normalize_local(pose.rotation.mul_vec(cyl.axis.direction()));
    let seed = if axis[2].abs() < 0.9 { [0.0, 0.0, 1.0] } else { [1.0, 0.0, 0.0] };
    let ref_dir = normalize_local(cross(seed, axis));
    let pt = model.add_cartesian_point("", origin);
    let ax = model.add_direction("", axis);
    let rf = model.add_direction("", ref_dir);
    let placement = model.add_axis2_placement_3d("", pt, Some(ax), Some(rf));
    let cyl_id = model.add_cylindrical_surface("", placement, radius);

    let p00 = model.add_cartesian_point("", origin);
    let p01 = model.add_cartesian_point("", add(origin, scale(ref_dir, radius)));
    let p10 = model.add_cartesian_point("", top);
    let p11 = model.add_cartesian_point("", add(top, scale(ref_dir, radius)));
    let bspline_id = model.add_entity(
        "B_SPLINE_SURFACE_WITH_KNOTS",
        vec![
            StepValue::String(String::new()),
            StepValue::Real(1.0),
            StepValue::Real(1.0),
            StepValue::List(vec![
                StepValue::List(vec![StepValue::Ref(p00), StepValue::Ref(p01)]),
                StepValue::List(vec![StepValue::Ref(p10), StepValue::Ref(p11)]),
            ]),
            StepValue::Enumeration("UNSPECIFIED".to_owned()),
            StepValue::Enumeration("F".to_owned()),
            StepValue::Enumeration("F".to_owned()),
            StepValue::Enumeration("F".to_owned()),
            StepValue::List(vec![StepValue::Real(2.0), StepValue::Real(2.0)]),
            StepValue::List(vec![StepValue::Real(2.0), StepValue::Real(2.0)]),
            StepValue::List(vec![StepValue::Real(0.0), StepValue::Real(1.0)]),
            StepValue::List(vec![StepValue::Real(0.0), StepValue::Real(1.0)]),
            StepValue::Enumeration("UNSPECIFIED".to_owned()),
        ],
    );
    let markers = model.add_entity(
        "GEOMETRIC_SET",
        vec![
            StepValue::String("thread_analytic_markers".to_owned()),
            StepValue::List(vec![StepValue::Ref(cyl_id), StepValue::Ref(bspline_id)]),
        ],
    );
    let solid = write_tessellated_solid(model, name, &thread_world_triangles(shape, pose));
    vec![solid, markers]
}

// ---------------------------------------------------------------------------
// General kernel B-rep
// ---------------------------------------------------------------------------

fn compose_occurrence(parent: KShape, child: KShape) -> KShape {
    KShape::new(
        child.id(),
        parent.orientation().compose(child.orientation()),
        parent.placement().compose(child.placement()),
    )
}

/// Distinct knot values and their multiplicities.
fn compress_knots(knots: &[f64]) -> (Vec<StepValue>, Vec<StepValue>) {
    let mut values: Vec<f64> = Vec::new();
    let mut multiplicities: Vec<i64> = Vec::new();
    for knot in knots {
        match values.last() {
            Some(last) if last == knot => {
                *multiplicities.last_mut().expect("multiplicity") += 1;
            }
            _ => {
                values.push(*knot);
                multiplicities.push(1);
            }
        }
    }
    (
        multiplicities.into_iter().map(StepValue::Integer).collect(),
        values.into_iter().map(StepValue::Real).collect(),
    )
}

/// Emits an arbitrary kernel topology as STEP `MANIFOLD_SOLID_BREP` /
/// `BREP_WITH_VOIDS` entities with exact analytic or B-spline geometry.
/// Returns `None` from any step that cannot be represented (rational
/// B-splines, helices), so the caller can fall back to a tessellated solid.
struct BrepEmitter<'a> {
    builder: BrepBuilder<'a>,
    topology: &'a Topology,
    pose: Pose,
    /// Mirroring poses reverse every loop so it stays counter-clockwise about
    /// the (reflected) face normal.
    mirror: bool,
    vertices: BTreeMap<ShapeId, EntityId>,
    edges: BTreeMap<ShapeId, EntityId>,
}

impl<'a> BrepEmitter<'a> {
    fn world_point(&self, point: cadpad_kernel::Point3) -> [f64; 3] {
        self.pose.point(crate::brep::pt(point))
    }

    fn world_vector(&self, vector: [f64; 3]) -> [f64; 3] {
        self.pose.rotation.mul_vec(vector)
    }

    fn placement(&mut self, origin: [f64; 3], axis: [f64; 3], reference: [f64; 3]) -> EntityId {
        let model = &mut *self.builder.model;
        let point = model.add_cartesian_point("", origin);
        let axis = model.add_direction("", normalize_local(axis));
        let reference = model.add_direction("", normalize_local(reference));
        model.add_axis2_placement_3d("", point, Some(axis), Some(reference))
    }

    fn control_points(&mut self, points: &[cadpad_kernel::Point3]) -> Vec<StepValue> {
        points
            .iter()
            .map(|point| {
                let world = self.world_point(*point);
                StepValue::Ref(self.builder.model.add_cartesian_point("", world))
            })
            .collect()
    }

    fn surface(&mut self, face: KShape) -> Option<EntityId> {
        let local = face_surface_geom(self.topology, face)?;
        let geom = transform_surface(&local, &face.placement());
        let wv = |emitter: &Self, direction: cadpad_kernel::Direction3| {
            emitter.world_vector(crate::brep::dr(direction))
        };
        Some(match geom {
            SurfaceGeom::Plane(plane) => {
                let origin = self.world_point(plane.origin);
                let (n, x) = (wv(self, plane.normal), wv(self, plane.x_axis));
                self.builder.plane_surface(origin, n, x)
            }
            SurfaceGeom::Cylinder(cylinder) => {
                let origin = self.world_point(cylinder.origin);
                let (a, x) = (wv(self, cylinder.axis), wv(self, cylinder.x_axis));
                self.builder.cylindrical_surface(origin, a, x, cylinder.radius)
            }
            SurfaceGeom::Cone(cone) => {
                // Reference circle one millimetre from the apex along the axis.
                let reference = cone.apex + cone.axis.as_vector();
                let origin = self.world_point(reference);
                let (a, x) = (wv(self, cone.axis), wv(self, cone.x_axis));
                self.builder.conical_surface(
                    origin,
                    a,
                    x,
                    cone.half_angle.tan(),
                    cone.half_angle,
                )
            }
            SurfaceGeom::Sphere(sphere) => {
                let center = self.world_point(sphere.center);
                let (a, x) = (wv(self, sphere.axis), wv(self, sphere.x_axis));
                self.builder.spherical_surface(center, a, x, sphere.radius)
            }
            SurfaceGeom::Torus(torus) => {
                let center = self.world_point(torus.center);
                let (a, x) = (wv(self, torus.axis), wv(self, torus.x_axis));
                self.builder
                    .toroidal_surface(center, a, x, torus.major_radius, torus.minor_radius)
            }
            SurfaceGeom::Nurbs(surface) => {
                if surface.is_rational() {
                    return None;
                }
                let (degree_u, degree_v) = surface.degrees();
                let (knots_u, knots_v) = surface.knots();
                let mut rows = Vec::new();
                for row in surface.control_points() {
                    rows.push(StepValue::List(self.control_points(row)));
                }
                let (mult_u, values_u) = compress_knots(knots_u);
                let (mult_v, values_v) = compress_knots(knots_v);
                self.builder.model.add_entity(
                    "B_SPLINE_SURFACE_WITH_KNOTS",
                    vec![
                        StepValue::String(String::new()),
                        StepValue::Integer(degree_u as i64),
                        StepValue::Integer(degree_v as i64),
                        StepValue::List(rows),
                        StepValue::Enumeration("UNSPECIFIED".to_owned()),
                        StepValue::Enumeration("F".to_owned()),
                        StepValue::Enumeration("F".to_owned()),
                        StepValue::Enumeration("F".to_owned()),
                        StepValue::List(mult_u),
                        StepValue::List(mult_v),
                        StepValue::List(values_u),
                        StepValue::List(values_v),
                        StepValue::Enumeration("UNSPECIFIED".to_owned()),
                    ],
                )
            }
            // STEP has no ruled-helical surface entity in this writer. The
            // caller falls back to the same watertight tessellated solid used
            // by standalone helix sweeps.
            SurfaceGeom::Helical(_) => return None,
        })
    }

    fn line(&mut self, origin: [f64; 3], vector: [f64; 3]) -> EntityId {
        let model = &mut *self.builder.model;
        let length = norm(vector);
        let point = model.add_cartesian_point("", origin);
        let direction = model.add_direction("", normalize_local(vector));
        let vector = model.add_vector("", direction, length);
        model.add_line("", point, vector)
    }

    fn bspline_curve(
        &mut self,
        degree: usize,
        knots: &[f64],
        points: &[cadpad_kernel::Point3],
    ) -> EntityId {
        let controls = self.control_points(points);
        let (multiplicities, values) = compress_knots(knots);
        self.builder.model.add_entity(
            "B_SPLINE_CURVE_WITH_KNOTS",
            vec![
                StepValue::String(String::new()),
                StepValue::Integer(degree as i64),
                StepValue::List(controls),
                StepValue::Enumeration("UNSPECIFIED".to_owned()),
                StepValue::Enumeration("F".to_owned()),
                StepValue::Enumeration("F".to_owned()),
                StepValue::List(multiplicities),
                StepValue::List(values),
                StepValue::Enumeration("UNSPECIFIED".to_owned()),
            ],
        )
    }

    fn curve(&mut self, curve: &CurveGeom) -> Option<EntityId> {
        // A mirroring pose reverses the sense of rotation about a fixed axis.
        let handed = if self.mirror { -1.0 } else { 1.0 };
        Some(match curve {
            CurveGeom::Segment { start, end } => {
                let (s, e) = (self.world_point(*start), self.world_point(*end));
                self.line(s, sub(e, s))
            }
            CurveGeom::Line(line) => {
                let origin = self.world_point(line.origin);
                let direction = self.world_vector(crate::brep::dr(line.direction));
                self.line(origin, direction)
            }
            CurveGeom::Circle(_) | CurveGeom::Arc(_) => {
                let circle = match curve {
                    CurveGeom::Circle(circle) => *circle,
                    CurveGeom::Arc(arc) => arc.circle,
                    _ => return None,
                };
                let origin = self.world_point(circle.center);
                let axis = scale(self.world_vector(crate::brep::dr(circle.normal)), handed);
                let reference = self.world_vector(crate::brep::dr(circle.x_axis));
                let placement = self.placement(origin, axis, reference);
                self.builder.model.add_circle("", placement, circle.radius)
            }
            CurveGeom::Ellipse(ellipse) => {
                let origin = self.world_point(ellipse.center);
                let axis = scale(self.world_vector(crate::brep::dr(ellipse.normal)), handed);
                let reference = self.world_vector(crate::brep::dr(ellipse.x_axis));
                let placement = self.placement(origin, axis, reference);
                self.builder.model.add_entity(
                    "ELLIPSE",
                    vec![
                        StepValue::String(String::new()),
                        StepValue::Ref(placement),
                        StepValue::Real(ellipse.semi_major),
                        StepValue::Real(ellipse.semi_minor),
                    ],
                )
            }
            CurveGeom::Bezier(bezier) => {
                if bezier.is_rational() {
                    return None;
                }
                let points = bezier.control_points();
                let mut knots = vec![0.0; points.len()];
                knots.extend(vec![1.0; points.len()]);
                self.bspline_curve(points.len().checked_sub(1)?, &knots, points)
            }
            CurveGeom::BSpline(spline) => {
                if spline.is_rational() {
                    return None;
                }
                self.bspline_curve(spline.degree(), spline.knots(), spline.control_points())
            }
            CurveGeom::Helix(_) => return None,
        })
    }

    fn vertex(&mut self, id: ShapeId, point: [f64; 3]) -> EntityId {
        if let Some(existing) = self.vertices.get(&id) {
            return *existing;
        }
        let cartesian = self.builder.model.add_cartesian_point("", point);
        let vertex = self.builder.model.add_vertex_point("", cartesian);
        self.vertices.insert(id, vertex);
        vertex
    }

    fn edge(&mut self, occurrence: KShape) -> Option<EntityId> {
        if let Some(existing) = self.edges.get(&occurrence.id()) {
            return Some(*existing);
        }
        let canonical = occurrence.with_orientation(Orientation::Forward);
        let local = edge_curve_geom(self.topology, canonical)?;
        let curve = transform_curve(&local, &canonical.placement());
        let range = self.topology.edge_parameter_range(canonical)?;
        let (start_vertex, end_vertex) = self.topology.edge_vertices(canonical)?;
        let start = self.world_point(curve.eval(range.0));
        let end = self.world_point(curve.eval(range.1));
        let start_id = self.vertex(start_vertex.id(), start);
        let end_id = self.vertex(end_vertex.id(), end);
        let geometry = self.curve(&curve)?;
        let edge = self
            .builder
            .model
            .add_edge_curve("", geometry, true, start_id, end_id);
        self.edges.insert(occurrence.id(), edge);
        Some(edge)
    }

    fn face(&mut self, face: KShape) -> Option<EntityId> {
        let surface = self.surface(face)?;
        let mut wires = Vec::new();
        if let Some(outer) = self.topology.face_outer_wire(face) {
            wires.push((outer, true));
        }
        for inner in self.topology.face_inner_wires(face).unwrap_or(&[]) {
            wires.push((*inner, false));
        }
        let mut bounds = Vec::new();
        for (wire, is_outer) in wires {
            let occurrence = compose_occurrence(face, wire);
            let wire_orientation = occurrence.orientation();
            let edges = self.topology.wire_edges(wire)?;
            let ordered: Vec<&KShape> = if wire_orientation.is_reversed() {
                edges.iter().rev().collect()
            } else {
                edges.iter().collect()
            };
            let mut sequence: Vec<(KShape, bool)> = ordered
                .into_iter()
                .map(|edge| {
                    let forward = !wire_orientation.compose(edge.orientation()).is_reversed();
                    (compose_occurrence(occurrence, *edge), forward)
                })
                .collect();
            if self.mirror {
                sequence.reverse();
                for entry in &mut sequence {
                    entry.1 = !entry.1;
                }
            }
            let mut oriented = Vec::with_capacity(sequence.len());
            for (edge, forward) in sequence {
                let edge_id = self.edge(edge)?;
                oriented.push(self.builder.model.add_oriented_edge("", edge_id, forward));
            }
            let loop_id = self.builder.model.add_edge_loop("", &oriented);
            bounds.push(if is_outer {
                self.builder.model.add_face_outer_bound("", loop_id, true)
            } else {
                self.builder.model.add_face_bound("", loop_id, true)
            });
        }
        Some(self.builder.model.add_advanced_face(
            "",
            &bounds,
            surface,
            !face.orientation().is_reversed(),
        ))
    }

    fn solids(&mut self, name: &str, occurrence: KShape, out: &mut Vec<EntityId>) -> Option<()> {
        match self.topology.kind(occurrence.id())? {
            ShapeKind::Compound => {
                for child in self.topology.compound_children(occurrence)?.to_vec() {
                    self.solids(name, compose_occurrence(occurrence, child), out)?;
                }
            }
            ShapeKind::Solid => {
                let mut shells = Vec::new();
                for shell in self.topology.solid_shells(occurrence)?.to_vec() {
                    let shell_occurrence = compose_occurrence(occurrence, shell);
                    let mut faces = Vec::new();
                    for face in self.topology.shell_faces(shell)?.to_vec() {
                        faces.push(self.face(compose_occurrence(shell_occurrence, face))?);
                    }
                    shells.push(self.builder.model.add_closed_shell("", &faces));
                }
                let (outer, voids) = shells.split_first()?;
                let solid = if voids.is_empty() {
                    self.builder.model.add_manifold_solid_brep(name, *outer)
                } else {
                    self.builder.model.add_entity(
                        "BREP_WITH_VOIDS",
                        vec![
                            StepValue::String(name.to_owned()),
                            StepValue::Ref(*outer),
                            StepValue::List(voids.iter().copied().map(StepValue::Ref).collect()),
                        ],
                    )
                };
                out.push(solid);
            }
            _ => return None,
        }
        Some(())
    }
}

fn write_brep_solids(
    model: &mut StepModel,
    name: &str,
    shape: &Shape,
    brep: &BrepShape,
    pose: Pose,
) -> Vec<EntityId> {
    let mut emitter = BrepEmitter {
        builder: BrepBuilder::new(model),
        topology: &brep.topology,
        pose,
        mirror: pose.rotation.det() < 0.0,
        vertices: BTreeMap::new(),
        edges: BTreeMap::new(),
    };
    let mut solids = Vec::new();
    if emitter.solids(name, brep.root, &mut solids).is_some() && !solids.is_empty() {
        return solids;
    }
    drop(emitter);
    vec![write_tessellated_solid(
        model,
        name,
        &world_triangles(shape, pose),
    )]
}

// ---------------------------------------------------------------------------
// Shape dispatcher
// ---------------------------------------------------------------------------

fn write_shape_solids(
    model: &mut StepModel,
    name: &str,
    shape: &Shape,
    pose: Pose,
) -> Vec<EntityId> {
    match shape {
        Shape::Box(s) => vec![write_box_solid(model, name, s, pose)],
        Shape::BoxWithHoles(s) => vec![write_holed_box_solid(model, name, s, pose)],
        Shape::FeatureBox(s) => match &s.hole {
            Some(hole) => {
                let holed = HoledBoxShape {
                    base: s.base.clone(),
                    hole: hole.clone(),
                };
                vec![write_holed_box_solid(model, name, &holed, pose)]
            }
            None => vec![write_box_solid(model, name, &s.base, pose)],
        },
        Shape::Cylinder(s) => vec![write_cylinder_solid(model, name, s, pose)],
        Shape::CylinderWithHole(s) => vec![write_cylinder_with_hole_solid(model, name, s, pose)],
        Shape::Sphere(s) => vec![write_sphere_solid(model, name, s, pose)],
        Shape::Cone(s) => vec![write_cone_solid(model, name, s, pose)],
        Shape::Brep(brep) => write_brep_solids(model, name, shape, brep, pose),
        Shape::Extrude(s) => vec![write_extrude_solid(model, name, s, pose)],
        Shape::Revolve(s) => vec![write_revolve_solid(model, name, s, pose)],
        Shape::ProfiledBox(s) => vec![write_extrude_solid(model, name, &s.extrude, pose)],
        Shape::ChamferedBox(s) => vec![write_extrude_solid(model, name, &s.extrude, pose)],
        Shape::FilletedExtrude(s) => vec![write_extrude_solid(model, name, &s.extrude, pose)],
        Shape::Filleted(filleted) => match filleted.as_ref() {
            FilletedShape::SingleBoxEdge(s) => {
                vec![write_extrude_solid(model, name, &s.extrude, pose)]
            }
            FilletedShape::CylinderRim(s) => {
                vec![write_cylinder_rim_fillet_solid(model, name, s, pose)]
            }
            _ => vec![write_tessellated_solid(
                model,
                name,
                &world_triangles(shape, pose),
            )],
        },
        Shape::ShellBox(s) => vec![write_shell_box_solid(model, name, s, pose)],
        Shape::ShellPrism(s) => vec![write_shell_prism_solid(model, name, s, pose)],
        Shape::ThreadedCylinder(s) => write_threaded_cylinder_solids(model, name, s, pose),
        Shape::Compound(compound) => {
            let mut solids = Vec::new();
            for child in &compound.shapes {
                solids.extend(write_shape_solids(model, name, child, pose));
            }
            solids
        }
        Shape::Transformed(t) => {
            let inner_pose = Pose {
                rotation: t.rotation,
                translation: t.translation,
            };
            write_shape_solids(model, name, &t.inner, pose.compose(inner_pose))
        }
        other => vec![write_tessellated_solid(
            model,
            name,
            &world_triangles(other, pose),
        )],
    }
}

// ---------------------------------------------------------------------------
// Assembly & Styling helpers
// ---------------------------------------------------------------------------

fn emit_rigid_placement(model: &mut StepModel, transform: &RigidTransform) -> EntityId {
    let m = &transform.matrix;
    let origin = [m[0][3], m[1][3], m[2][3]];
    let x_axis = [m[0][0], m[1][0], m[2][0]];
    let z_axis = [m[0][2], m[1][2], m[2][2]];
    let point = model.add_cartesian_point("", origin);
    let axis = model.add_direction("", z_axis);
    let reference = model.add_direction("", x_axis);
    model.add_axis2_placement_3d("", point, Some(axis), Some(reference))
}

fn emit_style(
    model: &mut StepModel,
    name: &str,
    color: RgbColor,
    target: EntityId,
) -> EntityId {
    let colour = model.add_entity(
        "COLOUR_RGB",
        vec![
            StepValue::String(String::new()),
            StepValue::Real(color.r),
            StepValue::Real(color.g),
            StepValue::Real(color.b),
        ],
    );
    let fill_colour = model.add_entity(
        "FILL_AREA_STYLE_COLOUR",
        vec![StepValue::String(String::new()), StepValue::Ref(colour)],
    );
    let fill_area = model.add_entity(
        "FILL_AREA_STYLE",
        vec![
            StepValue::String(String::new()),
            StepValue::List(vec![StepValue::Ref(fill_colour)]),
        ],
    );
    let fill_style = model.add_entity(
        "SURFACE_STYLE_FILL_AREA",
        vec![StepValue::Ref(fill_area)],
    );
    let side_style = model.add_entity(
        "SURFACE_SIDE_STYLE",
        vec![
            StepValue::String(String::new()),
            StepValue::List(vec![StepValue::Ref(fill_style)]),
        ],
    );
    let usage = model.add_entity(
        "SURFACE_STYLE_USAGE",
        vec![
            StepValue::Enumeration("BOTH".into()),
            StepValue::Ref(side_style),
        ],
    );
    let assignment = model.add_entity(
        "PRESENTATION_STYLE_ASSIGNMENT",
        vec![StepValue::List(vec![StepValue::Ref(usage)])],
    );
    model.add_entity(
        "STYLED_ITEM",
        vec![
            StepValue::String(name.to_string()),
            StepValue::List(vec![StepValue::Ref(assignment)]),
            StepValue::Ref(target),
        ],
    )
}

#[derive(Clone, Copy)]
struct ProductContexts {
    product_context: EntityId,
    definition_context: EntityId,
    protocol_definition: EntityId,
}

fn emit_product_contexts(model: &mut StepModel) -> ProductContexts {
    let app_context = model.add_entity(
        "APPLICATION_CONTEXT",
        vec![StepValue::String("automotive design".to_string())],
    );
    let protocol_definition = model.add_entity(
        "APPLICATION_PROTOCOL_DEFINITION",
        vec![
            StepValue::String("international standard".to_string()),
            StepValue::String("automotive_design".to_string()),
            StepValue::Integer(2000),
            StepValue::Ref(app_context),
        ],
    );
    let product_context = model.add_entity(
        "PRODUCT_CONTEXT",
        vec![
            StepValue::String(String::new()),
            StepValue::Ref(app_context),
            StepValue::String("mechanical".to_string()),
        ],
    );
    let definition_context = model.add_entity(
        "PRODUCT_DEFINITION_CONTEXT",
        vec![
            StepValue::String("part definition".to_string()),
            StepValue::Ref(app_context),
            StepValue::String("design".to_string()),
        ],
    );
    ProductContexts {
        product_context,
        definition_context,
        protocol_definition,
    }
}

fn emit_product(
    model: &mut StepModel,
    product_id: &str,
    name: &str,
    units_context: EntityId,
    product_contexts: ProductContexts,
    origin_placement: EntityId,
    solids: &[EntityId],
) -> (EntityId, EntityId, EntityId) {
    let product = model.add_entity(
        "PRODUCT",
        vec![
            StepValue::String(product_id.to_string()),
            StepValue::String(name.to_string()),
            StepValue::String(String::new()),
            StepValue::List(vec![StepValue::Ref(product_contexts.product_context)]),
        ],
    );
    let formation = model.add_entity(
        "PRODUCT_DEFINITION_FORMATION",
        vec![
            StepValue::String(String::new()),
            StepValue::String(String::new()),
            StepValue::Ref(product),
        ],
    );
    let pd = model.add_entity(
        "PRODUCT_DEFINITION",
        vec![
            StepValue::String("design".to_string()),
            StepValue::String(String::new()),
            StepValue::Ref(formation),
            StepValue::Ref(product_contexts.definition_context),
        ],
    );
    let pds = model.add_entity(
        "PRODUCT_DEFINITION_SHAPE",
        vec![
            StepValue::String(String::new()),
            StepValue::String(String::new()),
            StepValue::Ref(pd),
        ],
    );
    let mut items = vec![StepValue::Ref(origin_placement)];
    for &solid in solids {
        items.push(StepValue::Ref(solid));
    }
    let rep_name = if solids.is_empty() {
        "SHAPE_REPRESENTATION"
    } else {
        "ADVANCED_BREP_SHAPE_REPRESENTATION"
    };
    let rep = model.add_entity(
        rep_name,
        vec![
            StepValue::String(name.to_string()),
            StepValue::List(items),
            StepValue::Ref(units_context),
        ],
    );
    let sdr = model.add_entity(
        "SHAPE_DEFINITION_REPRESENTATION",
        vec![StepValue::Ref(pds), StepValue::Ref(rep)],
    );
    (pd, rep, sdr)
}

// ---------------------------------------------------------------------------
// Public entry point
// ---------------------------------------------------------------------------

pub fn write_step(parts: &[StepOccurrence<'_>]) -> Vec<u8> {
    let mut model = StepModel::new();
    let units = add_mm_unit_context(&mut model);
    let product_contexts = emit_product_contexts(&mut model);
    let origin_placement = emit_rigid_placement(&mut model, &RigidTransform::IDENTITY);

    let mut sdrs = Vec::new();
    let mut cdsrs = Vec::new();
    let mut styled_items = Vec::new();

    if parts.len() == 1 && parts[0].parent.is_none() {
        let part = &parts[0];
        let solids = write_shape_solids(&mut model, part.name, part.shape, part.pose);
        let (pd, _rep, sdr) = emit_product(
            &mut model,
            part.occurrence_id,
            part.name,
            units.context,
            product_contexts,
            origin_placement,
            &solids,
        );
        sdrs.push(sdr);
        if let Some(color) = part.color.as_ref().and_then(parse_rgb_color) {
            for &solid in &solids {
                styled_items.push(emit_style(
                    &mut model,
                    &format!("{} colour", part.name),
                    color,
                    solid,
                ));
            }
            styled_items.push(emit_style(
                &mut model,
                &format!("{} colour", part.name),
                color,
                pd,
            ));
        }
    } else if !parts.is_empty() {
        // Deduplicate unique parts by canonical shape descriptor.
        let mut unique_products: BTreeMap<String, (EntityId, EntityId)> = BTreeMap::new();
        let mut occ_products: Vec<(EntityId, EntityId)> = Vec::with_capacity(parts.len());

        for (index, part) in parts.iter().enumerate() {
            let key = crate::step_import::shape_descriptor(part.shape).to_string();
            let pair = if let Some(&existing) = unique_products.get(&key) {
                existing
            } else {
                let solids =
                    write_shape_solids(&mut model, part.name, part.shape, Pose::IDENTITY);
                let (pd, rep, sdr) = emit_product(
                    &mut model,
                    &format!("part:{index}"),
                    part.name,
                    units.context,
                    product_contexts,
                    origin_placement,
                    &solids,
                );
                sdrs.push(sdr);
                unique_products.insert(key, (pd, rep));
                (pd, rep)
            };
            occ_products.push(pair);
        }

        // Root assembly product for top-level occurrences.
        let (root_pd, root_rep, root_sdr) = emit_product(
            &mut model,
            "cadpad",
            "cadpad",
            units.context,
            product_contexts,
            origin_placement,
            &[],
        );
        sdrs.push(root_sdr);

        let occ_index_by_id: BTreeMap<&str, usize> = parts
            .iter()
            .enumerate()
            .map(|(idx, part)| (part.occurrence_id, idx))
            .collect();

        for (index, part) in parts.iter().enumerate() {
            let (child_pd, child_rep) = occ_products[index];
            let (parent_pd, parent_rep, local_pose) = match part
                .parent
                .and_then(|pid| occ_index_by_id.get(pid).copied())
            {
                Some(p_idx) => {
                    let (ppd, prep) = occ_products[p_idx];
                    let rel = pose_inverse(parts[p_idx].pose).compose(part.pose);
                    (ppd, prep, rel)
                }
                None => (root_pd, root_rep, part.pose),
            };

            let nauo = model.add_entity(
                "NEXT_ASSEMBLY_USAGE_OCCURRENCE",
                vec![
                    StepValue::String(part.occurrence_id.to_string()),
                    StepValue::String(part.name.to_string()),
                    StepValue::String(String::new()),
                    StepValue::Ref(parent_pd),
                    StepValue::Ref(child_pd),
                    StepValue::Omitted,
                ],
            );
            let placement_shape = model.add_entity(
                "PRODUCT_DEFINITION_SHAPE",
                vec![
                    StepValue::String("Placement".to_string()),
                    StepValue::String(String::new()),
                    StepValue::Ref(nauo),
                ],
            );
            let target_placement =
                emit_rigid_placement(&mut model, &pose_to_rigid_transform(local_pose));
            let transformation = model.add_entity(
                "ITEM_DEFINED_TRANSFORMATION",
                vec![
                    StepValue::String(String::new()),
                    StepValue::String(String::new()),
                    StepValue::Ref(origin_placement),
                    StepValue::Ref(target_placement),
                ],
            );
            let relationship = model.add_complex_entity(vec![
                (
                    "REPRESENTATION_RELATIONSHIP",
                    vec![
                        StepValue::String(String::new()),
                        StepValue::String(String::new()),
                        StepValue::Ref(child_rep),
                        StepValue::Ref(parent_rep),
                    ],
                ),
                (
                    "REPRESENTATION_RELATIONSHIP_WITH_TRANSFORMATION",
                    vec![StepValue::Ref(transformation)],
                ),
                ("SHAPE_REPRESENTATION_RELATIONSHIP", vec![]),
            ]);
            let cdsr = model.add_entity(
                "CONTEXT_DEPENDENT_SHAPE_REPRESENTATION",
                vec![
                    StepValue::Ref(relationship),
                    StepValue::Ref(placement_shape),
                ],
            );
            cdsrs.push(cdsr);

            if let Some(color) = part.color.as_ref().and_then(parse_rgb_color) {
                styled_items.push(emit_style(
                    &mut model,
                    &format!("{} colour", part.name),
                    color,
                    nauo,
                ));
            }
        }
    }

    model.clear_roots();
    for sdr in sdrs {
        model.add_root(sdr);
    }
    for cdsr in cdsrs {
        model.add_root(cdsr);
    }
    for styled in styled_items {
        model.add_root(styled);
    }
    model.add_root(units.context);
    model.add_root(units.uncertainty_context);
    model.add_root(product_contexts.protocol_definition);

    let header = StepHeader::new("2026-01-01T00:00:00").with_file_name("cadpad.step");
    let step_text = model
        .write(&header)
        .expect("canonical STEP export must succeed");

    let metadata_occurrences = parts
        .iter()
        .map(|part| {
            json!({
                "name": part.name,
                "occurrence_id": part.occurrence_id,
                "parent": part.parent,
                "color": part.color,
                "pose": {
                    "rotation": part.pose.rotation.0,
                    "translation": part.pose.translation,
                },
                "shape": crate::step_import::shape_descriptor(part.shape),
            })
        })
        .collect::<Vec<_>>();
    let metadata = json!({
        "version": 1,
        "occurrences": metadata_occurrences,
    });
    let metadata_json = crate::step_import::escape_comment_json(
        &serde_json::to_string(&metadata).unwrap_or_else(|_| "{}".to_owned()),
    );
    let metadata_line = format!(
        "{} {metadata_json} */\n",
        crate::step_import::metadata_marker()
    );

    // General kernel B-rep parts have no custom descriptor; without the
    // metadata comment re-import decodes the STEP topology directly.
    let has_brep = parts
        .iter()
        .any(|part| crate::step_import::contains_brep(part.shape));
    if has_brep {
        return step_text.into_bytes();
    }
    if let Some(pos) = step_text.find("DATA;\n") {
        let insert_at = pos + "DATA;\n".len();
        let mut out = String::with_capacity(step_text.len() + metadata_line.len());
        out.push_str(&step_text[..insert_at]);
        out.push_str(&metadata_line);
        out.push_str(&step_text[insert_at..]);
        out.into_bytes()
    } else {
        step_text.into_bytes()
    }
}
