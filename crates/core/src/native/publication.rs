//! Adversarial validation of a native worker's publication. Buffers are read
//! back from the revision cache and checked before any of them reach the viewer.
use crate::{Error, Result, artifacts};
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::Path;

pub const DEFLECTION_MM: f64 = 0.1;
pub const MESH_VALIDATION_FAILED: &str = "MESH_VALIDATION_FAILED";
const RELATIVE_AREA_TOLERANCE: f64 = 0.05;
const ABSOLUTE_AREA_TOLERANCE_MM2: f64 = 0.0001;

fn invalid(message: impl Into<String>) -> Error {
    Error::domain("INVALID_GEOMETRY", message)
}
fn invalid_mesh(message: impl Into<String>) -> Error {
    Error::domain(MESH_VALIDATION_FAILED, message)
}
fn finite(value: &Value) -> bool {
    value.as_f64().is_some_and(f64::is_finite)
}
fn finite_vec(value: &Value) -> bool {
    value
        .as_array()
        .is_some_and(|items| items.iter().all(finite))
}

/// Validate exact properties and references without checking display meshes.
pub fn validate_exact(model: &Value) -> Result<()> {
    let parts = model["parts"]
        .as_array()
        .ok_or_else(|| invalid("Native publication has no parts array"))?;
    let mut names = BTreeSet::new();
    for part in parts {
        let name = part["instance_id"]
            .as_str()
            .ok_or_else(|| invalid("Native part has no instance_id"))?;
        if !names.insert(name) {
            return Err(invalid(format!("Duplicate part instance `{name}`")));
        }
        if part["units"] != "mm" || part["accuracy"] != "exact" {
            return Err(invalid(format!(
                "Native part `{name}` must publish exact millimetres"
            )));
        }
        let fingerprint = &part["geometry_fingerprint"];
        if !fingerprint["sha256"]
            .as_str()
            .is_some_and(crate::portable::valid_hash)
        {
            return Err(invalid(format!(
                "Native part `{name}` has no valid geometry fingerprint"
            )));
        }
        let format = fingerprint["format"].as_str().unwrap_or("");
        let producer = fingerprint.get("producer").and_then(Value::as_str);
        if !crate::native::compat::exact_fingerprint_compatible(producer, format) {
            return Err(invalid(format!(
                "Native part `{name}` was built by an incompatible kernel; rebuild is required"
            )));
        }
        let bounds = &part["bounds"];
        if !finite_vec(&bounds["min"])
            || !finite_vec(&bounds["max"])
            || !finite_vec(&bounds["size"])
            || bounds["min"].as_array().map(Vec::len) != Some(3)
            || bounds["max"].as_array().map(Vec::len) != Some(3)
        {
            return Err(invalid(format!("Native part `{name}` has invalid bounds")));
        }
        let (min, max, size) = (
            bounds["min"].as_array().unwrap(),
            bounds["max"].as_array().unwrap(),
            bounds["size"].as_array().unwrap(),
        );
        for axis in 0..3 {
            let expected = max[axis].as_f64().unwrap() - min[axis].as_f64().unwrap();
            if (expected - size[axis].as_f64().unwrap()).abs() > 1e-6 * expected.abs().max(1.0) {
                return Err(invalid(format!(
                    "Native part `{name}` bounds size disagrees with min/max"
                )));
            }
        }
        if !part["volume"].is_null() && !finite(&part["volume"]) {
            return Err(invalid(format!("Native part `{name}` has invalid volume")));
        }
        if !finite(&part["area"]) {
            return Err(invalid(format!("Native part `{name}` has invalid area")));
        }
        if part["face_count"].as_u64().is_none() || part["edge_count"].as_u64().is_none() {
            return Err(invalid(format!("Native part `{name}` has invalid counts")));
        }
        for (field, label) in [
            ("face_areas", "face areas"),
            ("face_perimeters", "face perimeters"),
            ("face_curved_perimeters", "face curved perimeters"),
        ] {
            if let Some(values) = part[field].as_array() {
                if part["face_count"].as_u64() != Some(values.len() as u64)
                    || values.iter().any(|value| {
                        value
                            .as_f64()
                            .is_none_or(|number| !number.is_finite() || number < 0.0)
                    })
                {
                    return Err(invalid(format!(
                        "Native part `{name}` {label} are malformed"
                    )));
                }
            }
        }
        if part["shape_kind"] == "Solid"
            && (part["topology"]["loose_edges"]
                .as_u64()
                .is_some_and(|loose| loose > 0)
                || part["topology"]["closed"].as_bool() == Some(false))
        {
            return Err(invalid(format!(
                "Native part `{name}` solid is not a closed manifold"
            )));
        }
        if let Some(dimensions) = part["dimensions"].as_array() {
            for (axis, dimension) in dimensions.iter().enumerate().take(3) {
                if (dimension["value"].as_f64().unwrap_or(f64::NAN) - size[axis].as_f64().unwrap())
                    .abs()
                    > 1e-6
                {
                    return Err(invalid(format!(
                        "Native part `{name}` dimension disagrees with bounds"
                    )));
                }
            }
        }
        for (key, ids) in part["features"]
            .as_object()
            .ok_or_else(|| invalid(format!("Native part `{name}` has no feature map")))?
        {
            if !ids.is_array() || ids.as_array().unwrap().is_empty() {
                return Err(invalid(format!(
                    "Native part `{name}` feature `{key}` has no entities"
                )));
            }
        }
        if let Some(resolved) = part["resolved_references"].as_object() {
            for (key, ids) in resolved {
                if ids.as_array().is_none() {
                    return Err(Error::domain(
                        "AMBIGUOUS_REFERENCE",
                        format!("Native reference `{key}` of part `{name}` is malformed"),
                    ));
                }
                // Optional and many references may legitimately be empty; the
                // worker enforces `one` before publication.
            }
        }
    }
    for number in [&model["revision"], &model["units"], &model["dependencies"]] {
        if number.is_null() {
            return Err(invalid("Native publication is missing revision metadata"));
        }
    }
    Ok(())
}

/// Validate a single part's display mesh buffers and topology coverage.
pub fn validate_part_display(cache: &Path, part: &Value) -> Result<()> {
    let name = part["instance_id"]
        .as_str()
        .ok_or_else(|| invalid_mesh("Native part has no instance_id"))?;
    let mesh = &part["mesh"];
    if mesh.is_null() {
        return Ok(());
    }
    validate_mesh(cache, name, mesh, part)?;
    validate_part_topology(cache, part)
}

/// Validate display meshes and topology coverage for all parts in `model`.
pub fn validate_display(cache: &Path, model: &Value) -> Result<()> {
    for part in model["parts"].as_array().into_iter().flatten() {
        validate_part_display(cache, part)?;
    }
    Ok(())
}

/// Validate exact properties, references and a display mesh rooted in `cache`.
pub fn validate(cache: &Path, model: &Value) -> Result<()> {
    validate_exact(model)?;
    for part in model["parts"].as_array().into_iter().flatten() {
        let name = part["instance_id"].as_str().unwrap_or("");
        let mesh = &part["mesh"];
        if mesh.is_null() {
            continue;
        }
        validate_mesh(cache, name, mesh, part)?;
    }
    Ok(())
}

fn buffer(cache: &Path, name: &str, buffer: &Value) -> Result<Vec<u8>> {
    let handle = buffer["handle"]
        .as_str()
        .ok_or_else(|| invalid_mesh(format!("Mesh buffer `{name}` has no handle")))?;
    let hash = buffer["sha256"]
        .as_str()
        .ok_or_else(|| invalid_mesh(format!("Mesh buffer `{name}` has no checksum")))?;
    let bytes = buffer["bytes"]
        .as_u64()
        .ok_or_else(|| invalid_mesh(format!("Mesh buffer `{name}` has no size")))?;
    if !crate::portable::valid_hash(hash) || handle != format!("{hash}.bin") {
        return Err(invalid_mesh(format!("Mesh buffer `{name}` handle mismatch")));
    }
    if bytes > 16 * 1024 * 1024 {
        return Err(invalid_mesh(format!(
            "Mesh buffer `{name}` exceeds its size budget"
        )));
    }
    let path = cache.join(handle);
    let metadata = std::fs::symlink_metadata(&path)
        .map_err(|error| invalid_mesh(format!("Mesh buffer `{name}` is unavailable: {error}")))?;
    if !metadata.file_type().is_file() || metadata.len() != bytes {
        return Err(invalid_mesh(format!(
            "Mesh buffer `{name}` changed after publication"
        )));
    }
    let data = std::fs::read(&path)?;
    if data.len() as u64 != bytes || crate::portable::bytes_hash(&data) != hash {
        return Err(invalid_mesh(format!("Mesh buffer `{name}` checksum mismatch")));
    }
    Ok(data)
}

fn validate_mesh(cache: &Path, part: &str, mesh: &Value, publication: &Value) -> Result<()> {
    if mesh["format"] != artifacts::MESH_FORMAT {
        return Err(invalid_mesh(format!(
            "Native part `{part}` has an unsupported display format"
        )));
    }
    if mesh["cache_policy"]
        .as_str()
        .is_none_or(|policy| !crate::portable::valid_hash(policy))
    {
        return Err(invalid_mesh(format!(
            "Native part `{part}` has no display cache policy"
        )));
    }
    let buffers = mesh["buffers"]
        .as_object()
        .ok_or_else(|| invalid_mesh(format!("Native part `{part}` has no mesh buffers")))?;
    for needed in ["vertices", "normals", "triangles", "triangles_per_face"] {
        if !buffers.contains_key(needed) {
            return Err(invalid_mesh(format!(
                "Native part `{part}` mesh lacks `{needed}`"
            )));
        }
    }
    let vertices = buffer(cache, "vertices", &buffers["vertices"])?;
    let normals = buffer(cache, "normals", &buffers["normals"])?;
    let triangles = buffer(cache, "triangles", &buffers["triangles"])?;
    let spans = buffer(cache, "triangles_per_face", &buffers["triangles_per_face"])?;
    if vertices.len() % 12 != 0
        || normals.len() != vertices.len()
        || triangles.len() % 12 != 0
        || spans.len() % 4 != 0
    {
        return Err(invalid_mesh(format!(
            "Native part `{part}` mesh buffer lengths are inconsistent"
        )));
    }
    let vertex_count = vertices.len() / 12;
    let mut floats = Vec::with_capacity(vertices.len() / 4);
    for chunk in vertices.chunks_exact(4) {
        floats.push(f32::from_le_bytes(chunk.try_into().unwrap()) as f64);
    }
    if floats.iter().any(|value| !value.is_finite()) {
        return Err(invalid_mesh(format!(
            "Native part `{part}` mesh has non-finite vertices"
        )));
    }
    if floats.iter().any(|value| value.abs() > 1.0e8) {
        return Err(invalid_mesh(format!(
            "Native part `{part}` mesh coordinates exceed the supported range"
        )));
    }
    if mesh["tolerance_mm"]
        .as_f64()
        .is_none_or(|value| !value.is_finite() || value <= 0.0 || value > DEFLECTION_MM)
    {
        return Err(invalid_mesh(format!(
            "Native part `{part}` mesh tolerance is outside the display budget"
        )));
    }
    let normal_floats = normals
        .chunks_exact(4)
        .map(|chunk| f32::from_le_bytes(chunk.try_into().unwrap()) as f64)
        .collect::<Vec<_>>();
    if normal_floats.iter().any(|value| !value.is_finite()) {
        return Err(invalid_mesh(format!(
            "Native part `{part}` mesh has non-finite normals"
        )));
    }
    for (index, chunk) in triangles.chunks_exact(4).enumerate() {
        let value = u32::from_le_bytes(chunk.try_into().unwrap()) as usize;
        if value >= vertex_count {
            return Err(invalid_mesh(format!(
                "Native part `{part}` triangle index {index} is out of range"
            )));
        }
    }
    let counts = spans
        .chunks_exact(4)
        .map(|chunk| u32::from_le_bytes(chunk.try_into().unwrap()) as usize)
        .collect::<Vec<_>>();
    let face_ids = mesh["face_ids"]
        .as_array()
        .ok_or_else(|| invalid_mesh(format!("Native part `{part}` has no face IDs")))?;
    if face_ids.len() != counts.len() {
        return Err(invalid_mesh(format!(
            "Native part `{part}` face count and triangle spans disagree"
        )));
    }
    if counts.iter().sum::<usize>() * 3 != triangles.len() / 4 {
        return Err(invalid_mesh(format!(
            "Native part `{part}` triangle spans do not cover the index buffer"
        )));
    }
    for (index, id) in face_ids.iter().enumerate() {
        if id.as_str() != Some(format!("face:{index}").as_str()) {
            return Err(invalid_mesh(format!(
                "Native part `{part}` face IDs are not sequential at {index}"
            )));
        }
    }
    if let Some(types) = buffers.get("face_types") {
        let data = buffer(cache, "face_types", types)?;
        if data.len() % 4 != 0 || data.len() / 4 != face_ids.len() {
            return Err(invalid_mesh(format!(
                "Native part `{part}` face types do not cover its faces"
            )));
        }
    }
    if let Some(edges) = buffers.get("edges") {
        let data = buffer(cache, "edges", edges)?;
        if data.len() % 24 != 0 {
            return Err(invalid_mesh(format!(
                "Native part `{part}` edge buffer length is inconsistent"
            )));
        }
        let values = data
            .chunks_exact(4)
            .map(|chunk| f32::from_le_bytes(chunk.try_into().unwrap()) as f64)
            .collect::<Vec<_>>();
        if values.iter().any(|value| !value.is_finite()) {
            return Err(invalid_mesh(format!(
                "Native part `{part}` mesh has non-finite edges"
            )));
        }
        if let Some(spans) = buffers.get("segments_per_edge") {
            let span_data = buffer(cache, "segments_per_edge", spans)?;
            if span_data.len() % 4 != 0
                || span_data
                    .chunks_exact(4)
                    .map(|chunk| u32::from_le_bytes(chunk.try_into().unwrap()) as usize)
                    .sum::<usize>()
                    * 6
                    != values.len()
            {
                return Err(invalid_mesh(format!(
                    "Native part `{part}` edge spans do not cover the line buffer"
                )));
            }
        }
    }
    if let Some(face_count) = publication["face_count"].as_u64()
        && face_count as usize != counts.len()
    {
        return Err(invalid_mesh(format!(
            "Native part `{part}` published face_count disagrees with its mesh"
        )));
    }
    if let Some(edge_ids) = mesh["edge_ids"].as_array() {
        if let Some(edge_count) = publication["edge_count"].as_u64()
            && edge_ids.len() != edge_count as usize
        {
            return Err(invalid_mesh(format!(
                "Native part `{part}` published edge_count disagrees with its mesh"
            )));
        }
        for (index, id) in edge_ids.iter().enumerate() {
            if id.as_str() != Some(format!("edge:{index}").as_str()) {
                return Err(invalid_mesh(format!(
                    "Native part `{part}` edge IDs are not sequential at {index}"
                )));
            }
        }
        if let Some(types) = buffers.get("edge_types") {
            let data = buffer(cache, "edge_types", types)?;
            if data.len() % 4 != 0 || data.len() / 4 != edge_ids.len() {
                return Err(invalid_mesh(format!(
                    "Native part `{part}` edge types do not cover its edges"
                )));
            }
        }
    }
    Ok(())
}

fn validate_part_topology(cache: &Path, part: &Value) -> Result<()> {
    let Some(mesh) = part["mesh"].as_object() else {
        return Ok(());
    };
    let Some(buffers) = mesh["buffers"].as_object() else {
        return Ok(());
    };
    if !buffers.contains_key("triangles") || !buffers.contains_key("triangles_per_face") {
        return Ok(());
    }
    let vertices = buffer(cache, "vertices", &buffers["vertices"])?;
    let triangles = buffer(cache, "triangles", &buffers["triangles"])?;
    let spans = buffer(cache, "triangles_per_face", &buffers["triangles_per_face"])?;
    let positions = vertices
        .chunks_exact(4)
        .map(|chunk| f32::from_le_bytes(chunk.try_into().unwrap()) as f64)
        .collect::<Vec<_>>();
    let face_counts = spans
        .chunks_exact(4)
        .map(|chunk| u32::from_le_bytes(chunk.try_into().unwrap()) as usize)
        .collect::<Vec<_>>();
    let face_types = buffers
        .get("face_types")
        .map(|entry| buffer(cache, "face_types", entry))
        .transpose()?
        .map(|data| {
            data.chunks_exact(4)
                .map(|chunk| u32::from_le_bytes(chunk.try_into().unwrap()))
                .collect::<Vec<_>>()
        });
    let exact_areas = part["face_areas"].as_array();
    let face_perimeters = part["face_perimeters"].as_array();
    let face_curved_perimeters = part["face_curved_perimeters"].as_array();
    let deflection = mesh
        .get("tolerance_mm")
        .and_then(Value::as_f64)
        .unwrap_or(DEFLECTION_MM);
    let mut triangle = 0usize;
    for (face, count) in face_counts.iter().enumerate() {
        let mut area = 0.0;
        let mut max_coord = 0.0_f64;
        for _ in 0..*count {
            let offset = triangle * 12;
            triangle += 1;
            let mut corners = [[0.0; 3]; 3];
            for corner in 0..3 {
                let at = offset + corner * 4;
                let vertex =
                    u32::from_le_bytes(triangles[at..at + 4].try_into().unwrap()) as usize;
                corners[corner] = [
                    positions[vertex * 3],
                    positions[vertex * 3 + 1],
                    positions[vertex * 3 + 2],
                ];
                for coord in corners[corner] {
                    max_coord = max_coord.max(coord.abs());
                }
            }
            let a = [
                corners[1][0] - corners[0][0],
                corners[1][1] - corners[0][1],
                corners[1][2] - corners[0][2],
            ];
            let b = [
                corners[2][0] - corners[0][0],
                corners[2][1] - corners[0][1],
                corners[2][2] - corners[0][2],
            ];
            let cross = [
                a[1] * b[2] - a[2] * b[1],
                a[2] * b[0] - a[0] * b[2],
                a[0] * b[1] - a[1] * b[0],
            ];
            area += cross.iter().map(|v| v * v).sum::<f64>().sqrt() / 2.0;
        }
        if *count > 0 && area <= 1e-12 {
            return Err(invalid_mesh(format!(
                "Native part `{}` face {face} has only degenerate triangles",
                part["instance_id"]
            )));
        }
        // Planar faces are checked against a combined relative/absolute
        // tolerance plus the chordal tessellation budget for curved edges and
        // f32 vertex rounding allowance.
        let planar = face_types
            .as_ref()
            .is_some_and(|types| types.get(face) == Some(&0));
        if planar
            && let Some(exact) = exact_areas
                .and_then(|areas| areas.get(face))
                .and_then(Value::as_f64)
        {
            let perimeter = face_perimeters
                .and_then(|perimeters| perimeters.get(face))
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            let curved_perimeter = face_curved_perimeters
                .and_then(|perimeters| perimeters.get(face))
                .and_then(Value::as_f64)
                .unwrap_or(perimeter);
            let tessellation_tolerance = curved_perimeter * deflection;
            let fp_allowance = 1e-6 * (exact.abs() + perimeter * max_coord.max(1.0));
            let tolerance = (RELATIVE_AREA_TOLERANCE * exact.abs())
                .max(ABSOLUTE_AREA_TOLERANCE_MM2)
                .max(tessellation_tolerance + fp_allowance);
            if (area - exact).abs() > tolerance {
                return Err(invalid_mesh(format!(
                    "Native part `{}` planar face {face} mesh area {area:.8} disagrees with exact {exact:.8} (tolerance {tolerance:.8})",
                    part["instance_id"]
                )));
            }
        }
    }
    if triangle != triangles.len() / 12 {
        return Err(invalid_mesh(format!(
            "Native part `{}` face spans do not cover its triangles",
            part["instance_id"]
        )));
    }
    Ok(())
}

/// Meshes that are about to be published are checked for coverage. Individual
/// zero-area triangles are legitimate at sphere poles and seams; a face whose
/// whole tessellation is degenerate is not.
pub fn validate_topology(cache: &Path, model: &Value) -> Result<()> {
    for part in model["parts"].as_array().into_iter().flatten() {
        validate_part_topology(cache, part)?;
    }
    Ok(())
}

/// Per-occurrence parts list for the published native model. Occurrences with
/// the same definition (`native.part`) are shared instances; independent
/// copies carry their own definition id and are labelled separately.
pub fn parts_list(model: &Value) -> Vec<Value> {
    let parts = model["parts"].as_array().cloned().unwrap_or_default();
    let mut counts = std::collections::BTreeMap::<String, usize>::new();
    for part in &parts {
        let definition = part["native"]["part"]
            .as_str()
            .or_else(|| part["instance_id"].as_str())
            .unwrap_or("")
            .to_owned();
        *counts.entry(definition).or_default() += 1;
    }
    let mut rows = parts
        .iter()
        .map(|part| {
            let definition = part["native"]["part"]
                .as_str()
                .or_else(|| part["instance_id"].as_str())
                .unwrap_or("")
                .to_owned();
            let count = counts.get(&definition).copied().unwrap_or(1);
            let name = part["name"].as_str().unwrap_or("part");
            let instance = part["instance_id"].as_str().unwrap_or(name);
            let volume = part["volume"].as_f64();
            let mass = part["mass_kg"].as_f64();
            serde_json::json!({
                "instance_id": instance,
                "occurrence_id": part["native"]["occurrence"],
                "definition_id": definition,
                "part_id": part["native"]["part"],
                "name": name,
                "shared_instances": count.max(1),
                "kind": if count > 1 { "shared" } else { "independent" },
                "accuracy": part["accuracy"],
                "units": part["units"],
                "volume_mm3": volume,
                "mass_kg": mass,
                "visible": part["visible"],
                "position": part["position"],
                "color": part.get("color").cloned().unwrap_or(Value::Null),
                "material": part.get("material").cloned().unwrap_or(Value::Null),
            })
        })
        .collect::<Vec<_>>();
    rows.sort_by(|a, b| {
        a["instance_id"]
            .as_str()
            .cmp(&b["instance_id"].as_str())
    });
    rows
}

/// Plain-language exchange metadata for an export format. STL is always a
/// flattened mesh; STEP preserves exact B-rep geometry, units and placement.
pub fn exchange_metadata(format: &str) -> Value {
    match format.to_ascii_lowercase().as_str() {
        "step" | "stp" => serde_json::json!({
            "format": "step",
            "representation": "exact_brep",
            "flattened_mesh": false,
            "units": "mm",
            "preserves_placement": true,
            "preserves_occurrence_names": true,
            "preserves_colors": true,
            "unsupported_metadata": ["mates", "joints", "constraints", "motion", "requirements", "generator_sources"],
            "plain_language": "Exact solid geometry with assembly placement, units and occurrence names. Placement drivers, motion and requirements are not exchanged."
        }),
        "stl" => serde_json::json!({
            "format": "stl",
            "representation": "flattened_mesh",
            "flattened_mesh": true,
            "units": "mm",
            "preserves_placement": true,
            "preserves_occurrence_names": false,
            "unsupported_metadata": ["brep_topology", "editable_faces", "named_assemblies", "materials", "mates", "joints", "constraints", "generator_sources"],
            "plain_language": "Flattened triangle mesh in millimetres with poses applied. Faces, names, materials and assembly structure are not carried; this is not an editable STEP model."
        }),
        other => serde_json::json!({
            "format": other,
            "representation": "unknown",
            "flattened_mesh": false,
            "unsupported_metadata": ["all"],
            "plain_language": "Unknown exchange format."
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn write_bin(cache: &Path, bytes: &[u8]) -> Value {
        let hash = crate::portable::bytes_hash(bytes);
        let handle = format!("{hash}.bin");
        std::fs::write(cache.join(&handle), bytes).unwrap();
        json!({
            "handle": handle,
            "sha256": hash,
            "bytes": bytes.len(),
        })
    }

    fn f32_bytes(values: &[f32]) -> Vec<u8> {
        values.iter().flat_map(|v| v.to_le_bytes()).collect()
    }

    fn u32_bytes(values: &[u32]) -> Vec<u8> {
        values.iter().flat_map(|v| v.to_le_bytes()).collect()
    }

    fn make_single_face_model(
        cache: &Path,
        vertices: &[[f32; 3]],
        triangles: &[[u32; 3]],
        exact_area: f64,
        perimeter: f64,
        curved_perimeter: f64,
        deflection: f64,
    ) -> Value {
        let mut vert_floats = Vec::with_capacity(vertices.len() * 3);
        let mut norm_floats = Vec::with_capacity(vertices.len() * 3);
        for v in vertices {
            vert_floats.extend_from_slice(v);
            norm_floats.extend_from_slice(&[0.0_f32, 0.0, 1.0]);
        }
        let mut tri_indices = Vec::with_capacity(triangles.len() * 3);
        for t in triangles {
            tri_indices.extend_from_slice(t);
        }
        let v_buf = write_bin(cache, &f32_bytes(&vert_floats));
        let n_buf = write_bin(cache, &f32_bytes(&norm_floats));
        let t_buf = write_bin(cache, &u32_bytes(&tri_indices));
        let spans_buf = write_bin(cache, &u32_bytes(&[triangles.len() as u32]));
        let types_buf = write_bin(cache, &u32_bytes(&[0]));
        let fingerprint = "a".repeat(64);
        let policy = "b".repeat(64);
        json!({
            "revision": "rev-1",
            "units": "mm",
            "dependencies": {},
            "parts": [{
                "instance_id": "swivel_arm",
                "units": "mm",
                "accuracy": "exact",
                "geometry_fingerprint": {
                    "format": crate::native::compat::FINGERPRINT_FORMAT,
                    "sha256": fingerprint,
                    "producer": crate::native::doc::KERNEL_ID,
                },
                "bounds": {
                    "min": [0.0, 0.0, 0.0],
                    "max": [1.0, 1.0, 1.0],
                    "size": [1.0, 1.0, 1.0],
                },
                "volume": 1.0,
                "area": exact_area,
                "face_count": 1,
                "edge_count": 4,
                "face_areas": [exact_area],
                "face_perimeters": [perimeter],
                "face_curved_perimeters": [curved_perimeter],
                "shape_kind": "Solid",
                "topology": { "faces": 1, "edges": 4, "loose_edges": 0, "closed": true },
                "features": { "extrude": ["face:0"] },
                "mesh": {
                    "format": artifacts::MESH_FORMAT,
                    "cache_policy": policy,
                    "tolerance_mm": deflection,
                    "face_ids": ["face:0"],
                    "buffers": {
                        "vertices": v_buf,
                        "normals": n_buf,
                        "triangles": t_buf,
                        "triangles_per_face": spans_buf,
                        "face_types": types_buf,
                    }
                }
            }]
        })
    }

    #[test]
    fn microscopic_planar_face_passes_with_combined_tolerance() {
        let dir = tempfile::tempdir().unwrap();
        // Swivel arm face 10: exact = 0.00010450 mm^2, mesh = 0.00011158 mm^2 (6.77% diff).
        // Two right triangles forming a rectangle with area 0.00011158 mm^2.
        let side = (0.00011158_f64).sqrt() as f32;
        let model = make_single_face_model(
            dir.path(),
            &[[0.0, 0.0, 0.0], [side, 0.0, 0.0], [side, side, 0.0], [0.0, side, 0.0]],
            &[[0, 1, 2], [0, 2, 3]],
            0.00010450,
            4.0 * side as f64,
            0.0,
            0.1,
        );
        assert!(validate_exact(&model).is_ok());
        assert!(validate_display(dir.path(), &model).is_ok());
    }

    #[test]
    fn curved_boundary_planar_face_uses_perimeter_and_deflection() {
        let dir = tempfile::tempdir().unwrap();
        // Thin curved planar strip: exact area = 1.0 mm^2, curved perimeter = 20.0 mm,
        // deflection = 0.1 mm -> tessellation tolerance = 2.0 mm^2.
        // Mesh area = 1.2 mm^2 (20% diff > 5%, but < 2.0 mm^2 tessellation tolerance).
        let model = make_single_face_model(
            dir.path(),
            &[[0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [2.0, 0.6, 0.0], [0.0, 0.6, 0.0]],
            &[[0, 1, 2], [0, 2, 3]],
            1.0,
            20.0,
            20.0,
            0.1,
        );
        assert!(validate_exact(&model).is_ok());
        assert!(validate_display(dir.path(), &model).is_ok());
    }

    #[test]
    fn corrupt_planar_face_fails_with_mesh_validation_error_while_exact_remains_valid() {
        let dir = tempfile::tempdir().unwrap();
        // 10x10 mm straight-edged square (exact = 100 mm^2), missing one of two triangles (mesh = 50 mm^2).
        let model = make_single_face_model(
            dir.path(),
            &[[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [10.0, 10.0, 0.0]],
            &[[0, 1, 2]],
            100.0,
            40.0,
            0.0,
            0.1,
        );
        assert!(validate_exact(&model).is_ok());
        let err = validate_display(dir.path(), &model).unwrap_err();
        assert_eq!(err.code(), MESH_VALIDATION_FAILED);
    }
}
