//! Typed geometry carried by topology handles.
//!
//! Topology stores curves and surfaces as erased handles
//! ([`crate::topology::CurveHandle`], [`crate::topology::SurfaceHandle`]).
//! Modeling operations (booleans, fillets, offsets, meshing, mass
//! properties, STEP export, face/edge classification) must know the exact
//! type behind a handle to dispatch analytically. Every kernel curve and
//! surface type implements the topology traits here and reports itself via
//! `geom()`, so operations never sample to guess a type.
//!
//! Construct handles with [`surface_handle`] / [`curve_handle`]; read them
//! back with [`face_surface_geom`] / [`edge_curve_geom`].

use std::sync::Arc;

use crate::curves::{
    Arc as ArcCurve, BSplineCurve, BezierCurve, Circle, Curve as GeomCurve, Ellipse, Helix,
    Line,
};
use crate::math::{Point3, Vector3};
use crate::surfaces::{
    Cone, Cylinder, HelicalSurface, NurbsSurface, Plane, Sphere, Surface as GeomSurface, Torus,
};
use crate::topology::{
    Curve as TopoCurve, CurveHandle, Shape, Surface as TopoSurface, SurfaceHandle, Topology,
};

/// Exact surface geometry behind a face's surface handle.
#[derive(Clone, Debug, PartialEq)]
pub enum SurfaceGeom {
    Plane(Plane),
    Cylinder(Cylinder),
    Cone(Cone),
    Sphere(Sphere),
    Torus(Torus),
    Nurbs(NurbsSurface),
    Helical(HelicalSurface),
}

impl SurfaceGeom {
    /// Evaluate the surface at `(u, v)`.
    #[inline]
    pub fn eval(&self, u: f64, v: f64) -> Point3 {
        match self {
            Self::Plane(s) => s.eval(u, v),
            Self::Cylinder(s) => s.eval(u, v),
            Self::Cone(s) => s.eval(u, v),
            Self::Sphere(s) => s.eval(u, v),
            Self::Torus(s) => s.eval(u, v),
            Self::Nurbs(s) => s.eval(u, v),
            Self::Helical(s) => s.eval(u, v),
        }
    }

    /// Unit normal at `(u, v)` in the surface's natural orientation.
    pub fn normal(&self, u: f64, v: f64) -> Option<Vector3> {
        let n = match self {
            Self::Plane(s) => s.normal(u, v),
            Self::Cylinder(s) => s.normal(u, v),
            Self::Cone(s) => s.normal(u, v),
            Self::Sphere(s) => s.normal(u, v),
            Self::Torus(s) => s.normal(u, v),
            Self::Nurbs(s) => s.normal(u, v),
            Self::Helical(s) => s.normal(u, v),
        };
        n.map(|d| d.as_vector())
    }

    /// Natural parameter domain.
    pub fn domain(&self) -> ((f64, f64), (f64, f64)) {
        match self {
            Self::Plane(s) => s.domain(),
            Self::Cylinder(s) => s.domain(),
            Self::Cone(s) => s.domain(),
            Self::Sphere(s) => s.domain(),
            Self::Torus(s) => s.domain(),
            Self::Nurbs(s) => s.domain(),
            Self::Helical(s) => s.domain(),
        }
    }

    /// `(periodic_u, periodic_v)` for the natural parameterization.
    pub fn periodic(&self) -> (bool, bool) {
        match self {
            Self::Plane(_) | Self::Nurbs(_) | Self::Helical(_) => (false, false),
            Self::Cylinder(_) | Self::Cone(_) | Self::Sphere(_) => (true, false),
            Self::Torus(_) => (true, true),
        }
    }

    /// The analytic intersection type, when this surface has one.
    pub fn analytic(&self) -> Option<crate::intersection::AnalyticSurface> {
        use crate::intersection::AnalyticSurface as A;
        match self {
            Self::Plane(s) => Some(A::Plane(*s)),
            Self::Cylinder(s) => Some(A::Cylinder(*s)),
            Self::Cone(s) => Some(A::Cone(*s)),
            Self::Sphere(s) => Some(A::Sphere(*s)),
            Self::Torus(_) | Self::Nurbs(_) | Self::Helical(_) => None,
        }
    }

    /// Parameters `(u, v)` of the surface point nearest `p`. Analytic
    /// surfaces invert in closed form; `u` of periodic surfaces is returned in
    /// `[0, 2π)` and callers unwrap it against a neighbouring parameter when
    /// tracing a loop across a seam. NURBS use G4 closest point.
    pub fn inverse(&self, p: Point3) -> Option<(f64, f64)> {
        use std::f64::consts::TAU;
        let angle = |x: Vector3, y: Vector3, d: Vector3| {
            let a = d.dot(y).atan2(d.dot(x));
            if a < 0.0 { a + TAU } else { a }
        };
        match self {
            Self::Plane(s) => {
                let d = p - s.origin;
                Some((d.dot(s.x_axis.as_vector()), d.dot(s.y_axis())))
            }
            Self::Cylinder(s) => {
                let d = p - s.origin;
                let v = d.dot(s.axis.as_vector());
                Some((angle(s.x_axis.as_vector(), s.y_axis(), d), v))
            }
            Self::Cone(s) => {
                // eval(u, v) = apex + radial(u) * v tan(a) + axis * v, so the
                // nearest point on the generator through `p` has
                // v = (h + r tan a) cos² a with h, r the axial and radial
                // components of `p − apex`.
                let d = p - s.apex;
                let h = d.dot(s.axis.as_vector());
                let radial = d - s.axis.as_vector() * h;
                let r = radial.length();
                let (sin_a, cos_a) = s.half_angle.sin_cos();
                let v = (h * cos_a + r * sin_a) * cos_a;
                Some((angle(s.x_axis.as_vector(), s.y_axis(), d), v))
            }
            Self::Sphere(s) => {
                let d = p - s.center;
                let z = d.dot(s.axis.as_vector());
                let horizontal = (d - s.axis.as_vector() * z).length();
                Some((angle(s.x_axis.as_vector(), s.y_axis(), d), z.atan2(horizontal)))
            }
            Self::Torus(s) => {
                let d = p - s.center;
                let z = d.dot(s.axis.as_vector());
                let horizontal = (d - s.axis.as_vector() * z).length();
                let v = z.atan2(horizontal - s.major_radius);
                let v = if v < 0.0 { v + TAU } else { v };
                Some((angle(s.x_axis.as_vector(), s.y_axis(), d), v))
            }
            Self::Nurbs(s) => {
                crate::closest::closest_point_on_surface(s, p).map(|c| (c.u, c.v))
            }
            Self::Helical(s) => s.inverse(p),
        }
    }

    /// Short lowercase type name (`plane`, `cylinder`, ...), matching the
    /// face-type names used in published face buffers.
    pub fn type_name(&self) -> &'static str {
        match self {
            Self::Plane(_) => "plane",
            Self::Cylinder(_) => "cylinder",
            Self::Cone(_) => "cone",
            Self::Sphere(_) => "sphere",
            Self::Torus(_) => "torus",
            Self::Nurbs(_) => "bspline",
            Self::Helical(_) => "helical",
        }
    }
}

/// Exact curve geometry behind an edge's curve handle.
#[derive(Clone, Debug, PartialEq)]
pub enum CurveGeom {
    /// Straight segment parameterized over `[0, 1]` (topology `LineCurve`).
    Segment { start: Point3, end: Point3 },
    /// Infinite line parameterized by signed distance.
    Line(Line),
    Circle(Circle),
    Arc(ArcCurve),
    Ellipse(Ellipse),
    Bezier(BezierCurve),
    BSpline(BSplineCurve),
    Helix(Helix),
}

impl CurveGeom {
    /// Evaluate at `t`.
    pub fn eval(&self, t: f64) -> Point3 {
        match self {
            Self::Segment { start, end } => *start + (*end - *start) * t,
            Self::Line(c) => c.eval(t),
            Self::Circle(c) => c.eval(t),
            Self::Arc(c) => c.eval(t),
            Self::Ellipse(c) => c.eval(t),
            Self::Bezier(c) => c.eval(t),
            Self::BSpline(c) => c.eval(t),
            Self::Helix(c) => c.eval(t),
        }
    }

    /// Short lowercase type name matching published edge-type names.
    pub fn type_name(&self) -> &'static str {
        match self {
            Self::Segment { .. } | Self::Line(_) => "line",
            Self::Circle(_) | Self::Arc(_) => "circle",
            Self::Ellipse(_) => "ellipse",
            Self::Bezier(_) => "bezier",
            Self::BSpline(_) => "bspline",
            Self::Helix(_) => "helix",
        }
    }
}

macro_rules! topo_surface {
    ($ty:ty, $variant:ident) => {
        impl TopoSurface for $ty {
            fn point_at(&self, u: f64, v: f64) -> Point3 {
                GeomSurface::eval(self, u, v)
            }

            fn normal_at(&self, u: f64, v: f64) -> Option<Vector3> {
                GeomSurface::normal(self, u, v).map(|d| d.as_vector())
            }

            fn geom(&self) -> Option<SurfaceGeom> {
                Some(SurfaceGeom::$variant(self.clone()))
            }

            fn write_snapshot(&self, out: &mut Vec<u8>) -> Option<()> {
                out.push(crate::snapshot::HANDLE_GEOM);
                crate::snapshot::Snapshot::write(&SurfaceGeom::$variant(self.clone()), out)
            }
        }
    };
}

topo_surface!(Plane, Plane);
topo_surface!(Cylinder, Cylinder);
topo_surface!(Cone, Cone);
topo_surface!(Sphere, Sphere);
topo_surface!(Torus, Torus);
topo_surface!(NurbsSurface, Nurbs);
topo_surface!(HelicalSurface, Helical);

macro_rules! topo_curve {
    ($ty:ty, $variant:ident) => {
        impl TopoCurve for $ty {
            fn point_at(&self, parameter: f64) -> Point3 {
                GeomCurve::eval(self, parameter)
            }

            fn parameter_range(&self) -> (f64, f64) {
                GeomCurve::domain(self)
            }

            fn geom(&self) -> Option<CurveGeom> {
                Some(CurveGeom::$variant(self.clone()))
            }

            fn write_snapshot(&self, out: &mut Vec<u8>) -> Option<()> {
                out.push(crate::snapshot::HANDLE_GEOM);
                crate::snapshot::Snapshot::write(&CurveGeom::$variant(self.clone()), out)
            }
        }
    };
}

topo_curve!(Line, Line);
topo_curve!(Circle, Circle);
topo_curve!(ArcCurve, Arc);
topo_curve!(Ellipse, Ellipse);
topo_curve!(BezierCurve, Bezier);
topo_curve!(BSplineCurve, BSpline);
topo_curve!(Helix, Helix);

/// Wrap typed surface geometry in a topology handle.
pub fn surface_handle(geom: SurfaceGeom) -> SurfaceHandle {
    match geom {
        SurfaceGeom::Plane(s) => Arc::new(s),
        SurfaceGeom::Cylinder(s) => Arc::new(s),
        SurfaceGeom::Cone(s) => Arc::new(s),
        SurfaceGeom::Sphere(s) => Arc::new(s),
        SurfaceGeom::Torus(s) => Arc::new(s),
        SurfaceGeom::Nurbs(s) => Arc::new(s),
        SurfaceGeom::Helical(s) => Arc::new(s),
    }
}

/// Wrap typed curve geometry in a topology handle.
pub fn curve_handle(geom: CurveGeom) -> CurveHandle {
    match geom {
        CurveGeom::Segment { start, end } => Arc::new(crate::topology::LineCurve::new(start, end)),
        CurveGeom::Line(c) => Arc::new(c),
        CurveGeom::Circle(c) => Arc::new(c),
        CurveGeom::Arc(c) => Arc::new(c),
        CurveGeom::Ellipse(c) => Arc::new(c),
        CurveGeom::Bezier(c) => Arc::new(c),
        CurveGeom::BSpline(c) => Arc::new(c),
        CurveGeom::Helix(c) => Arc::new(c),
    }
}

/// Typed surface of `face` in the face's local frame (before its placement).
/// `None` for faces without a surface or with a non-kernel surface type.
pub fn face_surface_geom(topology: &Topology, face: Shape) -> Option<SurfaceGeom> {
    topology.face_surface(face)?.geom()
}

/// Typed curve of `edge` in the edge's local frame (before its placement).
pub fn edge_curve_geom(topology: &Topology, edge: Shape) -> Option<CurveGeom> {
    topology.edge_curve(edge)?.geom()
}
