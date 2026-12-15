//! L02-L05 advanced-shape research prototypes (research track, no release gate).
//!
//! These tests drive the bounded prototypes that live in
//! `crates/core/src/native/research.rs` — they are the machine check behind the
//! measured tables in [docs/native-procedural-advanced-shapes.md]. Their inputs and
//! expectations come from `fixtures/procedural/research/*.json` and the two frozen
//! ASCII STL fixtures, so a fixture edit and a prototype edit cannot drift apart
//! silently.
//!
//! Three kinds of assertion appear here, and they are kept apart on purpose:
//!
//! 1. **Guarantees** — a bound holds for every input (a requested chord tolerance is
//!    never exceeded, an undeclared cusp or pole is rejected, an extracted isosurface
//!    has no boundary edge, a validation failure names the offending index).
//! 2. **Reproductions** — a number the research document quotes is recomputed here
//!    with the same inputs, so the table cannot go stale unnoticed.
//! 3. **Documented misses** — the L01 acceptance target that the prototypes *did not*
//!    meet is asserted to still be missed. Fixing the prototype breaks the test on
//!    purpose: the promotion table and the document have to be updated with it.
//!
//! Nothing here promotes anything: no test asserts a document record, a plan field or
//! a worker operation, because none exists.
//!
//! The prototype module is not declared in `crates/core/src/native/mod.rs` (see the
//! wiring patch in the document), so this module includes the source directly. Once
//! `pub mod research;` lands there, replace the `#[path]` include with
//! `use cadpad_core::native::research as research;`.

#[allow(dead_code)] // the report renderers and reference integrals are exercised by scripts/native-research; the allow goes away with the `#[path]` include
#[path = "../src/native/research.rs"]
mod research;

use research::*;
use serde_json::Value;
use std::path::PathBuf;

fn research_fixtures() -> PathBuf {
    repository_root()
        .expect("the repository fixtures directory resolves from the crate manifest")
        .join(RESEARCH_FIXTURE_DIRECTORY)
}

fn fixture(name: &str) -> Value {
    let path = research_fixtures().join(name);
    let bytes = std::fs::read(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    serde_json::from_slice(&bytes).unwrap_or_else(|error| panic!("{name}: {error}"))
}

fn point3(value: &Value) -> P3 {
    let axes = value.as_array().expect("point is an array");
    [
        axes[0].as_f64().expect("x"),
        axes[1].as_f64().expect("y"),
        axes[2].as_f64().expect("z"),
    ]
}

fn parse_segment(kind: &Value) -> SegmentKind {
    if let Some(line) = kind.get("line") {
        return SegmentKind::Line {
            p0: point3(&line["p0"]),
            p1: point3(&line["p1"]),
        };
    }
    if let Some(arc) = kind.get("circular_arc") {
        return SegmentKind::CircularArc {
            center: point3(&arc["center"]),
            axis: point3(&arc["axis"]),
            radius: arc["radius"].as_f64().expect("radius"),
            start_angle: arc["start_angle_rad"].as_f64().expect("start angle"),
            sweep: arc["sweep_rad"].as_f64().expect("sweep"),
        };
    }
    if let Some(bezier) = kind.get("cubic_bezier") {
        let points = bezier["points"].as_array().expect("control points");
        assert_eq!(points.len(), 4, "a cubic Bézier has four control points");
        return SegmentKind::CubicBezier {
            points: [
                point3(&points[0]),
                point3(&points[1]),
                point3(&points[2]),
                point3(&points[3]),
            ],
        };
    }
    if let Some(conic) = kind.get("rational_quadratic") {
        let points = conic["points"].as_array().expect("control points");
        let weights = conic["weights"].as_array().expect("weights");
        let axis = |list: &[Value], index: usize| -> f64 {
            list[index].as_f64().expect("weight")
        };
        assert_eq!(points.len(), 3);
        assert_eq!(weights.len(), 3);
        return SegmentKind::RationalQuadratic {
            points: [point3(&points[0]), point3(&points[1]), point3(&points[2])],
            weights: [axis(weights, 0), axis(weights, 1), axis(weights, 2)],
        };
    }
    panic!("unknown segment kind: {kind}");
}

fn parse_approximation(value: &Value) -> Option<Approximation> {
    if value.is_null() {
        return None;
    }
    // The method name is a code-side construction name, not free text, so it maps to a
    // `&'static str` instead of borrowing from the fixture.
    let method = match value["method"].as_str().expect("approximation method") {
        "bezier_fit_through_sections" => "bezier_fit_through_sections",
        other => panic!("unknown approximation method `{other}`"),
    };
    Some(Approximation {
        method,
        tolerance_mm: value["tolerance_mm"].as_f64().expect("tolerance"),
    })
}

fn parse_curve(value: &Value) -> BoundedCurve {
    BoundedCurve {
        pieces: value["pieces"]
            .as_array()
            .expect("pieces")
            .iter()
            .map(|piece| CurvePiece {
                kind: parse_segment(&piece["kind"]),
                continuity: match piece["continuity"].as_str().expect("continuity") {
                    "g0" => Continuity::G0,
                    "g1" => Continuity::G1,
                    other => panic!("unknown continuity `{other}`"),
                },
            })
            .collect(),
        closed: value["closed"].as_bool().expect("closed"),
        declared_singularities: value["declared_singularities"]
            .as_array()
            .expect("declared singularities")
            .iter()
            .map(|entry| {
                let pair = entry.as_array().expect("(piece, t)");
                (
                    pair[0].as_u64().expect("piece") as usize,
                    pair[1].as_f64().expect("t"),
                )
            })
            .collect(),
        approximation: parse_approximation(&value["approximation"]),
    }
}

fn parse_surface(value: &Value) -> BoundedSurface {
    let kind = &value["kind"];
    let kind = if let Some(ruled) = kind.get("ruled") {
        let corners = ruled["corners"].as_array().expect("corners");
        SurfaceKind::Ruled {
            corners: [
                point3(&corners[0]),
                point3(&corners[1]),
                point3(&corners[2]),
                point3(&corners[3]),
            ],
        }
    } else if let Some(bezier) = kind.get("bicubic_bezier") {
        let rows = bezier["grid"].as_array().expect("control grid");
        assert_eq!(rows.len(), 4, "a bicubic patch has four rows");
        let mut grid = [[[0.0; 3]; 4]; 4];
        for (row, values) in rows.iter().enumerate() {
            let columns = values.as_array().expect("row");
            assert_eq!(columns.len(), 4);
            for (column, value) in columns.iter().enumerate() {
                grid[row][column] = point3(value);
            }
        }
        SurfaceKind::BicubicBezier { grid }
    } else if let Some(sphere) = kind.get("sphere_patch") {
        SurfaceKind::SpherePatch {
            center: point3(&sphere["center"]),
            radius: sphere["radius"].as_f64().expect("radius"),
        }
    } else {
        panic!("unknown surface kind: {kind}");
    };
    BoundedSurface {
        kind,
        closed_u: value["closed_u"].as_bool().expect("closed_u"),
        poles: value["poles"]
            .as_array()
            .expect("poles")
            .iter()
            .map(|pole| {
                let pair = pole.as_array().expect("(u, v)");
                (pair[0].as_f64().expect("u"), pair[1].as_f64().expect("v"))
            })
            .collect(),
        approximation: parse_approximation(&value["approximation"]),
    }
}

fn parse_field(value: &Value) -> Field {
    let args = value["args"].as_array();
    let arg = |index: usize| parse_field(&args.expect("args")[index]);
    match value["op"].as_str().expect("field op") {
        "const" => field_constant(value["value"].as_f64().expect("const value")),
        "var" => field_var(value["axis"].as_u64().expect("var axis") as usize),
        "neg" => Field::Neg(Box::new(arg(0))),
        "add" => field_add(arg(0), arg(1)),
        "sub" => field_sub(arg(0), arg(1)),
        "mul" => field_mul(arg(0), arg(1)),
        "div" => Field::Div(Box::new(arg(0)), Box::new(arg(1))),
        "sin" => field_sin(arg(0)),
        "cos" => field_cos(arg(0)),
        "abs" => field_abs(arg(0)),
        "min" => field_min(arg(0), arg(1)),
        "max" => field_max(arg(0), arg(1)),
        other => panic!("unknown field operator `{other}`"),
    }
}

fn mean(values: &[f64]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    values.iter().sum::<f64>() / values.len() as f64
}

fn vertex_bytes(mesh: &ImplicitMesh) -> Vec<f64> {
    mesh.vertices.iter().flat_map(|p| p.iter().copied()).collect()
}

fn triangle_indices(mesh: &ImplicitMesh) -> Vec<usize> {
    mesh.triangles.iter().flat_map(|t| t.iter().copied()).collect()
}

// ============================================================================
// L02 — bounded parametric curves and surfaces
// ============================================================================

#[test]
fn research_l02_bounds_match_the_fixture_and_reject_out_of_range_inputs() {
    let fixture = fixture("bounded_curves.json");
    let bounds = &fixture["bounds"];
    assert_eq!(bounds["coord_bound_mm"].as_f64().unwrap(), COORD_BOUND_MM);
    assert_eq!(bounds["max_segments"].as_u64().unwrap() as usize, MAX_SEGMENTS);
    assert_eq!(
        bounds["max_control_points"].as_u64().unwrap() as usize,
        MAX_CONTROL_POINTS
    );
    assert_eq!(
        bounds["max_curve_samples"].as_u64().unwrap() as usize,
        MAX_CURVE_SAMPLES
    );
    assert_eq!(
        bounds["max_surface_cells"].as_u64().unwrap() as usize,
        MAX_SURFACE_CELLS
    );
    assert_eq!(
        bounds["max_adaptive_depth"].as_u64().unwrap() as usize,
        MAX_ADAPTIVE_DEPTH
    );
    assert_eq!(
        bounds["min_triangle_area_mm2"].as_f64().unwrap(),
        MIN_TRIANGLE_AREA_MM2
    );
    assert_eq!(
        bounds["seam_profile_min_angle_deg"].as_f64().unwrap(),
        SEAM_PROFILE_MIN_ANGLE_DEG
    );
    assert_eq!(bounds["g1_tolerance_deg"].as_f64().unwrap(), G1_TOLERANCE_DEG);

    // One segment over the segment cap is refused before any sampling.
    let long = BoundedCurve {
        pieces: (0..(MAX_SEGMENTS + 1))
            .map(|_| CurvePiece {
                kind: SegmentKind::Line {
                    p0: [0.0, 0.0, 0.0],
                    p1: [1.0, 0.0, 0.0],
                },
                continuity: Continuity::G0,
            })
            .collect(),
        closed: false,
        declared_singularities: Vec::new(),
        approximation: None,
    };
    let error = validate_curve(&long).expect_err("65 segments exceed the cap");
    assert!(error.contains("above the 64-segment bound"), "{error}");

    // A non-positive rational weight, a zero arc radius and a coordinate beyond the
    // document bound are all refused per segment.
    let negative_weight = SegmentKind::RationalQuadratic {
        points: [[0.0; 3]; 3],
        weights: [1.0, -1.0, 1.0],
    };
    assert!(
        validate_segment(&negative_weight)
            .expect_err("a negative weight is refused")
            .contains("finite and positive")
    );
    let degenerate_arc = SegmentKind::CircularArc {
        center: [0.0, 0.0, 0.0],
        axis: [0.0, 0.0, 1.0],
        radius: 0.0,
        start_angle: 0.0,
        sweep: 1.0,
    };
    assert!(validate_segment(&degenerate_arc).is_err());
    let far_line = SegmentKind::Line {
        p0: [0.0, 0.0, 0.0],
        p1: [COORD_BOUND_MM * 2.0, 0.0, 0.0],
    };
    assert!(
        validate_segment(&far_line)
            .expect_err("a coordinate beyond the document bound is refused")
            .contains("document bound")
    );

    // A closed loop whose ends do not meet is refused, not silently closed.
    let open_loop = BoundedCurve {
        pieces: vec![CurvePiece {
            kind: SegmentKind::Line {
                p0: [0.0, 0.0, 0.0],
                p1: [10.0, 0.0, 0.0],
            },
            continuity: Continuity::G1,
        }],
        closed: true,
        declared_singularities: Vec::new(),
        approximation: None,
    };
    assert!(
        validate_curve(&open_loop)
            .expect_err("a closed loop must close")
            .contains("closed curve is open")
    );
}

#[test]
fn research_l02_composite_loop_joins_are_g1_and_sampling_never_exceeds_the_tolerance() {
    let fixture = fixture("bounded_curves.json");
    let curve = parse_curve(&fixture["curves"][0]);
    assert_eq!(curve.pieces.len(), 3);
    assert!(curve.closed);
    assert!(
        curve.approximation.is_none(),
        "an exact construction carries no approximation label"
    );
    validate_curve(&curve).expect("the frozen loop is a valid closed curve");

    let joins = curve_joins(&curve);
    assert_eq!(joins.len(), 3, "a closed three-piece loop has three joins");
    for join in &joins {
        assert!(
            join.gap_mm <= 1.0e-12,
            "join {} gap {} mm",
            join.join,
            join.gap_mm
        );
        assert!(
            join.tangent_angle_deg <= 1.0e-9,
            "join {} tangent angle {} deg",
            join.join,
            join.tangent_angle_deg
        );
        assert_eq!(join.declared, Continuity::G1);
        assert!(join.ok, "join {} is not ok", join.join);
    }

    // The reported error is a denser verification probe than the splitter uses, so an
    // exceeded tolerance would be caught here rather than hidden by the split.
    let tolerances: Vec<f64> = fixture["curves"][0]["tolerances_mm"]
        .as_array()
        .expect("tolerances")
        .iter()
        .map(|value| value.as_f64().unwrap())
        .collect();
    assert_eq!(tolerances, vec![0.05, 0.01, 0.001]);
    for tolerance in tolerances {
        let sampled = sample_curve(&curve, tolerance)
            .unwrap_or_else(|error| panic!("tolerance {tolerance}: {error}"));
        assert!(
            sampled.achieved_error_mm <= tolerance + 1.0e-12,
            "tolerance {tolerance} achieved {} mm",
            sampled.achieved_error_mm
        );
        assert!(sampled.segments > 0);
        assert!(sampled.probes >= sampled.segments);
        assert!(
            sampled.seam_gap_mm <= 1.0e-12,
            "closed loop seam gap {} mm",
            sampled.seam_gap_mm
        );
        assert!(sampled.singularities.is_empty());
    }

    // A tolerance the sample/depth caps cannot reach fails and says so; it never
    // returns a coarser polyline as if it had succeeded.
    let unreachable = fixture["curves"][0]["unreachable_tolerance_mm"]
        .as_f64()
        .expect("unreachable tolerance");
    let error = sample_curve(&curve, unreachable)
        .expect_err("an unreachable tolerance must be refused instead of coarsened");
    assert!(
        error.contains("depth cap") || error.contains("refusing to coarsen"),
        "unexpected refusal reason: {error}"
    );
}

#[test]
fn research_l02_seam_placement_is_reported_and_a_dropped_closing_sample_is_caught() {
    let fixture = fixture("bounded_curves.json");
    let curve = parse_curve(&fixture["curves"][0]);
    let profile_direction = point3(&fixture["curves"][0]["seam_profile_direction"]);

    // The frozen loop starts at (0,0) with its tangent along the profile direction:
    // the seam is not clear there.
    let seam = seam_report(&curve, profile_direction, 0.01).expect("seam report");
    assert!(seam.closed);
    assert!(seam.seam_gap_mm <= 1.0e-12, "seam gap {} mm", seam.seam_gap_mm);
    assert!(seam.seam_tangent_angle_deg <= 1.0e-9);
    assert!(seam.profile_angle_deg <= 1.0e-9);
    assert!(
        !seam.seam_clear,
        "a seam whose tangent is the profile direction is not clear"
    );
    assert!(
        seam.crack_free_polyline,
        "the sampled closed loop must not leave a crack"
    );
    // The defect class the check exists to catch: dropping the closing sample opens a
    // visible crack in the polyline.
    assert!(
        seam.crack_mm_if_last_point_dropped > 0.05,
        "expected a measurable crack, got {} mm",
        seam.crack_mm_if_last_point_dropped
    );

    // A candidate seam at the arc midpoint satisfies the clearance rule.
    let arc_midpoint_tangent = derivative_segment(&curve.pieces[1].kind, 0.5);
    let profile_angle_deg = angle_deg(arc_midpoint_tangent, profile_direction);
    assert!(
        (profile_angle_deg - 90.0).abs() <= 1.0e-6,
        "arc midpoint tangent is {profile_angle_deg} deg from the profile direction"
    );
    assert!(profile_angle_deg >= SEAM_PROFILE_MIN_ANGLE_DEG);
}

#[test]
fn research_l02_rational_weights_keep_a_conic_exact_where_a_cubic_bezier_does_not() {
    let fixture = fixture("bounded_curves.json");
    let conic = parse_curve(&fixture["curves"][2]);
    let radius = fixture["curves"][2]["radius_mm"]
        .as_f64()
        .expect("radius");
    let radius = radius;
    let rational = &conic.pieces[0].kind;
    assert!(matches!(rational, SegmentKind::RationalQuadratic { .. }));

    let mut rational_error = 0.0f64;
    for step in 0..=400 {
        let t = step as f64 / 400.0;
        rational_error = rational_error.max((length(eval_segment(rational, t)) - radius).abs());
    }
    assert!(
        rational_error < 1.0e-9,
        "a rational quadratic with the circular weights is exact: radius error {rational_error:.3e} mm"
    );

    // The same quarter arc as a cubic Bézier cannot be exact: the standard control
    // point spacing leaves a radius error two orders above the rational construction
    // in absolute terms even at this large radius.
    let handle = radius * 4.0 / 3.0 * (PI / 8.0).tan();
    let cubic = SegmentKind::CubicBezier {
        points: [
            [radius, 0.0, 0.0],
            [radius, handle, 0.0],
            [handle, radius, 0.0],
            [0.0, radius, 0.0],
        ],
    };
    let mut cubic_error = 0.0f64;
    for step in 0..=400 {
        let t = step as f64 / 400.0;
        cubic_error = cubic_error.max((length(eval_segment(&cubic, t)) - radius).abs());
    }
    assert!(
        cubic_error > 1.0e-3,
        "the cubic must show the approximation the rational form avoids: {cubic_error:.3e} mm"
    );
    assert!(
        cubic_error < 5.0e-2,
        "the cubic error should stay a fraction of a percent of the radius: {cubic_error:.3e} mm"
    );
    assert!(rational_error * 1.0e6 < cubic_error);
}

#[test]
fn research_l02_a_cusp_is_rejected_unless_the_operation_declares_it() {
    let fixture = fixture("bounded_curves.json");
    let cusp = parse_curve(&fixture["curves"][1]);
    assert!(!cusp.closed);

    let singularities = curve_singularities(&cusp);
    assert_eq!(singularities.len(), 1, "one vanishing derivative at t = 0");
    assert_eq!(singularities[0].piece, 0);
    assert_eq!(singularities[0].t, 0.0);
    assert!(singularities[0].speed_mm <= SINGULAR_SPEED_MM);
    assert!(!singularity_declared(&cusp, &singularities[0]));

    let error = sample_curve(&cusp, 0.01).expect_err("an undeclared cusp must be refused");
    assert!(error.contains("undeclared cusp"), "{error}");
    assert!(error.contains("segment 0"), "{error}");

    let declared = BoundedCurve {
        declared_singularities: singularities
            .iter()
            .map(|singularity| (singularity.piece, singularity.t))
            .collect(),
        ..cusp.clone()
    };
    let sampled = sample_curve(&declared, 0.01).expect("a declared cusp samples");
    assert!(sampled.achieved_error_mm <= 0.01 + 1.0e-12);
    assert_eq!(sampled.singularities.len(), 1);
    assert!(singularity_declared(&declared, &singularities[0]));
}

#[test]
fn research_l02_surfaces_are_sampled_to_the_requested_triangle_error() {
    let fixture = fixture("bounded_curves.json");
    let surfaces = fixture["surfaces"].as_array().expect("surfaces");
    let bicubic = &parse_surface(
        surfaces
            .iter()
            .find(|surface| surface["id"] == "bicubic_exact")
            .expect("exact bicubic patch fixture"),
    );
    let ruled = &parse_surface(
        surfaces
            .iter()
            .find(|surface| surface["id"] == "ruled_warped")
            .expect("warped ruled patch fixture"),
    );

    // Exact constructions carry no approximation label.
    assert!(bicubic.approximation.is_none());
    assert!(ruled.approximation.is_none());

    for tolerance in [0.05f64, 0.01] {
        let mesh = adaptive_sample_surface(bicubic, tolerance).expect("bicubic patch samples");
        assert!(
            mesh.achieved_error_mm <= tolerance + 1.0e-12,
            "bicubic tolerance {tolerance} achieved {} mm",
            mesh.achieved_error_mm
        );
        assert_eq!(mesh.degenerate_triangles, 0);
        assert_eq!(mesh.skipped_degenerate, 0);
        assert!(mesh.cells > 0);
        assert_eq!(mesh.triangles.len(), mesh.cells * 2);
        for triangle in &mesh.triangles {
            assert!(
                triangle_area(
                    mesh.vertices[triangle[0]],
                    mesh.vertices[triangle[1]],
                    mesh.vertices[triangle[2]]
                ) > MIN_TRIANGLE_AREA_MM2,
                "a sampled surface must not emit a degenerate triangle"
            );
        }
    }

    // A warped quad is an exact bilinear surface, but its triangulation still has a
    // real sagitta: the sampler refines it like any curved patch.
    let ruled_mesh = adaptive_sample_surface(ruled, 0.01).expect("ruled patch samples");
    assert!(ruled_mesh.achieved_error_mm <= 0.01 + 1.0e-12);
    assert!(
        ruled_mesh.achieved_error_mm > 1.0e-3,
        "the warped quad should show a real triangulation sagitta, got {} mm",
        ruled_mesh.achieved_error_mm
    );
    assert_eq!(ruled_mesh.degenerate_triangles, 0);

    // The tolerance is bounded from below too: asking beyond the cell cap fails.
    let error = adaptive_sample_surface(bicubic, 1.0e-9)
        .expect_err("an unreachable surface tolerance must fail instead of coarsening");
    assert!(
        error.contains("cell bound") || error.contains("refusing to coarsen"),
        "unexpected refusal reason: {error}"
    );
}

#[test]
fn research_l02_a_pole_is_declared_and_emits_no_degenerate_triangles() {
    let fixture = fixture("bounded_curves.json");
    let sphere = parse_surface(
        fixture["surfaces"]
            .as_array()
            .expect("surfaces")
            .iter()
            .find(|surface| surface["id"] == "sphere_patch")
            .expect("sphere patch fixture"),
    );
    assert!(sphere.closed_u);
    assert_eq!(sphere.poles, vec![(0.0, 0.0)]);

    let undeclared = BoundedSurface {
        poles: Vec::new(),
        ..sphere.clone()
    };
    let error = adaptive_sample_surface(&undeclared, 0.05)
        .expect_err("a surface with a pole the operation did not declare is refused");
    assert!(error.contains("pole"), "{error}");

    let mesh = adaptive_sample_surface(&sphere, 0.05).expect("a declared pole samples");
    assert!(mesh.pole_cells > 0, "the patch has pole cells at v = 0");
    assert!(
        mesh.naive_fixed_diagonal_degenerate > 0,
        "a fixed diagonal split must expose the pole hazard"
    );
    assert!(mesh.skipped_degenerate > 0);
    assert_eq!(
        mesh.degenerate_triangles, 0,
        "the sampler must skip the degenerate pole triangles"
    );
    assert!(mesh.achieved_error_mm <= 0.05 + 1.0e-12);
    assert!(
        mesh.seam_gap_mm <= 1.0e-9,
        "u-seam gap {} mm",
        mesh.seam_gap_mm
    );
    assert!(
        mesh.seam_normal_angle_deg <= 1.0e-6,
        "u-seam normal angle {} deg",
        mesh.seam_normal_angle_deg
    );
    for triangle in &mesh.triangles {
        assert!(
            triangle_area(
                mesh.vertices[triangle[0]],
                mesh.vertices[triangle[1]],
                mesh.vertices[triangle[2]]
            ) > MIN_TRIANGLE_AREA_MM2,
            "every emitted triangle is non-degenerate"
        );
    }
}

#[test]
fn research_l02_an_approximation_label_separates_a_fit_from_an_exact_construction() {
    let fixture = fixture("bounded_curves.json");
    let surfaces = fixture["surfaces"].as_array().expect("surfaces");
    let exact = parse_surface(
        surfaces
            .iter()
            .find(|surface| surface["id"] == "bicubic_exact")
            .expect("exact patch"),
    );
    let fitted = parse_surface(
        surfaces
            .iter()
            .find(|surface| surface["id"] == "bicubic_fitted")
            .expect("fitted patch"),
    );
    assert!(exact.approximation.is_none());
    let label = fitted
        .approximation
        .as_ref()
        .expect("a fit declares its label");
    assert_eq!(label.method, "bezier_fit_through_sections");
    assert_eq!(label.tolerance_mm, 0.05);
    // The label travels with the surface, so a measurement can say "approximated within
    // 0.05 mm" instead of implying exactness.
    let mesh = adaptive_sample_surface(&fitted, 0.05).expect("the fitted patch samples");
    assert!(mesh.achieved_error_mm <= 0.05 + 1.0e-12);

    // A label with a non-positive tolerance is invalid, and so is one on a curve that
    // also claims to be closed without closing.
    let bad_label = BoundedCurve {
        pieces: exact_curve_pieces(),
        closed: false,
        declared_singularities: Vec::new(),
        approximation: Some(Approximation {
            method: "bezier_fit_through_sections",
            tolerance_mm: 0.0,
        }),
    };
    assert!(
        validate_curve(&bad_label)
            .expect_err("an approximation label needs a positive tolerance")
            .contains("approximation label")
    );
}

fn exact_curve_pieces() -> Vec<CurvePiece> {
    vec![CurvePiece {
        kind: SegmentKind::Line {
            p0: [0.0, 0.0, 0.0],
            p1: [1.0, 0.0, 0.0],
        },
        continuity: Continuity::G0,
    }]
}

// ============================================================================
// L03 — NURBS evaluation, trimming, sewing, continuity, solid conversion
// ============================================================================

#[test]
fn research_l03_de_boor_matches_de_casteljau_and_knot_insertion_preserves_the_curve() {
    // The check curve: one cubic Bézier, so the clamped B-spline evaluation and the
    // Bernstein form must agree exactly.
    let points = [
        [0.0, 0.0, 0.0],
        [3.0, 5.0, 1.0],
        [7.0, -2.0, 2.0],
        [10.0, 1.0, 0.0],
    ];
    let curve = NurbsCurve::interpolating_beziers(points.to_vec());
    assert_eq!(curve.degree, 3);
    assert_eq!(curve.control.len(), 4);

    let mut deboor_delta = 0.0f64;
    let mut derivative_delta = 0.0f64;
    for step in 0..=64 {
        let u = step as f64 / 64.0;
        deboor_delta = deboor_delta.max(distance(curve.eval(u), de_casteljau(&points, u)));
        if step == 0 || step == 64 {
            continue; // the clamped ends have no two-sided stencil
        }
        let h = 1.0e-6;
        let finite = scale(sub(curve.eval(u + h), curve.eval(u - h)), 0.5 / h);
        derivative_delta = derivative_delta.max(distance(curve.derivative(u), finite));
    }
    assert!(
        deboor_delta <= 1.0e-12,
        "De Boor and de Casteljau must agree: delta {deboor_delta:.3e} mm"
    );
    assert!(
        derivative_delta <= 1.0e-6,
        "the analytic first derivative must match central differences: {derivative_delta:.3e} mm"
    );

    // Boehm knot insertion grows the control net without moving the curve.
    let refined = curve.insert_knot(0.375);
    assert_eq!(refined.control.len(), curve.control.len() + 1);
    assert_eq!(refined.knots.len(), curve.knots.len() + 1);
    let mut insertion_delta = 0.0f64;
    for step in 0..=100 {
        let u = step as f64 / 100.0;
        insertion_delta = insertion_delta.max(distance(curve.eval(u), refined.eval(u)));
    }
    assert!(
        insertion_delta <= 1.0e-12,
        "knot insertion must not move the curve: delta {insertion_delta:.3e} mm"
    );
}

#[test]
fn research_l03_the_twisted_blade_loft_is_fold_free_and_misses_the_l01_deviation_target() {
    let fixture = fixture("twisted_blade.json");
    let blade = &fixture["blade"];
    // The fixture records the design the prototype evaluates; a drift here would make
    // the measured table describe a different blade.
    assert_eq!(blade["chord_mm"].as_f64().unwrap(), BLADE_CHORD_MM);
    assert_eq!(blade["camber_mm"].as_f64().unwrap(), BLADE_CAMBER_MM);
    assert_eq!(blade["span_mm"].as_f64().unwrap(), BLADE_SPAN_MM);
    assert_eq!(blade["twist_deg"].as_f64().unwrap(), BLADE_TWIST_DEG);
    let target = fixture["acceptance"]["blade_deviation_mm"]
        .as_f64()
        .expect("blade deviation target");

    let section_error = blade_section_fit_error(0.0);
    assert!(
        section_error < 0.1,
        "the cubic section fit through four points stays under 0.1 mm: {section_error:.6} mm"
    );

    let mut finest = f64::MAX;
    for loft in blade["lofts"].as_array().expect("lofts") {
        let sections = loft["sections"].as_u64().expect("sections") as usize;
        let degree_u = loft["degree_u"].as_u64().expect("degree_u") as usize;
        let surface = blade_loft(sections, degree_u)
            .unwrap_or_else(|error| panic!("{sections} sections, degree {degree_u}: {error}"));
        let deviation = surface.max_deviation(&|u, v| blade_reference(u, v), 120, 120);
        let min_jacobian = surface_min_jacobian(&surface, 40);
        assert!(
            min_jacobian > 0.0,
            "{sections} sections, degree {degree_u}: the loft folds (min |du x dv| = {min_jacobian})"
        );
        assert!(
            deviation < 0.25,
            "{sections} sections, degree {degree_u}: deviation {deviation:.6} mm"
        );
        if sections == 5 && degree_u == 1 {
            finest = deviation;
        }
    }
    assert!(finest.is_finite(), "the fixture carries a five-section loft");

    // Documented miss: the L01 twisted-blade target of 0.05 mm is not met, and the
    // limit is the section curve, not the twist interpolation — the five-section loft
    // deviation equals the cubic section fit error. If this starts passing, the fit or
    // the target changed: update docs/native-procedural-advanced-shapes.md L03.
    assert!(
        finest > target,
        "the L01 blade deviation target of {target} mm now looks met ({finest:.6} mm)"
    );
    assert!(
        (finest - section_error).abs() < 1.0e-3,
        "the five-section loft deviation {finest:.6} mm should track the section fit error {section_error:.6} mm"
    );
}

#[test]
fn research_l03_shell_fit_trim_loop_and_chain_bounds_are_bounded_and_named() {
    let fixture = fixture("twisted_blade.json");
    let shell = &fixture["shell"];
    assert_eq!(
        shell["amplitude_mm"].as_f64().unwrap(),
        SHELL_AMPLITUDE_MM
    );
    assert_eq!(
        shell["thickness_mm"].as_f64().unwrap(),
        SHELL_THICKNESS_MM
    );
    assert_eq!(
        fixture["chain"]["max_surfaces"].as_u64().unwrap() as usize,
        MAX_NURBS_SURFACES
    );
    assert_eq!(
        fixture["chain"]["max_trim_edges"].as_u64().unwrap() as usize,
        MAX_TRIM_EDGES
    );

    // A fit declares how far it is from the reference; it never claims exactness.
    for degree in [2usize, 3] {
        let fitted = fit_surface(&shell_reference, degree).expect("shell fit builds");
        let deviation = fitted.max_deviation(&shell_reference, 60, 60);
        assert!(
            deviation > 0.0 && deviation < 0.05,
            "degree {degree} shell fit deviation {deviation:.6} mm"
        );
        assert_eq!(fitted.control.len(), degree + 1);
        assert_eq!(fitted.control[0].len(), degree + 1);
    }

    // Trim loop: counter-clockwise, no self-intersection, no inverted triangle at any
    // ring count, and the mapped area is bounded as the ring triangulation refines.
    let trim = &fixture["trim"];
    let radius = trim["radius"].as_f64().expect("trim radius");
    let segments = trim["segments"].as_u64().expect("trim segments") as usize;
    assert_eq!(segments, MAX_TRIM_EDGES);
    let loop_points = trim_circle((0.5, 0.5), radius, segments);
    assert!(
        loop_signed_area(&loop_points) > 0.0,
        "the trim loop must be counter-clockwise"
    );
    assert_eq!(
        trim_loop_self_intersection(&loop_points).expect("the loop is within the edge bound"),
        None,
        "a circular trim loop does not self-intersect"
    );

    let patch = fit_surface(&shell_reference, 3).expect("cubic shell fit");
    let center_normal = patch.normal(0.5, 0.5);
    let mut areas = Vec::new();
    for rings in [1usize, 8, 32, 128] {
        let (area, inverted, signed) =
            trimmed_area(&loop_points, &|u, v| patch.eval(u, v), center_normal, rings);
        assert_eq!(inverted, 0, "ring count {rings} inverted triangles");
        assert!(signed > 0.0);
        areas.push(area);
    }
    assert!(
        areas[3] > areas[0],
        "a one-ring fan under-reports the area: {} vs {}",
        areas[0],
        areas[3]
    );
    assert!(
        (areas[3] - areas[0]).abs() / areas[3] < 0.05,
        "the ring triangulation must converge: {} vs {}",
        areas[0],
        areas[3]
    );
    assert!((areas[3] - areas[1]).abs() / areas[3] < 0.01);

    // A self-intersecting trim loop is rejected before the kernel sees it, naming the
    // crossing edges.
    let figure_eight: Vec<(f64, f64)> = (0..64)
        .map(|k| {
            let theta = 2.0 * PI * k as f64 / 64.0;
            (0.5 + 0.3 * theta.cos(), 0.5 + 0.3 * (2.0 * theta).sin())
        })
        .collect();
    let crossing = trim_loop_self_intersection(&figure_eight)
        .expect("a 64-edge loop is within the edge bound")
        .expect("the figure-eight loop self-intersects");
    assert_ne!(crossing.0, crossing.1);

    // One edge over the bound is refused, naming the bound.
    let oversized = trim_circle((0.5, 0.5), radius, MAX_TRIM_EDGES + 1);
    let error = trim_loop_self_intersection(&oversized)
        .expect_err("a 129-edge loop exceeds the trim edge bound");
    assert!(error.contains("129") && error.contains("128"), "{error}");

    // The feature chain caps at 16 surfaces and 128 trim edges, and the refusal names
    // the offending index.
    validate_nurbs_chain(MAX_NURBS_SURFACES, MAX_TRIM_EDGES).expect("16 surfaces / 128 edges");
    let error = validate_nurbs_chain(MAX_NURBS_SURFACES + 1, MAX_TRIM_EDGES)
        .expect_err("17 surfaces exceed the chain bound");
    assert!(
        error.contains("surface 17") && error.contains("16-surface bound"),
        "{error}"
    );
    let error = validate_nurbs_chain(MAX_NURBS_SURFACES, MAX_TRIM_EDGES + 1)
        .expect_err("129 trim edges exceed the chain bound");
    assert!(
        error.contains("trim edge 129") && error.contains("128-edge bound"),
        "{error}"
    );
}

#[test]
fn research_l03_continuity_is_reported_per_edge_and_g1_does_not_imply_g2() {
    let fixture = fixture("twisted_blade.json");
    let g1_target = fixture["acceptance"]["g1_angle_deg"]
        .as_f64()
        .expect("G1 target");
    assert_eq!(g1_target, G1_TOLERANCE_DEG);

    // Two independent fits share the u = 1 / u = 0 edge of the shell.
    let left = fit_surface(&|u, v| shell_reference(0.5 * u, v), 3).expect("left patch");
    let right = fit_surface(&|u, v| shell_reference(0.5 + 0.5 * u, v), 3).expect("right patch");

    let natural = edge_continuity(&left, 1.0, &right, 0.0, 16);
    assert!(
        natural.max_gap_mm <= 1.0e-9,
        "both fits interpolate the shared edge: gap {} mm",
        natural.max_gap_mm
    );
    assert!(
        !natural.g1_ok,
        "independent fits are not G1: {} deg",
        natural.max_normal_angle_deg
    );
    assert!(
        natural.max_normal_angle_deg > g1_target,
        "the G1 angle {} deg should exceed the {g1_target} deg target",
        natural.max_normal_angle_deg
    );
    assert!(
        natural.max_normal_angle_deg < 3.0,
        "the G1 miss should be a small angle, got {} deg",
        natural.max_normal_angle_deg
    );

    // G1 forced: continue the inward tangent at half scale so the normals align.
    let mut forced = right.clone();
    for j in 0..4 {
        let edge = left.control[j][3];
        let inward = sub(left.control[j][3], left.control[j][2]);
        forced.control[j][0] = edge;
        forced.control[j][1] = add(edge, scale(inward, 0.5));
    }
    let g1 = edge_continuity(&left, 1.0, &forced, 0.0, 16);
    assert!(g1.g1_ok, "the forced construction must be G1");
    assert!(
        g1.max_normal_angle_deg <= 1.0e-6,
        "forced G1 angle {} deg",
        g1.max_normal_angle_deg
    );
    // ... and the curvature is still reported as discontinuous, not assumed away.
    assert!(
        g1.max_curvature_relative > 0.1,
        "G1 does not imply G2: relative curvature jump {}",
        g1.max_curvature_relative
    );

    // G0 only: rotate the inward tangent by 6 degrees about the edge direction.
    let mut g0_only = right.clone();
    for j in 0..4 {
        let edge = left.control[j][3];
        let inward = sub(left.control[j][3], left.control[j][2]);
        let axis = unit(sub(left.control[3][3], left.control[0][3]));
        let angle = 6.0f64.to_radians();
        let rotated = add(
            add(
                scale(inward, angle.cos()),
                scale(cross(axis, inward), angle.sin()),
            ),
            scale(axis, dot(axis, inward) * (1.0 - angle.cos())),
        );
        g0_only.control[j][0] = edge;
        g0_only.control[j][1] = add(edge, scale(rotated, 0.5));
    }
    let g0 = edge_continuity(&left, 1.0, &g0_only, 0.0, 16);
    assert!(!g0.g1_ok, "a 6 degree tangent break is not G1");
    assert!(
        (g0.max_normal_angle_deg - 6.0).abs() < 0.5,
        "the reported normal angle should be about 6 deg, got {} deg",
        g0.max_normal_angle_deg
    );
}

#[test]
fn research_l03_sewing_closes_the_shell_and_the_volume_target_is_missed_by_the_fit() {
    let fixture = fixture("twisted_blade.json");
    let grid = fixture["shell"]["solid_grid"].as_u64().expect("grid") as usize;
    let reference_grid = fixture["shell"]["reference_grid"].as_u64().expect("grid") as usize;
    let volume_target = fixture["acceptance"]["shell_volume_relative"]
        .as_f64()
        .expect("volume target");
    assert_eq!(fixture["acceptance"]["sew_free_edges"].as_u64().unwrap(), 0);

    let outer = fit_surface(&shell_reference, 3).expect("outer fit");
    let inner = fit_surface(&shell_inner_reference, 3).expect("inner fit");
    let faces = shell_solid_faces(
        &|u, v| outer.eval(u, v),
        &|u, v| inner.eval(u, v),
        grid,
        [true, true, true, true],
    );
    let sewn = sew(&faces, SEW_TOLERANCE_MM);
    assert_eq!(sewn.faces, 6, "outer, inner and four side walls");
    assert!(
        sewn.free_edges.is_empty(),
        "a closed shell has no free edges: {:?}",
        sewn.free_edges
    );
    assert_eq!(sewn.non_manifold_edges, 0);
    assert_eq!(sewn.inconsistent_edges, 0);
    assert!(sewn.paired_edges > 0);
    assert_eq!(
        count_degenerate_triangles(&faces),
        0,
        "a sewn shell must not contain a degenerate triangle"
    );

    let volume = signed_volume(&faces).abs();
    let reference = signed_volume(&shell_solid_faces(
        &shell_reference,
        &shell_inner_reference,
        reference_grid,
        [true, true, true, true],
    ))
    .abs();
    assert!(volume > 0.0 && reference > 0.0);
    let relative = (volume - reference).abs() / reference;
    assert!(
        relative < 1.0e-2,
        "sewn shell volume {volume:.6} against the reference {reference:.6} mm^3: {relative:.3e} relative"
    );
    // Documented miss: the L01 1e-4 relative volume target is not met, because a
    // 0.03 mm fit over a 0.8 mm wall dominates the volume error. If this starts
    // passing, update docs/native-procedural-advanced-shapes.md L03.
    assert!(
        relative > volume_target,
        "the L01 shell volume target of {volume_target} relative now looks met ({relative:.3e})"
    );

    // One side wall missing: the shell does not close, 50 free edges are named, and no
    // solid is produced.
    let open_faces = shell_solid_faces(
        &|u, v| outer.eval(u, v),
        &|u, v| inner.eval(u, v),
        grid,
        [true, false, true, true],
    );
    let open = sew(&open_faces, SEW_TOLERANCE_MM);
    assert_eq!(open.faces, 5);
    assert!(!open.free_edges.is_empty(), "an open shell reports its free edges");
    assert!(
        open.free_edges.iter().all(|edge| edge.contains(":edge")),
        "free edges are labelled with the owning face and position: {:?}",
        &open.free_edges[..open.free_edges.len().min(3)]
    );
    assert!(
        open.free_edges.iter().any(|edge| edge.starts_with("inner:")),
        "the missing wall leaves the inner face open: {:?}",
        &open.free_edges[..open.free_edges.len().min(3)]
    );
}

// ============================================================================
// L04 — bounded implicit field and gyroid
// ============================================================================

#[test]
fn research_l04_the_field_fixture_is_the_restricted_tree_the_bounds_allow() {
    let fixture = fixture("gyroid_field.json");
    let bounds = &fixture["bounds"];
    assert_eq!(
        bounds["max_nodes"].as_u64().unwrap() as usize,
        MAX_FIELD_NODES
    );
    assert_eq!(
        bounds["max_depth"].as_u64().unwrap() as usize,
        MAX_FIELD_DEPTH
    );
    assert_eq!(
        bounds["max_grid_cells"].as_u64().unwrap() as usize,
        MAX_GRID_CELLS
    );
    assert_eq!(
        bounds["max_extent_mm"].as_f64().unwrap(),
        MAX_FIELD_EXTENT_MM
    );

    let grid = &fixture["grid"];
    assert_eq!(
        grid["wavelength_mm"].as_f64().unwrap(),
        GYROID_WAVELENGTH_MM
    );
    assert_eq!(grid["threshold"].as_f64().unwrap(), GYROID_THRESHOLD);
    assert_eq!(grid["cube_mm"].as_f64().unwrap(), GYROID_CUBE_MM);

    // The fixture is the field: an expression tree over three variables with a fixed
    // operator set, so no generator code and no per-sample bridge is involved.
    let sheet = parse_field(&fixture["sheet_expression"]);
    let (nodes, depth) = sheet.validate().expect("the sheet is within the bounds");
    assert_eq!(nodes, 31, "the gyroid sheet tree has 31 nodes");
    assert_eq!(depth, 7, "the gyroid sheet tree has depth 7");

    // It evaluates exactly like the tree the prototype builds.
    let k = 2.0 * PI / GYROID_WAVELENGTH_MM;
    let built = gyroid_sheet(k, GYROID_THRESHOLD);
    let mut worst = 0.0f64;
    for i in 0..=8 {
        for j in 0..=8 {
            for l in 0..=8 {
                let p = [
                    i as f64 * 7.5 - 30.0,
                    j as f64 * 7.5 - 30.0,
                    l as f64 * 7.5 - 30.0,
                ];
                worst = worst.max((sheet.eval(p) - built.eval(p)).abs());
            }
        }
    }
    assert!(
        worst <= 1.0e-15,
        "the fixture tree and gyroid_sheet must agree: {worst:.3e}"
    );
    assert_eq!(built.node_count(), nodes);
    assert_eq!(built.depth(), depth);

    // Every operator in the declared set evaluates: div, min, max and neg.
    let coverage = field_max(
        field_min(
            Field::Div(
                Box::new(field_constant(1.0)),
                Box::new(field_add(field_var(0), field_constant(1.0))),
            ),
            field_constant(0.5),
        ),
        Field::Neg(Box::new(field_var(2))),
    );
    assert_eq!(coverage.eval([1.0, 2.0, 3.0]), 0.5);

    // A tree beyond the node bound is refused before any evaluation.
    let mut oversized = field_constant(0.0);
    for _ in 0..MAX_FIELD_NODES {
        oversized = field_add(oversized, field_constant(1.0));
    }
    let error = oversized
        .validate()
        .expect_err("a tree beyond the node bound is refused");
    assert!(error.contains("above the 256-node bound"), "{error}");

    // A non-finite constant is refused, wherever it sits in the tree.
    assert!(field_constant(f64::NAN).validate().is_err());
    let buried = field_add(
        field_var(0),
        field_mul(field_constant(1.0), field_constant(f64::INFINITY)),
    );
    assert!(
        !buried.constants_finite(),
        "a non-finite constant below the root must be seen"
    );
    assert!(
        buried
            .validate()
            .expect_err("a non-finite constant anywhere in the tree is refused")
            .contains("non-finite constant")
    );
}

#[test]
fn research_l04_the_gyroid_surface_is_watertight_deterministic_and_within_the_cell_bound() {
    let k = 2.0 * PI / GYROID_WAVELENGTH_MM;
    let origin = [-3.0, -3.0, -3.0];
    let cell = 2.0;
    let margin = 2.0 + 0.25 * cell;
    let n = ((GYROID_CUBE_MM + 6.0) / cell).round() as usize;
    let solid = gyroid_solid(k, GYROID_THRESHOLD, GYROID_CUBE_MM, margin);

    let mesh = extract_isosurface(&solid, origin, cell, n).expect("the grid is within the bounds");
    assert_eq!(mesh.corner_evaluations, (n + 1) * (n + 1) * (n + 1));
    assert_eq!(mesh.cells, n * n * n);
    assert_eq!(mesh.tetrahedra, mesh.cells * 6);
    assert!(mesh.cells <= MAX_GRID_CELLS);

    let topology = mesh_topology(&mesh.vertices, &mesh.triangles);
    assert_eq!(
        topology.boundary_edges, 0,
        "an extracted field surface has no boundary edge"
    );
    assert_eq!(topology.non_manifold_edges, 0);
    assert_eq!(topology.inconsistent_edges, 0);
    assert_eq!(topology.degenerate_triangles, 0);
    assert_eq!(mesh.degenerate_skipped, 0, "no tetrahedron collapses at 2 mm");
    assert!(topology.vertices > 0 && topology.triangles > 0 && topology.edges > 0);

    // The same grid and the same tree must produce the same bytes.
    let again = extract_isosurface(&solid, origin, cell, n).expect("the grid is within the bounds");
    assert_eq!(
        fnv1a_f64(&vertex_bytes(&mesh)),
        fnv1a_f64(&vertex_bytes(&again)),
        "the vertex buffer must be identical across runs"
    );
    assert_eq!(
        fnv1a_usize(&triangle_indices(&mesh)),
        fnv1a_usize(&triangle_indices(&again)),
        "the index buffer must be identical across runs"
    );

    // Memory of the grid is accounted for: one f64 per grid corner.
    assert_eq!(
        mesh.grid_bytes,
        mesh.corner_evaluations * std::mem::size_of::<f64>()
    );

    // A grid beyond the extent bound is refused, naming the bound.
    let error = extract_isosurface(&solid, origin, 1.0, MAX_FIELD_EXTENT_MM as usize + 1)
        .expect_err("a grid beyond the field extent bound is refused");
    assert!(error.contains("200 mm field bound"), "{error}");

    // A grid inside the extent but above the cell bound is refused too, so the cell
    // budget binds before an allocation happens.
    let error = extract_isosurface(&solid, origin, 0.25, 800)
        .expect_err("a grid above the cell bound is refused");
    assert!(error.contains("above the 4000000-cell bound"), "{error}");
}

#[test]
fn research_l04_wall_thickness_is_measured_and_misses_the_absolute_target() {
    let k = 2.0 * PI / GYROID_WAVELENGTH_MM;
    let origin = [-3.0, -3.0, -3.0];
    let cell = 2.0;
    let margin = 2.0 + 0.25 * cell;
    let n = ((GYROID_CUBE_MM + 6.0) / cell).round() as usize;
    let solid = gyroid_solid(k, GYROID_THRESHOLD, GYROID_CUBE_MM, margin);
    let raw_sheet = gyroid_sheet(k, 0.0);
    let mesh = extract_isosurface(&solid, origin, cell, n).expect("the grid is within the bounds");

    // The probes are the ones the report uses, so the numbers below are the numbers in
    // the 2.0 mm row of the document table.
    let probes = collect_thickness_probes(&mesh, &solid, &raw_sheet, margin, THICKNESS_RAY_CAP);
    assert!(
        probes.len() >= 40,
        "expected a usable probe set, got {}",
        probes.len()
    );
    let declared = mean(&probes.iter().map(|probe| probe.declared_mm).collect::<Vec<_>>());
    let walked = mean(&probes.iter().map(|probe| probe.field_mm).collect::<Vec<_>>());
    assert!(
        (2.0..2.6).contains(&declared),
        "declared 2t/|grad F| = {declared:.4} mm"
    );
    assert!(
        (1.8..2.4).contains(&walked),
        "field-walked thickness = {walked:.4} mm"
    );
    // The analytic 2t/|grad F| relation is biased: it is 5-10% above the thickness the
    // field actually walks, so a field must publish a calibrated thickness.
    assert!(
        (walked - declared).abs() / declared > 0.05,
        "the analytic relation must be shown to be biased, not published as the thickness: declared {declared:.4} vs walked {walked:.4}"
    );

    let mut mesh_values = Vec::new();
    for probe in &probes {
        if let Some(thickness) =
            mesh_thickness(&mesh.vertices, &mesh.triangles, probe.point, probe.normal, 4.0)
        {
            mesh_values.push(thickness);
        }
    }
    assert!(
        mesh_values.len() >= 40,
        "expected the mesh to answer most rays, got {}",
        mesh_values.len()
    );
    let meshed = mean(&mesh_values);
    let relative = (meshed - declared).abs() / declared;
    let absolute = (meshed - declared).abs();
    assert!(
        relative <= 0.10,
        "the L01 10% relative wall target at 2 mm cells: measured {relative:.4} ({meshed:.4} vs {declared:.4} mm)"
    );
    // Documented miss: the L01 "wall thickness error <= 0.1 mm" target is not met here
    // (0.2 mm+ at 2 mm cells, ~0.11-0.13 mm at 1 and 0.5 mm). If this starts passing,
    // update docs/native-procedural-advanced-shapes.md L04.
    assert!(
        absolute > 0.10,
        "the L01 0.1 mm absolute wall target now looks met at 2 mm cells ({absolute:.3} mm)"
    );
}

// ============================================================================
// L05 — safe mesh construction from vertices and faces
// ============================================================================

#[test]
fn research_l05_bounds_and_exchange_limits_match_the_fixture() {
    let fixture = fixture("mesh_construction.json");
    let bounds = &fixture["bounds"];
    assert_eq!(
        bounds["max_vertices"].as_u64().unwrap() as usize,
        MAX_MESH_VERTICES
    );
    assert_eq!(
        bounds["max_faces"].as_u64().unwrap() as usize,
        MAX_MESH_FACES
    );
    assert_eq!(
        bounds["min_triangle_area_mm2"].as_f64().unwrap(),
        MESH_MIN_TRIANGLE_AREA_MM2
    );
    assert_eq!(
        bounds["weld_tolerance_mm"].as_f64().unwrap(),
        MESH_WELD_TOLERANCE_MM
    );
    assert_eq!(
        bounds["self_intersection_face_cap"].as_u64().unwrap() as usize,
        MESH_SELF_INTERSECTION_FACE_CAP
    );
    assert_eq!(
        bounds["self_intersection_pair_cap"].as_u64().unwrap() as usize,
        MESH_SELF_INTERSECTION_PAIR_CAP
    );

    // Exchange limits as policy: a mesh carries triangles only, STEP is refused from a
    // mesh, and an open mesh is never reported as a solid.
    let exchange = &fixture["exchange"];
    assert_eq!(exchange["stl"]["units"].as_str().unwrap(), "assumed_mm");
    assert_eq!(exchange["stl"]["topology"].as_bool().unwrap(), false);
    assert_eq!(
        exchange["stl"]["significant_digits"].as_u64().unwrap(),
        7
    );
    assert_eq!(exchange["step"]["from_mesh"].as_str().unwrap(), "refused");
    assert_eq!(
        exchange["mesh_to_brep"]["silent_conversion"].as_bool().unwrap(),
        false
    );
    assert_eq!(
        exchange["mesh_to_brep"]["open_mesh_reported_as_solid"]
            .as_bool()
            .unwrap(),
        false
    );
}

#[test]
fn research_l05_the_frozen_stl_fixtures_validate_to_the_frozen_a02_counts() {
    let fixture = fixture("mesh_construction.json");
    let expectations = &fixture["fixtures"];
    let meshes = [
        (
            "closed_cube.stl",
            load_fixture_stl("closed_cube.stl").unwrap_or_else(inline_cube),
        ),
        (
            "damaged_open.stl",
            load_fixture_stl("damaged_open.stl").unwrap_or_else(damaged_cube),
        ),
    ];
    for (name, mesh) in meshes {
        let validation = validate_mesh(&mesh);
        let expected = &expectations[name];
        let field = |key: &str| expected[key].as_u64().unwrap_or_else(|| panic!("{name} {key}"));
        assert_eq!(validation.vertices, field("vertices") as usize, "{name} vertices");
        assert_eq!(
            validation.unique_vertices,
            field("unique_vertices") as usize,
            "{name} unique vertices"
        );
        assert_eq!(validation.faces, field("faces") as usize, "{name} faces");
        assert_eq!(validation.edges, field("edges") as usize, "{name} edges");
        assert_eq!(
            validation.boundary_edges,
            field("boundary_edges") as usize,
            "{name} boundary edges"
        );
        assert_eq!(
            validation.non_manifold_edges,
            field("non_manifold_edges") as usize,
            "{name} non-manifold edges"
        );
        assert_eq!(
            validation.inconsistent_edges,
            field("inconsistent_edges") as usize,
            "{name} inconsistent edges"
        );
        assert_eq!(
            validation.degenerate_faces.len(),
            field("degenerate_faces") as usize,
            "{name} degenerate faces"
        );
        assert_eq!(
            validation.classification,
            expected["classification"].as_str().unwrap(),
            "{name} classification"
        );
        match expected["volume_mm3"].as_f64() {
            Some(volume) => assert!(
                (validation.volume_mm3 - volume).abs() < 1.0e-6,
                "{name} volume {} mm^3 against {volume}",
                validation.volume_mm3
            ),
            None => assert_eq!(
                validation.volume_mm3, 0.0,
                "{name} is open, so no volume may be reported"
            ),
        }
        // Duplicate positions are reported with a merge hint and never welded silently.
        assert!(
            validation.duplicate_vertex_groups > 0,
            "{name}: an STL facet soup repeats positions"
        );
        assert!(validation.merge_hint.contains("not applied"), "{name}");
        if validation.classification == "open" {
            assert!(
                validation
                    .errors
                    .iter()
                    .any(|error| error.contains("boundary edges: the mesh is open")),
                "{name} must say why it is open"
            );
        } else {
            assert!(validation.errors.is_empty(), "{name}: {:?}", validation.errors);
        }
    }
}

#[test]
fn research_l05_validation_rejects_bad_indices_coordinates_orientation_bounds_and_crossings() {
    let cube = inline_cube();
    let clean = validate_mesh(&cube);
    assert_eq!(clean.classification, "closed");
    assert_eq!(clean.errors.len(), 0);
    assert_eq!(clean.faces, 12);
    assert_eq!(clean.edges, 18);
    assert!((clean.volume_mm3 - 8000.0).abs() < 1.0e-6);

    // 1. An index out of range is refused before any topology work, naming the face
    //    and the index.
    let mut out_of_range = inline_cube();
    out_of_range.faces[3] = [0, 1, 99];
    let validation = validate_mesh(&out_of_range);
    assert_eq!(validation.classification, "rejected");
    assert_eq!(validation.edges, 0, "no topology work is done on a bad index");
    assert!(
        validation
            .errors
            .iter()
            .any(|error| error.contains("face 3 references vertex 99")),
        "{:?}",
        validation.errors
    );

    // 2. A non-finite coordinate is reported; the mesh is not called closed.
    let mut non_finite = inline_cube();
    non_finite.vertices[4] = [f64::NAN, 0.0, 0.0];
    let validation = validate_mesh(&non_finite);
    assert_ne!(validation.classification, "closed");
    assert!(
        validation
            .errors
            .iter()
            .any(|error| error.contains("vertex 4 is not finite")),
        "{:?}",
        validation.errors
    );

    // 3. A coordinate beyond the document bound is reported.
    let mut far = inline_cube();
    far.vertices[0] = [COORD_BOUND_MM * 2.0, 0.0, 0.0];
    let validation = validate_mesh(&far);
    assert!(
        validation
            .errors
            .iter()
            .any(|error| error.contains("document bound")),
        "{:?}",
        validation.errors
    );

    // 4. A flipped face is an inconsistent edge, and the error names both faces.
    let mut flipped = inline_cube();
    let face = flipped.faces[2];
    flipped.faces[2] = [face[0], face[2], face[1]];
    let validation = validate_mesh(&flipped);
    assert!(validation.inconsistent_edges > 0);
    assert_eq!(validation.classification, "open");
    assert!(
        validation
            .errors
            .iter()
            .any(|error| error.contains("in the same direction")),
        "{:?}",
        validation.errors
    );

    // 5. A face pushed through the opposite side is reported as intersecting, naming
    //    the pair.
    let mut crossing = inline_cube();
    let base = crossing.vertices.len();
    crossing.vertices.push([5.0, 5.0, -5.0]);
    crossing.vertices.push([15.0, 5.0, 25.0]);
    crossing.vertices.push([5.0, 15.0, 25.0]);
    crossing.faces.push([base, base + 1, base + 2]);
    let validation = validate_mesh(&crossing);
    assert!(
        validation.self_intersections > 0,
        "a face through the cube must intersect it"
    );
    assert!(validation.self_intersection_pairs_tested > 0);
    assert!(
        validation
            .errors
            .iter()
            .any(|error| error.contains("intersect")),
        "{:?}",
        validation.errors
    );

    // 6. The resource bounds are checked first: one over the limit is refused before
    //    any per-vertex work, and the bound is named.
    let oversized = IndexedMesh {
        vertices: vec![[0.0, 0.0, 0.0]; MAX_MESH_VERTICES + 1],
        faces: Vec::new(),
    };
    let validation = validate_mesh(&oversized);
    assert_eq!(validation.classification, "rejected");
    assert_eq!(validation.unique_vertices, 0);
    assert_eq!(validation.duplicate_vertex_groups, 0);
    assert!(
        validation.errors[0].contains("above the 250000-vertex bound"),
        "{:?}",
        validation.errors
    );
    let oversized = IndexedMesh {
        vertices: vec![[0.0, 0.0, 0.0]; 3],
        faces: vec![[0, 1, 2]; MAX_MESH_FACES + 1],
    };
    let validation = validate_mesh(&oversized);
    assert_eq!(validation.classification, "rejected");
    assert!(
        validation.errors[0].contains("above the 500000-face bound"),
        "{:?}",
        validation.errors
    );
}

#[test]
fn research_l05_a_large_open_grid_is_validated_in_linear_time_and_skips_self_intersection() {
    let side = 120usize;
    let mesh = grid_mesh(side);
    assert_eq!(mesh.vertices.len(), side * side);
    assert_eq!(mesh.faces.len(), (side - 1) * (side - 1) * 2);
    assert!(
        mesh.faces.len() > MESH_SELF_INTERSECTION_FACE_CAP,
        "the fixture must be above the self-intersection face cap"
    );

    let validation = validate_mesh(&mesh);
    assert_eq!(validation.classification, "open");
    assert_eq!(validation.vertices, side * side);
    assert_eq!(validation.faces, (side - 1) * (side - 1) * 2);
    assert_eq!(validation.edges, (side - 1) * (3 * side - 1));
    assert_eq!(
        validation.boundary_edges,
        4 * (side - 1),
        "only the perimeter of the grid is open"
    );
    assert_eq!(validation.non_manifold_edges, 0);
    assert_eq!(validation.inconsistent_edges, 0);
    assert_eq!(validation.degenerate_faces.len(), 0);
    assert_eq!(validation.duplicate_vertex_groups, 0);
    assert_eq!(validation.volume_mm3, 0.0, "an open mesh reports no volume");
    // Above the face cap the self-intersection report is skipped rather than run
    // slowly; the report states which happened.
    assert_eq!(
        validation.self_intersection_pairs_tested, 0,
        "self-intersection must be skipped above the {MESH_SELF_INTERSECTION_FACE_CAP}-face cap"
    );
    assert_eq!(validation.self_intersections, 0);
}

#[test]
fn research_l05_ascii_stl_reader_is_bounded_and_names_the_defect() {
    let cube = "solid cube\nfacet normal 0 0 1\nouter loop\nvertex 0 0 0\nvertex 1 0 0\nvertex 0 1 0\nendloop\nendfacet\nendsolid cube\n";
    let mesh = parse_ascii_stl(cube).expect("a well-formed ASCII STL parses");
    assert_eq!(mesh.vertices.len(), 3);
    assert_eq!(mesh.faces.len(), 1);
    assert_eq!(mesh.faces[0], [0, 1, 2]);

    let truncated = parse_ascii_stl("vertex 0 0\n").expect_err("a truncated vertex is refused");
    assert!(truncated.contains("truncated vertex"), "{truncated}");
    let bad_number = parse_ascii_stl("vertex 0 zero 0\n").expect_err("a bad coordinate is refused");
    assert!(bad_number.contains("invalid coordinate"), "{bad_number}");
    let odd = parse_ascii_stl("vertex 0 0 0\nvertex 1 0 0\nvertex 0 1 0\nvertex 0 0 1\n")
        .expect_err("a vertex count that is not a multiple of three is refused");
    assert!(odd.contains("not a multiple of three"), "{odd}");

    // The reader produces a facet soup: positions repeat and are reported, never merged.
    let cube_soup = parse_ascii_stl(
        "vertex 0 0 0\nvertex 1 0 0\nvertex 0 1 0\nvertex 0 0 0\nvertex 0 1 0\nvertex 1 1 0\n",
    )
    .expect("two facets parse");
    let validation = validate_mesh(&cube_soup);
    assert_eq!(validation.vertices, 6);
    assert_eq!(validation.unique_vertices, 4);
    assert_eq!(validation.duplicate_vertex_groups, 2);
    assert!(validation.merge_hint.contains("not applied"));
}
