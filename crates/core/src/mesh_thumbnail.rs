//! Quick STL thumbnails: a CPU z-buffer render with flat shading from a fixed
//! isometric camera. It never builds topology or keeps the mesh, so it is cheap
//! enough for picker rows.
use crate::{Result, portable};

/// Largest thumbnail edge the renderer accepts, in output pixels.
pub const MAX_THUMBNAIL_SIZE: u32 = 256;
const SUPERSAMPLE: usize = 3;
const MAX_THUMBNAIL_TRIANGLES: usize = 6_000;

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

fn binary_stl_sample(bytes: &[u8]) -> Option<(V3, V3, Vec<[V3; 3]>)> {
    if bytes.len() < 84 {
        return None;
    }
    let count = u32::from_le_bytes(bytes[80..84].try_into().ok()?) as usize;
    let needed = 84usize.checked_add(count.checked_mul(50)?)?;
    if count == 0 || needed > bytes.len() || (bytes.starts_with(b"solid") && needed != bytes.len()) {
        return None;
    }
    let stride = (count / MAX_THUMBNAIL_TRIANGLES).max(1);
    let f32_at = |off: usize| -> f64 {
        f64::from(f32::from_le_bytes(bytes[off..off + 4].try_into().unwrap()))
    };
    let mut min = [f64::INFINITY; 3];
    let mut max = [f64::NEG_INFINITY; 3];
    let mut sampled = Vec::with_capacity(count.min(MAX_THUMBNAIL_TRIANGLES));
    for i in (0..count).step_by(stride) {
        let base = 84 + i * 50 + 12;
        let tri = [
            [f32_at(base), f32_at(base + 4), f32_at(base + 8)],
            [f32_at(base + 12), f32_at(base + 16), f32_at(base + 20)],
            [f32_at(base + 24), f32_at(base + 28), f32_at(base + 32)],
        ];
        for p in tri {
            if !p[0].is_finite() || !p[1].is_finite() || !p[2].is_finite() {
                return None;
            }
            for axis in 0..3 {
                min[axis] = min[axis].min(p[axis]);
                max[axis] = max[axis].max(p[axis]);
            }
        }
        sampled.push(tri);
    }
    Some((min, max, sampled))
}

/// Dropping the awaiting request closes the receiver, including while a blocking
/// rasterizer is running on another thread.
pub(crate) async fn background(
    render: impl FnOnce(&dyn Fn() -> Result<()>) -> Result<Thumbnail> + Send + 'static,
) -> Result<Thumbnail> {
    let (sender, receiver) = tokio::sync::oneshot::channel::<()>();
    let result = tokio::task::spawn_blocking(move || {
        let check = || if sender.is_closed() {
            Err(crate::Error::domain("CANCELLED", "Thumbnail dismissed"))
        } else { Ok(()) };
        check()?;
        render(&check)
    }).await.map_err(|_| crate::Error::domain("IO_ERROR", "Could not render thumbnail"))?;
    drop(receiver);
    result
}

/// Render `bytes` (binary or ASCII STL) to a square shaded thumbnail.
pub fn render_stl_thumbnail(bytes: &[u8], size: u32) -> Result<Thumbnail> {
    render_stl_checked(bytes, size, &|| Ok(()))
}

pub(crate) fn render_stl_checked(bytes: &[u8], size: u32, check: &dyn Fn() -> Result<()>) -> Result<Thumbnail> {
    if let Some((min, max, sampled)) = binary_stl_sample(bytes) {
        return render_triangles(min, max, size, check, |emit| {
            for tri in sampled {
                emit(tri)?;
            }
            Ok(())
        });
    }
    let summary = portable::visit_stl(bytes, |_| check())?;
    let stride = (summary.triangles as usize / MAX_THUMBNAIL_TRIANGLES).max(1);
    render_triangles(summary.min, summary.max, size, check, |emit| {
        let mut world = [[0.0; 3]; 3];
        let mut filled = 0;
        let mut tri_index = 0usize;
        portable::visit_stl(bytes, |point| {
            check()?;
            world[filled] = point;
            filled += 1;
            if filled == 3 {
                filled = 0;
                if tri_index.is_multiple_of(stride) {
                    emit(world)?;
                }
                tri_index += 1;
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

pub(crate) fn render_indexed_checked(meshes: &[(&[u8], &[u8])], size: u32, check: &dyn Fn() -> Result<()>) -> Result<Thumbnail> {
    let vertex = |bytes: &[u8], index: usize| -> Option<V3> {
        let off = index.checked_mul(12)?;
        let slice = bytes.get(off..off + 12)?;
        Some([
            f64::from(f32::from_le_bytes(slice[0..4].try_into().ok()?)),
            f64::from(f32::from_le_bytes(slice[4..8].try_into().ok()?)),
            f64::from(f32::from_le_bytes(slice[8..12].try_into().ok()?)),
        ])
    };
    let total_tris: usize = meshes.iter().map(|&(_, tris)| tris.len() / 12).sum();
    let stride = total_tris.div_ceil(MAX_THUMBNAIL_TRIANGLES).max(1);
    let mut min = [f64::INFINITY; 3];
    let mut max = [f64::NEG_INFINITY; 3];
    let mut sampled = Vec::with_capacity(total_tris.min(MAX_THUMBNAIL_TRIANGLES));
    let mut tri_index = 0usize;
    for &(verts, tris) in meshes {
        let skip = (stride - tri_index % stride) % stride;
        for chunk in tris.chunks_exact(12).skip(skip).step_by(stride) {
            let i0 = u32::from_le_bytes(chunk[0..4].try_into().unwrap()) as usize;
            let i1 = u32::from_le_bytes(chunk[4..8].try_into().unwrap()) as usize;
            let i2 = u32::from_le_bytes(chunk[8..12].try_into().unwrap()) as usize;
            if let (Some(a), Some(b), Some(c)) =
                (vertex(verts, i0), vertex(verts, i1), vertex(verts, i2))
            {
                for p in [a, b, c] {
                    for axis in 0..3 {
                        min[axis] = min[axis].min(p[axis]);
                        max[axis] = max[axis].max(p[axis]);
                    }
                }
                sampled.push([a, b, c]);
            }
        }
        tri_index += tris.len() / 12;
    }
    if sampled.is_empty() {
        return Err(crate::Error::domain("INVALID_GEOMETRY", "Mesh has no triangles"));
    }
    render_triangles(min, max, size, check, |emit| {
        for tri in sampled {
            emit(tri)?;
        }
        Ok(())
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
        let triangle = [to_screen(world[0]), to_screen(world[1]), to_screen(world[2])];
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

    #[test]
    fn rejects_invalid_meshes_and_clamps_size() {
        assert!(render_stl_thumbnail(b"not a mesh", 32).is_err());
        let thumb = render_stl_thumbnail(&binary_stl(&cube()), 10_000).unwrap();
        assert_eq!(thumb.size, MAX_THUMBNAIL_SIZE);
    }
}
