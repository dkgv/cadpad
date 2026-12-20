//! Edge/loop/face/shell stitching and solid assembly (T8, G7).
//!
//! - **T8**: Assemble unordered or split [`EdgeFragment`]s into oriented closed
//!   loops (`Wire`), faces with outer and inner (hole) loops, and closed
//!   manifold shells (`Shell`), flipping faces by flood fill when needed,
//!   rejecting dangling or non-manifold boundaries, and classifying outer vs.
//!   void shells into [`Solid`]s.
//! - **G7**: Preserve parameter-space curves (`ParameterCurve`) on faces and
//!   periodic seams, and validate 32-sample pcurve consistency via
//!   [`ValidityChecker`].

use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::sync::Arc;

use crate::classification::{Classifier, PointClass};
use crate::geom::{SurfaceGeom, face_surface_geom};
use crate::math::{Point2, Point3, Transform3, Vector3};
use crate::surfaces::ParameterCurve;
use crate::tolerance::CONFUSION_TOLERANCE_MM;
use crate::topology::{
    CurveHandle, LineCurve, Orientation, Shape, ShapeId, ShapeKind, Surface, SurfaceHandle,
    Topology, TopologyError,
};
use crate::validity::{ValidityChecker, ValidityFailure, signed_shell_volume};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

static STITCH_ASSEMBLY_NANOS: AtomicU64 = AtomicU64::new(0);
static STITCH_ORIENT_NANOS: AtomicU64 = AtomicU64::new(0);
static STITCH_PLAN_NANOS: AtomicU64 = AtomicU64::new(0);
static STITCH_COMMIT_NANOS: AtomicU64 = AtomicU64::new(0);

pub fn take_stitch_stage_times() -> (u128, u128, u128, u128) {
    (
        STITCH_ASSEMBLY_NANOS.swap(0, Ordering::Relaxed) as u128,
        STITCH_ORIENT_NANOS.swap(0, Ordering::Relaxed) as u128,
        STITCH_PLAN_NANOS.swap(0, Ordering::Relaxed) as u128,
        STITCH_COMMIT_NANOS.swap(0, Ordering::Relaxed) as u128,
    )
}

fn record_stitch_time(counter: &AtomicU64, started: Instant) {
    counter.fetch_add(
        started.elapsed().as_nanos().min(u64::MAX as u128) as u64,
        Ordering::Relaxed,
    );
}

const CURVE_MATCH_SAMPLES: [f64; 3] = [0.25, 0.5, 0.75];
const LOOP_SAMPLE_COUNT: usize = 16;

/// Errors returned by T8 stitching operations.
#[derive(Clone, Debug, PartialEq)]
pub enum StitchError {
    /// Underlying topology construction failed.
    Topology(TopologyError),
    /// No edges or faces were supplied.
    EmptyInput,
    /// An edge has coincident endpoints and zero interior extent.
    DegenerateEdge { point: Point3 },
    /// A vertex has odd degree or an edge chain does not close within tolerance.
    OpenLoop { point: Point3 },
    /// A face has no edges or no closed outer loop.
    EmptyFace,
    /// A shell has an open/free edge or non-manifold edge (`use_count != 2`).
    DanglingBoundary { edge: ShapeId, use_count: usize },
    /// A shell is non-orientable (cannot assign opposite edge orientations).
    NonOrientableShell,
    /// A closed shell has zero signed volume.
    DegenerateShell { shell: ShapeId },
    /// Point-in-solid classification failed during void assignment.
    Classification(String),
}

impl fmt::Display for StitchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Topology(err) => write!(f, "topology error: {}", err),
            Self::EmptyInput => write!(f, "stitching input is empty"),
            Self::DegenerateEdge { point } => {
                write!(f, "degenerate edge at ({}, {}, {})", point.x, point.y, point.z)
            }
            Self::OpenLoop { point } => {
                write!(
                    f,
                    "open or dangling loop at ({}, {}, {})",
                    point.x, point.y, point.z
                )
            }
            Self::EmptyFace => write!(f, "face has no closed loops"),
            Self::DanglingBoundary { edge, use_count } => write!(
                f,
                "dangling or non-manifold boundary on edge {:?}: used {} times, expected 2",
                edge, use_count
            ),
            Self::NonOrientableShell => write!(f, "shell is non-orientable"),
            Self::DegenerateShell { shell } => {
                write!(f, "shell {:?} has zero signed volume", shell)
            }
            Self::Classification(detail) => {
                write!(f, "solid containment classification failed: {}", detail)
            }
        }
    }
}

impl std::error::Error for StitchError {}

impl From<TopologyError> for StitchError {
    fn from(value: TopologyError) -> Self {
        Self::Topology(value)
    }
}

/// An unordered or split 3D edge fragment with optional parameter-space curves.
#[derive(Clone)]
pub struct EdgeFragment {
    /// 3D curve handle.
    pub curve: CurveHandle,
    /// Parameter interval on `curve`.
    pub parameter_range: (f64, f64),
    /// Start point (matching `curve.point_at(parameter_range.0)`).
    pub start: Point3,
    /// End point (matching `curve.point_at(parameter_range.1)`).
    pub end: Point3,
    /// Optional pcurve in the owning face's parameter space, parameterized along
    /// the forward direction of `curve`.
    pub pcurve: Option<ParameterCurve>,
    /// Optional second pcurve for a periodic seam edge traversed in the
    /// opposite direction on the same face.
    pub seam_pcurve: Option<ParameterCurve>,
}

impl EdgeFragment {
    /// Build an edge fragment from a curve's natural parameter range.
    pub fn new(curve: CurveHandle) -> Self {
        let range = curve.parameter_range();
        Self::with_range(curve, range)
    }

    /// Build an edge fragment from a curve and explicit parameter range.
    pub fn with_range(curve: CurveHandle, parameter_range: (f64, f64)) -> Self {
        let start = curve.point_at(parameter_range.0);
        let end = curve.point_at(parameter_range.1);
        Self {
            curve,
            parameter_range,
            start,
            end,
            pcurve: None,
            seam_pcurve: None,
        }
    }

    /// Build a straight line edge fragment between `start` and `end`.
    pub fn line(start: Point3, end: Point3) -> Self {
        let curve: CurveHandle = Arc::new(LineCurve::new(start, end));
        Self {
            curve,
            parameter_range: (0.0, 1.0),
            start,
            end,
            pcurve: None,
            seam_pcurve: None,
        }
    }

    /// Attach a parameter-space curve to this fragment.
    pub fn with_pcurve(mut self, pcurve: ParameterCurve) -> Self {
        self.pcurve = Some(pcurve);
        self
    }

    /// Attach both parameter-space curves for a periodic seam fragment.
    pub fn with_seam_pcurves(
        mut self,
        forward: ParameterCurve,
        reverse: ParameterCurve,
    ) -> Self {
        self.pcurve = Some(forward);
        self.seam_pcurve = Some(reverse);
        self
    }
}

/// Unordered/split edge fragments belonging to a single face on `surface`.
#[derive(Clone)]
pub struct FaceFragment {
    /// Supporting surface of the face.
    pub surface: SurfaceHandle,
    /// Unordered or split boundary edges (outer loop and any hole loops).
    pub edges: Vec<EdgeFragment>,
}

impl FaceFragment {
    /// Build a face fragment from a surface and its boundary edge fragments.
    pub fn new(surface: SurfaceHandle, edges: Vec<EdgeFragment>) -> Self {
        Self { surface, edges }
    }
}

/// Output of end-to-end solid stitching.
#[derive(Clone, Debug)]
pub struct StitchResult {
    /// Assembled topology arena including attached G7 pcurves.
    pub topology: Topology,
    /// Assembled solids (each with one outer shell and zero or more void shells).
    pub solids: Vec<Shape>,
    /// All closed shells (outer and void).
    pub shells: Vec<Shape>,
}

/// Curve wrapper that linearly blends endpoint offsets within `Stitcher`'s
/// tolerance so `Topology::add_edge` sees exact vertex coincidence.
struct SnappedCurve {
    inner: CurveHandle,
    range: (f64, f64),
    start_offset: Vector3,
    end_offset: Vector3,
}

impl crate::topology::Curve for SnappedCurve {
    fn point_at(&self, parameter: f64) -> Point3 {
        let span = self.range.1 - self.range.0;
        let s = if span.abs() > f64::EPSILON {
            ((parameter - self.range.0) / span).clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.inner.point_at(parameter) + self.start_offset * (1.0 - s) + self.end_offset * s
    }

    fn parameter_range(&self) -> (f64, f64) {
        self.range
    }

    fn geom(&self) -> Option<crate::geom::CurveGeom> {
        match self.inner.geom()? {
            crate::geom::CurveGeom::Segment { .. } => Some(crate::geom::CurveGeom::Segment {
                start: self.point_at(self.range.0),
                end: self.point_at(self.range.1),
            }),
            crate::geom::CurveGeom::Line(line) => {
                let span = self.range.1 - self.range.0;
                if span.abs() <= f64::EPSILON {
                    return self.inner.geom();
                }
                let direction = line.direction.as_vector()
                    + (self.end_offset - self.start_offset) / span;
                let direction = crate::math::Direction3::new(direction)?;
                let origin = line.origin + self.start_offset
                    - direction.as_vector() * self.range.0;
                Some(crate::geom::CurveGeom::Line(crate::curves::Line::new(
                    origin, direction,
                )))
            }
            other => Some(other),
        }
    }
}

/// Surface wrapper that swaps `(u, v)` and negates the normal so a flipped face
/// keeps CCW outer loops in both 2D parameter space and 3D.
struct FlippedSurface {
    inner: SurfaceHandle,
}

impl Surface for FlippedSurface {
    fn point_at(&self, u: f64, v: f64) -> Point3 {
        self.inner.point_at(v, u)
    }

    fn normal_at(&self, u: f64, v: f64) -> Option<Vector3> {
        self.inner.normal_at(v, u).map(|normal| -normal)
    }
}

/// Reverse a [`ParameterCurve`] so `eval_normalized(s)` becomes `eval_normalized(1 - s)`.
fn reverse_pcurve(pcurve: &ParameterCurve) -> ParameterCurve {
    match pcurve {
        ParameterCurve::Line { start, end } => ParameterCurve::Line {
            start: *end,
            end: *start,
        },
        ParameterCurve::Bezier { control_points } => ParameterCurve::Bezier {
            control_points: control_points.iter().copied().rev().collect(),
        },
        ParameterCurve::BSpline {
            degree,
            knots,
            control_points,
        } => {
            let k_min = knots.first().copied().unwrap_or(0.0);
            let k_max = knots.last().copied().unwrap_or(1.0);
            let rev_knots = knots.iter().rev().map(|&k| k_min + k_max - k).collect();
            ParameterCurve::BSpline {
                degree: *degree,
                knots: rev_knots,
                control_points: control_points.iter().copied().rev().collect(),
            }
        }
    }
}

/// Swap `(u, v)` coordinates of a [`ParameterCurve`] to match [`FlippedSurface`].
fn swap_uv_pcurve(pcurve: &ParameterCurve) -> ParameterCurve {
    match pcurve {
        ParameterCurve::Line { start, end } => ParameterCurve::Line {
            start: Point2::new(start.y, start.x),
            end: Point2::new(end.y, end.x),
        },
        ParameterCurve::Bezier { control_points } => ParameterCurve::Bezier {
            control_points: control_points
                .iter()
                .map(|p| Point2::new(p.y, p.x))
                .collect(),
        },
        ParameterCurve::BSpline {
            degree,
            knots,
            control_points,
        } => ParameterCurve::BSpline {
            degree: *degree,
            knots: knots.clone(),
            control_points: control_points
                .iter()
                .map(|p| Point2::new(p.y, p.x))
                .collect(),
        },
    }
}

/// Tolerance-aware stitcher for T8 and G7.
#[derive(Clone, Debug)]
pub struct Stitcher {
    tolerance: f64,
}

impl Default for Stitcher {
    fn default() -> Self {
        Self::new()
    }
}

impl Stitcher {
    /// Create a stitcher using the crate's F2 coincidence tolerance.
    pub fn new() -> Self {
        Self {
            tolerance: CONFUSION_TOLERANCE_MM,
        }
    }

    /// Override the linear stitching tolerance. Non-finite or non-positive
    /// values fall back to [`CONFUSION_TOLERANCE_MM`].
    pub fn with_tolerance(mut self, tolerance_mm: f64) -> Self {
        if tolerance_mm.is_finite() && tolerance_mm > 0.0 {
            self.tolerance = tolerance_mm;
        }
        self
    }

    /// Configured linear tolerance in millimetres.
    pub const fn tolerance(&self) -> f64 {
        self.tolerance
    }

    fn find_or_add_vertex(&self, topo: &mut Topology, point: Point3) -> Shape {
        for id in topo.ids_with_kind(ShapeKind::Vertex) {
            let candidate = Shape::new(id, Orientation::Forward, Transform3::IDENTITY);
            if let Some(existing) = topo.vertex_point(candidate) {
                if existing.distance(point) <= self.tolerance {
                    return candidate;
                }
            }
        }
        topo.add_vertex(point)
    }

    fn curve_matches_edge(
        &self,
        topo: &Topology,
        edge_id: ShapeId,
        fragment: &EdgeFragment,
        reversed: bool,
    ) -> bool {
        let edge = Shape::new(edge_id, Orientation::Forward, Transform3::IDENTITY);
        let Some(curve) = topo.edge_curve(edge) else {
            return false;
        };
        let Some(range) = topo.edge_parameter_range(edge) else {
            return false;
        };
        for &s in &CURVE_MATCH_SAMPLES {
            let t_existing = range.0 + (range.1 - range.0) * s;
            let s_frag = if reversed { 1.0 - s } else { s };
            let t_frag = fragment.parameter_range.0
                + (fragment.parameter_range.1 - fragment.parameter_range.0) * s_frag;
            let p_existing = curve.point_at(t_existing);
            let p_frag = fragment.curve.point_at(t_frag);
            if p_existing.distance(p_frag) > self.tolerance {
                return false;
            }
        }
        true
    }

    fn find_or_add_edge(
        &self,
        topo: &mut Topology,
        fragment: &EdgeFragment,
    ) -> Result<(Shape, ShapeId, ShapeId, bool), StitchError> {
        let v_start = self.find_or_add_vertex(topo, fragment.start);
        let v_end = self.find_or_add_vertex(topo, fragment.end);
        let p_start = topo.vertex_point(v_start).unwrap_or(fragment.start);
        let p_end = topo.vertex_point(v_end).unwrap_or(fragment.end);

        if v_start.id() == v_end.id() {
            let mid_t = 0.5 * (fragment.parameter_range.0 + fragment.parameter_range.1);
            let mid = fragment.curve.point_at(mid_t);
            if mid.distance(p_start) <= self.tolerance {
                return Err(StitchError::DegenerateEdge { point: p_start });
            }
        }

        for edge_id in topo.ids_with_kind(ShapeKind::Edge) {
            let edge = Shape::new(edge_id, Orientation::Forward, Transform3::IDENTITY);
            let Some((e_start, e_end)) = topo.edge_vertices(edge) else {
                continue;
            };
            if e_start.id() == v_start.id()
                && e_end.id() == v_end.id()
                && self.curve_matches_edge(topo, edge_id, fragment, false)
            {
                return Ok((edge, v_start.id(), v_end.id(), false));
            }
            if e_start.id() == v_end.id()
                && e_end.id() == v_start.id()
                && self.curve_matches_edge(topo, edge_id, fragment, true)
            {
                return Ok((edge, v_end.id(), v_start.id(), true));
            }
        }

        // Snap endpoints to the merged vertex positions if within self.tolerance
        // so Topology::add_edge's endpoint check and wire connectivity succeed.
        let c_start = fragment.curve.point_at(fragment.parameter_range.0);
        let c_end = fragment.curve.point_at(fragment.parameter_range.1);
        let start_gap = c_start.distance(p_start);
        let end_gap = c_end.distance(p_end);
        let curve = if start_gap > CONFUSION_TOLERANCE_MM || end_gap > CONFUSION_TOLERANCE_MM {
            Arc::new(SnappedCurve {
                inner: Arc::clone(&fragment.curve),
                range: fragment.parameter_range,
                start_offset: p_start - c_start,
                end_offset: p_end - c_end,
            }) as CurveHandle
        } else {
            Arc::clone(&fragment.curve)
        };
        let edge = topo.add_edge(curve, fragment.parameter_range, v_start, v_end)?;
        Ok((edge, v_start.id(), v_end.id(), false))
    }

    fn build_loop_entries(
        &self,
        topo: &mut Topology,
        fragments: &[EdgeFragment],
    ) -> Result<Vec<LoopEntry>, StitchError> {
        let mut entries = Vec::with_capacity(fragments.len());
        for fragment in fragments {
            let (edge, canon_start, canon_end, reversed_against_canon) =
                self.find_or_add_edge(topo, fragment)?;
            let normalize_pc = |pc: &ParameterCurve| {
                if reversed_against_canon {
                    reverse_pcurve(pc)
                } else {
                    pc.clone()
                }
            };
            entries.push(LoopEntry {
                edge,
                start_v: canon_start,
                end_v: canon_end,
                pcurve: fragment.pcurve.as_ref().map(normalize_pc),
            });
            if let Some(seam_pc) = &fragment.seam_pcurve {
                entries.push(LoopEntry {
                    edge,
                    start_v: canon_start,
                    end_v: canon_end,
                    pcurve: Some(normalize_pc(seam_pc)),
                });
            }
        }
        Ok(entries)
    }

    fn assemble_loop_chains(
        &self,
        topo: &Topology,
        entries: &[LoopEntry],
    ) -> Result<Vec<Vec<(usize, Orientation)>>, StitchError> {
        if entries.is_empty() {
            return Err(StitchError::EmptyInput);
        }

        let mut adj: BTreeMap<ShapeId, Vec<usize>> = BTreeMap::new();
        let mut degree: BTreeMap<ShapeId, usize> = BTreeMap::new();
        for (idx, entry) in entries.iter().enumerate() {
            adj.entry(entry.start_v).or_default().push(idx);
            if entry.start_v == entry.end_v {
                *degree.entry(entry.start_v).or_insert(0) += 2;
            } else {
                adj.entry(entry.end_v).or_default().push(idx);
                *degree.entry(entry.start_v).or_insert(0) += 1;
                *degree.entry(entry.end_v).or_insert(0) += 1;
            }
        }

        for (&vertex_id, &deg) in &degree {
            if deg % 2 != 0 {
                let point = topo
                    .vertex_point(Shape::new(
                        vertex_id,
                        Orientation::Forward,
                        Transform3::IDENTITY,
                    ))
                    .unwrap_or(Point3::ORIGIN);
                return Err(StitchError::OpenLoop { point });
            }
        }

        let mut used = vec![false; entries.len()];
        let mut chains = Vec::new();

        for seed_idx in 0..entries.len() {
            if used[seed_idx] {
                continue;
            }
            let start_v = entries[seed_idx].start_v;
            let mut stack: Vec<(ShapeId, Option<(usize, Orientation)>)> = vec![(start_v, None)];
            let mut circuit: Vec<(usize, Orientation)> = Vec::new();

            while let Some(&(v, incoming)) = stack.last() {
                let next_idx = self.pick_next_edge(entries, &adj, &used, v, incoming);
                if let Some(idx) = next_idx {
                    used[idx] = true;
                    let entry = &entries[idx];
                    if entry.start_v == entry.end_v {
                        // Self-loop: choose orientation that matches incoming UV if available.
                        let orient = self.choose_self_loop_orientation(
                            entries,
                            entry,
                            incoming,
                        );
                        stack.push((v, Some((idx, orient))));
                    } else if entry.start_v == v {
                        stack.push((entry.end_v, Some((idx, Orientation::Forward))));
                    } else {
                        stack.push((entry.start_v, Some((idx, Orientation::Reversed))));
                    }
                } else {
                    stack.pop();
                    if let Some(step) = incoming {
                        circuit.push(step);
                    }
                }
            }

            circuit.reverse();
            if !circuit.is_empty() {
                chains.push(circuit);
            }
        }

        Ok(chains)
    }

    fn pick_next_edge(
        &self,
        entries: &[LoopEntry],
        adj: &BTreeMap<ShapeId, Vec<usize>>,
        used: &[bool],
        vertex: ShapeId,
        incoming: Option<(usize, Orientation)>,
    ) -> Option<usize> {
        let candidates = adj.get(&vertex)?;
        let prev_uv_end = incoming.and_then(|(prev_idx, prev_orient)| {
            entries[prev_idx].pcurve.as_ref().map(|pc| {
                if prev_orient.is_reversed() {
                    pc.eval_normalized(0.0)
                } else {
                    pc.eval_normalized(1.0)
                }
            })
        });
        let Some(prev_uv) = prev_uv_end else {
            return candidates.iter().copied().find(|&idx| !used[idx]);
        };
        let mut best: Option<(usize, f64)> = None;
        for &idx in candidates {
            if used[idx] {
                continue;
            }
            let entry = &entries[idx];
            let dist = if let Some(pc) = &entry.pcurve {
                if entry.start_v == entry.end_v {
                    pc.eval_normalized(0.0)
                        .distance(prev_uv)
                        .min(pc.eval_normalized(1.0).distance(prev_uv))
                } else if entry.start_v == vertex {
                    pc.eval_normalized(0.0).distance(prev_uv)
                } else {
                    pc.eval_normalized(1.0).distance(prev_uv)
                }
            } else {
                f64::INFINITY
            };
            if best.map_or(true, |(_, best_dist)| dist < best_dist) {
                best = Some((idx, dist));
            }
        }
        best.map(|(idx, _)| idx)
    }

    fn choose_self_loop_orientation(
        &self,
        entries: &[LoopEntry],
        entry: &LoopEntry,
        incoming: Option<(usize, Orientation)>,
    ) -> Orientation {
        let Some(pc) = &entry.pcurve else {
            return Orientation::Forward;
        };
        let Some((prev_idx, prev_orient)) = incoming else {
            return Orientation::Forward;
        };
        let Some(prev_pc) = &entries[prev_idx].pcurve else {
            return Orientation::Forward;
        };
        let prev_uv_end = if prev_orient.is_reversed() {
            prev_pc.eval_normalized(0.0)
        } else {
            prev_pc.eval_normalized(1.0)
        };
        let fwd_start = pc.eval_normalized(0.0);
        let rev_start = pc.eval_normalized(1.0);
        if rev_start.distance(prev_uv_end) < fwd_start.distance(prev_uv_end) {
            Orientation::Reversed
        } else {
            Orientation::Forward
        }
    }

    /// Assemble unordered or split [`EdgeFragment`]s into closed oriented wires.
    pub fn assemble_loops(
        &self,
        topo: &mut Topology,
        fragments: &[EdgeFragment],
    ) -> Result<Vec<Shape>, StitchError> {
        let entries = self.build_loop_entries(topo, fragments)?;
        let chains = self.assemble_loop_chains(topo, &entries)?;
        let mut wires = Vec::with_capacity(chains.len());
        for chain in chains {
            let edges: Vec<Shape> = chain
                .iter()
                .map(|&(idx, orient)| entries[idx].edge.with_orientation(orient))
                .collect();
            wires.push(topo.add_wire(&edges)?);
        }
        Ok(wires)
    }

    /// Assemble a face from unordered/split edge fragments (outer + inner hole
    /// loops) and attach any G7 parameter-space curves.
    pub fn assemble_face(
        &self,
        topo: &mut Topology,
        fragment: &FaceFragment,
    ) -> Result<Shape, StitchError> {
        if fragment.edges.is_empty() {
            return Err(StitchError::EmptyFace);
        }
        let entries = self.build_loop_entries(topo, &fragment.edges)?;
        let chains = self.assemble_loop_chains(topo, &entries)?;
        let assembled = self.orient_face_loops(topo, &fragment.surface, &entries, chains)?;
        self.commit_face(topo, &fragment.surface, &assembled)
    }

    fn orient_face_loops(
        &self,
        topo: &Topology,
        surface: &SurfaceHandle,
        entries: &[LoopEntry],
        chains: Vec<Vec<(usize, Orientation)>>,
    ) -> Result<AssembledFace, StitchError> {
        if chains.is_empty() {
            return Err(StitchError::EmptyFace);
        }
        let ref_normal = surface.normal_at(0.0, 0.0);
        let mut loop_areas = Vec::with_capacity(chains.len());
        for (idx, chain) in chains.iter().enumerate() {
            let area = self.chain_signed_area(topo, ref_normal, entries, chain);
            loop_areas.push((idx, area));
        }
        let outer_pos = loop_areas
            .iter()
            .max_by(|(_, a), (_, b)| a.abs().total_cmp(&b.abs()))
            .map(|(idx, _)| *idx)
            .unwrap_or(0);

        let mut outer_chain = chains[outer_pos].clone();
        if loop_areas[outer_pos].1 < 0.0 {
            reverse_chain(&mut outer_chain);
        }

        let mut inner_chains = Vec::with_capacity(chains.len().saturating_sub(1));
        for (idx, chain) in chains.into_iter().enumerate() {
            if idx == outer_pos {
                continue;
            }
            let mut inner = chain;
            if loop_areas[idx].1 > 0.0 {
                reverse_chain(&mut inner);
            }
            inner_chains.push(inner);
        }

        let mut pcurves = Vec::new();
        for &(entry_idx, orient) in outer_chain.iter().chain(inner_chains.iter().flatten()) {
            if let Some(pc) = &entries[entry_idx].pcurve {
                pcurves.push((entries[entry_idx].edge.id(), orient, pc.clone()));
            }
        }

        let outer_edges = outer_chain
            .into_iter()
            .map(|(idx, orient)| entries[idx].edge.with_orientation(orient))
            .collect();
        let inner_edges = inner_chains
            .into_iter()
            .map(|chain| {
                chain
                    .into_iter()
                    .map(|(idx, orient)| entries[idx].edge.with_orientation(orient))
                    .collect()
            })
            .collect();

        Ok(AssembledFace {
            outer_edges,
            inner_edges,
            pcurves,
            reversed: false,
        })
    }

    fn chain_signed_area(
        &self,
        topo: &Topology,
        ref_normal: Option<Vector3>,
        entries: &[LoopEntry],
        chain: &[(usize, Orientation)],
    ) -> f64 {
        if chain.iter().all(|&(idx, _)| entries[idx].pcurve.is_some()) {
            let mut uv_pts: Vec<Point2> = Vec::new();
            for &(idx, orient) in chain {
                let pc = entries[idx].pcurve.as_ref().expect("checked is_some");
                for sample in 0..LOOP_SAMPLE_COUNT {
                    let s = sample as f64 / (LOOP_SAMPLE_COUNT - 1) as f64;
                    let s = if orient.is_reversed() { 1.0 - s } else { s };
                    let uv = pc.eval_normalized(s);
                    if let Some(last) = uv_pts.last() {
                        if last.distance(uv) <= self.tolerance {
                            continue;
                        }
                    }
                    uv_pts.push(uv);
                }
            }
            if uv_pts.len() > 1 && uv_pts[0].distance(*uv_pts.last().unwrap()) <= self.tolerance {
                uv_pts.pop();
            }
            return signed_area_2d(&uv_pts);
        }

        let mut pts_3d: Vec<Point3> = Vec::new();
        for &(idx, orient) in chain {
            let edge = entries[idx].edge;
            let Some(curve) = topo.edge_curve(edge) else {
                return 0.0;
            };
            let Some(range) = topo.edge_parameter_range(edge) else {
                return 0.0;
            };
            for sample in 0..LOOP_SAMPLE_COUNT {
                let s = sample as f64 / (LOOP_SAMPLE_COUNT - 1) as f64;
                let s = if orient.is_reversed() { 1.0 - s } else { s };
                let t = range.0 + (range.1 - range.0) * s;
                let pt = curve.point_at(t);
                if let Some(last) = pts_3d.last() {
                    if last.distance(pt) <= self.tolerance {
                        continue;
                    }
                }
                pts_3d.push(pt);
            }
        }
        if pts_3d.len() > 1 && pts_3d[0].distance(*pts_3d.last().unwrap()) <= self.tolerance {
            pts_3d.pop();
        }
        let normal = ref_normal
            .filter(|n| n.length() > self.tolerance)
            .or_else(|| polygon_normal_3d(&pts_3d))
            .unwrap_or(Vector3::Z);
        signed_area_3d(&pts_3d, normal)
    }

    fn commit_face(
        &self,
        topo: &mut Topology,
        surface: &SurfaceHandle,
        assembled: &AssembledFace,
    ) -> Result<Shape, StitchError> {
        let outer_wire = topo.add_wire(&assembled.outer_edges)?;
        let mut inner_wires = Vec::with_capacity(assembled.inner_edges.len());
        for inner in &assembled.inner_edges {
            inner_wires.push(topo.add_wire(inner)?);
        }
        let face = topo.add_face(Some(Arc::clone(surface)), outer_wire, &inner_wires)?;
        for (edge_id, orient, pcurve) in &assembled.pcurves {
            topo.attach_oriented_pcurve(face.id(), *edge_id, *orient, pcurve.clone())?;
        }
        Ok(if assembled.reversed {
            face.reversed()
        } else {
            face
        })
    }

    /// Sew existing faces along shared edges into closed shells, flipping faces
    /// via flood fill if needed and rejecting dangling/non-manifold boundaries.
    pub fn sew_shells(
        &self,
        topo: &mut Topology,
        faces: &[Shape],
    ) -> Result<Vec<Shape>, StitchError> {
        if faces.is_empty() {
            return Err(StitchError::EmptyInput);
        }
        let edge_uses = collect_face_edge_uses(topo, faces)?;
        let (components, flips) = orient_shell_components(&edge_uses, faces.len())?;

        let mut shells = Vec::with_capacity(components.len());
        for component in components {
            let mut shell_faces = Vec::with_capacity(component.len());
            for face_idx in component {
                let face = faces[face_idx];
                if flips[face_idx] {
                    shell_faces.push(flip_existing_face(topo, face)?);
                } else {
                    shell_faces.push(face);
                }
            }
            shells.push(topo.add_shell(&shell_faces)?);
        }
        Ok(shells)
    }

    /// Classify closed shells into outer solids and voids using signed volume
    /// and point-in-solid containment.
    pub fn classify_solids(
        &self,
        topo: &mut Topology,
        shells: &[Shape],
    ) -> Result<Vec<Shape>, StitchError> {
        if shells.is_empty() {
            return Err(StitchError::EmptyInput);
        }
        let plan = plan_solid_classification(topo, shells, self.tolerance)?;
        let mut solids = Vec::with_capacity(plan.len());
        for group in plan {
            let mut oriented_shells = Vec::with_capacity(1 + group.voids.len());
            let outer = if group.outer_needs_flip {
                flip_existing_shell(topo, shells[group.outer_index])?
            } else {
                shells[group.outer_index]
            };
            oriented_shells.push(outer);
            for (void_idx, needs_flip) in group.voids {
                let void_shell = if needs_flip {
                    flip_existing_shell(topo, shells[void_idx])?
                } else {
                    shells[void_idx]
                };
                oriented_shells.push(void_shell);
            }
            solids.push(topo.add_solid(&oriented_shells)?);
        }
        Ok(solids)
    }

    /// End-to-end stitching from unordered/split [`FaceFragment`]s to valid
    /// [`Solid`]s, preserving shared edges, dual seam pcurves, and void nesting.
    pub fn stitch_solids(&self, faces: &[FaceFragment]) -> Result<StitchResult, StitchError> {
        self.stitch_solids_with_history(faces, |_, _, _| {})
    }

    pub(crate) fn stitch_solids_with_history(
        &self,
        faces: &[FaceFragment],
        mut committed: impl FnMut(usize, ShapeId, bool),
    ) -> Result<StitchResult, StitchError> {
        if faces.is_empty() {
            return Err(StitchError::EmptyInput);
        }
        let assembly_started = Instant::now();
        let mut topo = Topology::new();
        let mut assembled_faces = Vec::with_capacity(faces.len());
        for face in faces {
            if face.edges.is_empty() {
                return Err(StitchError::EmptyFace);
            }
            let entries = self.build_loop_entries(&mut topo, &face.edges)?;
            let chains = self.assemble_loop_chains(&topo, &entries)?;
            let assembled = self.orient_face_loops(&topo, &face.surface, &entries, chains)?;
            assembled_faces.push((Arc::clone(&face.surface), assembled));
        }

        // Compute edge-use adjacency and flood-fill orientations before committing
        // any Face/Shell records so the final Topology has zero orphan records.
        let edge_uses: Vec<Vec<(ShapeId, Orientation)>> = assembled_faces
            .iter()
            .map(|(_, face)| {
                face.outer_edges
                    .iter()
                    .chain(face.inner_edges.iter().flatten())
                    .map(|edge| (edge.id(), edge.orientation()))
                    .collect()
            })
            .collect();
        record_stitch_time(&STITCH_ASSEMBLY_NANOS, assembly_started);
        let orient_started = Instant::now();
        let (components, face_flips) = match orient_shell_components(&edge_uses, assembled_faces.len()) {
            Ok(value) => value,
            Err(error) => {
                if std::env::var_os("CADPAD_DEBUG_STITCH").is_some() {
                    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open("/tmp/cadpad_stitch.log") {
                        use std::io::Write;
                        let _ = writeln!(f, "STITCH ERROR {:?} faces={}", error, faces.len());
                        for (fi, (surface, face)) in assembled_faces.iter().enumerate() {
                            let surf = format!("{:?}", surface.geom().map(|g| std::mem::discriminant(&g)));
                            for edge in face.outer_edges.iter().chain(face.inner_edges.iter().flatten()) {
                                let shape = Shape::new(edge.id(), Orientation::Forward, Transform3::IDENTITY);
                                if let (Some(curve), Some(range)) = (topo.edge_curve(shape), topo.edge_parameter_range(shape)) {
                                    let a = curve.point_at(range.0);
                                    let b = curve.point_at(range.1);
                                    let m = curve.point_at(0.5 * (range.0 + range.1));
                                    let kind = match curve.geom() {
                                        Some(crate::geom::CurveGeom::Segment { .. } | crate::geom::CurveGeom::Line(_)) => "line",
                                        Some(crate::geom::CurveGeom::Circle(_)) => "circle",
                                        Some(crate::geom::CurveGeom::Arc(_)) => "arc",
                                        Some(crate::geom::CurveGeom::Ellipse(_)) => "ellipse",
                                        Some(crate::geom::CurveGeom::Bezier(_)) => "bezier",
                                        Some(crate::geom::CurveGeom::BSpline(_)) => "bspline",
                                        Some(crate::geom::CurveGeom::Helix(_)) => "helix",
                                        None => "none",
                                    };
                                    let _ = writeln!(f, " face {fi} surf={surf} edge={:?} orient={:?} kind={kind} a=({:.5},{:.5},{:.5}) m=({:.5},{:.5},{:.5}) b=({:.5},{:.5},{:.5})", edge.id(), edge.orientation(), a.x,a.y,a.z,m.x,m.y,m.z,b.x,b.y,b.z);
                                }
                            }
                        }
                    }
                }
                return Err(error);
            }
        };

        record_stitch_time(&STITCH_ORIENT_NANOS, orient_started);
        let plan_started = Instant::now();
        // Build a staging topology to evaluate signed volumes and point-in-solid
        // containment cleanly without polluting the final Topology.
        let mut staging = topo.clone();
        let mut staging_shells = Vec::with_capacity(components.len());
        for component in &components {
            let mut shell_faces = Vec::with_capacity(component.len());
            for &face_idx in component {
                let (surface, assembled) = &assembled_faces[face_idx];
                let (surf, face_data) = if face_flips[face_idx] {
                    flip_assembled_face(surface, assembled)
                } else {
                    (Arc::clone(surface), assembled.clone())
                };
                shell_faces.push(self.commit_face(&mut staging, &surf, &face_data)?);
            }
            staging_shells.push(staging.add_shell(&shell_faces)?);
        }

        let plan = plan_solid_classification(&staging, &staging_shells, self.tolerance)?;
        record_stitch_time(&STITCH_PLAN_NANOS, plan_started);
        let commit_started = Instant::now();
        let mut shell_needs_flip = vec![false; components.len()];
        for group in &plan {
            shell_needs_flip[group.outer_index] = group.outer_needs_flip;
            for &(void_idx, needs_flip) in &group.voids {
                shell_needs_flip[void_idx] = needs_flip;
            }
        }

        // Commit only the final, properly oriented faces, shells, and solids.
        let mut final_shells = Vec::with_capacity(components.len());
        for (comp_idx, component) in components.iter().enumerate() {
            let mut shell_faces = Vec::with_capacity(component.len());
            for &face_idx in component {
                let flip = face_flips[face_idx] ^ shell_needs_flip[comp_idx];
                let (surface, assembled) = &assembled_faces[face_idx];
                let (surf, face_data) = if flip {
                    flip_assembled_face(surface, assembled)
                } else {
                    (Arc::clone(surface), assembled.clone())
                };
                let face = self.commit_face(&mut topo, &surf, &face_data)?;
                committed(face_idx, face.id(), flip);
                shell_faces.push(face);
            }
            final_shells.push(topo.add_shell(&shell_faces)?);
        }

        let mut solids = Vec::with_capacity(plan.len());
        for group in plan {
            let mut solid_shells = Vec::with_capacity(1 + group.voids.len());
            solid_shells.push(final_shells[group.outer_index]);
            for (void_idx, _) in group.voids {
                solid_shells.push(final_shells[void_idx]);
            }
            solids.push(topo.add_solid(&solid_shells)?);
        }

        record_stitch_time(&STITCH_COMMIT_NANOS, commit_started);
        Ok(StitchResult {
            topology: topo,
            solids,
            shells: final_shells,
        })
    }
}

struct LoopEntry {
    edge: Shape,
    start_v: ShapeId,
    end_v: ShapeId,
    pcurve: Option<ParameterCurve>,
}

#[derive(Clone)]
struct AssembledFace {
    outer_edges: Vec<Shape>,
    inner_edges: Vec<Vec<Shape>>,
    pcurves: Vec<(ShapeId, Orientation, ParameterCurve)>,
    reversed: bool,
}

struct SolidPlan {
    outer_index: usize,
    outer_needs_flip: bool,
    voids: Vec<(usize, bool)>,
}

fn reverse_chain(chain: &mut [(usize, Orientation)]) {
    chain.reverse();
    for (_, orient) in chain.iter_mut() {
        *orient = orient.flip();
    }
}

fn reverse_wire_edges(edges: &[Shape]) -> Vec<Shape> {
    edges.iter().rev().map(|e| e.reversed()).collect()
}

fn flip_assembled_face(
    surface: &SurfaceHandle,
    face: &AssembledFace,
) -> (SurfaceHandle, AssembledFace) {
    let outer_edges = reverse_wire_edges(&face.outer_edges);
    let inner_edges = face
        .inner_edges
        .iter()
        .map(|inner| reverse_wire_edges(inner))
        .collect();
    if surface.geom().is_some() {
        let pcurves = face
            .pcurves
            .iter()
            .map(|(edge_id, orient, pc)| (*edge_id, orient.flip(), pc.clone()))
            .collect();
        return (
            Arc::clone(surface),
            AssembledFace {
                outer_edges,
                inner_edges,
                pcurves,
                reversed: !face.reversed,
            },
        );
    }
    let flipped_surface: SurfaceHandle = Arc::new(FlippedSurface {
        inner: Arc::clone(surface),
    });
    let pcurves = face
        .pcurves
        .iter()
        .map(|(edge_id, orient, pc)| (*edge_id, orient.flip(), swap_uv_pcurve(pc)))
        .collect();
    (
        flipped_surface,
        AssembledFace {
            outer_edges,
            inner_edges,
            pcurves,
            reversed: face.reversed,
        },
    )
}

fn flip_existing_face(topo: &mut Topology, face: Shape) -> Result<Shape, StitchError> {
    let outer = topo
        .face_outer_wire(face)
        .ok_or(StitchError::EmptyFace)?;
    let outer_edges = topo
        .wire_edges(outer)
        .ok_or(StitchError::EmptyFace)?
        .to_vec();
    let flipped_outer = topo.add_wire(&reverse_wire_edges(&outer_edges))?;

    let inner_wires = topo.face_inner_wires(face).unwrap_or(&[]).to_vec();
    let mut flipped_inners = Vec::with_capacity(inner_wires.len());
    for inner in inner_wires {
        let edges = topo.wire_edges(inner).unwrap_or(&[]).to_vec();
        flipped_inners.push(topo.add_wire(&reverse_wire_edges(&edges))?);
    }

    let existing_surface = topo.face_surface(face).cloned();
    let has_typed_geom = existing_surface
        .as_ref()
        .is_some_and(|s| s.geom().is_some());
    let existing_pcurves: Vec<_> = topo
        .face_pcurves(face.id())
        .into_iter()
        .cloned()
        .collect();
    if has_typed_geom {
        let new_face = topo
            .add_face(existing_surface, flipped_outer, &flipped_inners)?
            .with_orientation(face.orientation().flip());
        for binding in existing_pcurves {
            match binding.orientation {
                Some(orient) => topo.attach_oriented_pcurve(
                    new_face.id(),
                    binding.edge,
                    orient.flip(),
                    binding.pcurve,
                )?,
                None => topo.attach_pcurve(new_face.id(), binding.edge, binding.pcurve)?,
            }
        }
        return Ok(new_face);
    }

    let flipped_surface = existing_surface.map(|s| {
        Arc::new(FlippedSurface { inner: s }) as SurfaceHandle
    });

    let new_face = topo.add_face(flipped_surface, flipped_outer, &flipped_inners)?;
    for binding in existing_pcurves {
        let swapped = swap_uv_pcurve(&binding.pcurve);
        match binding.orientation {
            Some(orient) => topo.attach_oriented_pcurve(
                new_face.id(),
                binding.edge,
                orient.flip(),
                swapped,
            )?,
            None => topo.attach_pcurve(new_face.id(), binding.edge, swapped)?,
        }
    }
    Ok(new_face)
}

fn flip_existing_shell(topo: &mut Topology, shell: Shape) -> Result<Shape, StitchError> {
    let faces = topo
        .shell_faces(shell)
        .ok_or(StitchError::DegenerateShell { shell: shell.id() })?
        .to_vec();
    let mut flipped_faces = Vec::with_capacity(faces.len());
    for face in faces {
        flipped_faces.push(flip_existing_face(topo, face)?);
    }
    Ok(topo.add_shell(&flipped_faces)?)
}

fn collect_face_edge_uses(
    topo: &Topology,
    faces: &[Shape],
) -> Result<Vec<Vec<(ShapeId, Orientation)>>, StitchError> {
    let mut result = Vec::with_capacity(faces.len());
    for &face in faces {
        let mut uses = Vec::new();
        let outer = topo
            .face_outer_wire(face)
            .ok_or(StitchError::EmptyFace)?;
        collect_wire_edge_uses(topo, face.orientation(), outer, &mut uses)?;
        for &inner in topo.face_inner_wires(face).unwrap_or(&[]) {
            collect_wire_edge_uses(topo, face.orientation(), inner, &mut uses)?;
        }
        result.push(uses);
    }
    Ok(result)
}

fn collect_wire_edge_uses(
    topo: &Topology,
    face_orient: Orientation,
    wire: Shape,
    out: &mut Vec<(ShapeId, Orientation)>,
) -> Result<(), StitchError> {
    let wire_orient = face_orient.compose(wire.orientation());
    let edges = topo.wire_edges(wire).ok_or(StitchError::EmptyFace)?;
    if wire.orientation().is_reversed() {
        for edge in edges.iter().rev() {
            out.push((edge.id(), wire_orient.compose(edge.orientation())));
        }
    } else {
        for edge in edges {
            out.push((edge.id(), wire_orient.compose(edge.orientation())));
        }
    }
    Ok(())
}

fn orient_shell_components(
    face_edges: &[Vec<(ShapeId, Orientation)>],
    face_count: usize,
) -> Result<(Vec<Vec<usize>>, Vec<bool>), StitchError> {
    let mut edge_to_faces: BTreeMap<ShapeId, Vec<(usize, Orientation)>> = BTreeMap::new();
    for (face_idx, uses) in face_edges.iter().enumerate() {
        for &(edge_id, orient) in uses {
            edge_to_faces
                .entry(edge_id)
                .or_default()
                .push((face_idx, orient));
        }
    }

    for (&edge_id, uses) in &edge_to_faces {
        if uses.len() != 2 {
            return Err(StitchError::DanglingBoundary {
                edge: edge_id,
                use_count: uses.len(),
            });
        }
    }

    let mut visited = vec![false; face_count];
    let mut flipped = vec![false; face_count];
    let mut components = Vec::new();

    for seed in 0..face_count {
        if visited[seed] {
            continue;
        }
        visited[seed] = true;
        flipped[seed] = false;
        let mut component = Vec::new();
        let mut queue = VecDeque::new();
        queue.push_back(seed);

        while let Some(u) = queue.pop_front() {
            component.push(u);
            for &(edge_id, orient_u_raw) in &face_edges[u] {
                let orient_u = if flipped[u] {
                    orient_u_raw.flip()
                } else {
                    orient_u_raw
                };
                let uses = &edge_to_faces[&edge_id];
                let other = if uses[0].0 == u && uses[0].1 == orient_u_raw {
                    uses[1]
                } else {
                    uses[0]
                };
                let (v, orient_v_raw) = other;
                if v == u {
                    // Seam edge used twice on the same face: must have opposite orientations.
                    if orient_v_raw == orient_u_raw {
                        return Err(StitchError::NonOrientableShell);
                    }
                    continue;
                }
                let needed_flip = orient_v_raw == orient_u;
                if !visited[v] {
                    visited[v] = true;
                    flipped[v] = needed_flip;
                    queue.push_back(v);
                } else if flipped[v] != needed_flip {
                    return Err(StitchError::NonOrientableShell);
                }
            }
        }
        component.sort_unstable();
        components.push(component);
    }

    Ok((components, flipped))
}

fn shell_test_point(topo: &Topology, shell: Shape) -> Option<Point3> {
    let faces = topo.shell_faces(shell)?;
    for &face in faces {
        let outer = topo.face_outer_wire(face)?;
        let edges = topo.wire_edges(outer)?;
        for &edge in edges {
            if let Some((start, _)) = topo.edge_endpoints(edge) {
                return Some(start);
            }
        }
    }
    None
}

fn fast_single_shell_orientation(
    topo: &Topology,
    shell: Shape,
    tolerance: f64,
) -> Option<bool> {
    let faces = topo.shell_faces(shell)?;
    let mut points = Vec::new();
    for &face in faces {
        let mut wires = Vec::new();
        if let Some(outer) = topo.face_outer_wire(face) {
            wires.push(outer);
        }
        if let Some(inner) = topo.face_inner_wires(face) {
            wires.extend_from_slice(inner);
        }
        for wire in wires {
            for edge in topo.wire_edges(wire).unwrap_or(&[]) {
                if let Some((start, end)) = topo.edge_endpoints(*edge) {
                    points.push(start);
                    points.push(end);
                }
            }
        }
    }
    if points.is_empty() {
        return None;
    }
    let tolerance = tolerance * 8.0;
    for &face in faces {
        let Some(SurfaceGeom::Plane(plane)) = face_surface_geom(topo, face) else {
            continue;
        };
        let Some(normal) = topo.face_normal(face) else {
            continue;
        };
        let origin = face.placement().transform_point(plane.origin);
        let mut max_distance = f64::NEG_INFINITY;
        let mut min_distance = f64::INFINITY;
        for &point in &points {
            let distance = (point - origin).dot(normal);
            max_distance = max_distance.max(distance);
            min_distance = min_distance.min(distance);
        }
        if max_distance <= tolerance && min_distance < -tolerance {
            return Some(true);
        }
        if min_distance >= -tolerance && max_distance > tolerance {
            return Some(false);
        }
    }
    None
}

fn plan_solid_classification(
    topo: &Topology,
    shells: &[Shape],
    tolerance: f64,
) -> Result<Vec<SolidPlan>, StitchError> {
    if shells.len() == 1
        && let Some(outward) = fast_single_shell_orientation(topo, shells[0], tolerance)
    {
        return Ok(vec![SolidPlan {
            outer_index: 0,
            outer_needs_flip: !outward,
            voids: Vec::new(),
        }]);
    }
    let mut volumes = Vec::with_capacity(shells.len());
    for (idx, &shell) in shells.iter().enumerate() {
        let vol = signed_shell_volume(topo, shell);
        if vol.abs() <= tolerance {
            return Err(StitchError::DegenerateShell { shell: shell.id() });
        }
        volumes.push((idx, vol));
    }

    // Largest |volume| first so outer shells always precede enclosed voids.
    let mut order: Vec<usize> = (0..shells.len()).collect();
    order.sort_by(|&a, &b| volumes[b].1.abs().total_cmp(&volumes[a].1.abs()));

    let classifier = Classifier::new(topo).with_tolerance(tolerance);
    let mut depth = vec![0usize; shells.len()];
    let mut parent_outer: Vec<Option<usize>> = vec![None; shells.len()];

    for pos in 0..order.len() {
        let idx = order[pos];
        let test_pt = shell_test_point(topo, shells[idx]).ok_or(StitchError::DegenerateShell {
            shell: shells[idx].id(),
        })?;
        let mut containers = Vec::new();
        for &cand in &order[..pos] {
            let class = classifier
                .classify_point_in_solid(shells[cand], test_pt)
                .map_err(|err| StitchError::Classification(err.to_string()))?;
            if class == PointClass::Inside {
                containers.push(cand);
            }
        }
        depth[idx] = containers.len();
        if depth[idx] % 2 == 1 {
            // Immediate enclosing shell is the last (smallest |volume|) container.
            parent_outer[idx] = containers.last().copied();
        }
    }

    let mut plans_by_outer: BTreeMap<usize, SolidPlan> = BTreeMap::new();
    for &idx in &order {
        let vol = volumes[idx].1;
        if depth[idx] % 2 == 0 {
            plans_by_outer.insert(
                idx,
                SolidPlan {
                    outer_index: idx,
                    outer_needs_flip: vol < 0.0,
                    voids: Vec::new(),
                },
            );
        } else if let Some(outer_idx) = parent_outer[idx] {
            if let Some(plan) = plans_by_outer.get_mut(&outer_idx) {
                plan.voids.push((idx, vol > 0.0));
            }
        }
    }

    Ok(plans_by_outer.into_values().collect())
}

fn signed_area_2d(points: &[Point2]) -> f64 {
    if points.len() < 3 {
        return 0.0;
    }
    let mut sum = 0.0;
    for i in 0..points.len() {
        let a = points[i];
        let b = points[(i + 1) % points.len()];
        sum += a.x * b.y - b.x * a.y;
    }
    0.5 * sum
}

fn polygon_normal_3d(points: &[Point3]) -> Option<Vector3> {
    if points.len() < 3 {
        return None;
    }
    let origin = points[0];
    let mut normal = Vector3::ZERO;
    for i in 0..points.len() {
        let a = points[i] - origin;
        let b = points[(i + 1) % points.len()] - origin;
        normal += a.cross(b);
    }
    normal.normalize().map(|d| d.as_vector())
}

fn signed_area_3d(points: &[Point3], normal: Vector3) -> f64 {
    if points.len() < 3 {
        return 0.0;
    }
    let origin = points[0];
    let mut cross_sum = Vector3::ZERO;
    for i in 0..points.len() {
        let a = points[i] - origin;
        let b = points[(i + 1) % points.len()] - origin;
        cross_sum += a.cross(b);
    }
    0.5 * cross_sum.dot(normal)
}

/// Assemble unordered or split [`EdgeFragment`]s into closed oriented wires.
pub fn assemble_loops(
    topo: &mut Topology,
    fragments: &[EdgeFragment],
) -> Result<Vec<Shape>, StitchError> {
    Stitcher::new().assemble_loops(topo, fragments)
}

/// Assemble a face from unordered/split edge fragments (outer + inner loops)
/// and attach any G7 pcurves.
pub fn assemble_face(
    topo: &mut Topology,
    fragment: &FaceFragment,
) -> Result<Shape, StitchError> {
    Stitcher::new().assemble_face(topo, fragment)
}

/// Sew faces along shared edges into closed shells.
pub fn sew_shells(topo: &mut Topology, faces: &[Shape]) -> Result<Vec<Shape>, StitchError> {
    Stitcher::new().sew_shells(topo, faces)
}

/// Classify closed shells into solids and voids.
pub fn classify_solids(
    topo: &mut Topology,
    shells: &[Shape],
) -> Result<Vec<Shape>, StitchError> {
    Stitcher::new().classify_solids(topo, shells)
}

/// End-to-end stitching from [`FaceFragment`]s to valid [`Solid`]s.
pub fn stitch_solids(faces: &[FaceFragment]) -> Result<StitchResult, StitchError> {
    Stitcher::new().stitch_solids(faces)
}

/// Validate all attached G7 pcurves (at 32 samples, T5 check 2) and full T5
/// topology validity via [`ValidityChecker`].
pub fn validate_pcurves(topology: &Topology) -> Result<(), ValidityFailure> {
    let bindings = topology.validity_pcurves();
    ValidityChecker::with_pcurves(topology, &bindings).validate()
}

/// Validate all attached G7 pcurves and topology validity with an explicit
/// linear tolerance.
pub fn validate_pcurves_with_tolerance(
    topology: &Topology,
    tolerance_mm: f64,
) -> Result<(), ValidityFailure> {
    let bindings = topology.validity_pcurves();
    ValidityChecker::with_pcurves(topology, &bindings)
        .with_tolerance(tolerance_mm)
        .validate()
}
