//! STEP geometry/topology and assembly round-trip helpers (X2.2, X2.3).
//!
//! This module builds deterministic models with [`super::step_writer`] using
//! analytic planes/cylinders and circular edges (no B-spline approximation),
//! writes the millimetre/radian unit context and F2 uncertainty, and provides
//! round-trip measurements against [`super::step_topology`],
//! [`super::step_geometry`] and [`super::step_assembly`].
//!
//! The assembly emitter writes one `PRODUCT` per part, one
//! `NEXT_ASSEMBLY_USAGE_OCCURRENCE` per occurrence with a rigid
//! `ITEM_DEFINED_TRANSFORMATION`, and presentation colours through
//! `STYLED_ITEM`/`COLOUR_RGB` (definition-level colours plus occurrence
//! overrides). Shared products are referenced by every occurrence instead of
//! being duplicated.
//!
//! Units are millimetres and radians, with the F2 linear/confusion tolerance
//! ([`ROUND_TRIP_UNCERTAINTY_MM`]) written as the STEP uncertainty.

use std::f64::consts::PI;

use super::step_assembly::{RgbColor, RigidTransform, StepAssembly};
use super::step_geometry::{Point3, Surface};
use super::step_heal::{self, HealingReport};
use super::step_topology::{self, Topology, STEP_INVALID_TOPOLOGY};
use super::step_units::StepError;
use super::step_writer::{
    EntityId, StepHeader, StepModel, StepValue, StepWriteError, STEP_WRITE_INVALID_GEOMETRY,
};

/// F2 linear/confusion tolerance written into exported files, in millimetres.
pub const ROUND_TRIP_UNCERTAINTY_MM: f64 = 1e-7;

// ---------------------------------------------------------------------------
// Unit context
// ---------------------------------------------------------------------------

/// Entity ids of the millimetre/radian unit context emitted into a model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnitContext {
    /// `GLOBAL_UNIT_ASSIGNED_CONTEXT` referenced by shape representations.
    pub context: EntityId,
    /// `GLOBAL_UNCERTAINTY_ASSIGNED_CONTEXT` carrying the F2 uncertainty.
    pub uncertainty_context: EntityId,
}

/// Emit millimetre, radian, solid-angle and F2 uncertainty records and return
/// the context reference to place on shape representations.
pub fn add_mm_unit_context(model: &mut StepModel) -> UnitContext {
    let length_unit = model.add_complex_entity(vec![
        ("LENGTH_UNIT", vec![]),
        ("NAMED_UNIT", vec![StepValue::Derived]),
        (
            "SI_UNIT",
            vec![
                StepValue::Enumeration("MILLI".into()),
                StepValue::Enumeration("METRE".into()),
            ],
        ),
    ]);
    let angle_unit = model.add_complex_entity(vec![
        ("NAMED_UNIT", vec![StepValue::Derived]),
        ("PLANE_ANGLE_UNIT", vec![]),
        (
            "SI_UNIT",
            vec![StepValue::Omitted, StepValue::Enumeration("RADIAN".into())],
        ),
    ]);
    let solid_angle_unit = model.add_complex_entity(vec![
        ("NAMED_UNIT", vec![StepValue::Derived]),
        (
            "SI_UNIT",
            vec![
                StepValue::Omitted,
                StepValue::Enumeration("STERADIAN".into()),
            ],
        ),
        ("SOLID_ANGLE_UNIT", vec![]),
    ]);
    let uncertainty = model.add_entity(
        "UNCERTAINTY_MEASURE_WITH_UNIT",
        vec![
            StepValue::Typed {
                name: "LENGTH_MEASURE".into(),
                parameters: vec![StepValue::Real(ROUND_TRIP_UNCERTAINTY_MM)],
            },
            reference(length_unit),
            string("distance_accuracy_value"),
            string("confusion accuracy"),
        ],
    );
    let context = model.add_complex_entity(vec![
        ("GEOMETRIC_REPRESENTATION_CONTEXT", vec![StepValue::Integer(3)]),
        (
            "GLOBAL_UNCERTAINTY_ASSIGNED_CONTEXT",
            vec![StepValue::List(vec![reference(uncertainty)])],
        ),
        (
            "GLOBAL_UNIT_ASSIGNED_CONTEXT",
            vec![StepValue::List(vec![
                reference(length_unit),
                reference(angle_unit),
                reference(solid_angle_unit),
            ])],
        ),
        (
            "REPRESENTATION_CONTEXT",
            vec![string("Context #1"), string("3D")],
        ),
    ]);
    UnitContext {
        context,
        uncertainty_context: context,
    }
}

// ---------------------------------------------------------------------------
// Analytic solid fixtures
// ---------------------------------------------------------------------------

/// Analytic solids that can be emitted to STEP and measured after decoding.
#[derive(Clone, Debug, PartialEq)]
pub enum PartGeometry {
    /// Axis-aligned box between `min` and `max` in millimetres.
    Box {
        min: [f64; 3],
        max: [f64; 3],
    },
    /// Axis-aligned plate with one cylindrical through hole along Z.
    PlateWithHole {
        min: [f64; 3],
        max: [f64; 3],
        /// Hole axis centre in the XY plane, in millimetres.
        hole_center: [f64; 2],
        /// Hole radius in millimetres.
        hole_radius: f64,
    },
    /// Right circular cylinder with its axis parallel to +Z.
    Cylinder {
        /// Cylinder axis centre in the XY plane, in millimetres.
        center: [f64; 2],
        z_min: f64,
        height: f64,
        radius: f64,
    },
}

/// Closed-form properties and face-type counts of a [`PartGeometry`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AnalyticProperties {
    pub volume: f64,
    pub area: f64,
    pub bounds_min: Point3,
    pub bounds_max: Point3,
    pub plane_faces: usize,
    pub cylindrical_faces: usize,
    pub other_faces: usize,
}

impl PartGeometry {
    /// Closed-form volume, area, bounds and surface-type counts.
    pub fn analytic(&self) -> AnalyticProperties {
        match self {
            Self::Box { min, max } => {
                let extents = [
                    max[0] - min[0],
                    max[1] - min[1],
                    max[2] - min[2],
                ];
                AnalyticProperties {
                    volume: extents[0] * extents[1] * extents[2],
                    area: 2.0
                        * (extents[0] * extents[1]
                            + extents[1] * extents[2]
                            + extents[2] * extents[0]),
                    bounds_min: *min,
                    bounds_max: *max,
                    plane_faces: 6,
                    cylindrical_faces: 0,
                    other_faces: 0,
                }
            }
            Self::PlateWithHole {
                min,
                max,
                hole_center: _,
                hole_radius,
            } => {
                let [dx, dy, dz] = [
                    max[0] - min[0],
                    max[1] - min[1],
                    max[2] - min[2],
                ];
                let radius = *hole_radius;
                let hole_area = PI * radius * radius;
                let hole_volume = hole_area * dz;
                AnalyticProperties {
                    volume: dx * dy * dz - hole_volume,
                    area: 2.0 * (dx * dy - hole_area)
                        + 2.0 * (dx + dy) * dz
                        + 2.0 * PI * radius * dz,
                    bounds_min: *min,
                    bounds_max: *max,
                    plane_faces: 6,
                    cylindrical_faces: 1,
                    other_faces: 0,
                }
            }
            Self::Cylinder {
                center,
                z_min,
                height,
                radius,
            } => {
                let radius = *radius;
                let height = *height;
                let circle_area = PI * radius * radius;
                AnalyticProperties {
                    volume: circle_area * height,
                    area: 2.0 * circle_area + 2.0 * PI * radius * height,
                    bounds_min: [
                        center[0] - radius,
                        center[1] - radius,
                        *z_min,
                    ],
                    bounds_max: [
                        center[0] + radius,
                        center[1] + radius,
                        z_min + height,
                    ],
                    plane_faces: 2,
                    cylindrical_faces: 1,
                    other_faces: 0,
                }
            }
        }
    }

    /// Emit this solid into `model` under `name` and return the
    /// `MANIFOLD_SOLID_BREP` entity id.
    pub fn add_to(
        &self,
        model: &mut StepModel,
        name: &str,
    ) -> Result<EntityId, StepWriteError> {
        match self {
            Self::Box { min, max } => {
                validate_box(*min, *max)?;
                model.add_box_solid(name, *min, *max)
            }
            Self::PlateWithHole {
                min,
                max,
                hole_center,
                hole_radius,
            } => {
                validate_box(*min, *max)?;
                validate_hole(*min, *max, *hole_center, *hole_radius)?;
                Ok(add_plate_with_hole_solid(
                    model,
                    name,
                    *min,
                    *max,
                    *hole_center,
                    *hole_radius,
                ))
            }
            Self::Cylinder {
                center,
                z_min,
                height,
                radius,
            } => {
                validate_cylinder(*center, *z_min, *height, *radius)?;
                Ok(add_cylinder_solid(
                    model,
                    name,
                    *center,
                    *z_min,
                    *height,
                    *radius,
                ))
            }
        }
    }
}

/// Measured properties and surface-type counts of a decoded single-solid
/// topology.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GeometrySummary {
    pub solids: usize,
    pub faces: usize,
    pub plane_faces: usize,
    pub cylindrical_faces: usize,
    pub other_faces: usize,
    pub volume: f64,
    pub area: f64,
    pub bounds_min: Point3,
    pub bounds_max: Point3,
}

/// Measure the first solid of `topology` and count face surface types.
pub fn summarize_topology(topology: &Topology) -> Option<GeometrySummary> {
    let properties = topology.solid_properties(0)?;
    let mut plane_faces = 0;
    let mut cylindrical_faces = 0;
    let mut other_faces = 0;
    for face in &topology.faces {
        match face.surface {
            Surface::Plane(_) => plane_faces += 1,
            Surface::Cylinder(_) => cylindrical_faces += 1,
            _ => other_faces += 1,
        }
    }
    Some(GeometrySummary {
        solids: topology.solids.len(),
        faces: topology.faces.len(),
        plane_faces,
        cylindrical_faces,
        other_faces,
        volume: properties.volume,
        area: properties.area,
        bounds_min: properties.bounds_min,
        bounds_max: properties.bounds_max,
    })
}

fn validate_box(min: Point3, max: Point3) -> Result<(), StepWriteError> {
    for axis in 0..3 {
        let extent = max[axis] - min[axis];
        if !min[axis].is_finite() || !max[axis].is_finite() || !extent.is_finite() || extent <= 0.0
        {
            return Err(invalid_geometry(
                "box requires finite min < max on every axis",
            ));
        }
    }
    Ok(())
}

fn validate_hole(
    min: Point3,
    max: Point3,
    center: [f64; 2],
    radius: f64,
) -> Result<(), StepWriteError> {
    if !center[0].is_finite() || !center[1].is_finite() {
        return Err(invalid_geometry("hole centre must be finite"));
    }
    if !radius.is_finite() || radius <= 0.0 {
        return Err(invalid_geometry("hole radius must be finite and positive"));
    }
    if center[0] - radius <= min[0]
        || center[0] + radius >= max[0]
        || center[1] - radius <= min[1]
        || center[1] + radius >= max[1]
    {
        return Err(invalid_geometry(
            "hole must lie strictly inside the plate XY extents",
        ));
    }
    Ok(())
}

fn validate_cylinder(
    center: [f64; 2],
    z_min: f64,
    height: f64,
    radius: f64,
) -> Result<(), StepWriteError> {
    if !center[0].is_finite()
        || !center[1].is_finite()
        || !z_min.is_finite()
        || !height.is_finite()
        || !radius.is_finite()
    {
        return Err(invalid_geometry("cylinder parameters must be finite"));
    }
    if height <= 0.0 || radius <= 0.0 {
        return Err(invalid_geometry(
            "cylinder height and radius must be positive",
        ));
    }
    Ok(())
}

fn invalid_geometry(message: impl Into<String>) -> StepWriteError {
    StepWriteError {
        code: STEP_WRITE_INVALID_GEOMETRY,
        message: message.into(),
    }
}

fn write_error(error: StepWriteError) -> StepError {
    StepError::new(error.code, error.message)
}

// ---------------------------------------------------------------------------
// Geometry emission helpers
// ---------------------------------------------------------------------------

struct SharedBox {
    points: Vec<EntityId>,
    edges: Vec<EntityId>,
    edge_directions: Vec<EntityId>,
}

fn sub3(a: Point3, b: Point3) -> Point3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn norm3(a: Point3) -> f64 {
    (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt()
}

fn normalize3(a: Point3) -> Point3 {
    let length = norm3(a);
    [a[0] / length, a[1] / length, a[2] / length]
}

fn emit_shared_box(model: &mut StepModel, min: Point3, max: Point3) -> SharedBox {
    let [x0, y0, z0] = min;
    let [x1, y1, z1] = max;
    let corners = [
        [x0, y0, z0],
        [x1, y0, z0],
        [x1, y1, z0],
        [x0, y1, z0],
        [x0, y0, z1],
        [x1, y0, z1],
        [x1, y1, z1],
        [x0, y1, z1],
    ];
    let mut points = Vec::with_capacity(8);
    let mut vertices = Vec::with_capacity(8);
    for corner in corners {
        let point = model.add_cartesian_point("", corner);
        let vertex = model.add_vertex_point("", point);
        points.push(point);
        vertices.push(vertex);
    }
    let edge_pairs: [(usize, usize); 12] = [
        (0, 1),
        (1, 2),
        (2, 3),
        (3, 0),
        (4, 5),
        (5, 6),
        (6, 7),
        (7, 4),
        (0, 4),
        (1, 5),
        (2, 6),
        (3, 7),
    ];
    let mut edges = Vec::with_capacity(12);
    let mut edge_directions = Vec::with_capacity(12);
    for (start_index, end_index) in edge_pairs {
        let start = corners[start_index];
        let end = corners[end_index];
        let delta = sub3(end, start);
        let magnitude = norm3(delta);
        let direction = normalize3(delta);
        let direction_id = model.add_direction("", direction);
        let vector_id = model.add_vector("", direction_id, magnitude);
        let line_id = model.add_line("", points[start_index], vector_id);
        let edge_id = model.add_edge_curve(
            "",
            line_id,
            true,
            vertices[start_index],
            vertices[end_index],
        );
        edges.push(edge_id);
        edge_directions.push(direction_id);
    }
    SharedBox {
        points,
        edges,
        edge_directions,
    }
}

fn add_box_face(
    model: &mut StepModel,
    shared: &SharedBox,
    loop_specs: &[(usize, bool)],
    location_index: usize,
    normal: Point3,
) -> EntityId {
    let oriented: Vec<EntityId> = loop_specs
        .iter()
        .map(|&(edge_index, orientation)| {
            model.add_oriented_edge("", shared.edges[edge_index], orientation)
        })
        .collect();
    let edge_loop = model.add_edge_loop("", &oriented);
    let bound = model.add_face_outer_bound("", edge_loop, true);
    let normal_direction = model.add_direction("", normal);
    let reference_direction = shared.edge_directions[loop_specs[0].0];
    let placement = model.add_axis2_placement_3d(
        "",
        shared.points[location_index],
        Some(normal_direction),
        Some(reference_direction),
    );
    let plane = model.add_plane("", placement);
    model.add_advanced_face("", &[bound], plane, true)
}

fn add_circle_edge(model: &mut StepModel, center: Point3, radius: f64) -> EntityId {
    let center_point = model.add_cartesian_point("", center);
    let axis_direction = model.add_direction("", [0.0, 0.0, 1.0]);
    let reference_direction = model.add_direction("", [1.0, 0.0, 0.0]);
    let placement = model.add_axis2_placement_3d(
        "",
        center_point,
        Some(axis_direction),
        Some(reference_direction),
    );
    let circle = model.add_circle("", placement, radius);
    let vertex_point = model.add_cartesian_point("", [center[0] + radius, center[1], center[2]]);
    let vertex = model.add_vertex_point("", vertex_point);
    model.add_edge_curve("", circle, true, vertex, vertex)
}

fn add_circle_loop(model: &mut StepModel, edge: EntityId, orientation: bool) -> EntityId {
    let oriented = model.add_oriented_edge("", edge, orientation);
    model.add_edge_loop("", &[oriented])
}

fn add_plane_at(
    model: &mut StepModel,
    location: Point3,
    normal: Point3,
    reference_x: Point3,
) -> EntityId {
    let point = model.add_cartesian_point("", location);
    let axis = model.add_direction("", normal);
    let reference = model.add_direction("", reference_x);
    let placement = model.add_axis2_placement_3d("", point, Some(axis), Some(reference));
    model.add_plane("", placement)
}

fn add_hole_planar_face(
    model: &mut StepModel,
    shared: &SharedBox,
    outer_specs: &[(usize, bool)],
    outer_location: usize,
    normal: Point3,
    hole_edge: EntityId,
    hole_orientation: bool,
) -> EntityId {
    let oriented: Vec<EntityId> = outer_specs
        .iter()
        .map(|&(edge_index, orientation)| {
            model.add_oriented_edge("", shared.edges[edge_index], orientation)
        })
        .collect();
    let outer_loop = model.add_edge_loop("", &oriented);
    let outer_bound = model.add_face_outer_bound("", outer_loop, true);
    let hole_loop = add_circle_loop(model, hole_edge, hole_orientation);
    let hole_bound = model.add_face_bound("", hole_loop, true);
    let normal_direction = model.add_direction("", normal);
    let reference_direction = shared.edge_directions[outer_specs[0].0];
    let placement = model.add_axis2_placement_3d(
        "",
        shared.points[outer_location],
        Some(normal_direction),
        Some(reference_direction),
    );
    let plane = model.add_plane("", placement);
    model.add_advanced_face("", &[outer_bound, hole_bound], plane, true)
}

fn add_plate_with_hole_solid(
    model: &mut StepModel,
    name: &str,
    min: Point3,
    max: Point3,
    hole_center: [f64; 2],
    hole_radius: f64,
) -> EntityId {
    let shared = emit_shared_box(model, min, max);
    let [cx, cy] = hole_center;
    let bottom_circle = add_circle_edge(model, [cx, cy, min[2]], hole_radius);
    let top_circle = add_circle_edge(model, [cx, cy, max[2]], hole_radius);

    let bottom_face = add_hole_planar_face(
        model,
        &shared,
        &[(3, false), (2, false), (1, false), (0, false)],
        0,
        [0.0, 0.0, -1.0],
        bottom_circle,
        true,
    );
    let top_face = add_hole_planar_face(
        model,
        &shared,
        &[(4, true), (5, true), (6, true), (7, true)],
        4,
        [0.0, 0.0, 1.0],
        top_circle,
        false,
    );
    let side_specs: [([f64; 3], [(usize, bool); 4], usize); 4] = [
        ([-1.0, 0.0, 0.0], [(8, true), (7, false), (11, false), (3, true)], 0),
        ([1.0, 0.0, 0.0], [(1, true), (10, true), (5, false), (9, false)], 1),
        ([0.0, -1.0, 0.0], [(0, true), (9, true), (4, false), (8, false)], 0),
        ([0.0, 1.0, 0.0], [(11, true), (6, false), (10, false), (2, true)], 3),
    ];
    let mut faces = vec![bottom_face, top_face];
    for (normal, loop_specs, location) in side_specs {
        faces.push(add_box_face(model, &shared, &loop_specs, location, normal));
    }

    let axis_direction = model.add_direction("", [0.0, 0.0, 1.0]);
    let reference_direction = model.add_direction("", [1.0, 0.0, 0.0]);
    let cylinder_origin = model.add_cartesian_point("", [cx, cy, min[2]]);
    let cylinder_placement = model.add_axis2_placement_3d(
        "",
        cylinder_origin,
        Some(axis_direction),
        Some(reference_direction),
    );
    let cylinder = model.add_cylindrical_surface("", cylinder_placement, hole_radius);
    let top_loop = add_circle_loop(model, top_circle, true);
    let bottom_loop = add_circle_loop(model, bottom_circle, false);
    let top_bound = model.add_face_outer_bound("", top_loop, true);
    let bottom_bound = model.add_face_bound("", bottom_loop, true);
    faces.push(model.add_advanced_face(
        "",
        &[top_bound, bottom_bound],
        cylinder,
        false,
    ));

    let shell = model.add_closed_shell("", &faces);
    model.add_manifold_solid_brep(name, shell)
}

fn add_cylinder_solid(
    model: &mut StepModel,
    name: &str,
    center: [f64; 2],
    z_min: f64,
    height: f64,
    radius: f64,
) -> EntityId {
    let [cx, cy] = center;
    let z_max = z_min + height;
    let bottom_circle = add_circle_edge(model, [cx, cy, z_min], radius);
    let top_circle = add_circle_edge(model, [cx, cy, z_max], radius);

    let bottom_plane = add_plane_at(
        model,
        [cx, cy, z_min],
        [0.0, 0.0, -1.0],
        [1.0, 0.0, 0.0],
    );
    let bottom_loop = add_circle_loop(model, bottom_circle, false);
    let bottom_bound = model.add_face_outer_bound("", bottom_loop, true);
    let bottom_face = model.add_advanced_face("", &[bottom_bound], bottom_plane, true);

    let top_plane = add_plane_at(
        model,
        [cx, cy, z_max],
        [0.0, 0.0, 1.0],
        [1.0, 0.0, 0.0],
    );
    let top_loop = add_circle_loop(model, top_circle, true);
    let top_bound = model.add_face_outer_bound("", top_loop, true);
    let top_face = model.add_advanced_face("", &[top_bound], top_plane, true);

    let axis_direction = model.add_direction("", [0.0, 0.0, 1.0]);
    let reference_direction = model.add_direction("", [1.0, 0.0, 0.0]);
    let cylinder_origin = model.add_cartesian_point("", [cx, cy, z_min]);
    let cylinder_placement = model.add_axis2_placement_3d(
        "",
        cylinder_origin,
        Some(axis_direction),
        Some(reference_direction),
    );
    let cylinder = model.add_cylindrical_surface("", cylinder_placement, radius);
    let wall_top_loop = add_circle_loop(model, top_circle, false);
    let wall_bottom_loop = add_circle_loop(model, bottom_circle, true);
    let wall_top_bound = model.add_face_outer_bound("", wall_top_loop, true);
    let wall_bottom_bound = model.add_face_bound("", wall_bottom_loop, true);
    let wall_face = model.add_advanced_face(
        "",
        &[wall_top_bound, wall_bottom_bound],
        cylinder,
        true,
    );

    let shell = model.add_closed_shell("", &[bottom_face, top_face, wall_face]);
    model.add_manifold_solid_brep(name, shell)
}

/// Emit a geometry model with units, the solid and deterministic roots.
pub fn emit_geometry_model(
    name: &str,
    geometry: &PartGeometry,
) -> Result<StepModel, StepWriteError> {
    let mut model = StepModel::new();
    let units = add_mm_unit_context(&mut model);
    let solid = geometry.add_to(&mut model, name)?;
    model.clear_roots();
    model.add_root(solid);
    model.add_root(units.context);
    model.add_root(units.uncertainty_context);
    Ok(model)
}

/// Write a geometry model with the caller-supplied header.
pub fn write_geometry(
    name: &str,
    geometry: &PartGeometry,
    header: &StepHeader,
) -> Result<String, StepError> {
    let model = emit_geometry_model(name, geometry).map_err(write_error)?;
    model.write(header).map_err(write_error)
}

/// Write and parse `geometry`, validate it and return its measured properties.
pub fn round_trip_geometry(
    name: &str,
    geometry: &PartGeometry,
    header: &StepHeader,
) -> Result<GeometrySummary, StepError> {
    let text = write_geometry(name, geometry, header)?;
    let topology = step_topology::parse_topology(text.as_bytes())?;
    validate_topology(&topology)?;
    summarize_topology(&topology).ok_or_else(|| {
        StepError::new(
            STEP_INVALID_TOPOLOGY,
            "round-tripped geometry contains no solid",
        )
    })
}

/// Write, parse and heal `geometry`, returning the healed measurements and
/// healing report.
pub fn round_trip_geometry_healed(
    name: &str,
    geometry: &PartGeometry,
    header: &StepHeader,
) -> Result<(GeometrySummary, HealingReport), StepError> {
    let text = write_geometry(name, geometry, header)?;
    let topology = step_topology::parse_topology(text.as_bytes())?;
    let (healed, report) = step_heal::heal(&topology)?;
    let summary = summarize_topology(&healed).ok_or_else(|| {
        StepError::new(
            STEP_INVALID_TOPOLOGY,
            "healed geometry contains no solid",
        )
    })?;
    Ok((summary, report))
}

fn validate_topology(topology: &Topology) -> Result<(), StepError> {
    topology.validate().map_err(|error| {
        let mut step_error = StepError::new(STEP_INVALID_TOPOLOGY, error.message);
        if let Some(entity) = error.entity {
            step_error = step_error.with_entity(entity);
        }
        step_error
    })
}

// ---------------------------------------------------------------------------
// Assembly / names / colours
// ---------------------------------------------------------------------------

/// One product written into an assembly exchange structure.
#[derive(Clone, Debug, PartialEq)]
pub struct AssemblyProduct {
    pub name: String,
    /// `Some` for a leaf part with geometry, `None` for an assembly product.
    pub geometry: Option<PartGeometry>,
    /// Product/definition-level colour.
    pub color: Option<RgbColor>,
}

impl AssemblyProduct {
    /// A leaf part product with geometry.
    pub fn part(name: impl Into<String>, geometry: PartGeometry) -> Self {
        Self {
            name: name.into(),
            geometry: Some(geometry),
            color: None,
        }
    }

    /// An assembly product (no own geometry, only occurrences).
    pub fn assembly(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            geometry: None,
            color: None,
        }
    }

    /// Set the product-level colour.
    pub fn with_color(mut self, color: RgbColor) -> Self {
        self.color = Some(color);
        self
    }
}

/// One `NEXT_ASSEMBLY_USAGE_OCCURRENCE` placing `child` under `parent`.
#[derive(Clone, Debug, PartialEq)]
pub struct AssemblyOccurrence {
    /// NAUO identifier/label.
    pub id: String,
    /// Occurrence display name.
    pub name: String,
    /// Index into [`RoundTripAssembly::products`].
    pub parent: usize,
    /// Index into [`RoundTripAssembly::products`].
    pub child: usize,
    /// Child coordinates placed in parent coordinates.
    pub transform: RigidTransform,
    /// Occasion-level colour override.
    pub color: Option<RgbColor>,
}

impl AssemblyOccurrence {
    pub fn new(
        id: impl Into<String>,
        name: impl Into<String>,
        parent: usize,
        child: usize,
        transform: RigidTransform,
    ) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            parent,
            child,
            transform,
            color: None,
        }
    }

    /// Set the occurrence colour override.
    pub fn with_color(mut self, color: RgbColor) -> Self {
        self.color = Some(color);
        self
    }
}

/// A STEP product-structure graph used for X2.3 round-trip fixtures.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RoundTripAssembly {
    pub products: Vec<AssemblyProduct>,
    pub occurrences: Vec<AssemblyOccurrence>,
}

impl RoundTripAssembly {
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a product and return its index.
    pub fn add_product(&mut self, product: AssemblyProduct) -> usize {
        let index = self.products.len();
        self.products.push(product);
        index
    }

    /// Add an occurrence placing `child` under `parent`.
    pub fn add_occurrence(&mut self, occurrence: AssemblyOccurrence) -> usize {
        let index = self.occurrences.len();
        self.occurrences.push(occurrence);
        index
    }

    /// Build the canonical [`StepModel`] for this assembly without writing it.
    pub fn to_model(&self) -> Result<StepModel, StepWriteError> {
        if self.products.is_empty() {
            return Err(invalid_geometry(
                "assembly requires at least one product",
            ));
        }
        for (index, occurrence) in self.occurrences.iter().enumerate() {
            if occurrence.parent >= self.products.len()
                || occurrence.child >= self.products.len()
            {
                return Err(invalid_geometry(format!(
                    "occurrence {index} references a product that does not exist"
                )));
            }
            if !transform_is_finite(&occurrence.transform) {
                return Err(invalid_geometry(format!(
                    "occurrence {index} has a non-finite transform"
                )));
            }
        }

        let mut model = StepModel::new();
        let units = add_mm_unit_context(&mut model);
        let origin_placement = emit_rigid_placement(&mut model, &RigidTransform::identity())?;

        struct ProductIds {
            product_definition: EntityId,
            representation: EntityId,
        }

        let mut products = Vec::with_capacity(self.products.len());
        let mut sdrs = Vec::with_capacity(self.products.len());
        let mut styled_items = Vec::new();

        for (index, product) in self.products.iter().enumerate() {
            let solid = match &product.geometry {
                Some(geometry) => Some(geometry.add_to(&mut model, &product.name)?),
                None => None,
            };
            let product_entity = model.add_entity(
                "PRODUCT",
                vec![
                    string(&format!("part:{index}")),
                    string(&product.name),
                    string(""),
                    StepValue::List(Vec::new()),
                ],
            );
            let formation = model.add_entity(
                "PRODUCT_DEFINITION_FORMATION",
                vec![string(""), string(""), reference(product_entity)],
            );
            let product_definition = model.add_entity(
                "PRODUCT_DEFINITION",
                vec![
                    string("design"),
                    string(""),
                    reference(formation),
                    reference(units.context),
                ],
            );
            let definition_shape = model.add_entity(
                "PRODUCT_DEFINITION_SHAPE",
                vec![string(""), string(""), reference(product_definition)],
            );
            let mut representation_items = vec![reference(origin_placement)];
            if let Some(solid) = solid {
                representation_items.push(reference(solid));
            }
            let representation_name = if solid.is_some() {
                "ADVANCED_BREP_SHAPE_REPRESENTATION"
            } else {
                "SHAPE_REPRESENTATION"
            };
            let representation = model.add_entity(
                representation_name,
                vec![
                    string(&product.name),
                    StepValue::List(representation_items),
                    reference(units.context),
                ],
            );
            let sdr = model.add_entity(
                "SHAPE_DEFINITION_REPRESENTATION",
                vec![reference(definition_shape), reference(representation)],
            );
            sdrs.push(sdr);
            if let Some(color) = product.color {
                styled_items.push(emit_style(
                    &mut model,
                    &format!("{} colour", product.name),
                    color,
                    product_definition,
                ));
            }
            products.push(ProductIds {
                product_definition,
                representation,
            });
        }

        let mut cdsrs = Vec::with_capacity(self.occurrences.len());
        for (index, occurrence) in self.occurrences.iter().enumerate() {
            let parent = &products[occurrence.parent];
            let child = &products[occurrence.child];
            let id = if occurrence.id.is_empty() {
                format!("{}", index + 1)
            } else {
                occurrence.id.clone()
            };
            let nauo = model.add_entity(
                "NEXT_ASSEMBLY_USAGE_OCCURRENCE",
                vec![
                    string(&id),
                    string(&occurrence.name),
                    string(""),
                    reference(parent.product_definition),
                    reference(child.product_definition),
                    StepValue::Omitted,
                ],
            );
            let placement_shape = model.add_entity(
                "PRODUCT_DEFINITION_SHAPE",
                vec![string("Placement"), string(""), reference(nauo)],
            );
            let target_placement = emit_rigid_placement(&mut model, &occurrence.transform)?;
            let transformation = model.add_entity(
                "ITEM_DEFINED_TRANSFORMATION",
                vec![
                    string(""),
                    string(""),
                    reference(origin_placement),
                    reference(target_placement),
                ],
            );
            let relationship = model.add_entity(
                "REPRESENTATION_RELATIONSHIP_WITH_TRANSFORMATION",
                vec![
                    string(""),
                    string(""),
                    reference(child.representation),
                    reference(parent.representation),
                    reference(transformation),
                ],
            );
            let cdsr = model.add_entity(
                "CONTEXT_DEPENDENT_SHAPE_REPRESENTATION",
                vec![reference(relationship), reference(placement_shape)],
            );
            cdsrs.push(cdsr);
            if let Some(color) = occurrence.color {
                styled_items.push(emit_style(
                    &mut model,
                    &format!("{} colour", occurrence.name),
                    color,
                    nauo,
                ));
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
        Ok(model)
    }

    /// Write this assembly with the caller-supplied header.
    pub fn write(&self, header: &StepHeader) -> Result<String, StepError> {
        let model = self.to_model().map_err(write_error)?;
        model.write(header).map_err(write_error)
    }

    /// Write and parse this assembly, returning the decoded
    /// [`StepAssembly`].
    pub fn parse(&self, header: &StepHeader) -> Result<StepAssembly, StepError> {
        let text = self.write(header)?;
        StepAssembly::parse(text.as_bytes())
    }
}

fn transform_is_finite(transform: &RigidTransform) -> bool {
    transform.matrix.iter().flatten().all(|value| value.is_finite())
}

fn emit_rigid_placement(
    model: &mut StepModel,
    transform: &RigidTransform,
) -> Result<EntityId, StepWriteError> {
    if !transform_is_finite(transform) {
        return Err(invalid_geometry("transform must be finite"));
    }
    let m = &transform.matrix;
    let origin = [m[0][3], m[1][3], m[2][3]];
    let x_axis = [m[0][0], m[1][0], m[2][0]];
    let z_axis = [m[0][2], m[1][2], m[2][2]];
    let point = model.add_cartesian_point("", origin);
    let axis = model.add_direction("", z_axis);
    let reference = model.add_direction("", x_axis);
    Ok(model.add_axis2_placement_3d(
        "",
        point,
        Some(axis),
        Some(reference),
    ))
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
            string(""),
            StepValue::Real(color.r),
            StepValue::Real(color.g),
            StepValue::Real(color.b),
        ],
    );
    let fill_colour = model.add_entity(
        "FILL_AREA_STYLE_COLOUR",
        vec![string(""), reference(colour)],
    );
    let fill_area = model.add_entity(
        "FILL_AREA_STYLE",
        vec![string(""), StepValue::List(vec![reference(fill_colour)])],
    );
    let fill_style = model.add_entity(
        "SURFACE_STYLE_FILL_AREA",
        vec![reference(fill_area)],
    );
    let side_style = model.add_entity(
        "SURFACE_SIDE_STYLE",
        vec![string(""), StepValue::List(vec![reference(fill_style)])],
    );
    let usage = model.add_entity(
        "SURFACE_STYLE_USAGE",
        vec![
            StepValue::Enumeration("BOTH".into()),
            reference(side_style),
        ],
    );
    let assignment = model.add_entity(
        "PRESENTATION_STYLE_ASSIGNMENT",
        vec![StepValue::List(vec![reference(usage)])],
    );
    model.add_entity(
        "STYLED_ITEM",
        vec![
            string(name),
            StepValue::List(vec![reference(assignment)]),
            reference(target),
        ],
    )
}

fn string(value: &str) -> StepValue {
    StepValue::String(value.to_string())
}

fn reference(id: EntityId) -> StepValue {
    StepValue::Ref(id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::step_units::StepMetadata;

    fn header() -> StepHeader {
        StepHeader::new("2026-12-15T00:00:00").with_file_name("roundtrip.step")
    }

    fn assert_close(actual: f64, expected: f64, tolerance: f64, what: &str) {
        assert!(
            (actual - expected).abs() <= tolerance,
            "{what}: {actual} != {expected} (delta {:.3e}, tolerance {tolerance:.3e})",
            (actual - expected).abs()
        );
    }

    fn assert_point_close(actual: Point3, expected: Point3, tolerance: f64, what: &str) {
        for axis in 0..3 {
            assert_close(
                actual[axis],
                expected[axis],
                tolerance,
                &format!("{what}[{axis}]"),
            );
        }
    }

    fn assert_transform_close(actual: RigidTransform, expected: RigidTransform) {
        assert!(
            actual.approx_eq(&expected, 1e-9),
            "transform mismatch:\nactual {actual:?}\nexpected {expected:?}"
        );
    }

    #[test]
    fn box_round_trip_matches_analytic_and_is_deterministic() {
        let geometry = PartGeometry::Box {
            min: [0.0, 0.0, 0.0],
            max: [100.0, 60.0, 5.0],
        };
        let header = header();
        let first = write_geometry("plate", &geometry, &header).expect("write box");
        let second = write_geometry("plate", &geometry, &header).expect("write box again");
        assert_eq!(first.as_bytes(), second.as_bytes());

        let metadata = StepMetadata::parse(first.as_bytes()).expect("metadata");
        assert_eq!(metadata.length_unit.name, "MILLIMETRE");
        assert_eq!(metadata.angle_unit.name, "RADIAN");
        assert_close(
            metadata.uncertainty_mm().expect("uncertainty"),
            ROUND_TRIP_UNCERTAINTY_MM,
            0.0,
            "uncertainty",
        );

        let summary = round_trip_geometry("plate", &geometry, &header).expect("round trip");
        let expected = geometry.analytic();
        assert_eq!(summary.solids, 1);
        assert_eq!(summary.faces, 6);
        assert_eq!(summary.plane_faces, expected.plane_faces);
        assert_eq!(summary.cylindrical_faces, expected.cylindrical_faces);
        assert_eq!(summary.other_faces, expected.other_faces);
        assert_close(summary.volume, expected.volume, expected.volume * 1e-9, "volume");
        assert_close(summary.area, expected.area, expected.area * 1e-9, "area");
        assert_point_close(summary.bounds_min, expected.bounds_min, 1e-9, "min");
        assert_point_close(summary.bounds_max, expected.bounds_max, 1e-9, "max");
    }

    #[test]
    fn plate_with_diameter_10_hole_round_trip_matches_analytic() {
        // 100 x 60 x 5 plate with a centred Ø10 through hole.
        let geometry = PartGeometry::PlateWithHole {
            min: [0.0, 0.0, 0.0],
            max: [100.0, 60.0, 5.0],
            hole_center: [50.0, 30.0],
            hole_radius: 5.0,
        };
        let header = header();
        let first = write_geometry("plate_with_hole", &geometry, &header).expect("write plate");
        let second = write_geometry("plate_with_hole", &geometry, &header).expect("write again");
        assert_eq!(first.as_bytes(), second.as_bytes());

        let text = round_trip_geometry_model("plate_with_hole", &geometry);
        let topology = step_topology::parse_topology(text.as_bytes()).expect("parse topology");
        validate_topology(&topology).expect("valid topology");
        assert_eq!(topology.vertices.len(), 10);
        assert_eq!(topology.edges.len(), 14);
        assert_eq!(topology.faces.len(), 7);
        assert_eq!(topology.solids.len(), 1);
        assert_eq!(topology.faces.iter().filter(|face| matches!(face.surface, Surface::Cylinder(_))).count(), 1);
        assert_eq!(topology.pcurves.len(), 28);

        let summary = summarize_topology(&topology).expect("summary");
        let expected = geometry.analytic();
        assert_eq!(summary.plane_faces, 6);
        assert_eq!(summary.cylindrical_faces, 1);
        assert_eq!(summary.other_faces, 0);
        assert_close(summary.volume, expected.volume, expected.volume * 1e-5, "volume");
        assert_close(summary.area, expected.area, expected.area * 1e-5, "area");
        assert_point_close(summary.bounds_min, expected.bounds_min, 1e-9, "min");
        assert_point_close(summary.bounds_max, expected.bounds_max, 1e-9, "max");
        assert_close(
            summary.volume,
            30_000.0 - PI * 5.0 * 5.0 * 5.0,
            0.1,
            "analytic hole volume",
        );

        let (healed_summary, _report) =
            round_trip_geometry_healed("plate_with_hole", &geometry, &header).expect("heal");
        assert_close(healed_summary.volume, expected.volume, expected.volume * 1e-5, "healed volume");
        assert_close(healed_summary.area, expected.area, expected.area * 1e-5, "healed area");
        assert_point_close(healed_summary.bounds_min, expected.bounds_min, 1e-9, "healed min");
        assert_point_close(healed_summary.bounds_max, expected.bounds_max, 1e-9, "healed max");
    }

    fn round_trip_geometry_model(name: &str, geometry: &PartGeometry) -> String {
        write_geometry(name, geometry, &header()).expect("write geometry")
    }

    #[test]
    fn cylinder_solid_round_trip_matches_analytic() {
        let geometry = PartGeometry::Cylinder {
            center: [20.0, 10.0],
            z_min: 2.0,
            height: 12.0,
            radius: 4.0,
        };
        let header = header();
        let first = write_geometry("cylinder", &geometry, &header).expect("write cylinder");
        let second = write_geometry("cylinder", &geometry, &header).expect("write again");
        assert_eq!(first.as_bytes(), second.as_bytes());

        let summary = round_trip_geometry("cylinder", &geometry, &header).expect("round trip");
        let expected = geometry.analytic();
        assert_eq!(summary.solids, 1);
        assert_eq!(summary.faces, 3);
        assert_eq!(summary.plane_faces, 2);
        assert_eq!(summary.cylindrical_faces, 1);
        assert_eq!(summary.other_faces, 0);
        assert_close(summary.volume, expected.volume, expected.volume * 1e-5, "volume");
        assert_close(summary.area, expected.area, expected.area * 1e-5, "area");
        assert_point_close(summary.bounds_min, expected.bounds_min, 1e-8, "min");
        assert_point_close(summary.bounds_max, expected.bounds_max, 1e-8, "max");
    }

    fn colour_close(actual: RgbColor, expected: RgbColor) -> bool {
        (actual.r - expected.r).abs() <= 1e-9
            && (actual.g - expected.g).abs() <= 1e-9
            && (actual.b - expected.b).abs() <= 1e-9
    }

    fn two_instance_assembly() -> RoundTripAssembly {
        let mut assembly = RoundTripAssembly::new();
        let root = assembly.add_product(AssemblyProduct::assembly("root assembly"));
        let part = assembly.add_product(
            AssemblyProduct::part(
                "shared bolt",
                PartGeometry::Box {
                    min: [0.0, 0.0, 0.0],
                    max: [10.0, 10.0, 10.0],
                },
            )
            .with_color(RgbColor::new(1.0, 0.0, 0.0)),
        );
        assembly.add_occurrence(AssemblyOccurrence::new(
            "1",
            "left bolt",
            root,
            part,
            RigidTransform::from_translation([10.0, 0.0, 0.0]),
        ));
        let right = RigidTransform::from_axes(
            [0.0, 20.0, 0.0],
            [0.0, 1.0, 0.0],
            [-1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0],
        );
        assembly.add_occurrence(
            AssemblyOccurrence::new("2", "right bolt", root, part, right).with_color(
                RgbColor::new(0.2, 0.4, 0.8),
            ),
        );
        assembly
    }

    #[test]
    fn two_instances_share_one_product_with_colours_and_transforms() {
        let assembly = two_instance_assembly();
        let header = header();
        let first = assembly.write(&header).expect("write assembly");
        let second = two_instance_assembly().write(&header).expect("write again");
        assert_eq!(first.as_bytes(), second.as_bytes());

        for token in [
            "PRODUCT(",
            "NEXT_ASSEMBLY_USAGE_OCCURRENCE(",
            "ITEM_DEFINED_TRANSFORMATION(",
            "STYLED_ITEM(",
            "COLOUR_RGB(",
        ] {
            assert!(first.contains(token), "missing {token} in export");
        }

        let parsed = assembly.parse(&header).expect("parse assembly");
        assert_eq!(parsed.definitions.len(), 2);
        assert_eq!(parsed.roots.len(), 1);
        assert_eq!(parsed.instances.len(), 2);
        assert_eq!(parsed.occurrences.len(), 2);
        assert_eq!(
            parsed
                .definitions
                .iter()
                .filter(|definition| definition.name == "shared bolt")
                .count(),
            1
        );

        let left = parsed.occurrence_by_name("left bolt").expect("left");
        let right = parsed.occurrence_by_name("right bolt").expect("right");
        assert_eq!(left.product_name, "shared bolt");
        assert_eq!(right.product_name, "shared bolt");
        assert_eq!(left.definition, right.definition);
        assert_eq!(left.name, "left bolt");
        assert_eq!(right.name, "right bolt");
        assert_transform_close(
            left.transform,
            RigidTransform::from_translation([10.0, 0.0, 0.0]),
        );
        assert_transform_close(
            right.transform,
            RigidTransform::from_axes(
                [0.0, 20.0, 0.0],
                [0.0, 1.0, 0.0],
                [-1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0],
            ),
        );
        let red = RgbColor::new(1.0, 0.0, 0.0);
        let blue_grey = RgbColor::new(0.2, 0.4, 0.8);
        assert!(colour_close(left.color.expect("left inherited colour"), red));
        assert!(colour_close(right.color.expect("right override colour"), blue_grey));
        assert!(colour_close(right.instance_color.expect("right instance colour"), blue_grey));
        assert!(left.instance_color.is_none());

        let hierarchy = parsed.hierarchy_json();
        let roots = hierarchy.as_array().expect("hierarchy roots");
        assert_eq!(roots.len(), 1);
        assert_eq!(roots[0]["name"], "root assembly");
        assert_eq!(roots[0]["kind"], "assembly");
        let children = roots[0]["children"].as_array().expect("children");
        assert_eq!(children.len(), 2);
        assert!(
            children.iter().any(|child| child["name"] == "left bolt"
                && child["product"] == "shared bolt")
        );
        assert!(
            children.iter().any(|child| child["name"] == "right bolt"
                && child["product"] == "shared bolt")
        );
    }

    #[test]
    fn nested_assembly_round_trips_hierarchy_names_colours_and_transforms() {
        let mut assembly = RoundTripAssembly::new();
        let root = assembly.add_product(AssemblyProduct::assembly("root assembly"));
        let sub = assembly.add_product(
            AssemblyProduct::assembly("sub assembly")
                .with_color(RgbColor::new(0.0, 1.0, 0.0)),
        );
        let leaf = assembly.add_product(
            AssemblyProduct::part(
                "shared bolt",
                PartGeometry::Box {
                    min: [0.0, 0.0, 0.0],
                    max: [4.0, 4.0, 4.0],
                },
            )
            .with_color(RgbColor::new(1.0, 0.0, 0.0)),
        );
        let root_turn = RigidTransform::from_axes(
            [10.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [-1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0],
        );
        assembly.add_occurrence(AssemblyOccurrence::new(
            "1", "sub instance", root, sub, root_turn,
        ));
        assembly.add_occurrence(AssemblyOccurrence::new(
            "2",
            "leaf in sub",
            sub,
            leaf,
            RigidTransform::from_translation([2.0, 0.0, 0.0]),
        ));

        let header = header();
        let first = assembly.write(&header).expect("write nested");
        let second = assembly.write(&header).expect("write nested again");
        assert_eq!(first.as_bytes(), second.as_bytes());

        let parsed = assembly.parse(&header).expect("parse nested");
        assert_eq!(parsed.definitions.len(), 3);
        assert_eq!(parsed.instances.len(), 2);
        assert_eq!(parsed.occurrences.len(), 1);
        assert_eq!(parsed.roots.len(), 1);

        let leaf_occurrence = parsed.occurrence_by_name("leaf in sub").expect("leaf");
        assert_eq!(leaf_occurrence.product_name, "shared bolt");
        assert_eq!(leaf_occurrence.path.len(), 2);
        assert_point_close(
            leaf_occurrence.transform.apply_point([0.0, 0.0, 0.0]),
            [10.0, 2.0, 0.0],
            1e-9,
            "world origin",
        );
        assert_point_close(
            leaf_occurrence.transform.apply_point([1.0, 0.0, 0.0]),
            [10.0, 3.0, 0.0],
            1e-9,
            "world x",
        );
        assert_point_close(
            leaf_occurrence.transform.apply_point([0.0, 1.0, 0.0]),
            [9.0, 2.0, 0.0],
            1e-9,
            "world y",
        );
        let expected_world = root_turn.compose(&RigidTransform::from_translation([2.0, 0.0, 0.0]));
        assert_transform_close(leaf_occurrence.transform, expected_world);
        assert!(colour_close(
            leaf_occurrence.color.expect("leaf colour"),
            RgbColor::new(1.0, 0.0, 0.0)
        ));

        let hierarchy = parsed.hierarchy_json();
        let root_node = &hierarchy[0];
        assert_eq!(root_node["name"], "root assembly");
        assert_eq!(root_node["kind"], "assembly");
        let sub_node = &root_node["children"][0];
        assert_eq!(sub_node["name"], "sub instance");
        assert_eq!(sub_node["product"], "sub assembly");
        assert_eq!(sub_node["kind"], "assembly");
        assert_eq!(sub_node["location"], serde_json::json!([10.0, 0.0, 0.0]));
        let sub_colour = sub_node["color"].as_array().expect("sub colour");
        assert_close(sub_colour[0].as_f64().unwrap(), 0.0, 1e-9, "sub r");
        assert_close(sub_colour[1].as_f64().unwrap(), 1.0, 1e-9, "sub g");
        assert_close(sub_colour[2].as_f64().unwrap(), 0.0, 1e-9, "sub b");
        let leaf_node = &sub_node["children"][0];
        assert_eq!(leaf_node["name"], "leaf in sub");
        assert_eq!(leaf_node["product"], "shared bolt");
        assert_eq!(leaf_node["kind"], "solid");
        assert_eq!(leaf_node["location"], serde_json::json!([2.0, 0.0, 0.0]));

        let sub_instance = parsed
            .instances
            .iter()
            .find(|instance| instance.name == "sub instance")
            .expect("sub instance");
        assert_transform_close(sub_instance.transform, root_turn);
    }
}
