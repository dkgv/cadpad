//! Quick STL thumbnails: a CPU z-buffer render with flat shading from a fixed
//! isometric camera. It never builds topology or keeps the mesh, so it is cheap
//! enough for picker rows. Every triangle is drawn: leaving some out would open
//! holes in the surface.
use crate::{Result, portable};

/// Largest thumbnail edge the renderer accepts, in output pixels.
pub const MAX_THUMBNAIL_SIZE: u32 = 256;
const SUPERSAMPLE: usize = 3;
/// Largest edge of a posed (placement) preview, which is shown large.
pub const MAX_POSED_SIZE: u32 = 512;
/// Room kept around the highlighted part of a posed preview, as a share of
/// its largest extent on each side.
const FOCUS_MARGIN: f64 = 0.6;

/// Rendered thumbnail as `size × size` pairs of (shade, alpha) bytes. Shade 255 is
/// a face turned straight at the light; alpha 0 is background.
#[derive(Clone, Debug, PartialEq)]
pub struct Thumbnail {
    pub size: u32,
    pub pixels: Vec<u8>,
}

type V3 = [f64; 3];
fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: V3, b: V3) -> V3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn normalize(a: V3) -> V3 {
    let length = dot(a, a).sqrt();
    if length > 0.0 {
        [a[0] / length, a[1] / length, a[2] / length]
    } else {
        a
    }
}

/// Z-up isometric camera: `eye` points toward the viewer.
struct Camera {
    right: V3,
    up: V3,
    eye: V3,
    light: V3,
}
impl Camera {
    fn iso() -> Self {
        let eye = normalize([1.0, -1.0, 0.9]);
        let right = normalize(cross([0.0, 0.0, 1.0], eye));
        let up = cross(eye, right);
        // Key light slightly above and left of the viewer so adjacent faces differ.
        let light = normalize([
            eye[0] - right[0] * 0.45 + up[0] * 0.6,
            eye[1] - right[1] * 0.45 + up[1] * 0.6,
            eye[2] - right[2] * 0.45 + up[2] * 0.6,
        ]);
        Self {
            right,
            up,
            eye,
            light,
        }
    }
    fn project(&self, point: V3) -> V3 {
        [
            dot(point, self.right),
            dot(point, self.up),
            dot(point, self.eye),
        ]
    }
}

fn include(min: &mut V3, max: &mut V3, triangle: &[V3; 3]) {
    for point in triangle {
        for axis in 0..3 {
            min[axis] = min[axis].min(point[axis]);
            max[axis] = max[axis].max(point[axis]);
        }
    }
}

/// Triangle records of a binary STL, or `None` for any other content.
fn binary_stl_records(bytes: &[u8]) -> Option<&[u8]> {
    let count = u32::from_le_bytes(bytes.get(80..84)?.try_into().ok()?) as usize;
    let needed = 84usize.checked_add(count.checked_mul(50)?)?;
    if count == 0 || needed > bytes.len() || (bytes.starts_with(b"solid") && needed != bytes.len())
    {
        return None;
    }
    Some(&bytes[84..needed])
}

fn record_triangle(record: &[u8]) -> [V3; 3] {
    let value = |at: usize| f64::from(f32::from_le_bytes(record[at..at + 4].try_into().unwrap()));
    [12, 24, 36].map(|at| [value(at), value(at + 4), value(at + 8)])
}

/// Dropping the awaiting request closes the receiver, including while a blocking
/// rasterizer is running on another thread.
pub(crate) async fn background<T: Send + 'static>(
    render: impl FnOnce(&dyn Fn() -> Result<()>) -> Result<T> + Send + 'static,
) -> Result<T> {
    let (sender, receiver) = tokio::sync::oneshot::channel::<()>();
    let result = tokio::task::spawn_blocking(move || {
        let check = || {
            if sender.is_closed() {
                Err(crate::Error::domain("CANCELLED", "Thumbnail dismissed"))
            } else {
                Ok(())
            }
        };
        check()?;
        render(&check)
    })
    .await
    .map_err(|_| crate::Error::domain("IO_ERROR", "Could not render thumbnail"))?;
    drop(receiver);
    result
}

/// Render `bytes` (binary or ASCII STL) to a square shaded thumbnail.
pub fn render_stl_thumbnail(bytes: &[u8], size: u32) -> Result<Thumbnail> {
    render_stl_checked(bytes, size, &|| Ok(()))
}

pub(crate) fn render_stl_checked(
    bytes: &[u8],
    size: u32,
    check: &dyn Fn() -> Result<()>,
) -> Result<Thumbnail> {
    if let Some(records) = binary_stl_records(bytes) {
        let triangles = || records.chunks_exact(50).map(record_triangle);
        let mut min = [f64::INFINITY; 3];
        let mut max = [f64::NEG_INFINITY; 3];
        let mut finite = true;
        for triangle in triangles() {
            finite &= triangle.iter().flatten().all(|value| value.is_finite());
            include(&mut min, &mut max, &triangle);
        }
        if finite {
            return render_triangles(min, max, size, check, |emit| {
                triangles().try_for_each(&mut *emit)
            });
        }
    }
    let summary = portable::visit_stl(bytes, |_| check())?;
    render_triangles(summary.min, summary.max, size, check, |emit| {
        let mut world = [[0.0; 3]; 3];
        let mut filled = 0;
        portable::visit_stl(bytes, |point| {
            check()?;
            world[filled] = point;
            filled += 1;
            if filled == 3 {
                filled = 0;
                emit(world)?;
            }
            Ok(())
        })
        .map(|_| ())
    })
}

/// Render one or more indexed triangle meshes (`(vertices_f32_le, triangles_u32_le)`)
/// to a square shaded thumbnail.
pub fn render_indexed_mesh_thumbnail(meshes: &[(&[u8], &[u8])], size: u32) -> Result<Thumbnail> {
    render_indexed_checked(meshes, size, &|| Ok(()))
}

pub(crate) fn render_indexed_checked(
    meshes: &[(&[u8], &[u8])],
    size: u32,
    check: &dyn Fn() -> Result<()>,
) -> Result<Thumbnail> {
    let vertex = |bytes: &[u8], index: usize| -> Option<V3> {
        let off = index.checked_mul(12)?;
        let slice = bytes.get(off..off + 12)?;
        Some([
            f64::from(f32::from_le_bytes(slice[0..4].try_into().ok()?)),
            f64::from(f32::from_le_bytes(slice[4..8].try_into().ok()?)),
            f64::from(f32::from_le_bytes(slice[8..12].try_into().ok()?)),
        ])
    };
    let triangles = || {
        meshes.iter().flat_map(|&(verts, tris)| {
            tris.chunks_exact(12).filter_map(move |chunk| {
                let corner = |at: usize| {
                    let index = u32::from_le_bytes(chunk[at..at + 4].try_into().unwrap());
                    vertex(verts, index as usize)
                };
                Some([corner(0)?, corner(4)?, corner(8)?])
            })
        })
    };
    let mut min = [f64::INFINITY; 3];
    let mut max = [f64::NEG_INFINITY; 3];
    let mut empty = true;
    for triangle in triangles() {
        include(&mut min, &mut max, &triangle);
        empty = false;
    }
    if empty {
        return Err(crate::Error::domain(
            "INVALID_GEOMETRY",
            "Mesh has no triangles",
        ));
    }
    render_triangles(min, max, size, check, |emit| {
        triangles().try_for_each(&mut *emit)
    })
}

fn render_triangles(
    min: V3,
    max: V3,
    size: u32,
    check: &dyn Fn() -> Result<()>,
    visit: impl FnOnce(&mut dyn FnMut([V3; 3]) -> Result<()>) -> Result<()>,
) -> Result<Thumbnail> {
    let size = size.clamp(8, MAX_THUMBNAIL_SIZE);
    let camera = Camera::iso();

    // Fit the projected bounding box, so the part fills the frame from this angle.
    let mut low = [f64::INFINITY; 2];
    let mut high = [f64::NEG_INFINITY; 2];
    for corner in 0..8 {
        let point = [
            if corner & 1 == 0 { min[0] } else { max[0] },
            if corner & 2 == 0 { min[1] } else { max[1] },
            if corner & 4 == 0 { min[2] } else { max[2] },
        ];
        let projected = camera.project(point);
        for axis in 0..2 {
            low[axis] = low[axis].min(projected[axis]);
            high[axis] = high[axis].max(projected[axis]);
        }
    }
    let span = (high[0] - low[0]).max(high[1] - low[1]);
    let render = size as usize * SUPERSAMPLE;
    let margin = render as f64 * 0.06;
    let scale = if span > 0.0 {
        (render as f64 - margin * 2.0) / span
    } else {
        1.0
    };
    let center = [(low[0] + high[0]) / 2.0, (low[1] + high[1]) / 2.0];
    let half = render as f64 / 2.0;
    let to_screen = |point: V3| -> V3 {
        let projected = camera.project(point);
        [
            half + (projected[0] - center[0]) * scale,
            half - (projected[1] - center[1]) * scale,
            projected[2],
        ]
    };

    let mut depth = vec![f64::NEG_INFINITY; render * render];
    let mut shade = vec![0u8; render * render];
    let mut emit = |world: [V3; 3]| -> Result<()> {
        check()?;
        let triangle = [
            to_screen(world[0]),
            to_screen(world[1]),
            to_screen(world[2]),
        ];
        let normal = normalize(cross(sub(world[1], world[0]), sub(world[2], world[0])));
        // STL winding is unreliable, so light both sides of every face.
        let lit = dot(normal, camera.light).abs();
        let value = (70.0 + 185.0 * lit).round().clamp(1.0, 255.0) as u8;
        rasterize(&triangle, value, render, &mut depth, &mut shade);
        Ok(())
    };
    visit(&mut emit)?;

    // Box-filter the supersampled image down to the requested size.
    let size = size as usize;
    let samples = (SUPERSAMPLE * SUPERSAMPLE) as u32;
    let mut pixels = vec![0u8; size * size * 2];
    for y in 0..size {
        for x in 0..size {
            let (mut sum, mut covered) = (0u32, 0u32);
            for dy in 0..SUPERSAMPLE {
                for dx in 0..SUPERSAMPLE {
                    let value = shade[(y * SUPERSAMPLE + dy) * render + x * SUPERSAMPLE + dx];
                    if value > 0 {
                        sum += value as u32;
                        covered += 1;
                    }
                }
            }
            if covered > 0 {
                let at = (y * size + x) * 2;
                pixels[at] = (sum / covered) as u8;
                pixels[at + 1] = (covered * 255 / samples) as u8;
            }
        }
    }
    Ok(Thumbnail {
        size: size as u32,
        pixels,
    })
}

fn rasterize(triangle: &[V3; 3], value: u8, size: usize, depth: &mut [f64], shade: &mut [u8]) {
    let [a, b, c] = *triangle;
    let area = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
    if area.abs() < 1e-12 {
        return;
    }
    let limit = size as f64 - 1.0;
    let x0 = a[0].min(b[0]).min(c[0]).floor().max(0.0);
    let x1 = a[0].max(b[0]).max(c[0]).ceil().min(limit);
    let y0 = a[1].min(b[1]).min(c[1]).floor().max(0.0);
    let y1 = a[1].max(b[1]).max(c[1]).ceil().min(limit);
    if x0 > x1 || y0 > y1 {
        return;
    }
    for y in y0 as usize..=y1 as usize {
        let py = y as f64 + 0.5;
        for x in x0 as usize..=x1 as usize {
            let px = x as f64 + 0.5;
            let w0 = ((b[0] - px) * (c[1] - py) - (b[1] - py) * (c[0] - px)) / area;
            let w1 = ((c[0] - px) * (a[1] - py) - (c[1] - py) * (a[0] - px)) / area;
            let w2 = 1.0 - w0 - w1;
            if w0 < 0.0 || w1 < 0.0 || w2 < 0.0 {
                continue;
            }
            let z = w0 * a[2] + w1 * b[2] + w2 * c[2];
            let at = y * size + x;
            if z > depth[at] {
                depth[at] = z;
                shade[at] = value;
            }
        }
    }
}

/// One STL at a pose, for a picture of several parts placed together.
pub struct PosedStl<'a> {
    pub bytes: &'a [u8],
    /// Unit quaternion `[x, y, z, w]`.
    pub rotation: [f64; 4],
    /// Millimetres; applied after the rotation.
    pub translation: [f64; 3],
    /// Drawn in the accent tint (the part being placed).
    pub highlighted: bool,
}

/// `size × size` triples of (shade, alpha, highlight): like [`Thumbnail`] with
/// a third byte, the share of the pixel's covered samples that belong to a
/// highlighted part.
#[derive(Clone, Debug, PartialEq)]
pub struct PosedThumbnail {
    pub size: u32,
    pub pixels: Vec<u8>,
}

fn rotate(q: [f64; 4], v: V3) -> V3 {
    // v' = v + 2w(u x v) + 2 u x (u x v), u = (x, y, z)
    let u = [q[0], q[1], q[2]];
    let t = cross(u, v);
    let t = [2.0 * t[0], 2.0 * t[1], 2.0 * t[2]];
    let ut = cross(u, t);
    [
        v[0] + q[3] * t[0] + ut[0],
        v[1] + q[3] * t[1] + ut[1],
        v[2] + q[3] * t[2] + ut[2],
    ]
}

/// Render STL files at their poses with the fixed isometric camera. Parts
/// share one depth buffer, so they hide each other correctly.
pub fn render_posed_stl_thumbnail(parts: &[PosedStl], size: u32) -> Result<PosedThumbnail> {
    render_posed_checked(parts, size, &|| Ok(()))
}

pub(crate) fn render_posed_checked(
    parts: &[PosedStl],
    size: u32,
    check: &dyn Fn() -> Result<()>,
) -> Result<PosedThumbnail> {
    let posed = |part: &PosedStl, point: V3| -> V3 {
        let moved = rotate(part.rotation, point);
        [
            moved[0] + part.translation[0],
            moved[1] + part.translation[1],
            moved[2] + part.translation[2],
        ]
    };
    // Visit each posed triangle of a part.
    let each = |part: &PosedStl, visit: &mut dyn FnMut([V3; 3]) -> Result<()>| -> Result<()> {
        let mut world = [[0.0; 3]; 3];
        let mut filled = 0;
        portable::visit_stl(part.bytes, |point| {
            check()?;
            world[filled] = posed(part, point);
            filled += 1;
            if filled == 3 {
                filled = 0;
                visit(world)?;
            }
            Ok(())
        })
        .map(|_| ())
    };
    // The view is framed on the highlighted part with room around it, so a
    // small part placed on a large assembly is not lost in it.
    let mut focus: Option<(V3, V3)> = None;
    if parts.iter().any(|p| p.highlighted) && parts.iter().any(|p| !p.highlighted) {
        let mut lo = [f64::INFINITY; 3];
        let mut hi = [f64::NEG_INFINITY; 3];
        for part in parts.iter().filter(|p| p.highlighted) {
            each(part, &mut |t| {
                for p in t {
                    for axis in 0..3 {
                        lo[axis] = lo[axis].min(p[axis]);
                        hi[axis] = hi[axis].max(p[axis]);
                    }
                }
                Ok(())
            })?;
        }
        if lo[0].is_finite() {
            let reach = (0..3).map(|a| hi[a] - lo[a]).fold(0.0, f64::max) * FOCUS_MARGIN;
            focus = Some((
                [lo[0] - reach, lo[1] - reach, lo[2] - reach],
                [hi[0] + reach, hi[1] + reach, hi[2] + reach],
            ));
        }
    }
    let inside = |t: &[V3; 3]| match &focus {
        None => true,
        Some((lo, hi)) => (0..3).all(|axis| {
            let low = t.iter().map(|p| p[axis]).fold(f64::INFINITY, f64::min);
            let high = t.iter().map(|p| p[axis]).fold(f64::NEG_INFINITY, f64::max);
            high >= lo[axis] && low <= hi[axis]
        }),
    };
    let mut min = [f64::INFINITY; 3];
    let mut max = [f64::NEG_INFINITY; 3];
    let mut empty = true;
    for part in parts {
        each(part, &mut |mut triangle| {
            if !inside(&triangle) {
                return Ok(());
            }
            if let Some((lo, hi)) = &focus {
                for point in &mut triangle {
                    for axis in 0..3 {
                        point[axis] = point[axis].clamp(lo[axis], hi[axis]);
                    }
                }
            }
            include(&mut min, &mut max, &triangle);
            empty = false;
            Ok(())
        })?;
    }
    if empty {
        return Err(crate::Error::domain(
            "INVALID_GEOMETRY",
            "Mesh has no triangles",
        ));
    }
    let size = size.clamp(8, MAX_POSED_SIZE);
    let camera = Camera::iso();
    let mut low = [f64::INFINITY; 2];
    let mut high = [f64::NEG_INFINITY; 2];
    for corner in 0..8 {
        let point = [
            if corner & 1 == 0 { min[0] } else { max[0] },
            if corner & 2 == 0 { min[1] } else { max[1] },
            if corner & 4 == 0 { min[2] } else { max[2] },
        ];
        let projected = camera.project(point);
        for axis in 0..2 {
            low[axis] = low[axis].min(projected[axis]);
            high[axis] = high[axis].max(projected[axis]);
        }
    }
    let span = (high[0] - low[0]).max(high[1] - low[1]);
    let render = size as usize * SUPERSAMPLE;
    let margin = render as f64 * 0.06;
    let scale = if span > 0.0 {
        (render as f64 - margin * 2.0) / span
    } else {
        1.0
    };
    let center = [(low[0] + high[0]) / 2.0, (low[1] + high[1]) / 2.0];
    let half = render as f64 / 2.0;
    let to_screen = |point: V3| -> V3 {
        let projected = camera.project(point);
        [
            half + (projected[0] - center[0]) * scale,
            half - (projected[1] - center[1]) * scale,
            projected[2],
        ]
    };
    // One sample byte: 1..=127 a face of a plain part, 128..=255 of a
    // highlighted one (so the rasterizer's depth test decides both).
    let mut depth = vec![f64::NEG_INFINITY; render * render];
    let mut shade = vec![0u8; render * render];
    for part in parts {
        let tint = if part.highlighted { 127 } else { 0 };
        each(part, &mut |world| {
            if !inside(&world) {
                return Ok(());
            }
            let normal = normalize(cross(sub(world[1], world[0]), sub(world[2], world[0])));
            let lit = dot(normal, camera.light).abs();
            let level = (1.0 + 126.0 * lit).round().clamp(1.0, 127.0) as u8;
            rasterize(
                &world.map(to_screen),
                level + tint,
                render,
                &mut depth,
                &mut shade,
            );
            Ok(())
        })?;
    }
    let size = size as usize;
    let samples = (SUPERSAMPLE * SUPERSAMPLE) as u32;
    let mut pixels = vec![0u8; size * size * 3];
    for y in 0..size {
        for x in 0..size {
            let (mut sum, mut covered, mut marked) = (0u32, 0u32, 0u32);
            for dy in 0..SUPERSAMPLE {
                for dx in 0..SUPERSAMPLE {
                    let value = shade[(y * SUPERSAMPLE + dy) * render + x * SUPERSAMPLE + dx];
                    if value > 0 {
                        let (level, highlighted) = if value > 127 {
                            (value - 127, true)
                        } else {
                            (value, false)
                        };
                        sum += 70 + (level as u32 - 1) * 185 / 126;
                        covered += 1;
                        marked += highlighted as u32;
                    }
                }
            }
            if covered > 0 {
                let at = (y * size + x) * 3;
                pixels[at] = (sum / covered) as u8;
                pixels[at + 1] = (covered * 255 / samples) as u8;
                pixels[at + 2] = (marked * 255 / covered) as u8;
            }
        }
    }
    Ok(PosedThumbnail {
        size: size as u32,
        pixels,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn binary_stl(triangles: &[[V3; 3]]) -> Vec<u8> {
        let mut bytes = vec![0u8; 80];
        bytes.extend_from_slice(&(triangles.len() as u32).to_le_bytes());
        for triangle in triangles {
            bytes.extend_from_slice(&[0u8; 12]);
            for point in triangle {
                for value in point {
                    bytes.extend_from_slice(&(*value as f32).to_le_bytes());
                }
            }
            bytes.extend_from_slice(&[0u8; 2]);
        }
        bytes
    }

    fn cube() -> Vec<[V3; 3]> {
        let p = |x: f64, y: f64, z: f64| [x, y, z];
        let quads = [
            [p(0., 0., 0.), p(1., 0., 0.), p(1., 1., 0.), p(0., 1., 0.)],
            [p(0., 0., 1.), p(1., 0., 1.), p(1., 1., 1.), p(0., 1., 1.)],
            [p(0., 0., 0.), p(1., 0., 0.), p(1., 0., 1.), p(0., 0., 1.)],
            [p(0., 1., 0.), p(1., 1., 0.), p(1., 1., 1.), p(0., 1., 1.)],
            [p(0., 0., 0.), p(0., 1., 0.), p(0., 1., 1.), p(0., 0., 1.)],
            [p(1., 0., 0.), p(1., 1., 0.), p(1., 1., 1.), p(1., 0., 1.)],
        ];
        quads
            .iter()
            .flat_map(|[a, b, c, d]| [[*a, *b, *c], [*a, *c, *d]])
            .collect()
    }

    #[test]
    fn renders_a_centered_shaded_cube() {
        let thumb = render_stl_thumbnail(&binary_stl(&cube()), 32).unwrap();
        assert_eq!(thumb.size, 32);
        assert_eq!(thumb.pixels.len(), 32 * 32 * 2);
        let alpha = |x: usize, y: usize| thumb.pixels[(y * 32 + x) * 2 + 1];
        assert_eq!(alpha(16, 16), 255, "center is covered");
        assert_eq!(alpha(0, 0), 0, "corner is background");
        // Three visible faces get three distinct shades.
        let mut shades: Vec<u8> = thumb
            .pixels
            .chunks(2)
            .filter(|pixel| pixel[1] == 255)
            .map(|pixel| pixel[0])
            .collect();
        shades.sort_unstable();
        shades.dedup();
        assert!(shades.len() >= 3, "{shades:?}");
    }

    /// A flat square of `steps` × `steps` × 2 triangles.
    fn dense_square(steps: usize) -> Vec<[V3; 3]> {
        let at = |x: usize, y: usize| [x as f64, y as f64, 0.0];
        (0..steps * steps)
            .flat_map(|cell| {
                let (x, y) = (cell % steps, cell / steps);
                let (a, b) = (at(x, y), at(x + 1, y));
                let (c, d) = (at(x + 1, y + 1), at(x, y + 1));
                [[a, b, c], [a, c, d]]
            })
            .collect()
    }

    #[test]
    fn dense_meshes_are_drawn_without_holes() {
        let coarse = render_stl_thumbnail(&binary_stl(&dense_square(1)), 64).unwrap();
        let covered = |pixels: &[u8]| pixels.chunks(2).filter(|p| p[1] == 255).count();
        let expected = covered(&coarse.pixels);

        let square = dense_square(200);
        let stl = render_stl_thumbnail(&binary_stl(&square), 64).unwrap();
        assert_eq!(covered(&stl.pixels), expected);

        let vertices: Vec<u8> = square
            .iter()
            .flatten()
            .flatten()
            .flat_map(|value| (*value as f32).to_le_bytes())
            .collect();
        let indices: Vec<u8> = (0..square.len() as u32 * 3)
            .flat_map(u32::to_le_bytes)
            .collect();
        let indexed = render_indexed_mesh_thumbnail(&[(&vertices, &indices)], 64).unwrap();
        assert_eq!(covered(&indexed.pixels), expected);

        let posed = |triangles: &[[V3; 3]]| {
            let bytes = binary_stl(triangles);
            let part = PosedStl {
                bytes: &bytes,
                rotation: [0.0, 0.0, 0.0, 1.0],
                translation: [0.0; 3],
                highlighted: false,
            };
            let picture = render_posed_stl_thumbnail(&[part], 64).unwrap();
            picture.pixels.chunks(3).filter(|p| p[1] == 255).count()
        };
        assert_eq!(posed(&square), posed(&dense_square(1)));
    }

    #[test]
    fn rejects_invalid_meshes_and_clamps_size() {
        assert!(render_stl_thumbnail(b"not a mesh", 32).is_err());
        let thumb = render_stl_thumbnail(&binary_stl(&cube()), 10_000).unwrap();
        assert_eq!(thumb.size, MAX_THUMBNAIL_SIZE);
    }
}

#[cfg(test)]
mod posed_tests {
    use super::*;

    fn cube_stl(side: f64) -> Vec<u8> {
        let c = [
            [0.0, 0.0, 0.0],
            [side, 0.0, 0.0],
            [side, side, 0.0],
            [0.0, side, 0.0],
            [0.0, 0.0, side],
            [side, 0.0, side],
            [side, side, side],
            [0.0, side, side],
        ];
        let quads = [
            [0, 3, 2, 1],
            [4, 5, 6, 7],
            [0, 1, 5, 4],
            [2, 3, 7, 6],
            [1, 2, 6, 5],
            [3, 0, 4, 7],
        ];
        let mut tris = Vec::new();
        for q in quads {
            tris.push([c[q[0]], c[q[1]], c[q[2]]]);
            tris.push([c[q[0]], c[q[2]], c[q[3]]]);
        }
        let mut bytes = vec![0u8; 80];
        bytes.extend((tris.len() as u32).to_le_bytes());
        for t in tris {
            bytes.extend([0u8; 12]);
            for p in t {
                for v in p {
                    bytes.extend((v as f32).to_le_bytes());
                }
            }
            bytes.extend([0u8; 2]);
        }
        bytes
    }

    #[test]
    fn rotation_and_translation_move_the_part() {
        let r = std::f64::consts::FRAC_1_SQRT_2;
        let q = [0.0, 0.0, r, r]; // 90 degrees about z
        let p = rotate(q, [1.0, 0.0, 0.0]);
        assert!((p[0]).abs() < 1e-12 && (p[1] - 1.0).abs() < 1e-12 && p[2].abs() < 1e-12);
    }

    #[test]
    fn marks_the_highlighted_part_and_leaves_the_other_plain() {
        let big = cube_stl(10.0);
        let small = cube_stl(4.0);
        let picture = render_posed_stl_thumbnail(
            &[
                PosedStl {
                    bytes: &big,
                    rotation: [0.0, 0.0, 0.0, 1.0],
                    translation: [0.0; 3],
                    highlighted: false,
                },
                PosedStl {
                    bytes: &small,
                    rotation: [0.0, 0.0, 0.0, 1.0],
                    translation: [12.0, 0.0, 0.0],
                    highlighted: true,
                },
            ],
            48,
        )
        .unwrap();
        assert_eq!(picture.pixels.len(), 48 * 48 * 3);
        let marked = picture
            .pixels
            .chunks(3)
            .filter(|p| p[1] > 200 && p[2] > 200)
            .count();
        let plain = picture
            .pixels
            .chunks(3)
            .filter(|p| p[1] > 200 && p[2] < 50)
            .count();
        assert!(marked > 20, "highlighted pixels: {marked}");
        assert!(plain > 20, "plain pixels: {plain}");
    }
}
