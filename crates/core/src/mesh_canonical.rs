//! Canonical binary STL form for mesh edit outputs.
//!
//! Two edits that produce the same set of triangles produce the same bytes, so
//! consecutive edits differ only where the geometry differs. That makes a small
//! triangle diff (`mesh_delta`) between steps possible.
//!
//! The canonical form has a fixed 80-byte header, triangles sorted by their 36
//! vertex-coordinate bytes, normals recomputed from the f32 coordinates, and
//! zero attribute bytes. Coordinate bytes are never altered.
use crate::{Error, Result};

/// The fixed header of every canonical STL.
pub fn header() -> [u8; 80] {
    let mut header = [b' '; 80];
    header[..11].copy_from_slice(b"Cadpad mesh");
    header
}

/// Bytes of one triangle's three vertices: 9 little-endian f32 values.
pub type Triangle = [u8; 36];

fn not_binary() -> Error {
    Error::domain("INVALID_GEOMETRY", "Expected a binary STL")
}

/// The vertex bytes of every triangle of a binary STL, in file order.
pub fn triangles(bytes: &[u8]) -> Result<Vec<Triangle>> {
    if bytes.len() < 84 {
        return Err(not_binary());
    }
    let count = u32::from_le_bytes(bytes[80..84].try_into().unwrap()) as usize;
    if bytes.len() != 84 + count * 50 {
        return Err(not_binary());
    }
    Ok(bytes[84..]
        .chunks_exact(50)
        .map(|record| record[12..48].try_into().unwrap())
        .collect())
}

fn coordinate(triangle: &Triangle, index: usize) -> f64 {
    f32::from_le_bytes(triangle[index * 4..index * 4 + 4].try_into().unwrap()) as f64
}

fn normal(triangle: &Triangle) -> [f32; 3] {
    let a = [0, 1, 2].map(|i| coordinate(triangle, i));
    let b = [3, 4, 5].map(|i| coordinate(triangle, i));
    let c = [6, 7, 8].map(|i| coordinate(triangle, i));
    let ab = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let ac = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
    let cross = [
        ab[1] * ac[2] - ab[2] * ac[1],
        ab[2] * ac[0] - ab[0] * ac[2],
        ab[0] * ac[1] - ab[1] * ac[0],
    ];
    let length = (cross[0] * cross[0] + cross[1] * cross[1] + cross[2] * cross[2]).sqrt();
    if length > 0.0 {
        cross.map(|value| (value / length) as f32)
    } else {
        [0.0; 3]
    }
}

/// Canonical bytes for a multiset of triangles given in any order.
pub fn from_triangles(mut triangles: Vec<Triangle>) -> Result<Vec<u8>> {
    let count = u32::try_from(triangles.len())
        .map_err(|_| Error::domain("RESOURCE_LIMIT", "Mesh exceeds STL facet count limit"))?;
    triangles.sort_unstable();
    let mut out = Vec::with_capacity(84 + triangles.len() * 50);
    out.extend_from_slice(&header());
    out.extend_from_slice(&count.to_le_bytes());
    for triangle in &triangles {
        for value in normal(triangle) {
            out.extend_from_slice(&value.to_le_bytes());
        }
        out.extend_from_slice(triangle);
        out.extend_from_slice(&0u16.to_le_bytes());
    }
    Ok(out)
}

/// Rewrite a binary STL into canonical form. Idempotent. Coordinates are
/// preserved exactly; only order, normals, header and attribute bytes change.
pub fn canonicalize(bytes: &[u8]) -> Result<Vec<u8>> {
    from_triangles(triangles(bytes)?)
}

/// True when `bytes` is already a canonical binary STL.
pub fn is_canonical(bytes: &[u8]) -> bool {
    canonicalize(bytes).is_ok_and(|canonical| canonical == bytes)
}
