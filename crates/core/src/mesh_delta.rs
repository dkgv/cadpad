//! Per-step mesh deltas: what is needed to rebuild a step's INPUT from its
//! OUTPUT, stored as an order-independent multiset diff of triangles.
//!
//! File layout (all integers little-endian):
//!
//! ```text
//! 8 bytes   magic "CPMDELTA"
//! u32       version (1)
//! 64 bytes  input digest          (hex sha256 of the input file bytes)
//! 64 bytes  input canonical digest (hex sha256 of the canonical form of the input)
//! 64 bytes  output digest
//! 64 bytes  output canonical digest
//! u32       remove count
//! u32       add count
//! remove * 36 bytes   triangles present in the output only
//! add    * 36 bytes   triangles present in the input only
//! ```
//!
//! Both lists are sorted. Reconstruction canonicalizes the result, so it yields
//! the input's bytes exactly when the input was canonical. When the input was
//! not canonical (a legacy file written before canonical order), the result is
//! the canonical form of the input: the same triangles with different bytes,
//! and `input_canonical_digest` differs from `input_digest`. Reconstruction
//! verifies against `input_canonical_digest`, never anything weaker.
use crate::mesh_canonical::{self, Triangle};
use crate::{Error, Result, portable::bytes_hash};

const MAGIC: &[u8; 8] = b"CPMDELTA";
const VERSION: u32 = 1;
const HEADER_LEN: usize = 8 + 4 + 4 * 64 + 8;

/// A parsed delta file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Delta {
    pub input_digest: String,
    pub input_canonical_digest: String,
    pub output_digest: String,
    pub output_canonical_digest: String,
    pub remove: Vec<Triangle>,
    pub add: Vec<Triangle>,
}

fn invalid(message: &str) -> Error {
    Error::domain("INVALID_GEOMETRY", message.to_owned())
}

/// Project-relative path of the delta for the step that produced `output_digest`.
pub fn delta_path(output_digest: &str) -> String {
    format!(".cadpad/mesh-edits/deltas/{output_digest}.delta")
}

/// Project-relative path of a snapshot delta for a pre-existing unreferenced copy.
pub fn legacy_delta_path(digest: &str) -> String {
    format!(".cadpad/mesh-edits/deltas/legacy-{digest}.delta")
}

fn sorted_triangles(bytes: &[u8]) -> Result<Vec<Triangle>> {
    let mut triangles = mesh_canonical::triangles(bytes)?;
    triangles.sort_unstable();
    Ok(triangles)
}

fn canonical_digest(triangles: &[Triangle]) -> Result<String> {
    Ok(bytes_hash(&mesh_canonical::from_triangles(
        triangles.to_vec(),
    )?))
}

/// Build the delta that rebuilds `input_bytes` from `output_bytes`. Both must
/// be binary STLs. The result is verified by reconstructing before returning.
pub fn build(input_bytes: &[u8], output_bytes: &[u8]) -> Result<Vec<u8>> {
    let input = sorted_triangles(input_bytes)?;
    let output = sorted_triangles(output_bytes)?;
    let (mut remove, mut add) = (Vec::new(), Vec::new());
    let (mut i, mut o) = (0, 0);
    while i < input.len() || o < output.len() {
        match (input.get(i), output.get(o)) {
            (Some(a), Some(b)) if a == b => {
                i += 1;
                o += 1;
            }
            (Some(a), Some(b)) if a < b => {
                add.push(*a);
                i += 1;
            }
            (Some(_), Some(b)) => {
                remove.push(*b);
                o += 1;
            }
            (Some(a), None) => {
                add.push(*a);
                i += 1;
            }
            (None, Some(b)) => {
                remove.push(*b);
                o += 1;
            }
            (None, None) => unreachable!(),
        }
    }
    let delta = Delta {
        input_digest: bytes_hash(input_bytes),
        input_canonical_digest: canonical_digest(&input)?,
        output_digest: bytes_hash(output_bytes),
        output_canonical_digest: canonical_digest(&output)?,
        remove,
        add,
    };
    let encoded = encode(&delta);
    reconstruct_input(output_bytes, &encoded)?;
    Ok(encoded)
}

fn encode(delta: &Delta) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER_LEN + (delta.remove.len() + delta.add.len()) * 36);
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&VERSION.to_le_bytes());
    for digest in [
        &delta.input_digest,
        &delta.input_canonical_digest,
        &delta.output_digest,
        &delta.output_canonical_digest,
    ] {
        out.extend_from_slice(digest.as_bytes());
    }
    out.extend_from_slice(&(delta.remove.len() as u32).to_le_bytes());
    out.extend_from_slice(&(delta.add.len() as u32).to_le_bytes());
    for triangle in delta.remove.iter().chain(&delta.add) {
        out.extend_from_slice(triangle);
    }
    out
}

/// Parse and structurally validate a delta file.
pub fn parse(bytes: &[u8]) -> Result<Delta> {
    if bytes.len() < HEADER_LEN || &bytes[..8] != MAGIC {
        return Err(invalid("Not a mesh delta"));
    }
    if u32::from_le_bytes(bytes[8..12].try_into().unwrap()) != VERSION {
        return Err(invalid("Unsupported mesh delta version"));
    }
    let digest = |index: usize| -> Result<String> {
        let start = 12 + index * 64;
        let text = std::str::from_utf8(&bytes[start..start + 64])
            .map_err(|_| invalid("Invalid mesh delta digest"))?;
        if !crate::portable::valid_hash(text) {
            return Err(invalid("Invalid mesh delta digest"));
        }
        Ok(text.to_owned())
    };
    let counts = 12 + 4 * 64;
    let remove_count = u32::from_le_bytes(bytes[counts..counts + 4].try_into().unwrap()) as usize;
    let add_count = u32::from_le_bytes(bytes[counts + 4..counts + 8].try_into().unwrap()) as usize;
    let expected = remove_count
        .checked_add(add_count)
        .and_then(|total| total.checked_mul(36))
        .and_then(|total| total.checked_add(HEADER_LEN))
        .ok_or_else(|| invalid("Invalid mesh delta size"))?;
    if bytes.len() != expected {
        return Err(invalid("Invalid mesh delta size"));
    }
    let mut triangles = bytes[HEADER_LEN..]
        .chunks_exact(36)
        .map(|chunk| -> Triangle { chunk.try_into().unwrap() });
    let remove: Vec<Triangle> = triangles.by_ref().take(remove_count).collect();
    let add: Vec<Triangle> = triangles.collect();
    Ok(Delta {
        input_digest: digest(0)?,
        input_canonical_digest: digest(1)?,
        output_digest: digest(2)?,
        output_canonical_digest: digest(3)?,
        remove,
        add,
    })
}

/// Rebuild a step's input from its output and delta. The result is canonical,
/// and its hash is checked against the delta's `input_canonical_digest`. For a
/// canonical input that is the recorded input digest itself.
pub fn reconstruct_input(output_bytes: &[u8], delta: &[u8]) -> Result<Vec<u8>> {
    let delta = parse(delta)?;
    let output = sorted_triangles(output_bytes)?;
    if canonical_digest(&output)? != delta.output_canonical_digest {
        return Err(invalid("Mesh does not match the delta's output"));
    }
    let mut triangles = Vec::with_capacity(output.len() + delta.add.len());
    let mut removed = 0;
    for triangle in output {
        match delta.remove.get(removed) {
            Some(next) if *next == triangle => removed += 1,
            Some(next) if *next < triangle => {
                return Err(invalid("Mesh delta removes a missing triangle"));
            }
            _ => triangles.push(triangle),
        }
    }
    if removed != delta.remove.len() {
        return Err(invalid("Mesh delta removes a missing triangle"));
    }
    triangles.extend_from_slice(&delta.add);
    let rebuilt = mesh_canonical::from_triangles(triangles)?;
    if bytes_hash(&rebuilt) != delta.input_canonical_digest {
        return Err(invalid("Rebuilt mesh does not match the recorded digest"));
    }
    Ok(rebuilt)
}
