//! Exact binary snapshots of kernel geometry, for reusing a finished solid in
//! a later process.
//!
//! Unlike [`crate::save_format`] this is not an interchange format. It stores
//! every value bit for bit, keeps record ids, and is only valid for the build
//! of the kernel that wrote it. Anything without an exact form (such as a
//! curve given as a function) makes writing return `None`.

use crate::geom::{CurveGeom, SurfaceGeom, curve_handle, surface_handle};
use crate::topology::{CurveHandle, LineCurve, PlanarSurface, SurfaceHandle};
use std::sync::Arc;

/// Input of a snapshot being read. Reads past the end return `None`.
pub struct Reader<'a> {
    bytes: &'a [u8],
}

impl<'a> Reader<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Self { bytes }
    }

    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    pub fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let (head, tail) = self.bytes.split_at_checked(count)?;
        self.bytes = tail;
        Some(head)
    }
}

/// A value with an exact binary form.
pub trait Snapshot: Sized {
    fn write(&self, out: &mut Vec<u8>) -> Option<()>;
    fn read(input: &mut Reader<'_>) -> Option<Self>;
}

/// Implements [`Snapshot`] for a struct by listing all of its fields.
#[macro_export]
macro_rules! snapshot_struct {
    ($ty:ty { $($field:ident),+ $(,)? }) => {
        impl $crate::snapshot::Snapshot for $ty {
            fn write(&self, out: &mut Vec<u8>) -> Option<()> {
                // Destructuring makes a forgotten field a compile error.
                let Self { $($field),+ } = self;
                $($crate::snapshot::Snapshot::write($field, out)?;)+
                Some(())
            }
            fn read(input: &mut $crate::snapshot::Reader<'_>) -> Option<Self> {
                Some(Self { $($field: $crate::snapshot::Snapshot::read(input)?),+ })
            }
        }
    };
}

macro_rules! snapshot_number {
    ($($ty:ty),+) => {$(
        impl Snapshot for $ty {
            fn write(&self, out: &mut Vec<u8>) -> Option<()> {
                out.extend_from_slice(&self.to_le_bytes());
                Some(())
            }
            fn read(input: &mut Reader<'_>) -> Option<Self> {
                let bytes = input.take(size_of::<Self>())?;
                Some(Self::from_le_bytes(bytes.try_into().ok()?))
            }
        }
    )+};
}
snapshot_number!(u8, u32, u64, f64);

impl Snapshot for usize {
    fn write(&self, out: &mut Vec<u8>) -> Option<()> {
        u64::try_from(*self).ok()?.write(out)
    }
    fn read(input: &mut Reader<'_>) -> Option<Self> {
        u64::read(input)?.try_into().ok()
    }
}

impl Snapshot for bool {
    fn write(&self, out: &mut Vec<u8>) -> Option<()> {
        u8::from(*self).write(out)
    }
    fn read(input: &mut Reader<'_>) -> Option<Self> {
        match u8::read(input)? {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }
}

impl Snapshot for String {
    fn write(&self, out: &mut Vec<u8>) -> Option<()> {
        self.len().write(out)?;
        out.extend_from_slice(self.as_bytes());
        Some(())
    }
    fn read(input: &mut Reader<'_>) -> Option<Self> {
        let length = usize::read(input)?;
        String::from_utf8(input.take(length)?.to_vec()).ok()
    }
}

impl<T: Snapshot> Snapshot for Option<T> {
    fn write(&self, out: &mut Vec<u8>) -> Option<()> {
        self.is_some().write(out)?;
        match self {
            Some(value) => value.write(out),
            None => Some(()),
        }
    }
    fn read(input: &mut Reader<'_>) -> Option<Self> {
        Some(if bool::read(input)? {
            Some(T::read(input)?)
        } else {
            None
        })
    }
}

impl<T: Snapshot> Snapshot for Vec<T> {
    fn write(&self, out: &mut Vec<u8>) -> Option<()> {
        self.len().write(out)?;
        self.iter().try_for_each(|item| item.write(out))
    }
    fn read(input: &mut Reader<'_>) -> Option<Self> {
        let length = usize::read(input)?;
        // A damaged length must not reserve memory the input cannot fill.
        let mut items = Vec::with_capacity(length.min(input.bytes.len() / size_of::<T>().max(1)));
        for _ in 0..length {
            items.push(T::read(input)?);
        }
        Some(items)
    }
}

impl<T: Snapshot, const N: usize> Snapshot for [T; N] {
    fn write(&self, out: &mut Vec<u8>) -> Option<()> {
        self.iter().try_for_each(|item| item.write(out))
    }
    fn read(input: &mut Reader<'_>) -> Option<Self> {
        let mut items = Vec::with_capacity(N);
        for _ in 0..N {
            items.push(T::read(input)?);
        }
        items.try_into().ok()
    }
}

impl<A: Snapshot, B: Snapshot> Snapshot for (A, B) {
    fn write(&self, out: &mut Vec<u8>) -> Option<()> {
        self.0.write(out)?;
        self.1.write(out)
    }
    fn read(input: &mut Reader<'_>) -> Option<Self> {
        Some((A::read(input)?, B::read(input)?))
    }
}

impl Snapshot for CurveGeom {
    fn write(&self, out: &mut Vec<u8>) -> Option<()> {
        match self {
            Self::Segment { start, end } => {
                out.push(0);
                start.write(out)?;
                end.write(out)
            }
            Self::Line(curve) => (out.push(1), curve.write(out)).1,
            Self::Circle(curve) => (out.push(2), curve.write(out)).1,
            Self::Arc(curve) => (out.push(3), curve.write(out)).1,
            Self::Ellipse(curve) => (out.push(4), curve.write(out)).1,
            Self::Bezier(curve) => (out.push(5), curve.write(out)).1,
            Self::BSpline(curve) => (out.push(6), curve.write(out)).1,
            Self::Helix(curve) => (out.push(7), curve.write(out)).1,
        }
    }
    fn read(input: &mut Reader<'_>) -> Option<Self> {
        Some(match u8::read(input)? {
            0 => Self::Segment {
                start: Snapshot::read(input)?,
                end: Snapshot::read(input)?,
            },
            1 => Self::Line(Snapshot::read(input)?),
            2 => Self::Circle(Snapshot::read(input)?),
            3 => Self::Arc(Snapshot::read(input)?),
            4 => Self::Ellipse(Snapshot::read(input)?),
            5 => Self::Bezier(Snapshot::read(input)?),
            6 => Self::BSpline(Snapshot::read(input)?),
            7 => Self::Helix(Snapshot::read(input)?),
            _ => return None,
        })
    }
}

impl Snapshot for SurfaceGeom {
    fn write(&self, out: &mut Vec<u8>) -> Option<()> {
        match self {
            Self::Plane(surface) => (out.push(0), surface.write(out)).1,
            Self::Cylinder(surface) => (out.push(1), surface.write(out)).1,
            Self::Cone(surface) => (out.push(2), surface.write(out)).1,
            Self::Sphere(surface) => (out.push(3), surface.write(out)).1,
            Self::Torus(surface) => (out.push(4), surface.write(out)).1,
            Self::Nurbs(surface) => (out.push(5), surface.write(out)).1,
            Self::Helical(surface) => (out.push(6), surface.write(out)).1,
        }
    }
    fn read(input: &mut Reader<'_>) -> Option<Self> {
        Some(match u8::read(input)? {
            0 => Self::Plane(Snapshot::read(input)?),
            1 => Self::Cylinder(Snapshot::read(input)?),
            2 => Self::Cone(Snapshot::read(input)?),
            3 => Self::Sphere(Snapshot::read(input)?),
            4 => Self::Torus(Snapshot::read(input)?),
            5 => Self::Nurbs(Snapshot::read(input)?),
            6 => Self::Helical(Snapshot::read(input)?),
            _ => return None,
        })
    }
}

/// Tags of the concrete type behind a curve or surface handle.
pub(crate) const HANDLE_GEOM: u8 = 0;
pub(crate) const HANDLE_PLAIN: u8 = 1;
pub(crate) const HANDLE_WRAPPED: u8 = 2;

impl Snapshot for CurveHandle {
    fn write(&self, out: &mut Vec<u8>) -> Option<()> {
        self.write_snapshot(out)
    }
    fn read(input: &mut Reader<'_>) -> Option<Self> {
        Some(match u8::read(input)? {
            HANDLE_GEOM => curve_handle(CurveGeom::read(input)?),
            HANDLE_PLAIN => Arc::new(LineCurve::read(input)?),
            HANDLE_WRAPPED => Arc::new(crate::stitching::SnappedCurve::read(input)?),
            _ => return None,
        })
    }
}

impl Snapshot for SurfaceHandle {
    fn write(&self, out: &mut Vec<u8>) -> Option<()> {
        self.write_snapshot(out)
    }
    fn read(input: &mut Reader<'_>) -> Option<Self> {
        Some(match u8::read(input)? {
            HANDLE_GEOM => surface_handle(SurfaceGeom::read(input)?),
            HANDLE_PLAIN => Arc::new(PlanarSurface::read(input)?),
            HANDLE_WRAPPED => Arc::new(crate::stitching::FlippedSurface::read(input)?),
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::{Direction3, Point3, Vector3};
    use crate::surfaces::Cylinder;
    use crate::topology::curve_from_fn;

    fn bytes<T: Snapshot>(value: &T) -> Vec<u8> {
        let mut out = Vec::new();
        value.write(&mut out).unwrap();
        out
    }

    #[test]
    fn wrapped_handles_keep_their_exact_values() {
        let inner: CurveHandle = Arc::new(LineCurve::new(
            Point3::new(0.1, 0.2, 0.3),
            Point3::new(7.0, 1.0 / 3.0, -2.0),
        ));
        let curve: CurveHandle = Arc::new(crate::stitching::SnappedCurve {
            inner,
            range: (0.25, 0.75),
            start_offset: Vector3::new(1.0e-9, 0.0, 0.0),
            end_offset: Vector3::new(0.0, -3.0e-9, 0.0),
        });
        let stored = bytes(&curve);
        let read = CurveHandle::read(&mut Reader::new(&stored)).unwrap();
        assert_eq!(bytes(&read), stored);
        for step in 0..=8 {
            let t = 0.25 + f64::from(step) / 16.0;
            assert_eq!(read.point_at(t), curve.point_at(t));
        }

        let surface: SurfaceHandle = Arc::new(crate::stitching::FlippedSurface {
            inner: Arc::new(Cylinder::new(Point3::ORIGIN, Direction3::Z, 2.5).unwrap()),
        });
        let read = SurfaceHandle::read(&mut Reader::new(&bytes(&surface))).unwrap();
        assert_eq!(read.point_at(0.4, 1.7), surface.point_at(0.4, 1.7));
        assert_eq!(read.normal_at(0.4, 1.7), surface.normal_at(0.4, 1.7));
        assert!(read.geom().is_none());
    }

    #[test]
    fn values_without_an_exact_form_and_damaged_input_are_refused() {
        let curve = curve_from_fn(|t| Point3::new(t, t * t, 0.0));
        assert!(curve.write(&mut Vec::new()).is_none());
        let stored = bytes(&vec![1.0_f64, 2.0]);
        for length in 0..stored.len() {
            assert!(Vec::<f64>::read(&mut Reader::new(&stored[..length])).is_none());
        }
        assert!(Vec::<f64>::read(&mut Reader::new(&[0xff; 8])).is_none());
    }
}
