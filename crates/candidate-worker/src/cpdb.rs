//! Conversion between [`BrepShape`] and `cadpad_kernel::save_format::SaveFile`
//! (`CPDB` native save container) for the disk solid cache.

use crate::WorkerError;
use crate::brep::{BrepShape, dr, pt, transform_curve, transform_surface};
use crate::primitives::Shape;
use crate::{PRODUCER, brep_build};
use cadpad_kernel::curves::{Circle, Line};
use cadpad_kernel::geom::{
    CurveGeom, SurfaceGeom, curve_handle, edge_curve_geom, face_surface_geom, surface_handle,
};
use cadpad_kernel::math::{Direction3, Point3, Transform3, Vector3};
use cadpad_kernel::save_format::{
    Curve as SaveCurve, Edge as SaveEdge, EntityRef, Face as SaveFace, HistoryRecord,
    Loop as SaveLoop, RoleEntry, SaveFile, Shell as SaveShell, Solid as SaveSolid,
    Surface as SaveSurface, Vertex as SaveVertex,
};
use cadpad_kernel::surfaces::{Cylinder, Plane};
use cadpad_kernel::tolerance::{CONFUSION_TOLERANCE_MM, LINEAR_TOLERANCE_MM};
use cadpad_kernel::topology::{Orientation, Shape as KShape, ShapeId, ShapeKind, Topology};
use std::collections::BTreeMap;

fn compose(parent: KShape, child: KShape) -> KShape {
    KShape::new(
        child.id(),
        parent.orientation().compose(child.orientation()),
        parent.placement().compose(child.placement()),
    )
}

fn point3(coords: [f64; 3]) -> Point3 {
    Point3::new(coords[0], coords[1], coords[2])
}

fn dir3(coords: [f64; 3]) -> Option<Direction3> {
    Direction3::new(Vector3::new(coords[0], coords[1], coords[2]))
}

struct SaveBuilder<'a> {
    topology: &'a Topology,
    curves: Vec<SaveCurve>,
    surfaces: Vec<SaveSurface>,
    vertices: Vec<SaveVertex>,
    edges: Vec<SaveEdge>,
    loops: Vec<SaveLoop>,
    faces: Vec<SaveFace>,
    shells: Vec<SaveShell>,
    solids: Vec<SaveSolid>,
    vertex_map: BTreeMap<ShapeId, u32>,
    edge_map: BTreeMap<(ShapeId, bool), u32>,
    face_map: BTreeMap<ShapeId, u32>,
}

impl<'a> SaveBuilder<'a> {
    fn new(topology: &'a Topology) -> Self {
        Self {
            topology,
            curves: Vec::new(),
            surfaces: Vec::new(),
            vertices: Vec::new(),
            edges: Vec::new(),
            loops: Vec::new(),
            faces: Vec::new(),
            shells: Vec::new(),
            solids: Vec::new(),
            vertex_map: BTreeMap::new(),
            edge_map: BTreeMap::new(),
            face_map: BTreeMap::new(),
        }
    }

    fn record_vertex(&mut self, vertex: KShape, placement: Transform3) -> Option<u32> {
        if let Some(&idx) = self.vertex_map.get(&vertex.id()) {
            return Some(idx);
        }
        let local = self.topology.vertex_point(vertex)?;
        let world = placement.transform_point(local);
        let idx = self.vertices.len() as u32;
        self.vertices.push(SaveVertex { point: pt(world) });
        self.vertex_map.insert(vertex.id(), idx);
        Some(idx)
    }

    fn add_edge(&mut self, edge_occ: KShape) -> Option<u32> {
        let is_closed = self
            .topology
            .edge_endpoints(edge_occ)
            .is_some_and(|(s, e)| s.distance(e) <= CONFUSION_TOLERANCE_MM);
        let reversed = is_closed && edge_occ.orientation().is_reversed();
        if let Some(&idx) = self.edge_map.get(&(edge_occ.id(), reversed)) {
            return Some(idx);
        }
        let local = edge_curve_geom(self.topology, edge_occ)?;
        let curve = transform_curve(&local, &edge_occ.placement());
        let (t0, t1) = self.topology.edge_parameter_range(edge_occ)?;
        let (save_curve, range_start, range_end) = match curve {
            CurveGeom::Segment { start, end } => {
                let diff = end - start;
                let len = diff.length();
                let dir = diff.normalize()?;
                if reversed {
                    (
                        SaveCurve::Line {
                            origin: pt(end),
                            direction: dr(-dir),
                        },
                        (1.0 - t1) * len,
                        (1.0 - t0) * len,
                    )
                } else {
                    (
                        SaveCurve::Line {
                            origin: pt(start),
                            direction: dr(dir),
                        },
                        t0 * len,
                        t1 * len,
                    )
                }
            }
            CurveGeom::Line(line) => {
                if reversed {
                    (
                        SaveCurve::Line {
                            origin: pt(line.origin),
                            direction: dr(-line.direction),
                        },
                        -t1,
                        -t0,
                    )
                } else {
                    (
                        SaveCurve::Line {
                            origin: pt(line.origin),
                            direction: dr(line.direction),
                        },
                        t0,
                        t1,
                    )
                }
            }
            CurveGeom::Circle(circle) => {
                if reversed {
                    let rev_circle = Circle::new(circle.center, -circle.normal, circle.radius)?;
                    let alpha = rev_circle
                        .x_axis
                        .as_vector()
                        .dot(circle.y_axis())
                        .atan2(
                            rev_circle
                                .x_axis
                                .as_vector()
                                .dot(circle.x_axis.as_vector()),
                        );
                    (
                        SaveCurve::Circle {
                            center: pt(circle.center),
                            normal: dr(-circle.normal),
                            radius: circle.radius,
                        },
                        alpha - t1,
                        alpha - t0,
                    )
                } else {
                    let delta = circle_angle_offset(&circle)?;
                    (
                        SaveCurve::Circle {
                            center: pt(circle.center),
                            normal: dr(circle.normal),
                            radius: circle.radius,
                        },
                        t0 + delta,
                        t1 + delta,
                    )
                }
            }
            CurveGeom::Arc(arc) => {
                if reversed {
                    let rev_circle =
                        Circle::new(arc.circle.center, -arc.circle.normal, arc.circle.radius)?;
                    let alpha = rev_circle
                        .x_axis
                        .as_vector()
                        .dot(arc.circle.y_axis())
                        .atan2(
                            rev_circle
                                .x_axis
                                .as_vector()
                                .dot(arc.circle.x_axis.as_vector()),
                        );
                    (
                        SaveCurve::Circle {
                            center: pt(arc.circle.center),
                            normal: dr(-arc.circle.normal),
                            radius: arc.circle.radius,
                        },
                        alpha - (arc.start_angle + t1),
                        alpha - (arc.start_angle + t0),
                    )
                } else {
                    let delta = circle_angle_offset(&arc.circle)?;
                    (
                        SaveCurve::Circle {
                            center: pt(arc.circle.center),
                            normal: dr(arc.circle.normal),
                            radius: arc.circle.radius,
                        },
                        arc.start_angle + t0 + delta,
                        arc.start_angle + t1 + delta,
                    )
                }
            }
            _ => return None,
        };

        if let Some((v0, v1)) = self.topology.edge_vertices(edge_occ) {
            self.record_vertex(v0, edge_occ.placement());
            self.record_vertex(v1, edge_occ.placement());
        }

        let curve_idx = self.curves.len() as u32;
        self.curves.push(save_curve);
        let edge_idx = self.edges.len() as u32;
        self.edges.push(SaveEdge {
            curve: curve_idx,
            range_start,
            range_end,
            tolerance: LINEAR_TOLERANCE_MM,
        });
        self.edge_map.insert((edge_occ.id(), reversed), edge_idx);
        Some(edge_idx)
    }

    fn add_wire(&mut self, wire_occ: KShape) -> Option<u32> {
        let mut loop_edges = Vec::new();
        for edge in self.topology.wire_edges(wire_occ)? {
            let edge_occ = compose(wire_occ, *edge);
            loop_edges.push(self.add_edge(edge_occ)?);
        }
        let loop_idx = self.loops.len() as u32;
        self.loops.push(SaveLoop { edges: loop_edges });
        Some(loop_idx)
    }

    fn add_face(&mut self, face_occ: KShape) -> Option<u32> {
        if let Some(&idx) = self.face_map.get(&face_occ.id()) {
            return Some(idx);
        }
        let local_surface = face_surface_geom(self.topology, face_occ)?;
        let surface = transform_surface(&local_surface, &face_occ.placement());
        let save_surface = match surface {
            SurfaceGeom::Plane(plane) => SaveSurface::Plane {
                origin: pt(plane.origin),
                normal: dr(plane.normal),
            },
            SurfaceGeom::Cylinder(cylinder) => SaveSurface::Cylinder {
                origin: pt(cylinder.origin),
                axis: dr(cylinder.axis),
                radius: cylinder.radius,
            },
            _ => return None,
        };

        let mut loop_indices = Vec::new();
        let outer = self.topology.face_outer_wire(face_occ)?;
        loop_indices.push(self.add_wire(compose(face_occ, outer))?);
        for inner in self.topology.face_inner_wires(face_occ).unwrap_or(&[]) {
            loop_indices.push(self.add_wire(compose(face_occ, *inner))?);
        }

        let surface_idx = self.surfaces.len() as u32;
        self.surfaces.push(save_surface);
        let face_idx = self.faces.len() as u32;
        self.faces.push(SaveFace {
            surface: surface_idx,
            loops: loop_indices,
            reversed: face_occ.orientation().is_reversed(),
        });
        self.face_map.insert(face_occ.id(), face_idx);
        Some(face_idx)
    }

    fn add_shell(&mut self, shell_occ: KShape) -> Option<u32> {
        let mut face_indices = Vec::new();
        for face in self.topology.shell_faces(shell_occ)? {
            let face_occ = compose(shell_occ, *face);
            face_indices.push(self.add_face(face_occ)?);
        }
        let shell_idx = self.shells.len() as u32;
        self.shells.push(SaveShell {
            faces: face_indices,
        });
        Some(shell_idx)
    }

    fn collect_solids(&mut self, occ: KShape) -> Option<()> {
        match self.topology.kind(occ.id())? {
            ShapeKind::Compound => {
                for child in self.topology.compound_children(occ)? {
                    self.collect_solids(compose(occ, *child))?;
                }
                Some(())
            }
            ShapeKind::Solid => {
                let mut shell_indices = Vec::new();
                for shell in self.topology.solid_shells(occ)? {
                    shell_indices.push(self.add_shell(compose(occ, *shell))?);
                }
                self.solids.push(SaveSolid {
                    shells: shell_indices,
                });
                Some(())
            }
            ShapeKind::Shell => {
                let shell_idx = self.add_shell(occ)?;
                self.solids.push(SaveSolid {
                    shells: vec![shell_idx],
                });
                Some(())
            }
            _ => None,
        }
    }
}

fn circle_angle_offset(circle: &Circle) -> Option<f64> {
    let default_circle = Circle::new(circle.center, circle.normal, circle.radius)?;
    let x = circle.x_axis.as_vector();
    Some(
        x.dot(default_circle.y_axis())
            .atan2(x.dot(default_circle.x_axis.as_vector())),
    )
}

/// Convert a [`BrepShape`] to a `CPDB` [`SaveFile`], returning `None` when
/// the B-rep contains curve or surface types not yet supported by `save_format`.
pub fn brep_to_save_file(brep: &BrepShape) -> Option<SaveFile> {
    let mut builder = SaveBuilder::new(&brep.topology);
    builder.collect_solids(brep.root)?;
    if builder.faces.is_empty() || builder.solids.is_empty() {
        return None;
    }

    let mut role_map = Vec::new();
    for (index, face_id) in brep.faces.iter().enumerate() {
        if let Some(&save_face_idx) = builder.face_map.get(face_id) {
            for role in &brep.face_roles[index] {
                role_map.push(RoleEntry {
                    role: role.clone(),
                    entity: EntityRef::Face(save_face_idx),
                });
            }
        }
    }

    let history = vec![HistoryRecord {
        feature: brep.feature_id.clone(),
        operation: "brep".to_owned(),
        inputs: Vec::new(),
        outputs: (0..builder.solids.len() as u32).collect(),
    }];

    let mut save = SaveFile {
        producer_id: PRODUCER.to_owned(),
        kernel_version: env!("CARGO_PKG_VERSION").to_owned(),
        curves: builder.curves,
        surfaces: builder.surfaces,
        pcurves: Vec::new(),
        vertices: builder.vertices,
        edges: builder.edges,
        loops: builder.loops,
        faces: builder.faces,
        shells: builder.shells,
        solids: builder.solids,
        role_map,
        history,
    };
    save.canonicalize();
    Some(save)
}

/// Encode a [`Shape`] into `CPDB` bytes if it is a `Shape::Brep` or
/// `to_brep`-convertible shape supported by `save_format`.
pub fn encode_shape_cpdb(shape: &Shape) -> Option<Vec<u8>> {
    let brep = brep_build::to_brep(shape)?;
    let save = brep_to_save_file(&brep)?;
    Some(save.encode())
}

fn chain_loop_edges(
    topology: &Topology,
    topo_edges: &[KShape],
    edge_indices: &[u32],
    feature_id: &str,
) -> Result<Vec<KShape>, WorkerError> {
    if edge_indices.is_empty() {
        return Err(WorkerError::simple("cpdb loop has no edges").feature(feature_id));
    }
    if edge_indices.len() == 1 {
        let edge = *topo_edges
            .get(edge_indices[0] as usize)
            .ok_or_else(|| WorkerError::simple("cpdb edge index out of range").feature(feature_id))?;
        return Ok(vec![edge]);
    }

    for first_orientation in [Orientation::Forward, Orientation::Reversed] {
        let first = topo_edges[edge_indices[0] as usize].with_orientation(first_orientation);
        let mut chain = Vec::with_capacity(edge_indices.len());
        chain.push(first);
        let Some((first_start, mut prev_end)) = topology.edge_endpoints(first) else {
            continue;
        };
        let mut ok = true;
        for &idx in &edge_indices[1..] {
            let base = topo_edges[idx as usize];
            let Some((s, e)) = topology.edge_endpoints(base) else {
                ok = false;
                break;
            };
            if s.distance(prev_end) <= CONFUSION_TOLERANCE_MM {
                chain.push(base.with_orientation(Orientation::Forward));
                prev_end = e;
            } else if e.distance(prev_end) <= CONFUSION_TOLERANCE_MM {
                chain.push(base.with_orientation(Orientation::Reversed));
                prev_end = s;
            } else {
                ok = false;
                break;
            }
        }
        if ok && prev_end.distance(first_start) <= CONFUSION_TOLERANCE_MM {
            return Ok(chain);
        }
    }

    Err(WorkerError::simple("cpdb loop edges do not form a closed chain").feature(feature_id))
}

/// Reconstruct a [`BrepShape`] from a decoded `CPDB` [`SaveFile`].
pub fn save_file_to_brep(feature_id: &str, save: &SaveFile) -> Result<BrepShape, WorkerError> {
    let err = |msg: &str| WorkerError::simple(msg.to_owned()).feature(feature_id);
    let mut topology = Topology::new();

    let mut topo_edges = Vec::with_capacity(save.edges.len());
    for edge in &save.edges {
        let save_curve = save
            .curves
            .get(edge.curve as usize)
            .ok_or_else(|| err("cpdb edge curve index out of range"))?;
        let curve_geom = match save_curve {
            SaveCurve::Line { origin, direction } => {
                let d = dir3(*direction).ok_or_else(|| err("cpdb line direction is zero"))?;
                CurveGeom::Line(Line::new(point3(*origin), d))
            }
            SaveCurve::Circle {
                center,
                normal,
                radius,
            } => {
                let n = dir3(*normal).ok_or_else(|| err("cpdb circle normal is zero"))?;
                let circle = Circle::new(point3(*center), n, *radius)
                    .ok_or_else(|| err("cpdb circle has invalid radius"))?;
                CurveGeom::Circle(circle)
            }
        };
        let handle = curve_handle(curve_geom);
        let p0 = handle.point_at(edge.range_start);
        let p1 = handle.point_at(edge.range_end);
        let v0 = topology.add_vertex(p0);
        let v1 = if p0.distance(p1) <= CONFUSION_TOLERANCE_MM {
            v0
        } else {
            topology.add_vertex(p1)
        };
        let edge_shape = topology
            .add_edge(handle, (edge.range_start, edge.range_end), v0, v1)
            .map_err(|e| WorkerError::simple(format!("cpdb edge invalid: {e}")).feature(feature_id))?;
        topo_edges.push(edge_shape);
    }

    let mut topo_wires = Vec::with_capacity(save.loops.len());
    for loop_entry in &save.loops {
        let oriented = chain_loop_edges(&topology, &topo_edges, &loop_entry.edges, feature_id)?;
        let wire = topology
            .add_wire(&oriented)
            .map_err(|e| WorkerError::simple(format!("cpdb wire invalid: {e}")).feature(feature_id))?;
        topo_wires.push(wire);
    }

    let mut topo_faces = Vec::with_capacity(save.faces.len());
    for face in &save.faces {
        let save_surface = save
            .surfaces
            .get(face.surface as usize)
            .ok_or_else(|| err("cpdb face surface index out of range"))?;
        let surface_geom = match save_surface {
            SaveSurface::Plane { origin, normal } => {
                let n = dir3(*normal).ok_or_else(|| err("cpdb plane normal is zero"))?;
                SurfaceGeom::Plane(Plane::new(point3(*origin), n))
            }
            SaveSurface::Cylinder {
                origin,
                axis,
                radius,
            } => {
                let a = dir3(*axis).ok_or_else(|| err("cpdb cylinder axis is zero"))?;
                let cyl = Cylinder::new(point3(*origin), a, *radius)
                    .ok_or_else(|| err("cpdb cylinder has invalid radius"))?;
                SurfaceGeom::Cylinder(cyl)
            }
        };
        let surface = surface_handle(surface_geom);
        let (&outer_idx, inner_indices) = face
            .loops
            .split_first()
            .ok_or_else(|| err("cpdb face has no outer loop"))?;
        let outer = *topo_wires
            .get(outer_idx as usize)
            .ok_or_else(|| err("cpdb outer loop index out of range"))?;
        let mut inner = Vec::with_capacity(inner_indices.len());
        for &idx in inner_indices {
            inner.push(
                *topo_wires
                    .get(idx as usize)
                    .ok_or_else(|| err("cpdb inner loop index out of range"))?,
            );
        }
        let mut face_shape = topology
            .add_face(Some(surface), outer, &inner)
            .map_err(|e| WorkerError::simple(format!("cpdb face invalid: {e}")).feature(feature_id))?;
        if face.reversed {
            face_shape = face_shape.reversed();
        }
        topo_faces.push(face_shape);
    }

    let mut topo_shells = Vec::with_capacity(save.shells.len());
    for shell in &save.shells {
        let mut faces = Vec::with_capacity(shell.faces.len());
        for &idx in &shell.faces {
            faces.push(
                *topo_faces
                    .get(idx as usize)
                    .ok_or_else(|| err("cpdb shell face index out of range"))?,
            );
        }
        let shell_shape = topology
            .add_shell(&faces)
            .map_err(|e| WorkerError::simple(format!("cpdb shell invalid: {e}")).feature(feature_id))?;
        topo_shells.push(shell_shape);
    }

    let mut topo_solids = Vec::with_capacity(save.solids.len());
    for solid in &save.solids {
        let mut shells = Vec::with_capacity(solid.shells.len());
        for &idx in &solid.shells {
            shells.push(
                *topo_shells
                    .get(idx as usize)
                    .ok_or_else(|| err("cpdb solid shell index out of range"))?,
            );
        }
        let solid_shape = topology
            .add_solid(&shells)
            .map_err(|e| WorkerError::simple(format!("cpdb solid invalid: {e}")).feature(feature_id))?;
        topo_solids.push(solid_shape);
    }

    let root = match topo_solids.as_slice() {
        [single] => *single,
        [] => match topo_shells.as_slice() {
            [single] => *single,
            _ => return Err(err("cpdb save contains no solids or shells")),
        },
        many => topology
            .add_compound(many)
            .map_err(|e| WorkerError::simple(format!("cpdb compound invalid: {e}")).feature(feature_id))?,
    };

    let mut face_roles_by_face_id: BTreeMap<ShapeId, Vec<String>> = BTreeMap::new();
    for entry in &save.role_map {
        if let EntityRef::Face(face_idx) = entry.entity
            && let Some(face_shape) = topo_faces.get(face_idx as usize)
        {
            face_roles_by_face_id
                .entry(face_shape.id())
                .or_default()
                .push(entry.role.clone());
        }
    }

    BrepShape::new(feature_id, topology, root, face_roles_by_face_id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::{BoxShape, CylinderShape};
    use cadpad_kernel::save_format;

    #[test]
    fn box_round_trips_through_cpdb() {
        let shape = Shape::Box(BoxShape {
            min: [0.0, 0.0, 0.0],
            max: [10.0, 20.0, 30.0],
            feature_id: "feat:box".to_owned(),
        });
        let brep = brep_build::to_brep(&shape).expect("box converts to brep");
        let save = brep_to_save_file(&brep).expect("box converts to cpdb");
        let bytes = save.encode();
        assert!(bytes.starts_with(&save_format::MAGIC));
        let decoded = save_format::decode(&bytes).expect("cpdb decodes");
        let restored = save_file_to_brep("feat:box", &decoded).expect("cpdb restores brep");

        assert_eq!(restored.face_count(), brep.face_count());
        assert_eq!(restored.edge_count(), brep.edge_count());
        assert_eq!(restored.solid_count(), brep.solid_count());
        assert!((restored.volume() - brep.volume()).abs() < 1e-6);
        assert!((restored.area() - brep.area()).abs() < 1e-6);
        assert_eq!(restored.feature_roles().len(), brep.feature_roles().len());
    }

    #[test]
    fn cylinder_round_trips_through_cpdb() {
        let shape = Shape::Cylinder(CylinderShape {
            base: [1.0, 2.0, 0.0],
            radius: 5.0,
            height: 12.0,
            axis: crate::primitives::Axis::Z,
            feature_id: "feat:cyl".to_owned(),
        });
        let brep = brep_build::to_brep(&shape).expect("cylinder converts to brep");
        let save = brep_to_save_file(&brep).expect("cylinder converts to cpdb");
        let bytes = save.encode();
        let decoded = save_format::decode(&bytes).expect("cpdb decodes");
        let restored = save_file_to_brep("feat:cyl", &decoded).expect("cpdb restores brep");

        assert_eq!(restored.face_count(), brep.face_count());
        assert_eq!(restored.solid_count(), brep.solid_count());
        assert!((restored.volume() - brep.volume()).abs() < 1e-6);
        assert!((restored.area() - brep.area()).abs() < 1e-6);
    }
}
