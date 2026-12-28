//! Display and inspect ordinary STL project entries without constructing BRep.
use crate::{Core, Error, Inputs, Result, portable};
use glam::DVec3;
use serde_json::{Value, json};
use std::{path::Path, sync::Arc};
use tokio::sync::watch;

pub(crate) const FORMAT: &str = "cadpad-stl-surfaces-v2";
pub(crate) const LEGACY_FORMAT: &str = "cadpad-stl-surfaces-v1";

pub(crate) fn is_mesh(model: &Value) -> bool {
    matches!(
        model["parts"][0]["geometry_fingerprint"]["format"].as_str(),
        Some(FORMAT | LEGACY_FORMAT)
    )
}

/// Structural validation of one STL asset (plan I02): format, size, finite
/// coordinates, degenerate facets, open boundaries, non-manifold edges and
/// regions, and whether the stored facet normals are present and agree with the
/// winding. It reads the bytes and never changes them.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct StlValidationReport {
    /// `binary` or `ascii`.
    pub format: String,
    pub bytes: usize,
    pub triangles: usize,
    /// Undirected vertex pairs over every facet, collapsed ones included.
    pub unique_edges: usize,
    pub degenerate_triangles: usize,
    /// Edges used by one facet: the open boundary of the surface.
    pub open_boundary_edges: usize,
    /// Edges used by three or more facets.
    pub non_manifold_edges: usize,
    /// Connected surface pieces that meet a non-manifold edge.
    pub non_manifold_regions: usize,
    /// Facets that state no normal: the stored normal is zero length.
    pub missing_normals: usize,
    /// Facets whose stored normal points against their winding.
    pub disagreeing_normals: usize,
    /// Every edge is shared by exactly two facets.
    pub closed: bool,
    pub finite_coordinates: bool,
    pub min_mm: [f64; 3],
    pub max_mm: [f64; 3],
}

impl StlValidationReport {
    /// Extent of the mesh along each axis, in millimetres.
    pub fn size_mm(&self) -> [f64; 3] {
        std::array::from_fn(|axis| self.max_mm[axis] - self.min_mm[axis])
    }
}

/// Units an STL import says its coordinates are in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StlUnits {
    #[default]
    Millimetres,
    Centimetres,
    Metres,
    Inches,
}

impl StlUnits {
    /// Millimetres one unit of this kind is worth.
    pub fn millimetres_per_unit(self) -> f64 {
        match self {
            Self::Millimetres => 1.0,
            Self::Centimetres => 10.0,
            Self::Metres => 1000.0,
            Self::Inches => 25.4,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Millimetres => "mm",
            Self::Centimetres => "cm",
            Self::Metres => "m",
            Self::Inches => "in",
        }
    }

    /// `mm`, `cm`, `m` or `in`, in any case.
    pub fn parse(unit: &str) -> Result<Self> {
        match unit.trim().to_ascii_lowercase().as_str() {
            "mm" => Ok(Self::Millimetres),
            "cm" => Ok(Self::Centimetres),
            "m" => Ok(Self::Metres),
            "in" | "inch" | "inches" => Ok(Self::Inches),
            _ => Err(Error::domain(
                "INVALID_REQUEST",
                "Choose mm, cm, m or in for the STL's units",
            )),
        }
    }
}

/// What an import chose about a new STL asset. Nothing here changes the bytes:
/// the file is stored as it was imported, and these are recorded beside it.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct StlImportOptions {
    pub units: StlUnits,
    /// Uniform scale applied after the unit factor.
    pub scale: f64,
    /// Placement recorded with the asset, in millimetres.
    pub translate_mm: [f64; 3],
    /// Rotation axis through the origin; need not be unit length.
    pub rotate_axis: [f64; 3],
    /// Rotation angle about `rotate_axis`, in degrees.
    pub rotate_angle_deg: f64,
}

impl Default for StlImportOptions {
    fn default() -> Self {
        Self {
            units: StlUnits::Millimetres,
            scale: 1.0,
            translate_mm: [0.0; 3],
            rotate_axis: [0.0, 0.0, 1.0],
            rotate_angle_deg: 0.0,
        }
    }
}

/// The immutable record of an imported STL asset: the digest of the bytes as
/// they were imported, what the import chose about units, scale and transform,
/// and what the bytes validated as.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct StlAssetRecord {
    /// Digest of the stored bytes, which import never rewrites.
    pub digest: String,
    pub bytes: usize,
    /// `binary` or `ascii`.
    pub format: String,
    /// The chosen unit, as `mm`, `cm`, `m` or `in`.
    pub units: String,
    /// Millimetres one unit of the file is worth.
    pub millimetres_per_unit: f64,
    /// Uniform scale chosen at import, applied after the unit factor.
    pub scale: f64,
    pub translate_mm: [f64; 3],
    pub rotate_axis: [f64; 3],
    pub rotate_angle_deg: f64,
    pub validation: StlValidationReport,
}

impl StlAssetRecord {
    /// Millimetres one stored coordinate becomes once the unit factor and the
    /// chosen scale are applied.
    pub fn millimetres_per_coordinate(&self) -> f64 {
        self.millimetres_per_unit * self.scale
    }

    /// The mesh's size in millimetres once the recorded scale is applied.
    pub fn scaled_size_mm(&self) -> [f64; 3] {
        let factor = self.millimetres_per_coordinate();
        self.validation.size_mm().map(|extent| extent * factor)
    }
}

/// Validate an STL and record the import choices (plan I02). The asset stays
/// immutable: its digest is the digest of `bytes` unchanged, the file is not
/// rewritten, and the recorded scale and transform take effect where the mesh
/// is placed or exported.
pub fn import_stl_asset(bytes: &[u8], options: &StlImportOptions) -> Result<StlAssetRecord> {
    if !options.scale.is_finite() || options.scale <= 0.0 {
        return Err(Error::domain(
            "INVALID_REQUEST",
            "STL import scale must be a positive finite number",
        ));
    }
    if !options.translate_mm.iter().all(|axis| axis.is_finite()) {
        return Err(Error::domain(
            "INVALID_REQUEST",
            "STL import translate_mm must contain only finite millimetres",
        ));
    }
    let axis_length = options.rotate_axis.iter().map(|v| v * v).sum::<f64>().sqrt();
    if !options.rotate_angle_deg.is_finite()
        || !axis_length.is_finite()
        || (options.rotate_angle_deg != 0.0 && axis_length <= f64::EPSILON)
    {
        return Err(Error::domain(
            "INVALID_REQUEST",
            "STL import rotation needs a finite angle and an axis of non-zero length",
        ));
    }
    let validation = validate_stl(bytes)?;
    let factor = options.units.millimetres_per_unit() * options.scale;
    let overflows = validation
        .min_mm
        .iter()
        .chain(&validation.max_mm)
        .any(|coordinate| !((coordinate * factor) as f32).is_finite());
    if overflows {
        return Err(Error::domain(
            "INVALID_REQUEST",
            "The unit and scale would push STL coordinates beyond the float32 range",
        ));
    }
    Ok(StlAssetRecord {
        digest: portable::bytes_hash(bytes),
        bytes: bytes.len(),
        format: validation.format.clone(),
        units: options.units.as_str().to_owned(),
        millimetres_per_unit: options.units.millimetres_per_unit(),
        scale: options.scale,
        translate_mm: options.translate_mm,
        rotate_axis: options.rotate_axis,
        rotate_angle_deg: options.rotate_angle_deg,
        validation,
    })
}

/// Stream one STL's facets: the stored normal of each facet (when the file
/// states one) and its three corners. Returns the format and the facet count.
fn visit_facets(
    bytes: &[u8],
    mut facet: impl FnMut(Option<DVec3>, [[f32; 3]; 3]) -> Result<()>,
) -> Result<(&'static str, usize)> {
    if bytes.len() >= 84 {
        let count = u32::from_le_bytes(bytes[80..84].try_into().unwrap()) as u64;
        if count > 0 && 84u64.saturating_add(count.saturating_mul(50)) == bytes.len() as u64 {
            for index in 0..count as usize {
                let start = 84 + index * 50;
                let record = &bytes[start..start + 50];
                let mut values = [0f32; 12];
                for (slot, value) in values.iter_mut().enumerate() {
                    let at = slot * 4;
                    *value = f32::from_le_bytes(record[at..at + 4].try_into().unwrap());
                }
                let normal = DVec3::new(
                    f64::from(values[0]),
                    f64::from(values[1]),
                    f64::from(values[2]),
                );
                let corners = std::array::from_fn(|corner| {
                    std::array::from_fn(|axis| values[3 + corner * 3 + axis])
                });
                facet(normal.is_finite().then_some(normal), corners)?;
            }
            return Ok(("binary", count as usize));
        }
    }
    let text = String::from_utf8_lossy(bytes);
    if !text.to_ascii_lowercase().contains("facet") {
        return Err(Error::domain(
            "INVALID_GEOMETRY",
            "STL is neither a valid binary nor ASCII mesh",
        ));
    }
    let mut normal = None;
    let mut corners = [[0f32; 3]; 3];
    let mut corner = 0usize;
    let mut facets = 0usize;
    for line in text.lines() {
        let line = line.trim();
        let lower = line.to_ascii_lowercase();
        if lower.starts_with("facet normal") {
            let mut values = line.split_whitespace().skip(2).filter_map(|v| v.parse::<f64>().ok());
            normal = values.next().zip(values.next()).zip(values.next()).and_then(
                |((x, y), z)| {
                    let normal = DVec3::new(x, y, z);
                    normal.is_finite().then_some(normal)
                },
            );
        } else if lower.starts_with("vertex") {
            let mut values = line.split_whitespace().skip(1);
            let point = [
                values.next().and_then(|v| v.parse::<f64>().ok()),
                values.next().and_then(|v| v.parse::<f64>().ok()),
                values.next().and_then(|v| v.parse::<f64>().ok()),
            ];
            let Some(point) = point[0].zip(point[1]).zip(point[2]).map(|((x, y), z)| [x, y, z])
            else {
                return Err(Error::domain(
                    "INVALID_GEOMETRY",
                    "ASCII STL vertex is malformed",
                ));
            };
            corners[corner] = point.map(|value| value as f32);
            corner += 1;
            if corner == 3 {
                facet(normal.take(), corners)?;
                facets += 1;
                corner = 0;
            }
        }
    }
    if facets == 0 || corner != 0 {
        return Err(Error::domain(
            "INVALID_GEOMETRY",
            "ASCII STL has no usable triangles",
        ));
    }
    Ok(("ascii", facets))
}

/// Validate an STL asset (plan I02). Non-finite coordinates, a size over the
/// asset limit and bytes that are not an STL are refused; everything else is
/// reported so the caller can decide: degenerate facets, open boundaries,
/// non-manifold edges and regions, and facet normals that are absent or point
/// against the winding. Edges are undirected vertex pairs counted over every
/// facet as written, collapsed ones included.
pub fn validate_stl(bytes: &[u8]) -> Result<StlValidationReport> {
    if bytes.len() > portable::ASSET_LIMIT {
        return Err(Error::domain(
            "RESOURCE_LIMIT",
            "STL exceeds the asset size limit",
        ));
    }
    struct Adjacent {
        count: u32,
        first: u32,
    }
    let mut parents: Vec<usize> = Vec::new();
    let mut edges = ahash::AHashMap::<EdgeKey, Adjacent>::new();
    let mut min = [f64::INFINITY; 3];
    let mut max = [f64::NEG_INFINITY; 3];
    let mut degenerate = 0usize;
    let mut missing_normals = 0usize;
    let mut disagreeing_normals = 0usize;
    let mut total = 0usize;
    let (format, triangles) = visit_facets(bytes, |normal, corners| {
        let index = total;
        total += 1;
        parents.push(index);
        let points = corners.map(|corner| DVec3::from_array(corner.map(f64::from)));
        for point in points {
            if !point.is_finite() {
                return Err(Error::domain(
                    "INVALID_GEOMETRY",
                    "STL coordinates are not finite",
                ));
            }
            for axis in 0..3 {
                min[axis] = min[axis].min(point[axis]);
                max[axis] = max[axis].max(point[axis]);
            }
        }
        let [a, b, c] = points;
        let cross = (b - a).cross(c - a);
        let length = cross.length();
        match normal {
            Some(normal) if normal.length_squared() > 0.0 => {
                if length > 0.0 && normal.normalize().dot(cross / length) < 0.9 {
                    disagreeing_normals += 1;
                }
            }
            _ => missing_normals += 1,
        }
        if length == 0.0 {
            // A collapsed facet is counted, and its edges are counted as
            // written: a repeated vertex leaves a self-edge, which reads as a
            // boundary edge exactly as the fixture manifest states.
            degenerate += 1;
        }
        let keys = corners.map(vertex_key);
        for (start, end) in [(0, 1), (1, 2), (2, 0)] {
            let adjacent = edges
                .entry(edge_key(keys[start], keys[end]))
                .or_insert(Adjacent {
                    count: 0,
                    first: index as u32,
                });
            adjacent.count = adjacent.count.saturating_add(1);
            let other = adjacent.first as usize;
            if other != index {
                let (x, y) = (
                    root(&mut parents, index),
                    root(&mut parents, other),
                );
                parents[x.max(y)] = x.min(y);
            }
        }
        Ok(())
    })?;
    let mut open_boundary_edges = 0usize;
    let mut non_manifold_edges = 0usize;
    let mut regions = std::collections::BTreeSet::new();
    for adjacent in edges.values() {
        match adjacent.count {
            1 => open_boundary_edges += 1,
            2 => {}
            _ => {
                non_manifold_edges += 1;
                // Every facet sharing this edge was joined to the first one, so
                // one root names the piece of surface the edge belongs to.
                regions.insert(root(&mut parents, adjacent.first as usize));
            }
        }
    }
    Ok(StlValidationReport {
        format: format.to_owned(),
        bytes: bytes.len(),
        triangles,
        unique_edges: edges.len(),
        degenerate_triangles: degenerate,
        open_boundary_edges,
        non_manifold_edges,
        non_manifold_regions: regions.len(),
        missing_normals,
        disagreeing_normals,
        closed: open_boundary_edges == 0 && non_manifold_edges == 0,
        finite_coordinates: true,
        min_mm: min,
        max_mm: max,
    })
}

/// Receives little-endian vertex triples for batches of preview triangles.
pub type StlPreviewSink = Arc<dyn Fn(Vec<u8>) + Send + Sync>;

pub(crate) struct Source {
    pub digest: String,
    pub bytes: Option<Vec<u8>>,
    pub preview: Option<StlPreviewSink>,
}

impl Source {
    pub(crate) fn stored(digest: String) -> Self {
        Self {
            digest,
            bytes: None,
            preview: None,
        }
    }
}

/// Pack the endpoint bits in lexicographic order so sorting preserves edge IDs.
type EdgeKey = [u64; 3];

fn edge_key(a: [u32; 3], b: [u32; 3]) -> EdgeKey {
    let (a, b) = if a <= b { (a, b) } else { (b, a) };
    [
        (u64::from(a[0]) << 32) | u64::from(a[1]),
        (u64::from(a[2]) << 32) | u64::from(b[0]),
        (u64::from(b[1]) << 32) | u64::from(b[2]),
    ]
}
type Triangle = [[f32; 3]; 3];

fn points(triangle: Triangle) -> [DVec3; 3] {
    triangle.map(|point| DVec3::from_array(point.map(f64::from)))
}

fn cross(triangle: Triangle) -> DVec3 {
    let [a, b, c] = points(triangle);
    (b - a).cross(c - a)
}

fn vertex_key(point: [f32; 3]) -> [u32; 3] {
    point.map(|coordinate| {
        if coordinate == 0. {
            0
        } else {
            coordinate.to_bits()
        }
    })
}

fn root(parents: &mut [usize], mut index: usize) -> usize {
    while parents[index] != index {
        parents[index] = parents[parents[index]];
        index = parents[index];
    }
    index
}

fn check_cancel(cancel: &watch::Receiver<bool>) -> Result<()> {
    if *cancel.borrow() {
        return Err(Error::domain("CANCELLED", "STL operation cancelled"));
    }
    Ok(())
}

fn read_mesh(blob: &Path, digest: &str) -> Result<Vec<u8>> {
    if !portable::valid_hash(digest) {
        return Err(Error::domain(
            "INVALID_GEOMETRY",
            "Invalid STL asset digest",
        ));
    }
    let bytes = portable::read_bounded(&blob.join(digest), portable::ASSET_LIMIT)?;
    if portable::bytes_hash(&bytes) != digest {
        return Err(Error::domain(
            "INVALID_GEOMETRY",
            "STL asset checksum differs",
        ));
    }
    Ok(bytes)
}

fn topology(
    triangles: &[Triangle],
    normals: &[[f32; 3]],
    with_edges: bool,
    cancel: &watch::Receiver<bool>,
) -> Result<(Vec<usize>, Vec<EdgeKey>)> {
    struct Adjacent {
        first: u32,
        count: u8,
        sharp: bool,
    }
    const CREASE_NORMAL_DOT: f64 = 0.906307787; // cos(25 degrees)
    let mut parents: Vec<_> = (0..triangles.len()).collect();
    // A closed manifold has three facet edges for every two unique edges.
    let edge_capacity = triangles.len() + triangles.len() / 2;
    let mut edges = ahash::AHashMap::<EdgeKey, Adjacent>::with_capacity(edge_capacity);
    for (index, triangle) in triangles.iter().enumerate() {
        if index % 4096 == 0 {
            check_cancel(cancel)?;
        }
        let keys = triangle.map(vertex_key);
        let lhs = DVec3::from_array(normals[index].map(f64::from));
        for (a, b) in [(0, 1), (1, 2), (2, 0)] {
            let edge = edge_key(keys[a], keys[b]);
            let adjacent = edges.entry(edge).or_insert(Adjacent {
                first: index as u32,
                count: 0,
                sharp: false,
            });
            adjacent.count = adjacent.count.saturating_add(1);
            let previous = adjacent.first as usize;
            if previous == index {
                continue;
            }
            // Shared endpoints supply the plane offset. Keep gently curved
            // surfaces tessellated rather than smoothing across their bends.
            let rhs = DVec3::from_array(normals[previous].map(f64::from));
            // Suppress tessellation seams on smooth facets and tolerate
            // inconsistent STL winding along a common plane.
            if with_edges && lhs.dot(rhs).abs() < CREASE_NORMAL_DOT {
                adjacent.sharp = true;
            }
            // Rotated float coordinates round independently per triangle, so
            // coplanar facets can differ by a few ulps. Merge within a small
            // angular tolerance; curved facets differ far more.
            if lhs.cross(rhs).length_squared() <= 1e-10 {
                let a = root(&mut parents, index);
                let b = root(&mut parents, previous);
                parents[a.max(b)] = a.min(b);
            }
        }
    }
    let surfaces = (0..parents.len())
        .map(|index| root(&mut parents, index))
        .collect();
    let mut boundaries = Vec::new();
    if with_edges {
        boundaries.extend(edges.into_iter().filter_map(|(edge, adjacent)| {
            (adjacent.count != 2 || adjacent.sharp).then_some(edge)
        }));
        boundaries.sort_unstable();
    }
    Ok((surfaces, boundaries))
}

#[derive(Default)]
struct Stats {
    min: Option<DVec3>,
    max: Option<DVec3>,
    area: f64,
    weighted_center: DVec3,
}

impl Stats {
    fn add(&mut self, triangle: Triangle, area: f64) {
        let [a, b, c] = points(triangle);
        let min = a.min(b).min(c);
        let max = a.max(b).max(c);
        self.min = Some(self.min.map_or(min, |old| old.min(min)));
        self.max = Some(self.max.map_or(max, |old| old.max(max)));
        self.area += area;
        self.weighted_center += (a + b + c) * (area / 3.);
    }

    fn bounds(&self) -> Value {
        let (min, max) = (self.min.unwrap(), self.max.unwrap());
        json!({"min":min.to_array(),"max":max.to_array(),"size":(max-min).to_array()})
    }

    fn center(&self) -> [f64; 3] {
        (self.weighted_center / self.area).to_array()
    }
}

fn buffer(cache: &Path, bytes: &[u8]) -> Result<Value> {
    let digest = portable::bytes_hash(bytes);
    let handle = format!("{digest}.bin");
    portable::atomic_write_display_buffer(cache, &handle, bytes)?;
    Ok(json!({"handle":handle,"bytes":bytes.len(),"sha256":digest}))
}

/// Publish one STL's display buffers. The validation report reads the file on
/// its own, so it is made alongside them.
fn publish(
    bytes: &[u8],
    cache: &Path,
    entry: &str,
    digest: &str,
    revision: &str,
    inputs: &Inputs,
    with_edges: bool,
    cancel: &watch::Receiver<bool>,
    preview: Option<&StlPreviewSink>,
) -> Result<Value> {
    std::thread::scope(|scope| {
        let validation = scope.spawn(|| validate_stl(bytes));
        let mut model = publish_mesh(
            bytes, cache, entry, digest, revision, inputs, with_edges, cancel, preview,
        )?;
        // The validation report travels with the published mesh so a reader can
        // see open boundaries, degenerate facets and non-manifold regions without
        // re-reading the file. It is a report, not a gate: publication already
        // refused non-finite and unusable files.
        model["parts"][0]["mesh"]["validation"] = json!(joined(validation)?);
        Ok(model)
    })
}

fn joined<T>(work: std::thread::ScopedJoinHandle<'_, Result<T>>) -> Result<T> {
    work.join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
}

fn publish_mesh(
    bytes: &[u8],
    cache: &Path,
    entry: &str,
    digest: &str,
    revision: &str,
    inputs: &Inputs,
    with_edges: bool,
    cancel: &watch::Receiver<bool>,
    preview: Option<&StlPreviewSink>,
) -> Result<Value> {
    let mut triangles = Vec::new();
    let mut normals = Vec::new();
    let mut stats = Stats::default();
    let mut triangle = [[0.; 3]; 3];
    let mut corner = 0;
    let mut seen = 0usize;
    // Bound IPC and preview memory even when the source has millions of facets.
    const FIRST_BATCH: usize = 1024;
    const BATCH: usize = 16384;
    const PREVIEW_LIMIT: usize = FIRST_BATCH + BATCH * 8;
    let mut sent = 0;
    let mut send_preview = |triangles: &[Triangle], finished: bool| {
        let Some(send) = preview else { return };
        let end = triangles.len().min(PREVIEW_LIMIT);
        let batch = if sent == 0 { FIRST_BATCH } else { BATCH };
        if end == sent || (!finished && end - sent < batch) {
            return;
        }
        let mut bytes = Vec::with_capacity((end - sent) * 36);
        for triangle in &triangles[sent..end] {
            for &coordinate in triangle.iter().flatten() {
                bytes.extend_from_slice(&coordinate.to_le_bytes());
            }
        }
        sent = end;
        send(bytes);
    };
    portable::visit_stl(bytes, |point| {
        let point = point.map(|axis| axis as f32);
        if point.iter().any(|axis| !axis.is_finite()) {
            return Err(Error::domain(
                "INVALID_GEOMETRY",
                "STL exceeds the display coordinate range",
            ));
        }
        triangle[corner] = point;
        corner = (corner + 1) % 3;
        if corner == 0 {
            seen += 1;
            if seen % 4096 == 0 {
                check_cancel(cancel)?;
            }
            let cross = cross(triangle);
            let magnitude = cross.length();
            if magnitude > 0. {
                stats.add(triangle, magnitude / 2.);
                triangles.push(triangle);
                send_preview(&triangles, false);
                normals.push((cross / magnitude).to_array().map(|axis| axis as f32));
            }
        }
        Ok(())
    })?;
    if triangles.is_empty() {
        return Err(Error::domain(
            "INVALID_GEOMETRY",
            "STL has no nondegenerate triangles",
        ));
    }
    send_preview(&triangles, true);
    let (surfaces, segments) = topology(&triangles, &normals, with_edges, cancel)?;
    let mut counts = vec![0u32; triangles.len()];
    for &surface in &surfaces {
        counts[surface] += 1;
    }
    let mut offset = 0usize;
    let mut next: Vec<_> = counts
        .iter()
        .map(|&count| {
            let start = offset;
            offset += count as usize;
            start
        })
        .collect();
    let mut order = vec![0; triangles.len()];
    for (index, surface) in surfaces.into_iter().enumerate() {
        order[next[surface]] = index;
        next[surface] += 1;
    }
    counts.retain(|&count| count > 0);

    // Hashing and writing the three large buffers takes longer than filling them.
    let (vertices, normal_buffer, indices) = std::thread::scope(|scope| {
        let vertices = scope.spawn(|| {
            let mut positions = Vec::with_capacity(order.len() * 36);
            for &index in &order {
                for coordinate in triangles[index].into_iter().flatten() {
                    positions.extend_from_slice(&coordinate.to_le_bytes());
                }
            }
            buffer(cache, &positions)
        });
        let normals = scope.spawn(|| {
            let mut normal_bytes = Vec::with_capacity(order.len() * 36);
            for &index in &order {
                let normal = normals[index].map(f32::to_le_bytes);
                for _ in 0..3 {
                    for coordinate in normal {
                        normal_bytes.extend_from_slice(&coordinate);
                    }
                }
            }
            buffer(cache, &normal_bytes)
        });
        let mut indices = Vec::with_capacity(triangles.len() * 12);
        for index in 0..(triangles.len() as u32 * 3) {
            indices.extend_from_slice(&index.to_le_bytes());
        }
        let indices = buffer(cache, &indices)?;
        Ok::<_, Error>((joined(vertices)?, joined(normals)?, indices))
    })?;
    let spans: Vec<_> = counts.iter().copied().flat_map(u32::to_le_bytes).collect();
    let empty = buffer(cache, &[])?;
    let edge_count = segments.len();
    let edges = if edge_count == 0 {
        empty.clone()
    } else {
        let mut points = Vec::with_capacity(edge_count * 24);
        for edge in segments {
            for pair in edge {
                points.extend_from_slice(&((pair >> 32) as u32).to_le_bytes());
                points.extend_from_slice(&(pair as u32).to_le_bytes());
            }
        }
        buffer(cache, &points)?
    };
    let edge_spans = 1u32.to_le_bytes().repeat(edge_count);
    let bounds = stats.bounds();
    let name = entry.rsplit('/').next().unwrap_or(entry);
    let dimensions: Vec<_> = ["x", "y", "z"].into_iter().enumerate().map(|(i, axis)| {
        json!({"id":format!("model:{axis}"),"kind":"overall","axis":axis,"value":bounds["size"][i],"unit":"mm"})
    }).collect();
    let mut model = json!({"stl_center":stats.center(),"parts":[{
        "id":"model","name":name,"instance_id":"model","position":[0,0,0],
        "bounds":bounds,"volume":null,"area":stats.area,"shape_kind":"Mesh",
        "face_count":counts.len(),"edge_count":edge_count,"features":{},"accuracy":"mesh","units":"mm",
        "geometry_fingerprint":{"format":if with_edges { FORMAT } else { LEGACY_FORMAT },"sha256":digest},"dimensions":dimensions,
        "source":{"file":entry,"line":1},
        "mesh":{"format":crate::artifacts::MESH_FORMAT,"tolerance_mm":if with_edges { json!(1e-5) } else { json!(0) },
            "buffers":{"vertices":vertices,"obj_vertices":vertices,"normals":normal_buffer,
                "triangles":indices,"edges":edges,"triangles_per_face":buffer(cache,&spans)?,
                "segments_per_edge":if edge_count == 0 { empty.clone() } else { buffer(cache,&edge_spans)? },
                "edge_types":if edge_count == 0 { empty } else { buffer(cache,&vec![0;edge_spans.len()])? },
                "face_types":buffer(cache,&vec![0;spans.len()])?}}
    }],"parameters":{},"annotations":[],"units":"mm","revision":revision,"dependencies":inputs.dependencies});
    let mesh = &mut model["parts"][0]["mesh"];
    mesh["face_ids"] = Value::Array(
        (0..counts.len())
            .map(|index| Value::String(format!("face:{index}")))
            .collect(),
    );
    mesh["edge_ids"] = Value::Array(
        (0..edge_count)
            .map(|index| Value::String(format!("edge:{index}")))
            .collect(),
    );
    let records = crate::annotations::decode(&inputs.annotations)?;
    model["annotations"] = crate::annotations::reproject(&records, &model)?.ok_or_else(|| {
        Error::domain(
            "UNSUPPORTED_OPERATION",
            "STL measurements require mesh points or bounds",
        )
    })?;
    Ok(model)
}

impl Core {
    pub(crate) async fn publish_stl(
        &self,
        workspace: &str,
        revision: &str,
        inputs: Inputs,
        entry: String,
        source: Source,
        with_edges: bool,
        cancel: watch::Receiver<bool>,
    ) -> Result<Value> {
        let cache = self.root.join("artifacts").join(workspace).join(revision);
        let blobs = self.root.join("blobs");
        let revision = revision.to_owned();
        tokio::task::spawn_blocking(move || {
            check_cancel(&cancel)?;
            std::fs::create_dir_all(&cache)?;
            let _lease = crate::cache::Lease::shared(&cache)?;
            let Source {
                digest,
                bytes,
                preview,
            } = source;
            let bytes = match bytes {
                Some(bytes) => bytes,
                None => read_mesh(&blobs, &digest)?,
            };
            publish(
                &bytes,
                &cache,
                &entry,
                &digest,
                &revision,
                &inputs,
                with_edges,
                &cancel,
                preview.as_ref(),
            )
        })
        .await
        .map_err(|_| Error::domain("INVALID_GEOMETRY", "STL publication failed"))?
    }
}

fn read_vertices(bytes: &[u8]) -> impl Iterator<Item = Triangle> + '_ {
    bytes.chunks_exact(36).map(|triangle| {
        std::array::from_fn(|vertex| {
            std::array::from_fn(|axis| {
                let at = vertex * 12 + axis * 4;
                f32::from_le_bytes(triangle[at..at + 4].try_into().unwrap())
            })
        })
    })
}

enum Selection<'a> {
    Part,
    Surface(&'a [u8]),
    Edge([DVec3; 2]),
}

#[derive(serde::Serialize, schemars::JsonSchema)]
pub(crate) struct EdgeTraceReply {
    revision: String,
    accuracy: crate::geometry::Accuracy,
    units: crate::geometry::Units,
    edges: Vec<EdgeTrace>,
}

#[derive(serde::Serialize, schemars::JsonSchema)]
struct EdgeTrace {
    reference: crate::tools::Entity,
    endpoints: [[f64; 3]; 2],
    classification: EdgeClassification,
    incident_triangle_count: usize,
    /// Up to eight incident triangles, with face IDs usable in inspect.
    incident_triangles: Vec<IncidentTriangle>,
    /// Unsigned angle between the two facet planes, ignoring STL winding.
    plane_angle_degrees: Option<f64>,
}

#[derive(serde::Serialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
enum EdgeClassification {
    Open,
    Coplanar,
    Crease,
    NonManifold,
}

#[derive(Clone, serde::Serialize, schemars::JsonSchema)]
struct IncidentTriangle {
    face_id: String,
    normal: [f64; 3],
}

#[derive(Default)]
struct EdgeIncidence {
    count: usize,
    triangles: Vec<IncidentTriangle>,
}

fn trace_edges<'a>(
    revision: &str,
    refs: &[Value],
    spans: &[usize],
    vertices: &[u8],
    selected: impl Fn(&Value) -> Result<Selection<'a>>,
    cancel: &watch::Receiver<bool>,
) -> Result<Value> {
    let key = |endpoints: [DVec3; 2]| {
        let [a, b] = endpoints.map(|p| vertex_key(p.as_vec3().to_array()));
        edge_key(a, b)
    };
    let mut incidence = ahash::AHashMap::<EdgeKey, EdgeIncidence>::new();
    let mut selections = Vec::with_capacity(refs.len());
    for reference in refs {
        let Selection::Edge(endpoints) = selected(reference)? else {
            return Err(Error::domain(
                "INVALID_REQUEST",
                "Select STL edges to trace",
            ));
        };
        incidence.entry(key(endpoints)).or_default();
        selections.push((serde_json::from_value(reference.clone())?, endpoints));
    }
    let mut face = 0;
    for (index, triangle) in read_vertices(vertices).enumerate() {
        if index % 4096 == 0 {
            check_cancel(cancel)?;
        }
        if index == spans[face + 1] {
            face += 1;
        }
        let [a, b, c] = triangle.map(vertex_key);
        for edge in [edge_key(a, b), edge_key(b, c), edge_key(c, a)] {
            if let Some(found) = incidence.get_mut(&edge) {
                found.count += 1;
                if found.triangles.len() < 8 {
                    found.triangles.push(IncidentTriangle {
                        face_id: format!("face:{face}"),
                        normal: cross(triangle).normalize().to_array(),
                    });
                }
            }
        }
    }
    let edges = selections
        .into_iter()
        .map(|(reference, endpoints)| {
            let found = &incidence[&key(endpoints)];
            let (classification, plane_angle_degrees) = match found.count {
                0 => {
                    return Err(Error::domain(
                        "ARTIFACT_CORRUPT",
                        "STL edge has no incident triangles",
                    ));
                }
                1 => (EdgeClassification::Open, None),
                2 => {
                    let a = DVec3::from_array(found.triangles[0].normal);
                    let b = DVec3::from_array(found.triangles[1].normal);
                    let sine = a.cross(b).length();
                    let angle = sine.atan2(a.dot(b).abs()).to_degrees();
                    let classification = if sine <= 1e-7 {
                        EdgeClassification::Coplanar
                    } else {
                        EdgeClassification::Crease
                    };
                    (classification, Some(angle))
                }
                _ => (EdgeClassification::NonManifold, None),
            };
            Ok(EdgeTrace {
                reference,
                endpoints: endpoints.map(|point| point.to_array()),
                classification,
                incident_triangle_count: found.count,
                incident_triangles: found.triangles.clone(),
                plane_angle_degrees,
            })
        })
        .collect::<Result<_>>()?;
    Ok(json!(EdgeTraceReply {
        revision: revision.into(),
        accuracy: crate::geometry::Accuracy::Mesh,
        units: crate::geometry::Units::Millimetres,
        edges
    }))
}

/// The faces that share an edge with each requested face: id, normal, extent
/// along the model axes and the length of the shared border.
fn face_neighbors<'a>(
    refs: &[Value],
    spans: &[usize],
    vertices: &[u8],
    selected: impl Fn(&Value) -> Result<Selection<'a>>,
) -> Result<Value> {
    let mut owner = vec![0usize; *spans.last().unwrap()];
    for face in 0..spans.len() - 1 {
        owner[spans[face]..spans[face + 1]].fill(face);
    }
    let mut by_edge = ahash::AHashMap::<EdgeKey, Vec<usize>>::new();
    for (index, triangle) in read_vertices(vertices).enumerate() {
        let keys = triangle.map(vertex_key);
        for (a, b) in [(0, 1), (1, 2), (2, 0)] {
            let faces = by_edge.entry(edge_key(keys[a], keys[b])).or_default();
            if !faces.contains(&owner[index]) {
                faces.push(owner[index]);
            }
        }
    }
    let mut reply = Vec::with_capacity(refs.len());
    for reference in refs {
        let Selection::Surface(face) = selected(reference)? else {
            return Err(Error::domain("INVALID_REQUEST", "Select STL faces"));
        };
        let own = reference["entity_id"]
            .as_str()
            .and_then(|id| id.strip_prefix("face:"))
            .and_then(|index| index.parse::<usize>().ok())
            .unwrap_or(usize::MAX);
        let mut shared = std::collections::BTreeMap::<usize, f64>::new();
        for triangle in read_vertices(face) {
            let [a, b, c] = points(triangle);
            let keys = triangle.map(vertex_key);
            for ((x, y), (p, q)) in
                [(0, 1), (1, 2), (2, 0)]
                    .into_iter()
                    .zip([(a, b), (b, c), (c, a)])
            {
                for &other in &by_edge[&edge_key(keys[x], keys[y])] {
                    if other != own {
                        *shared.entry(other).or_default() += p.distance(q);
                    }
                }
            }
        }
        let neighbors: Vec<Value> = shared
            .into_iter()
            .map(|(other, border)| {
                let triangles = &vertices[spans[other] * 36..spans[other + 1] * 36];
                let mut stats = Stats::default();
                for triangle in read_vertices(triangles) {
                    stats.add(triangle, cross(triangle).length() / 2.);
                }
                let first = read_vertices(triangles)
                    .next()
                    .map(cross)
                    .unwrap_or_default();
                json!({"face_id":format!("face:{other}"),
                    "normal":first.normalize_or_zero().to_array(),
                    "bounds":stats.bounds(),"area":stats.area,"shared_border_mm":border})
            })
            .collect();
        let mut stats = Stats::default();
        for triangle in read_vertices(face) {
            stats.add(triangle, cross(triangle).length() / 2.);
        }
        reply.push(
            json!({"face_id":reference["entity_id"],"bounds":stats.bounds(),"neighbors":neighbors}),
        );
    }
    Ok(json!(reply))
}

fn inspect(
    model: &Value,
    args: &Value,
    vertices: &[u8],
    counts: &[u8],
    edges: &[u8],
    method: &str,
    cancel: &watch::Receiver<bool>,
) -> Result<Value> {
    let revision = model["revision"].as_str().unwrap_or_default();
    let part = &model["parts"][0];
    let refs = args["entities"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let mut spans = vec![0];
    for count in counts.chunks_exact(4) {
        spans.push(spans.last().unwrap() + u32::from_le_bytes(count.try_into().unwrap()) as usize);
    }
    if spans.last().unwrap() * 36 != vertices.len() {
        return Err(Error::domain(
            "ARTIFACT_CORRUPT",
            "STL surface spans differ from vertex data",
        ));
    }
    let selected = |reference: &Value| -> Result<Selection<'_>> {
        if reference["revision"] == revision && reference["instance_id"] == "model" {
            if reference["entity_id"] == "part:0" {
                return Ok(Selection::Part);
            }
            if let Some((kind, index)) = reference["entity_id"]
                .as_str()
                .and_then(|id| id.split_once(':'))
                .and_then(|(kind, index)| Some((kind, index.parse::<usize>().ok()?)))
            {
                if kind == "face" && index < spans.len() - 1 {
                    return Ok(Selection::Surface(
                        &vertices[spans[index] * 36..spans[index + 1] * 36],
                    ));
                }
                if kind == "edge" && index < edges.len() / 24 {
                    let points = std::array::from_fn(|vertex| {
                        DVec3::from_array(std::array::from_fn(|axis| {
                            let offset = index * 24 + vertex * 12 + axis * 4;
                            f32::from_le_bytes(edges[offset..offset + 4].try_into().unwrap()) as f64
                        }))
                    });
                    return Ok(Selection::Edge(points));
                }
            }
        }
        Err(Error::domain(
            "STALE_ENTITY",
            "Unknown STL geometry selection",
        ))
    };
    if method == "trace_mesh_edges" {
        return trace_edges(revision, refs, &spans, vertices, selected, cancel);
    }
    if method == "mesh_edge_segments" {
        let segments = refs
            .iter()
            .map(|reference| match selected(reference)? {
                Selection::Edge(points) => Ok(points.map(|point| point.to_array())),
                _ => Err(Error::domain(
                    "INVALID_REQUEST",
                    "Select STL edges to match",
                )),
            })
            .collect::<Result<Vec<_>>>()?;
        return Ok(json!(segments));
    }
    if method == "mesh_face_neighbors" {
        return face_neighbors(refs, &spans, vertices, selected);
    }
    let mut result = json!({"revision":revision,"pose_version":args["pose_version"],"accuracy":"mesh","units":"mm"});
    if args["query"] == "distance" {
        use parry3d_f64::{
            math::{Pose, Vector},
            query,
            shape::{Segment, SharedShape, TriMesh},
        };
        if refs.len() != 2 {
            return Err(Error::domain(
                "STALE_ENTITY",
                "Distance needs two selections",
            ));
        }
        let lhs = selected(&refs[0])?;
        let rhs = selected(&refs[1])?;
        if matches!(lhs, Selection::Part) || matches!(rhs, Selection::Part) || refs[0] == refs[1] {
            result["distance"] = json!(0.);
            return Ok(result);
        }
        let as_shape = |selection| -> Result<SharedShape> {
            let vertices = match selection {
                Selection::Surface(vertices) => vertices,
                Selection::Edge([a, b]) => return Ok(SharedShape::new(Segment::new(a, b))),
                Selection::Part => unreachable!(),
            };
            let points = read_vertices(vertices)
                .flat_map(|triangle| triangle.map(|point| Vector::from_array(point.map(f64::from))))
                .collect();
            let indices = (0..(vertices.len() / 36) as u32)
                .map(|i| [i * 3, i * 3 + 1, i * 3 + 2])
                .collect();
            TriMesh::new(points, indices)
                .map(SharedShape::new)
                .map_err(|_| Error::domain("INVALID_GEOMETRY", "Could not measure STL triangles"))
        };
        let distance = query::distance(
            &Pose::IDENTITY,
            &*as_shape(lhs)?,
            &Pose::IDENTITY,
            &*as_shape(rhs)?,
        )
        .map_err(|_| {
            Error::domain(
                "UNSUPPORTED_OPERATION",
                "Could not measure these STL surfaces",
            )
        })?;
        result["distance"] = json!(distance.distance);
        return Ok(result);
    }
    if args["query"] == "interference" {
        return Err(Error::domain(
            "UNSUPPORTED_OPERATION",
            "Volume interference requires CAD solids",
        ));
    }
    let mut entities = Vec::with_capacity(refs.len());
    let mut fold_keys: Option<std::collections::HashSet<[[u32; 3]; 3]>> = None;
    let mut step_mesh: Option<crate::mates::types::Mesh> = None;
    for reference in refs {
        let mut item = match selected(reference)? {
            Selection::Surface(face) => {
                let mut triangles = read_vertices(face);
                let first = triangles
                    .next()
                    .ok_or_else(|| Error::domain("INVALID_GEOMETRY", "Empty STL selection"))?;
                let mut stats = Stats::default();
                for triangle in std::iter::once(first).chain(triangles) {
                    stats.add(triangle, cross(triangle).length() / 2.);
                }
                let all_points = read_vertices(vertices).map(points).collect::<Vec<_>>();
                let face_points = read_vertices(face).map(points).collect::<Vec<_>>();
                let mut report = crate::mesh_reading::read_face(&all_points, &face_points);
                // A small face that two surfaces run through, and that they do
                // not line up on, is a step: not a cylinder section or a round.
                let step = (report.surface_type == "PLANE")
                    .then(|| {
                        let [a, b, c] = points(first);
                        let mesh = step_mesh.get_or_insert_with(|| {
                            crate::mates::types::Mesh::from_soup(
                                &read_vertices(vertices).collect::<Vec<_>>(),
                            )
                        });
                        crate::mesh_step::step_reading(
                            mesh,
                            (a + b + c) / 3.0,
                            cross(first).normalize(),
                        )
                    })
                    .flatten();
                let round = if step.is_some() {
                    None
                } else {
                    crate::mesh_reading::fit_adjacent_round(&all_points, &face_points)
                };
                if let Some(step) = step {
                    report.reading = step;
                    report.section = None;
                }
                let normal = cross(first).normalize().to_array();
                let center = stats.center();
                let mut reading = report.reading;
                if let Some(round) = &round {
                    reading.push_str(&format!(
                        " Neighboring round of radius {:.2} mm, axis ({:.3}, {:.3}, {:.3}), fit error {:.3} mm.",
                        round.radius_mm,
                        round.axis_direction[0],
                        round.axis_direction[1],
                        round.axis_direction[2],
                        round.fit_error_mm
                    ));
                }
                if let (Some(min), Some(max)) = (stats.min, stats.max) {
                    reading.push(' ');
                    reading.push_str(&crate::geometry::axis_extent(
                        min.to_array(),
                        max.to_array(),
                    ));
                }
                let mut item = json!({"kind":"face","bounds":stats.bounds(),"center":center,
                "surface_type":report.surface_type,"planarity_error_mm":report.planarity_error_mm,
                "reading":reading,"normal":normal,"world_normal":normal,"area":stats.area,
                "anchor":{"kind":"local_point","instance_id":"model","point":center}});
                if let Some(section) = report.section {
                    item["section"] = json!(section);
                }
                let keys = fold_keys.get_or_insert_with(|| {
                    crate::mesh_surface::fold_triangle_keys(
                        &read_vertices(vertices).collect::<Vec<_>>(),
                    )
                });
                let folded = read_vertices(face)
                    .filter(|triangle| keys.contains(&crate::mesh_surface::triangle_key(triangle)))
                    .count();
                if folded > 0 {
                    item["folded_triangles"] = json!(folded);
                    let text = format!(
                        " {folded} of this face's triangles are folded over themselves (coplanar, opposite-facing and overlapping)."
                    );
                    let reading = item["reading"].as_str().unwrap_or_default().to_owned();
                    item["reading"] = json!(reading + &text);
                }
                if let Some(round) = round {
                    item["fitted_round"] = json!(round);
                }
                item
            }
            Selection::Edge([a, b]) => {
                let min = a.min(b);
                let max = a.max(b);
                let center = ((a + b) / 2.).to_array();
                let reading = format!(
                    "Straight edge, {:.2} mm long. {}",
                    a.distance(b),
                    crate::geometry::axis_extent(min.to_array(), max.to_array())
                );
                json!({"kind":"edge", "curve_type":"LINE","length":a.distance(b),"center":center,"reading":reading,
                "bounds":{"min":min.to_array(),"max":max.to_array(),"size":(max-min).to_array()},
                "anchor":{"kind":"local_point","instance_id":"model","point":center}})
            }
            Selection::Part => {
                let validation = part["mesh"]["validation"].clone();
                let mut item = part.clone();
                item.as_object_mut().unwrap().remove("mesh");
                item["kind"] = json!("part");
                item["center"] = model["stl_center"].clone();
                if !validation.is_null() {
                    item["validation"] = validation;
                }
                item
            }
        };
        item["reference"] = reference.clone();
        item["world_bounds"] = item["bounds"].clone();
        item["world_center"] = item["center"].clone();
        item["coordinate_space"] = json!("part_local");
        item["semantic_labels"] = json!([]);
        entities.push(item);
    }
    result["entities"] = json!(entities);
    Ok(result)
}

impl Core {
    pub(crate) async fn query_stl(
        &self,
        workspace: &str,
        revision: &str,
        model: Value,
        inputs: Inputs,
        method: &str,
        args: Value,
        cancel: watch::Receiver<bool>,
    ) -> Result<Value> {
        check_cancel(&cancel)?;
        if method == "export" {
            if !args["instance_id"].is_null()
                && args["instance_id"] != model["parts"][0]["instance_id"]
            {
                return Err(Error::domain("INVALID_REQUEST", "Unknown part instance"));
            }
            let format = args["format"]
                .as_str()
                .unwrap_or("STEP")
                .to_ascii_uppercase();
            if format == "STEP" {
                // The derived CAD representation is scoped to this export. It
                // cannot replace the mesh revision or its selection identities.
                let (admission, _construction) = self.native_construction(cancel.clone()).await?;
                let run = self.materialize(workspace, &crate::id(), &inputs).await?;
                let source = run.source.clone();
                let cache = self.root.join("artifacts").join(workspace).join(revision);
                let mut worker = self
                    .spawn_managed_worker(cache, run, admission, cancel.clone())
                    .await?;
                let result = async {
                    worker.request(revision, "build", json!({"source_root":source,
                        "entry_point":inputs.entry_point,"expected_dependencies":inputs.dependencies,
                        "generate_mesh":false}), cancel.clone()).await?;
                    worker.request(revision, method, args, cancel).await
                }.await;
                worker.stop().await?;
                return Ok(result?["data"].clone());
            }
            if format != "STL" {
                return Err(Error::domain(
                    "UNSUPPORTED_OPERATION",
                    "Choose STEP or STL export",
                ));
            }
            let digest = model["parts"][0]["geometry_fingerprint"]["sha256"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            let blobs = self.root.join("blobs");
            let cache = self.root.join("artifacts").join(workspace).join(revision);
            let handle = format!("{}.stl", uuid::Uuid::new_v4().simple());
            let revision = revision.to_owned();
            let _publication = self.display_publication.read().await;
            return tokio::task::spawn_blocking(move || {
                let bytes = read_mesh(&blobs, &digest)?;
                check_cancel(&cancel)?;
                portable::atomic_write(&cache, &handle, &bytes)?;
                Ok(
                    json!({"format":"STL","handle":handle,"sha256":digest,"bytes":bytes.len(),
                    "revision":revision,"units":"mm","pose_version":args["pose_version"]}),
                )
            })
            .await
            .map_err(|_| Error::domain("IO_ERROR", "STL export failed"))?;
        }
        let trace = method == "trace_mesh_edges";
        if (trace || method == "mesh_edge_segments")
            && !args["entities"]
                .as_array()
                .is_some_and(|refs| (1..=16).contains(&refs.len()))
        {
            return Err(Error::domain(
                "INVALID_REQUEST",
                "Trace 1..16 selected STL edges",
            ));
        }
        let buffers = &model["parts"][0]["mesh"]["buffers"];
        let load = |name: &str| buffers[name]["handle"].as_str().unwrap_or_default();
        let has = |prefix: &str| {
            args["entities"].as_array().is_some_and(|entities| {
                entities.iter().any(|item| {
                    item["entity_id"]
                        .as_str()
                        .is_some_and(|id| id.starts_with(prefix))
                })
            })
        };
        let faces = async {
            if trace || has("face:") {
                tokio::try_join!(
                    self.read_artifact(workspace, revision, load("vertices")),
                    self.read_artifact(workspace, revision, load("triangles_per_face")),
                )
            } else {
                Ok((Vec::new(), Vec::new()))
            }
        };
        let edges = async {
            if has("edge:") {
                self.read_artifact(workspace, revision, load("edges")).await
            } else {
                Ok(Vec::new())
            }
        };
        let ((vertices, counts), edges) = tokio::try_join!(faces, edges)?;
        let method = method.to_owned();
        tokio::task::spawn_blocking(move || {
            check_cancel(&cancel)?;
            inspect(&model, &args, &vertices, &counts, &edges, &method, &cancel)
        })
        .await
        .map_err(|_| Error::domain("INVALID_GEOMETRY", "STL inspection failed"))?
    }
}
