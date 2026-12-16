//! X3 native save format (`CPDB`) — dependency-free container draft.
//!
//! See `docs/kernel-decisions/X3-format.md` for the normative specification.
//! The module owns only serialization concerns: typed geometry pools, a
//! deterministic canonical byte encoding, SHA-256 fingerprinting and a
//! validating decoder with stable error codes. It uses no geometric
//! tolerances and no external crates.
//!
//! Container layout (all integers little-endian):
//!
//! ```text
//! magic            4 bytes   "CPDB"
//! format_version   u32       current = 1, previous accepted = 0
//! producer_id      string    u32 byte length + UTF-8 bytes
//! kernel_version   string    u32 byte length + UTF-8 bytes
//! section*         11 sections in fixed order:
//!                  tag [u8; 4], payload_len u32, payload bytes
//!                  CURV SURF PCRV VERT EDGE LOOP FACE SHEL SOLI ROLE HIST
//! ```
//!
//! Floats are written as raw IEEE-754 little-endian bits. Strings are UTF-8
//! with a `u32` byte length. Lists are `u32` counts followed by their
//! elements. The role map is canonically sorted by role token and then by
//! entity discriminant/index; all other pools preserve the construction order
//! supplied by the caller (N3).

use std::cmp::Ordering;
use std::fmt;

/// Four-byte container magic for the native Cadpad save format.
pub const MAGIC: [u8; 4] = *b"CPDB";

/// Format version written by this implementation.
pub const CURRENT_FORMAT_VERSION: u32 = 1;

/// Previous format version still readable by this implementation.
pub const PREVIOUS_FORMAT_VERSION: u32 = 0;

/// Lowest format version accepted by the reader.
pub const MIN_SUPPORTED_FORMAT_VERSION: u32 = PREVIOUS_FORMAT_VERSION;

const SECTION_TAGS: [[u8; 4]; 11] = [
    *b"CURV", *b"SURF", *b"PCRV", *b"VERT", *b"EDGE", *b"LOOP", *b"FACE", *b"SHEL", *b"SOLI",
    *b"ROLE", *b"HIST",
];

/// Stable error codes returned by [`decode`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorCode {
    /// The payload ends before every expected header field or section byte.
    Truncated,
    /// Magic, section order, encoding, references or canonical order is invalid.
    Corrupt,
    /// The format version is newer than [`CURRENT_FORMAT_VERSION`].
    FutureVersion,
    /// The format version is older than [`MIN_SUPPORTED_FORMAT_VERSION`].
    UnsupportedVersion,
}

impl ErrorCode {
    /// Stable string code used in diagnostics and cache policies.
    pub fn as_str(self) -> &'static str {
        match self {
            ErrorCode::Truncated => "X3_TRUNCATED",
            ErrorCode::Corrupt => "X3_CORRUPT",
            ErrorCode::FutureVersion => "X3_FUTURE_VERSION",
            ErrorCode::UnsupportedVersion => "X3_UNSUPPORTED_VERSION",
        }
    }

    /// Whether this error means "cache miss, rebuild", not "corrupt cache".
    ///
    /// Both an unknown future version and a retired old version are treated
    /// as a cache miss followed by a rebuild, never as a crash.
    pub fn is_cache_miss(self) -> bool {
        matches!(
            self,
            ErrorCode::FutureVersion | ErrorCode::UnsupportedVersion
        )
    }
}

/// Decoding failure with a stable code and byte offset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecodeError {
    pub code: ErrorCode,
    pub offset: usize,
    pub detail: &'static str,
}

impl DecodeError {
    pub fn new(code: ErrorCode, offset: usize, detail: &'static str) -> Self {
        Self {
            code,
            offset,
            detail,
        }
    }
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} at byte {}: {}", self.code.as_str(), self.offset, self.detail)
    }
}

impl std::error::Error for DecodeError {}

/// Minimal analytic curve pool entry.
#[derive(Debug, Clone, PartialEq)]
pub enum Curve {
    Line {
        origin: [f64; 3],
        direction: [f64; 3],
    },
    Circle {
        center: [f64; 3],
        normal: [f64; 3],
        radius: f64,
    },
}

/// Minimal analytic surface pool entry.
#[derive(Debug, Clone, PartialEq)]
pub enum Surface {
    Plane {
        origin: [f64; 3],
        normal: [f64; 3],
    },
    Cylinder {
        origin: [f64; 3],
        axis: [f64; 3],
        radius: f64,
    },
}

/// Parametric curve on a surface.
#[derive(Debug, Clone, PartialEq)]
pub struct Pcurve {
    pub curve: u32,
    pub surface: u32,
    pub u_start: f64,
    pub u_end: f64,
}

/// Vertex pool entry.
#[derive(Debug, Clone, PartialEq)]
pub struct Vertex {
    pub point: [f64; 3],
}

/// Edge pool entry: curve index, parameter range and entity tolerance.
#[derive(Debug, Clone, PartialEq)]
pub struct Edge {
    pub curve: u32,
    pub range_start: f64,
    pub range_end: f64,
    pub tolerance: f64,
}

/// Loop pool entry: ordered edge indices.
#[derive(Debug, Clone, PartialEq)]
pub struct Loop {
    pub edges: Vec<u32>,
}

/// Face pool entry: surface index, loop indices and orientation.
#[derive(Debug, Clone, PartialEq)]
pub struct Face {
    pub surface: u32,
    pub loops: Vec<u32>,
    pub reversed: bool,
}

/// Shell pool entry.
#[derive(Debug, Clone, PartialEq)]
pub struct Shell {
    pub faces: Vec<u32>,
}

/// Solid pool entry.
#[derive(Debug, Clone, PartialEq)]
pub struct Solid {
    pub shells: Vec<u32>,
}

/// Persistent role target in the topology pools.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntityRef {
    Vertex(u32),
    Edge(u32),
    Loop(u32),
    Face(u32),
    Shell(u32),
    Solid(u32),
}

impl EntityRef {
    fn sort_key(self) -> (u8, u32) {
        match self {
            EntityRef::Vertex(index) => (1, index),
            EntityRef::Edge(index) => (2, index),
            EntityRef::Loop(index) => (3, index),
            EntityRef::Face(index) => (4, index),
            EntityRef::Shell(index) => (5, index),
            EntityRef::Solid(index) => (6, index),
        }
    }
}

/// Persistent role map entry (`feat:...` role to a topology entity).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoleEntry {
    pub role: String,
    pub entity: EntityRef,
}

/// History record kept in construction order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryRecord {
    pub feature: String,
    pub operation: String,
    pub inputs: Vec<u32>,
    pub outputs: Vec<u32>,
}

/// Complete decoded/encodable native save payload.
#[derive(Debug, Clone, PartialEq)]
pub struct SaveFile {
    pub producer_id: String,
    pub kernel_version: String,
    pub curves: Vec<Curve>,
    pub surfaces: Vec<Surface>,
    pub pcurves: Vec<Pcurve>,
    pub vertices: Vec<Vertex>,
    pub edges: Vec<Edge>,
    pub loops: Vec<Loop>,
    pub faces: Vec<Face>,
    pub shells: Vec<Shell>,
    pub solids: Vec<Solid>,
    pub role_map: Vec<RoleEntry>,
    pub history: Vec<HistoryRecord>,
}

impl SaveFile {
    /// Sort the role map into canonical order.
    pub fn canonicalize(&mut self) {
        self.role_map.sort_by(cmp_role_entries);
    }

    /// Encode to canonical bytes using [`CURRENT_FORMAT_VERSION`].
    pub fn encode(&self) -> Vec<u8> {
        encode(self)
    }

    /// SHA-256 over the canonical encoded bytes.
    pub fn fingerprint(&self) -> [u8; 32] {
        sha256(&self.encode())
    }
}

/// Encode a save payload to canonical `CPDB` bytes.
///
/// The encoder sorts a copy of the role map by role token then entity key.
/// All other pools are emitted in their stored order, which the caller must
/// supply in deterministic construction order (N3).
pub fn encode(save: &SaveFile) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&MAGIC);
    push_u32(&mut out, CURRENT_FORMAT_VERSION);
    push_string(&mut out, &save.producer_id);
    push_string(&mut out, &save.kernel_version);

    let mut payload = Vec::new();
    push_u32(&mut payload, count_u32(save.curves.len()));
    for curve in &save.curves {
        match curve {
            Curve::Line { origin, direction } => {
                payload.push(1);
                push_point(&mut payload, origin);
                push_point(&mut payload, direction);
            }
            Curve::Circle {
                center,
                normal,
                radius,
            } => {
                payload.push(2);
                push_point(&mut payload, center);
                push_point(&mut payload, normal);
                push_f64(&mut payload, *radius);
            }
        }
    }
    write_section(&mut out, &SECTION_TAGS[0], &payload);

    payload.clear();
    push_u32(&mut payload, count_u32(save.surfaces.len()));
    for surface in &save.surfaces {
        match surface {
            Surface::Plane { origin, normal } => {
                payload.push(1);
                push_point(&mut payload, origin);
                push_point(&mut payload, normal);
            }
            Surface::Cylinder {
                origin,
                axis,
                radius,
            } => {
                payload.push(2);
                push_point(&mut payload, origin);
                push_point(&mut payload, axis);
                push_f64(&mut payload, *radius);
            }
        }
    }
    write_section(&mut out, &SECTION_TAGS[1], &payload);

    payload.clear();
    push_u32(&mut payload, count_u32(save.pcurves.len()));
    for pcurve in &save.pcurves {
        push_u32(&mut payload, pcurve.curve);
        push_u32(&mut payload, pcurve.surface);
        push_f64(&mut payload, pcurve.u_start);
        push_f64(&mut payload, pcurve.u_end);
    }
    write_section(&mut out, &SECTION_TAGS[2], &payload);

    payload.clear();
    push_u32(&mut payload, count_u32(save.vertices.len()));
    for vertex in &save.vertices {
        push_point(&mut payload, &vertex.point);
    }
    write_section(&mut out, &SECTION_TAGS[3], &payload);

    payload.clear();
    push_u32(&mut payload, count_u32(save.edges.len()));
    for edge in &save.edges {
        push_u32(&mut payload, edge.curve);
        push_f64(&mut payload, edge.range_start);
        push_f64(&mut payload, edge.range_end);
        push_f64(&mut payload, edge.tolerance);
    }
    write_section(&mut out, &SECTION_TAGS[4], &payload);

    payload.clear();
    push_u32(&mut payload, count_u32(save.loops.len()));
    for loop_entry in &save.loops {
        push_u32(&mut payload, count_u32(loop_entry.edges.len()));
        for edge in &loop_entry.edges {
            push_u32(&mut payload, *edge);
        }
    }
    write_section(&mut out, &SECTION_TAGS[5], &payload);

    payload.clear();
    push_u32(&mut payload, count_u32(save.faces.len()));
    for face in &save.faces {
        push_u32(&mut payload, face.surface);
        push_u32(&mut payload, count_u32(face.loops.len()));
        for loop_index in &face.loops {
            push_u32(&mut payload, *loop_index);
        }
        push_bool(&mut payload, face.reversed);
    }
    write_section(&mut out, &SECTION_TAGS[6], &payload);

    payload.clear();
    push_u32(&mut payload, count_u32(save.shells.len()));
    for shell in &save.shells {
        push_u32(&mut payload, count_u32(shell.faces.len()));
        for face in &shell.faces {
            push_u32(&mut payload, *face);
        }
    }
    write_section(&mut out, &SECTION_TAGS[7], &payload);

    payload.clear();
    push_u32(&mut payload, count_u32(save.solids.len()));
    for solid in &save.solids {
        push_u32(&mut payload, count_u32(solid.shells.len()));
        for shell in &solid.shells {
            push_u32(&mut payload, *shell);
        }
    }
    write_section(&mut out, &SECTION_TAGS[8], &payload);

    payload.clear();
    let mut roles: Vec<&RoleEntry> = save.role_map.iter().collect();
    roles.sort_by(|left, right| cmp_role_entries(left, right));
    push_u32(&mut payload, count_u32(roles.len()));
    for entry in roles {
        push_string(&mut payload, &entry.role);
        match entry.entity {
            EntityRef::Vertex(index) => {
                payload.push(1);
                push_u32(&mut payload, index);
            }
            EntityRef::Edge(index) => {
                payload.push(2);
                push_u32(&mut payload, index);
            }
            EntityRef::Loop(index) => {
                payload.push(3);
                push_u32(&mut payload, index);
            }
            EntityRef::Face(index) => {
                payload.push(4);
                push_u32(&mut payload, index);
            }
            EntityRef::Shell(index) => {
                payload.push(5);
                push_u32(&mut payload, index);
            }
            EntityRef::Solid(index) => {
                payload.push(6);
                push_u32(&mut payload, index);
            }
        }
    }
    write_section(&mut out, &SECTION_TAGS[9], &payload);

    payload.clear();
    push_u32(&mut payload, count_u32(save.history.len()));
    for record in &save.history {
        push_string(&mut payload, &record.feature);
        push_string(&mut payload, &record.operation);
        push_u32(&mut payload, count_u32(record.inputs.len()));
        for input in &record.inputs {
            push_u32(&mut payload, *input);
        }
        push_u32(&mut payload, count_u32(record.outputs.len()));
        for output in &record.outputs {
            push_u32(&mut payload, *output);
        }
    }
    write_section(&mut out, &SECTION_TAGS[10], &payload);

    out
}

/// Decode canonical `CPDB` bytes.
///
/// Current and previous format versions are accepted. A newer version
/// returns [`ErrorCode::FutureVersion`] and an older unsupported version
/// returns [`ErrorCode::UnsupportedVersion`]; both report
/// [`ErrorCode::is_cache_miss`] as true.
pub fn decode(bytes: &[u8]) -> Result<SaveFile, DecodeError> {
    if bytes.len() < MAGIC.len() {
        return Err(DecodeError::new(
            ErrorCode::Truncated,
            0,
            "missing container magic",
        ));
    }
    if bytes[..4] != MAGIC {
        return Err(DecodeError::new(ErrorCode::Corrupt, 0, "invalid magic"));
    }
    if bytes.len() < 8 {
        return Err(DecodeError::new(
            ErrorCode::Truncated,
            4,
            "missing format version",
        ));
    }
    let version = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    if version > CURRENT_FORMAT_VERSION {
        return Err(DecodeError::new(
            ErrorCode::FutureVersion,
            4,
            "format version is newer than this reader",
        ));
    }
    if version < MIN_SUPPORTED_FORMAT_VERSION {
        return Err(DecodeError::new(
            ErrorCode::UnsupportedVersion,
            4,
            "format version is older than this reader supports",
        ));
    }

    let mut reader = Reader::at_offset(bytes, 8);
    let producer_id = reader.read_string()?;
    let kernel_version = reader.read_string()?;

    let curves = {
        let (payload, base) = read_section(&mut reader, &SECTION_TAGS[0])?;
        decode_curves(payload, base)?
    };
    let surfaces = {
        let (payload, base) = read_section(&mut reader, &SECTION_TAGS[1])?;
        decode_surfaces(payload, base)?
    };
    let pcurves = {
        let (payload, base) = read_section(&mut reader, &SECTION_TAGS[2])?;
        decode_pcurves(payload, base)?
    };
    let vertices = {
        let (payload, base) = read_section(&mut reader, &SECTION_TAGS[3])?;
        decode_vertices(payload, base)?
    };
    let edges = {
        let (payload, base) = read_section(&mut reader, &SECTION_TAGS[4])?;
        decode_edges(payload, base)?
    };
    let loops = {
        let (payload, base) = read_section(&mut reader, &SECTION_TAGS[5])?;
        decode_loops(payload, base)?
    };
    let faces = {
        let (payload, base) = read_section(&mut reader, &SECTION_TAGS[6])?;
        decode_faces(payload, base)?
    };
    let shells = {
        let (payload, base) = read_section(&mut reader, &SECTION_TAGS[7])?;
        decode_shells(payload, base)?
    };
    let solids = {
        let (payload, base) = read_section(&mut reader, &SECTION_TAGS[8])?;
        decode_solids(payload, base)?
    };
    let role_map = {
        let (payload, base) = read_section(&mut reader, &SECTION_TAGS[9])?;
        decode_role_map(payload, base)?
    };
    let history = {
        let (payload, base) = read_section(&mut reader, &SECTION_TAGS[10])?;
        decode_history(payload, base)?
    };

    if reader.remaining() != 0 {
        return Err(DecodeError::new(
            ErrorCode::Corrupt,
            reader.offset,
            "trailing bytes after final section",
        ));
    }

    let save = SaveFile {
        producer_id,
        kernel_version,
        curves,
        surfaces,
        pcurves,
        vertices,
        edges,
        loops,
        faces,
        shells,
        solids,
        role_map,
        history,
    };
    validate_save(&save)?;
    Ok(save)
}

/// SHA-256 digest of the supplied canonical bytes.
pub fn fingerprint(bytes: &[u8]) -> [u8; 32] {
    sha256(bytes)
}

/// Lowercase hex SHA-256 digest of the supplied canonical bytes.
pub fn fingerprint_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let digest = sha256(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

/// Encode a save payload and return its canonical bytes with the SHA-256
/// fingerprint over those bytes.
pub fn encode_and_fingerprint(save: &SaveFile) -> (Vec<u8>, [u8; 32]) {
    let bytes = encode(save);
    let digest = sha256(&bytes);
    (bytes, digest)
}

fn cmp_role_entries(left: &RoleEntry, right: &RoleEntry) -> Ordering {
    left.role
        .cmp(&right.role)
        .then_with(|| left.entity.sort_key().cmp(&right.entity.sort_key()))
}

fn count_u32(len: usize) -> u32 {
    u32::try_from(len).expect("pool or string length must fit in u32")
}

fn push_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn push_f64(out: &mut Vec<u8>, value: f64) {
    out.extend_from_slice(&value.to_bits().to_le_bytes());
}

fn push_bool(out: &mut Vec<u8>, value: bool) {
    out.push(if value { 1 } else { 0 });
}

fn push_string(out: &mut Vec<u8>, value: &str) {
    push_u32(out, count_u32(value.len()));
    out.extend_from_slice(value.as_bytes());
}

fn push_point(out: &mut Vec<u8>, point: &[f64; 3]) {
    for coordinate in point {
        push_f64(out, *coordinate);
    }
}

fn write_section(out: &mut Vec<u8>, tag: &[u8; 4], payload: &[u8]) {
    out.extend_from_slice(tag);
    push_u32(out, count_u32(payload.len()));
    out.extend_from_slice(payload);
}

fn read_section<'a>(
    reader: &mut Reader<'a>,
    expected: &[u8; 4],
) -> Result<(&'a [u8], usize), DecodeError> {
    let tag_offset = reader.offset;
    let actual = reader.take(4)?;
    if actual != expected {
        return Err(DecodeError::new(
            ErrorCode::Corrupt,
            tag_offset,
            "unexpected section tag or order",
        ));
    }
    let length = reader.read_u32()? as usize;
    if length > reader.remaining() {
        return Err(DecodeError::new(
            ErrorCode::Truncated,
            reader.offset,
            "section length exceeds remaining payload",
        ));
    }
    let base = reader.offset;
    let payload = reader.take(length)?;
    Ok((payload, base))
}

struct Reader<'a> {
    bytes: &'a [u8],
    offset: usize,
    base: usize,
}

impl<'a> Reader<'a> {
    fn at_offset(bytes: &'a [u8], offset: usize) -> Self {
        Self {
            bytes,
            offset,
            base: 0,
        }
    }

    fn section(bytes: &'a [u8], base: usize) -> Self {
        Self {
            bytes,
            offset: 0,
            base,
        }
    }

    fn remaining(&self) -> usize {
        self.bytes.len() - self.offset
    }

    fn corrupt(&self, detail: &'static str) -> DecodeError {
        DecodeError::new(ErrorCode::Corrupt, self.base + self.offset, detail)
    }

    fn truncated(&self, detail: &'static str) -> DecodeError {
        DecodeError::new(ErrorCode::Truncated, self.base + self.offset, detail)
    }

    fn take(&mut self, len: usize) -> Result<&'a [u8], DecodeError> {
        if len > self.remaining() {
            return Err(self.truncated("unexpected end of payload"));
        }
        let start = self.offset;
        self.offset += len;
        Ok(&self.bytes[start..self.offset])
    }

    fn read_u8(&mut self) -> Result<u8, DecodeError> {
        Ok(self.take(1)?[0])
    }

    fn read_u32(&mut self) -> Result<u32, DecodeError> {
        let bytes = self.take(4)?;
        Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn read_f64(&mut self) -> Result<f64, DecodeError> {
        let bytes = self.take(8)?;
        let mut raw = [0u8; 8];
        raw.copy_from_slice(bytes);
        Ok(f64::from_bits(u64::from_le_bytes(raw)))
    }

    fn read_bool(&mut self) -> Result<bool, DecodeError> {
        match self.read_u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(self.corrupt("invalid boolean byte")),
        }
    }

    fn read_point(&mut self) -> Result<[f64; 3], DecodeError> {
        Ok([self.read_f64()?, self.read_f64()?, self.read_f64()?])
    }

    fn read_string(&mut self) -> Result<String, DecodeError> {
        let len = self.read_u32()? as usize;
        if len > self.remaining() {
            return Err(self.truncated("string length exceeds remaining payload"));
        }
        let bytes = self.take(len)?;
        match std::str::from_utf8(bytes) {
            Ok(value) => Ok(value.to_owned()),
            Err(_) => Err(self.corrupt("invalid UTF-8 string")),
        }
    }

    fn read_count(&mut self, min_bytes_per_element: usize) -> Result<usize, DecodeError> {
        let count = self.read_u32()? as usize;
        if min_bytes_per_element > 0 && count > self.remaining() / min_bytes_per_element {
            return Err(self.truncated("element count exceeds remaining payload"));
        }
        Ok(count)
    }

    fn finish(&self) -> Result<(), DecodeError> {
        if self.remaining() != 0 {
            return Err(self.corrupt("trailing bytes in section"));
        }
        Ok(())
    }
}

fn decode_curves(payload: &[u8], base: usize) -> Result<Vec<Curve>, DecodeError> {
    let mut reader = Reader::section(payload, base);
    let count = reader.read_count(1)?;
    let mut curves = Vec::new();
    curves
        .try_reserve(count)
        .map_err(|_| reader.corrupt("curve pool allocation failed"))?;
    for _ in 0..count {
        let tag = reader.read_u8()?;
        let curve = match tag {
            1 => Curve::Line {
                origin: reader.read_point()?,
                direction: reader.read_point()?,
            },
            2 => Curve::Circle {
                center: reader.read_point()?,
                normal: reader.read_point()?,
                radius: reader.read_f64()?,
            },
            _ => return Err(reader.corrupt("unknown curve tag")),
        };
        curves.push(curve);
    }
    reader.finish()?;
    Ok(curves)
}

fn decode_surfaces(payload: &[u8], base: usize) -> Result<Vec<Surface>, DecodeError> {
    let mut reader = Reader::section(payload, base);
    let count = reader.read_count(1)?;
    let mut surfaces = Vec::new();
    surfaces
        .try_reserve(count)
        .map_err(|_| reader.corrupt("surface pool allocation failed"))?;
    for _ in 0..count {
        let tag = reader.read_u8()?;
        let surface = match tag {
            1 => Surface::Plane {
                origin: reader.read_point()?,
                normal: reader.read_point()?,
            },
            2 => Surface::Cylinder {
                origin: reader.read_point()?,
                axis: reader.read_point()?,
                radius: reader.read_f64()?,
            },
            _ => return Err(reader.corrupt("unknown surface tag")),
        };
        surfaces.push(surface);
    }
    reader.finish()?;
    Ok(surfaces)
}

fn decode_pcurves(payload: &[u8], base: usize) -> Result<Vec<Pcurve>, DecodeError> {
    let mut reader = Reader::section(payload, base);
    let count = reader.read_count(24)?;
    let mut pcurves = Vec::new();
    pcurves
        .try_reserve(count)
        .map_err(|_| reader.corrupt("pcurve pool allocation failed"))?;
    for _ in 0..count {
        pcurves.push(Pcurve {
            curve: reader.read_u32()?,
            surface: reader.read_u32()?,
            u_start: reader.read_f64()?,
            u_end: reader.read_f64()?,
        });
    }
    reader.finish()?;
    Ok(pcurves)
}

fn decode_vertices(payload: &[u8], base: usize) -> Result<Vec<Vertex>, DecodeError> {
    let mut reader = Reader::section(payload, base);
    let count = reader.read_count(24)?;
    let mut vertices = Vec::new();
    vertices
        .try_reserve(count)
        .map_err(|_| reader.corrupt("vertex pool allocation failed"))?;
    for _ in 0..count {
        vertices.push(Vertex {
            point: reader.read_point()?,
        });
    }
    reader.finish()?;
    Ok(vertices)
}

fn decode_edges(payload: &[u8], base: usize) -> Result<Vec<Edge>, DecodeError> {
    let mut reader = Reader::section(payload, base);
    let count = reader.read_count(28)?;
    let mut edges = Vec::new();
    edges
        .try_reserve(count)
        .map_err(|_| reader.corrupt("edge pool allocation failed"))?;
    for _ in 0..count {
        edges.push(Edge {
            curve: reader.read_u32()?,
            range_start: reader.read_f64()?,
            range_end: reader.read_f64()?,
            tolerance: reader.read_f64()?,
        });
    }
    reader.finish()?;
    Ok(edges)
}

fn read_index_list(reader: &mut Reader<'_>) -> Result<Vec<u32>, DecodeError> {
    let count = reader.read_count(4)?;
    let mut values = Vec::new();
    values
        .try_reserve(count)
        .map_err(|_| reader.corrupt("index list allocation failed"))?;
    for _ in 0..count {
        values.push(reader.read_u32()?);
    }
    Ok(values)
}

fn decode_loops(payload: &[u8], base: usize) -> Result<Vec<Loop>, DecodeError> {
    let mut reader = Reader::section(payload, base);
    let count = reader.read_count(4)?;
    let mut loops = Vec::new();
    loops
        .try_reserve(count)
        .map_err(|_| reader.corrupt("loop pool allocation failed"))?;
    for _ in 0..count {
        loops.push(Loop {
            edges: read_index_list(&mut reader)?,
        });
    }
    reader.finish()?;
    Ok(loops)
}

fn decode_faces(payload: &[u8], base: usize) -> Result<Vec<Face>, DecodeError> {
    let mut reader = Reader::section(payload, base);
    let count = reader.read_count(9)?;
    let mut faces = Vec::new();
    faces
        .try_reserve(count)
        .map_err(|_| reader.corrupt("face pool allocation failed"))?;
    for _ in 0..count {
        faces.push(Face {
            surface: reader.read_u32()?,
            loops: read_index_list(&mut reader)?,
            reversed: reader.read_bool()?,
        });
    }
    reader.finish()?;
    Ok(faces)
}

fn decode_shells(payload: &[u8], base: usize) -> Result<Vec<Shell>, DecodeError> {
    let mut reader = Reader::section(payload, base);
    let count = reader.read_count(4)?;
    let mut shells = Vec::new();
    shells
        .try_reserve(count)
        .map_err(|_| reader.corrupt("shell pool allocation failed"))?;
    for _ in 0..count {
        shells.push(Shell {
            faces: read_index_list(&mut reader)?,
        });
    }
    reader.finish()?;
    Ok(shells)
}

fn decode_solids(payload: &[u8], base: usize) -> Result<Vec<Solid>, DecodeError> {
    let mut reader = Reader::section(payload, base);
    let count = reader.read_count(4)?;
    let mut solids = Vec::new();
    solids
        .try_reserve(count)
        .map_err(|_| reader.corrupt("solid pool allocation failed"))?;
    for _ in 0..count {
        solids.push(Solid {
            shells: read_index_list(&mut reader)?,
        });
    }
    reader.finish()?;
    Ok(solids)
}

fn decode_role_map(payload: &[u8], base: usize) -> Result<Vec<RoleEntry>, DecodeError> {
    let mut reader = Reader::section(payload, base);
    let count = reader.read_count(9)?;
    let mut roles = Vec::new();
    roles
        .try_reserve(count)
        .map_err(|_| reader.corrupt("role map allocation failed"))?;
    for _ in 0..count {
        let role = reader.read_string()?;
        let tag = reader.read_u8()?;
        let index = reader.read_u32()?;
        let entity = match tag {
            1 => EntityRef::Vertex(index),
            2 => EntityRef::Edge(index),
            3 => EntityRef::Loop(index),
            4 => EntityRef::Face(index),
            5 => EntityRef::Shell(index),
            6 => EntityRef::Solid(index),
            _ => return Err(reader.corrupt("unknown role entity tag")),
        };
        roles.push(RoleEntry { role, entity });
    }
    reader.finish()?;
    for pair in roles.windows(2) {
        if cmp_role_entries(&pair[0], &pair[1]) == Ordering::Greater {
            return Err(DecodeError::new(
                ErrorCode::Corrupt,
                base,
                "role map is not in canonical order",
            ));
        }
    }
    Ok(roles)
}

fn decode_history(payload: &[u8], base: usize) -> Result<Vec<HistoryRecord>, DecodeError> {
    let mut reader = Reader::section(payload, base);
    let count = reader.read_count(16)?;
    let mut records = Vec::new();
    records
        .try_reserve(count)
        .map_err(|_| reader.corrupt("history allocation failed"))?;
    for _ in 0..count {
        let feature = reader.read_string()?;
        let operation = reader.read_string()?;
        let inputs = read_index_list(&mut reader)?;
        let outputs = read_index_list(&mut reader)?;
        records.push(HistoryRecord {
            feature,
            operation,
            inputs,
            outputs,
        });
    }
    reader.finish()?;
    Ok(records)
}

fn validate_save(save: &SaveFile) -> Result<(), DecodeError> {
    for pcurve in &save.pcurves {
        if pcurve.curve as usize >= save.curves.len() {
            return Err(DecodeError::new(
                ErrorCode::Corrupt,
                0,
                "pcurve curve index out of range",
            ));
        }
        if pcurve.surface as usize >= save.surfaces.len() {
            return Err(DecodeError::new(
                ErrorCode::Corrupt,
                0,
                "pcurve surface index out of range",
            ));
        }
    }
    for edge in &save.edges {
        if edge.curve as usize >= save.curves.len() {
            return Err(DecodeError::new(
                ErrorCode::Corrupt,
                0,
                "edge curve index out of range",
            ));
        }
    }
    for loop_entry in &save.loops {
        for edge in &loop_entry.edges {
            if *edge as usize >= save.edges.len() {
                return Err(DecodeError::new(
                    ErrorCode::Corrupt,
                    0,
                    "loop edge index out of range",
                ));
            }
        }
    }
    for face in &save.faces {
        if face.surface as usize >= save.surfaces.len() {
            return Err(DecodeError::new(
                ErrorCode::Corrupt,
                0,
                "face surface index out of range",
            ));
        }
        for loop_index in &face.loops {
            if *loop_index as usize >= save.loops.len() {
                return Err(DecodeError::new(
                    ErrorCode::Corrupt,
                    0,
                    "face loop index out of range",
                ));
            }
        }
    }
    for shell in &save.shells {
        for face in &shell.faces {
            if *face as usize >= save.faces.len() {
                return Err(DecodeError::new(
                    ErrorCode::Corrupt,
                    0,
                    "shell face index out of range",
                ));
            }
        }
    }
    for solid in &save.solids {
        for shell in &solid.shells {
            if *shell as usize >= save.shells.len() {
                return Err(DecodeError::new(
                    ErrorCode::Corrupt,
                    0,
                    "solid shell index out of range",
                ));
            }
        }
    }
    for entry in &save.role_map {
        let (pool_len, index) = match entry.entity {
            EntityRef::Vertex(index) => (save.vertices.len(), index),
            EntityRef::Edge(index) => (save.edges.len(), index),
            EntityRef::Loop(index) => (save.loops.len(), index),
            EntityRef::Face(index) => (save.faces.len(), index),
            EntityRef::Shell(index) => (save.shells.len(), index),
            EntityRef::Solid(index) => (save.solids.len(), index),
        };
        if index as usize >= pool_len {
            return Err(DecodeError::new(
                ErrorCode::Corrupt,
                0,
                "role entity index out of range",
            ));
        }
    }
    for pair in save.role_map.windows(2) {
        if cmp_role_entries(&pair[0], &pair[1]) == Ordering::Greater {
            return Err(DecodeError::new(
                ErrorCode::Corrupt,
                0,
                "role map is not in canonical order",
            ));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// SHA-256 (FIPS 180-4), dependency-free.
// ---------------------------------------------------------------------------

const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
    0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
    0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
    0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
    0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
    0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
    0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
    0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
    0xc67178f2,
];

const SHA256_INITIAL: [u32; 8] = [
    0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
    0x5be0cd19,
];

fn sha256(data: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hasher.finalize()
}

struct Sha256 {
    state: [u32; 8],
    block: [u8; 64],
    block_len: usize,
    total_bytes: u64,
}

impl Sha256 {
    fn new() -> Self {
        Self {
            state: SHA256_INITIAL,
            block: [0u8; 64],
            block_len: 0,
            total_bytes: 0,
        }
    }

    fn update(&mut self, mut data: &[u8]) {
        self.total_bytes = self.total_bytes.wrapping_add(data.len() as u64);
        if self.block_len > 0 {
            let take = (self.block.len() - self.block_len).min(data.len());
            self.block[self.block_len..self.block_len + take].copy_from_slice(&data[..take]);
            self.block_len += take;
            data = &data[take..];
            if self.block_len == self.block.len() {
                let block = self.block;
                self.compress(&block);
                self.block_len = 0;
            }
        }
        while data.len() >= self.block.len() {
            let mut block = [0u8; 64];
            block.copy_from_slice(&data[..64]);
            self.compress(&block);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.block[..data.len()].copy_from_slice(data);
            self.block_len = data.len();
        }
    }

    fn finalize(mut self) -> [u8; 32] {
        let bit_len = self.total_bytes.wrapping_mul(8);
        self.block[self.block_len] = 0x80;
        self.block_len += 1;
        if self.block_len > 56 {
            for byte in &mut self.block[self.block_len..] {
                *byte = 0;
            }
            let block = self.block;
            self.compress(&block);
            self.block_len = 0;
        }
        for byte in &mut self.block[self.block_len..56] {
            *byte = 0;
        }
        self.block[56..64].copy_from_slice(&bit_len.to_be_bytes());
        let block = self.block;
        self.compress(&block);

        let mut digest = [0u8; 32];
        for (index, word) in self.state.iter().enumerate() {
            digest[index * 4..(index + 1) * 4].copy_from_slice(&word.to_be_bytes());
        }
        digest
    }

    fn compress(&mut self, block: &[u8; 64]) {
        let mut schedule = [0u32; 64];
        for index in 0..16 {
            let start = index * 4;
            schedule[index] = u32::from_be_bytes([
                block[start],
                block[start + 1],
                block[start + 2],
                block[start + 3],
            ]);
        }
        for index in 16..64 {
            let s0 = schedule[index - 15].rotate_right(7)
                ^ schedule[index - 15].rotate_right(18)
                ^ (schedule[index - 15] >> 3);
            let s1 = schedule[index - 2].rotate_right(17)
                ^ schedule[index - 2].rotate_right(19)
                ^ (schedule[index - 2] >> 10);
            schedule[index] = schedule[index - 16]
                .wrapping_add(s0)
                .wrapping_add(schedule[index - 7])
                .wrapping_add(s1);
        }

        let mut a = self.state[0];
        let mut b = self.state[1];
        let mut c = self.state[2];
        let mut d = self.state[3];
        let mut e = self.state[4];
        let mut f = self.state[5];
        let mut g = self.state[6];
        let mut h = self.state[7];

        for index in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(SHA256_K[index])
                .wrapping_add(schedule[index]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        self.state[0] = self.state[0].wrapping_add(a);
        self.state[1] = self.state[1].wrapping_add(b);
        self.state[2] = self.state[2].wrapping_add(c);
        self.state[3] = self.state[3].wrapping_add(d);
        self.state[4] = self.state[4].wrapping_add(e);
        self.state[5] = self.state[5].wrapping_add(f);
        self.state[6] = self.state[6].wrapping_add(g);
        self.state[7] = self.state[7].wrapping_add(h);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_save() -> SaveFile {
        SaveFile {
            producer_id: "cadpad-rust".to_owned(),
            kernel_version: "0.1.0".to_owned(),
            curves: vec![
                Curve::Line {
                    origin: [0.0, 0.0, 0.0],
                    direction: [0.0, 0.0, 1.0],
                },
                Curve::Circle {
                    center: [10.0, 5.0, 0.0],
                    normal: [0.0, 0.0, 1.0],
                    radius: 5.0,
                },
            ],
            surfaces: vec![
                Surface::Plane {
                    origin: [0.0, 0.0, 0.0],
                    normal: [0.0, 0.0, 1.0],
                },
                Surface::Cylinder {
                    origin: [10.0, 5.0, 0.0],
                    axis: [0.0, 0.0, 1.0],
                    radius: 5.0,
                },
            ],
            pcurves: vec![Pcurve {
                curve: 1,
                surface: 1,
                u_start: 0.0,
                u_end: 3.5,
            }],
            vertices: vec![
                Vertex {
                    point: [0.0, 0.0, 0.0],
                },
                Vertex {
                    point: [5.0, 5.0, 0.0],
                },
            ],
            edges: vec![Edge {
                curve: 1,
                range_start: 0.0,
                range_end: 3.5,
                tolerance: 0.0000001,
            }],
            loops: vec![Loop { edges: vec![0] }],
            faces: vec![
                Face {
                    surface: 0,
                    loops: vec![0],
                    reversed: false,
                },
                Face {
                    surface: 1,
                    loops: vec![0],
                    reversed: true,
                },
            ],
            shells: vec![Shell {
                faces: vec![0, 1],
            }],
            solids: vec![Solid { shells: vec![0] }],
            role_map: vec![
                RoleEntry {
                    role: "feat:hole/wall".to_owned(),
                    entity: EntityRef::Face(1),
                },
                RoleEntry {
                    role: "feat:base/top".to_owned(),
                    entity: EntityRef::Face(0),
                },
            ],
            history: vec![HistoryRecord {
                feature: "hole".to_owned(),
                operation: "cut".to_owned(),
                inputs: vec![0],
                outputs: vec![1],
            }],
        }
    }

    #[test]
    fn sha256_matches_known_vectors() {
        assert_eq!(
            fingerprint_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            fingerprint_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            fingerprint_hex(
                b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"
            ),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
        let million_a = vec![b'a'; 1_000_000];
        assert_eq!(
            fingerprint_hex(&million_a),
            "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
        );
    }

    #[test]
    fn roundtrip_is_byte_identical_and_keeps_fingerprint() {
        let save = sample_save();
        let bytes = encode(&save);
        let (encoded, digest) = encode_and_fingerprint(&save);
        assert_eq!(bytes, encoded);
        assert_eq!(fingerprint(&bytes), digest);

        let decoded = decode(&bytes).expect("decode current payload");
        let reencoded = encode(&decoded);
        assert_eq!(bytes, reencoded);
        assert_eq!(fingerprint(&reencoded), digest);
        assert_eq!(decoded.fingerprint(), digest);

        let decoded_again = decode(&reencoded).expect("decode canonical payload");
        assert_eq!(decoded, decoded_again);

        assert_eq!(&bytes[..4], &MAGIC);
        let version = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
        assert_eq!(version, CURRENT_FORMAT_VERSION);
        assert_eq!(decoded.role_map[0].role, "feat:base/top");
        assert_eq!(decoded.role_map[1].role, "feat:hole/wall");
    }

    #[test]
    fn role_map_order_does_not_change_canonical_bytes() {
        let mut first = sample_save();
        let mut second = sample_save();
        second.role_map.reverse();
        assert_eq!(encode(&first), encode(&second));
        assert_eq!(first.fingerprint(), second.fingerprint());
        first.canonicalize();
        second.canonicalize();
        assert_eq!(first.role_map, second.role_map);
    }

    #[test]
    fn floats_preserve_raw_ieee754_bits() {
        let mut save = sample_save();
        let negative_zero = f64::from_bits(0x8000_0000_0000_0000);
        let nan_payload = f64::from_bits(0x7ff8_0000_0000_0001);
        save.vertices[0].point = [negative_zero, nan_payload, 1.25];
        let bytes = encode(&save);
        let decoded = decode(&bytes).expect("decode special float payload");
        let point = decoded.vertices[0].point;
        assert_eq!(point[0].to_bits(), negative_zero.to_bits());
        assert_eq!(point[1].to_bits(), nan_payload.to_bits());
        assert_eq!(point[2].to_bits(), 1.25f64.to_bits());
        assert_eq!(encode(&decoded), bytes);
    }

    #[test]
    fn previous_version_is_accepted_and_reencoded_current() {
        let mut save = sample_save();
        save.canonicalize();
        let mut bytes = encode(&save);
        bytes[4..8].copy_from_slice(&PREVIOUS_FORMAT_VERSION.to_le_bytes());
        let decoded = decode(&bytes).expect("decode previous version");
        assert_eq!(decoded.curves, save.curves);
        assert_eq!(decoded.role_map, save.role_map);
        assert_eq!(encode(&decoded), encode(&save));
    }

    #[test]
    fn future_and_unknown_old_versions_are_cache_misses() {
        let save = sample_save();
        let mut future = encode(&save);
        future[4..8].copy_from_slice(&(CURRENT_FORMAT_VERSION + 1).to_le_bytes());
        let error = decode(&future).expect_err("future version must fail");
        assert_eq!(error.code, ErrorCode::FutureVersion);
        assert_eq!(error.code.as_str(), "X3_FUTURE_VERSION");
        assert!(error.code.is_cache_miss());
        assert_eq!(error.offset, 4);

        let mut far_future = encode(&save);
        far_future[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(
            decode(&far_future).expect_err("far future version").code,
            ErrorCode::FutureVersion
        );

        assert_eq!(ErrorCode::UnsupportedVersion.as_str(), "X3_UNSUPPORTED_VERSION");
        assert!(ErrorCode::UnsupportedVersion.is_cache_miss());
    }

    #[test]
    fn every_truncated_prefix_is_rejected_as_truncated() {
        let bytes = encode(&sample_save());
        for length in 0..bytes.len() {
            let error = decode(&bytes[..length]).expect_err("truncated payload must fail");
            assert_eq!(
                error.code,
                ErrorCode::Truncated,
                "prefix length {length} produced {error}"
            );
        }
    }

    #[test]
    fn corrupt_payloads_are_rejected() {
        let bytes = encode(&sample_save());

        let mut bad_magic = bytes.clone();
        bad_magic[0] = b'X';
        assert_code(&bad_magic, "X3_CORRUPT");

        let mut bad_section_order = bytes.clone();
        let (curves_tag_offset, _) = locate_section_tag(&bytes, b"CURV");
        bad_section_order[curves_tag_offset..curves_tag_offset + 4].copy_from_slice(b"SURF");
        assert_code(&bad_section_order, "X3_CORRUPT");

        let mut trailing = bytes.clone();
        trailing.push(0);
        assert_code(&trailing, "X3_CORRUPT");

        let mut bad_version_bytes = bytes.clone();
        bad_version_bytes.truncate(7);
        assert_code(&bad_version_bytes, "X3_TRUNCATED");
    }

    fn assert_code(bytes: &[u8], expected: &str) {
        let error = decode(bytes).expect_err("payload must be rejected");
        assert_eq!(error.code.as_str(), expected, "{error}");
    }

    #[test]
    fn invalid_references_and_encoding_are_corrupt() {
        let mut save = sample_save();
        save.edges[0].curve = 99;
        let bytes = encode(&save);
        let error = decode(&bytes).expect_err("dangling curve reference must fail");
        assert_eq!(error.code, ErrorCode::Corrupt);

        let mut save = sample_save();
        save.role_map.push(RoleEntry {
            role: "feat:missing/face".to_owned(),
            entity: EntityRef::Face(42),
        });
        let bytes = encode(&save);
        let error = decode(&bytes).expect_err("dangling role entity must fail");
        assert_eq!(error.code, ErrorCode::Corrupt);
    }

    #[test]
    fn non_canonical_role_order_is_rejected() {
        let save = sample_save();
        let bytes = encode(&save);
        let mut mutated = bytes.clone();
        let marker = b"feat:base/top";
        let position = mutated
            .windows(marker.len())
            .position(|window| window == marker)
            .expect("role token in payload");
        mutated[position..position + marker.len()].copy_from_slice(b"feat:zzzz/top");
        let error = decode(&mutated).expect_err("unsorted role map must fail");
        assert_eq!(error.code, ErrorCode::Corrupt);
    }

    #[test]
    fn malformed_encoded_fields_are_rejected() {
        let mut save = sample_save();
        let bytes = encode(&save);
        let (face_payload_start, face_payload_len) = locate_section(&bytes, b"FACE");
        let first_face = &bytes[face_payload_start..face_payload_start + face_payload_len];
        assert!(first_face.len() > 5);

        let mut bad_bool = bytes.clone();
        let reversed_offset = face_payload_start + face_payload_len - 1;
        bad_bool[reversed_offset] = 2;
        assert_code(&bad_bool, "X3_CORRUPT");

        let mut bad_section_len = bytes.clone();
        let section_len_offset = face_payload_start - 4;
        bad_section_len[section_len_offset..section_len_offset + 4]
            .copy_from_slice(&(u32::try_from(face_payload_len - 1).unwrap()).to_le_bytes());
        let error = decode(&bad_section_len).expect_err("short section truncates its payload");
        assert_eq!(error.code, ErrorCode::Truncated);

        save.history[0].feature = "bad".to_owned();
        let bytes = encode(&save);
        let (hist_payload_start, _) = locate_section(&bytes, b"HIST");
        let mut bad_utf8 = bytes.clone();
        bad_utf8[hist_payload_start + 8] = 0xff;
        assert_code(&bad_utf8, "X3_CORRUPT");
    }

    fn locate_section_tag(bytes: &[u8], tag: &[u8; 4]) -> (usize, usize) {
        let position = bytes
            .windows(4)
            .position(|window| window == tag)
            .expect("section tag present");
        (position, position + 4)
    }

    fn locate_section(bytes: &[u8], tag: &[u8; 4]) -> (usize, usize) {
        let (_, len_offset) = locate_section_tag(bytes, tag);
        let len = u32::from_le_bytes([
            bytes[len_offset],
            bytes[len_offset + 1],
            bytes[len_offset + 2],
            bytes[len_offset + 3],
        ]) as usize;
        (len_offset + 4, len)
    }

    #[test]
    fn large_declared_count_is_rejected_without_allocation_panic() {
        let save = sample_save();
        let bytes = encode(&save);
        let (curves_payload_start, _) = locate_section(&bytes, b"CURV");
        let mut mutated = bytes.clone();
        mutated[curves_payload_start..curves_payload_start + 4]
            .copy_from_slice(&u32::MAX.to_le_bytes());
        let error = decode(&mutated).expect_err("huge count must fail");
        assert_eq!(error.code, ErrorCode::Truncated);
    }
}
