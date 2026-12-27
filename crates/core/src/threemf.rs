//! 3MF package of a binary STL mesh. Coordinates stay millimetres; the mesh is
//! the STL Cadpad already tessellated, welded on identical float32 vertices.
use std::collections::HashMap;

const MAX_TRIANGLES: usize = 5_000_000;
const PLATE_GAP_MM: f64 = 10.0;
const IDENTITY_TRANSFORM: [f64; 12] = [
    1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0,
];

/// One part on a slicer plate. The mesh is part-local; `transform` is the
/// published pose in the 3MF column order (rotation, then translation in mm).
pub struct PlatePart<'a> {
    pub name: &'a str,
    pub stl: &'a [u8],
    pub transform: [f64; 12],
}

/// Build a stored (uncompressed) 3MF package from a binary STL.
pub fn package_stl(stl: &[u8]) -> Result<Vec<u8>, &'static str> {
    let (points, indices) = mesh_from_stl(stl)?;
    let model = model_xml(&points, &indices);
    let files = [
        ("[Content_Types].xml", CONTENT_TYPES.as_bytes()),
        ("_rels/.rels", RELATIONSHIPS.as_bytes()),
        ("3D/3dmodel.model", model.as_bytes()),
    ];
    Ok(store_zip(&files))
}

/// One 3MF whose build items are the selected parts as separate objects on plate 1.
///
/// Each mesh stays part-local. Each object is grounded to `z = 0` and spaced apart
/// along +X whenever its XY bounding box overlaps an already-placed object, so
/// slicers open them as independent objects instead of prompting to merge them.
/// `model_settings.config` is the plate membership Bambu Studio and OrcaSlicer
/// read; the file stays a core 3MF, so other slicers use the build items.
pub fn package_plate(parts: &[PlatePart<'_>]) -> Result<Vec<u8>, &'static str> {
    if parts.is_empty() || parts.len() > 64 {
        return Err("Choose 1 to 64 parts for the plate");
    }
    let mut objects = Vec::with_capacity(parts.len());
    for part in parts {
        if !part.transform.iter().all(|value| value.is_finite()) {
            return Err("3MF pose is not finite");
        }
        let (points, indices) = mesh_from_stl(part.stl)?;
        objects.push((xml_text(part.name), points, indices, part.transform));
    }
    arrange_plate_objects(&mut objects);
    let model = plate_model_xml(&objects);
    let settings = plate_settings_xml(&objects);
    let files = [
        ("[Content_Types].xml", PLATE_CONTENT_TYPES.as_bytes()),
        ("_rels/.rels", RELATIONSHIPS.as_bytes()),
        ("3D/3dmodel.model", model.as_bytes()),
        ("Metadata/model_settings.config", settings.as_bytes()),
    ];
    Ok(store_zip(&files))
}

/// One 3MF combining all selected parts into a single object at their published poses.
pub fn package_plate_combined(name: &str, parts: &[PlatePart<'_>]) -> Result<Vec<u8>, &'static str> {
    if parts.is_empty() || parts.len() > 64 {
        return Err("Choose 1 to 64 parts for the plate");
    }
    let mut vertices: HashMap<[u8; 12], u32> = HashMap::new();
    let mut points: Vec<[f32; 3]> = Vec::new();
    let mut indices: Vec<[u32; 3]> = Vec::new();
    for part in parts {
        if !part.transform.iter().all(|value| value.is_finite()) {
            return Err("3MF pose is not finite");
        }
        let tris = triangles(part.stl)?;
        if indices.len().saturating_add(tris.len()) > MAX_TRIANGLES {
            return Err("3MF mesh is too large");
        }
        for triangle in tris {
            let mut corner = [0u32; 3];
            for (slot, point) in triangle.into_iter().enumerate() {
                if !point.iter().all(|value| value.is_finite()) {
                    return Err("3MF coordinates are not finite");
                }
                let world = apply_transform(point, &part.transform);
                let placed = [world[0] as f32, world[1] as f32, world[2] as f32];
                if !placed.iter().all(|value| value.is_finite()) {
                    return Err("3MF coordinates are not finite");
                }
                let key = placed.map(f32::to_le_bytes).concat_bytes();
                let index = if let Some(index) = vertices.get(&key) {
                    *index
                } else {
                    let index = u32::try_from(points.len()).map_err(|_| "3MF mesh is too large")?;
                    vertices.insert(key, index);
                    points.push(placed);
                    index
                };
                corner[slot] = index;
            }
            if corner[0] != corner[1] && corner[1] != corner[2] && corner[0] != corner[2] {
                indices.push(corner);
            }
        }
    }
    if indices.is_empty() {
        return Err("3MF mesh has no triangles");
    }
    let objects = [(xml_text(name), points, indices, IDENTITY_TRANSFORM)];
    let model = plate_model_xml(&objects);
    let settings = plate_settings_xml(&objects);
    let files = [
        ("[Content_Types].xml", PLATE_CONTENT_TYPES.as_bytes()),
        ("_rels/.rels", RELATIONSHIPS.as_bytes()),
        ("3D/3dmodel.model", model.as_bytes()),
        ("Metadata/model_settings.config", settings.as_bytes()),
    ];
    Ok(store_zip(&files))
}

/// Concatenate multiple binary STL meshes into a single binary STL file.
pub fn combine_binary_stls(stls: &[&[u8]]) -> Result<Vec<u8>, &'static str> {
    if stls.is_empty() {
        return Err("Choose at least one STL to combine");
    }
    let mut total_triangles = 0usize;
    for stl in stls {
        if stl.len() < 84 {
            return Err("STL is incomplete");
        }
        let count = u32::from_le_bytes(stl[80..84].try_into().unwrap()) as usize;
        if count == 0 || count > MAX_TRIANGLES {
            return Err("STL is empty or too large to combine");
        }
        let expected = 84usize
            .checked_add(count.checked_mul(50).ok_or("STL is too large to combine")?)
            .ok_or("STL is too large to combine")?;
        if stl.len() != expected {
            return Err("STL is not a complete binary mesh");
        }
        total_triangles = total_triangles
            .checked_add(count)
            .ok_or("STL is too large to combine")?;
        if total_triangles > MAX_TRIANGLES {
            return Err("Combined STL exceeds maximum triangle limit");
        }
    }
    let total_u32 = u32::try_from(total_triangles).map_err(|_| "STL is too large to combine")?;
    let payload_size = total_triangles
        .checked_mul(50)
        .ok_or("STL is too large to combine")?;
    let mut combined = Vec::with_capacity(84 + payload_size);
    let mut header = [0u8; 80];
    let label = b"Cadpad binary STL";
    header[..label.len()].copy_from_slice(label);
    combined.extend_from_slice(&header);
    combined.extend_from_slice(&total_u32.to_le_bytes());
    for stl in stls {
        combined.extend_from_slice(&stl[84..]);
    }
    Ok(combined)
}

fn apply_transform(point: [f32; 3], t: &[f64; 12]) -> [f64; 3] {
    let x = f64::from(point[0]);
    let y = f64::from(point[1]);
    let z = f64::from(point[2]);
    [
        t[0] * x + t[3] * y + t[6] * z + t[9],
        t[1] * x + t[4] * y + t[7] * z + t[10],
        t[2] * x + t[5] * y + t[8] * z + t[11],
    ]
}

fn transformed_bounds(points: &[[f32; 3]], t: &[f64; 12]) -> ([f64; 3], [f64; 3]) {
    let mut min = [f64::INFINITY; 3];
    let mut max = [f64::NEG_INFINITY; 3];
    for &point in points {
        let world = apply_transform(point, t);
        for axis in 0..3 {
            min[axis] = min[axis].min(world[axis]);
            max[axis] = max[axis].max(world[axis]);
        }
    }
    (min, max)
}

fn arrange_plate_objects(objects: &mut [(String, Vec<[f32; 3]>, Vec<[u32; 3]>, [f64; 12])]) {
    let mut placed: Vec<[f64; 4]> = Vec::with_capacity(objects.len());
    let mut cursor_max_x = f64::NEG_INFINITY;
    for (_, points, _, transform) in objects.iter_mut() {
        let (mut min, mut max) = transformed_bounds(points, transform);
        if min[2].abs() > 1e-6 {
            transform[11] -= min[2];
        }
        let overlaps = placed.iter().any(|box_xy| {
            min[0] < box_xy[1] + 1e-3
                && max[0] > box_xy[0] - 1e-3
                && min[1] < box_xy[3] + 1e-3
                && max[1] > box_xy[2] - 1e-3
        });
        if overlaps {
            let dx = cursor_max_x + PLATE_GAP_MM - min[0];
            transform[9] += dx;
            min[0] += dx;
            max[0] += dx;
        }
        cursor_max_x = cursor_max_x.max(max[0]);
        placed.push([min[0], max[0], min[1], max[1]]);
    }
}

/// 3MF transform for a pose. Quaternion is xyzw, matching the motion snapshot.
pub fn pose_transform(position: [f64; 3], quaternion: [f64; 4]) -> Result<[f64; 12], &'static str> {
    if !position
        .iter()
        .chain(quaternion.iter())
        .all(|value| value.is_finite())
    {
        return Err("3MF pose is not finite");
    }
    let [x, y, z, w] = quaternion;
    let norm = x * x + y * y + z * z + w * w;
    if !(norm - 1.0).abs().is_finite() || (norm - 1.0).abs() > 1e-3 {
        return Err("3MF pose rotation is not normalized");
    }
    let scale = norm.sqrt();
    let (x, y, z, w) = (x / scale, y / scale, z / scale, w / scale);
    let (xx, yy, zz) = (x * x, y * y, z * z);
    let (xy, xz, yz) = (x * y, x * z, y * z);
    let (wx, wy, wz) = (w * x, w * y, w * z);
    Ok([
        1.0 - 2.0 * (yy + zz),
        2.0 * (xy + wz),
        2.0 * (xz - wy),
        2.0 * (xy - wz),
        1.0 - 2.0 * (xx + zz),
        2.0 * (yz + wx),
        2.0 * (xz + wy),
        2.0 * (yz - wx),
        1.0 - 2.0 * (xx + yy),
        position[0],
        position[1],
        position[2],
    ])
}

fn mesh_from_stl(stl: &[u8]) -> Result<(Vec<[f32; 3]>, Vec<[u32; 3]>), &'static str> {
    let triangles = triangles(stl)?;
    let mut vertices: HashMap<[u8; 12], u32> = HashMap::new();
    let mut points: Vec<[f32; 3]> = Vec::new();
    let mut indices: Vec<[u32; 3]> = Vec::with_capacity(triangles.len());
    for triangle in triangles {
        let mut corner = [0u32; 3];
        for (slot, point) in triangle.into_iter().enumerate() {
            if !point.iter().all(|value| value.is_finite()) {
                return Err("3MF coordinates are not finite");
            }
            let key = point.map(f32::to_le_bytes).concat_bytes();
            let index = if let Some(index) = vertices.get(&key) {
                *index
            } else {
                let index = u32::try_from(points.len()).map_err(|_| "3MF mesh is too large")?;
                vertices.insert(key, index);
                points.push(point);
                index
            };
            corner[slot] = index;
        }
        if corner[0] != corner[1] && corner[1] != corner[2] && corner[0] != corner[2] {
            indices.push(corner);
        }
    }
    if indices.is_empty() {
        return Err("3MF mesh has no triangles");
    }
    Ok((points, indices))
}

trait ConcatBytes {
    fn concat_bytes(self) -> [u8; 12];
}
impl ConcatBytes for [[u8; 4]; 3] {
    fn concat_bytes(self) -> [u8; 12] {
        let mut bytes = [0u8; 12];
        bytes[..4].copy_from_slice(&self[0]);
        bytes[4..8].copy_from_slice(&self[1]);
        bytes[8..].copy_from_slice(&self[2]);
        bytes
    }
}

fn triangles(stl: &[u8]) -> Result<Vec<[[f32; 3]; 3]>, &'static str> {
    if stl.len() < 84 {
        return Err("STL is incomplete");
    }
    let count = u32::from_le_bytes(stl[80..84].try_into().unwrap()) as usize;
    if count == 0 || count > MAX_TRIANGLES {
        return Err("STL is empty or too large to package as 3MF");
    }
    let expected = 84usize
        .checked_add(
            count
                .checked_mul(50)
                .ok_or("STL is too large to package as 3MF")?,
        )
        .ok_or("STL is too large to package as 3MF")?;
    if stl.len() != expected {
        return Err("STL is not a complete binary mesh");
    }
    let mut triangles = Vec::with_capacity(count);
    for index in 0..count {
        let record = &stl[84 + index * 50..84 + (index + 1) * 50];
        let point = |offset: usize| {
            let bytes: [u8; 4] = record[offset..offset + 4].try_into().unwrap();
            f32::from_le_bytes(bytes)
        };
        triangles.push([
            [point(12), point(16), point(20)],
            [point(24), point(28), point(32)],
            [point(36), point(40), point(44)],
        ]);
    }
    Ok(triangles)
}

fn coord(value: f32) -> String {
    if value == 0.0 {
        return "0".to_string();
    }
    let mut text = format!("{value:.6}");
    if text.contains('.') {
        while text.ends_with('0') {
            text.pop();
        }
        if text.ends_with('.') {
            text.pop();
        }
    }
    if text == "-0" { "0".to_string() } else { text }
}

fn model_xml(points: &[[f32; 3]], triangles: &[[u32; 3]]) -> String {
    let mut xml = String::with_capacity(256 + points.len() * 48 + triangles.len() * 48);
    xml.push_str(r#"<?xml version="1.0" encoding="UTF-8"?>"#);
    xml.push_str(
        r#"<model unit="millimeter" xml:lang="en-US" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02">"#,
    );
    xml.push_str(r#"<metadata name="Application">Cadpad</metadata><resources><object id="1" type="model"><mesh><vertices>"#);
    for point in points {
        xml.push_str(&format!(
            r#"<vertex x="{}" y="{}" z="{}"/>"#,
            coord(point[0]),
            coord(point[1]),
            coord(point[2])
        ));
    }
    xml.push_str("</vertices><triangles>");
    for triangle in triangles {
        xml.push_str(&format!(
            r#"<triangle v1="{}" v2="{}" v3="{}"/>"#,
            triangle[0], triangle[1], triangle[2]
        ));
    }
    xml.push_str(
        "</triangles></mesh></object></resources><build><item objectid=\"1\"/></build></model>",
    );
    xml
}

fn plate_model_xml(objects: &[(String, Vec<[f32; 3]>, Vec<[u32; 3]>, [f64; 12])]) -> String {
    let mut xml = String::new();
    xml.push_str(r#"<?xml version="1.0" encoding="UTF-8"?>"#);
    xml.push_str(
        r#"<model unit="millimeter" xml:lang="en-US" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02">"#,
    );
    xml.push_str(r#"<metadata name="Application">Cadpad</metadata><resources>"#);
    for (index, (name, points, triangles, _)) in objects.iter().enumerate() {
        let id = index + 1;
        xml.push_str(&format!(
            r#"<object id="{id}" type="model" name="{name}"><mesh><vertices>"#
        ));
        for point in points {
            xml.push_str(&format!(
                r#"<vertex x="{}" y="{}" z="{}"/>"#,
                coord(point[0]),
                coord(point[1]),
                coord(point[2])
            ));
        }
        xml.push_str("</vertices><triangles>");
        for triangle in triangles {
            xml.push_str(&format!(
                r#"<triangle v1="{}" v2="{}" v3="{}"/>"#,
                triangle[0], triangle[1], triangle[2]
            ));
        }
        xml.push_str("</triangles></mesh></object>");
    }
    xml.push_str("</resources><build>");
    for (index, (_, _, _, transform)) in objects.iter().enumerate() {
        xml.push_str(&format!(
            r#"<item objectid="{}" transform="{}" printable="1"/>"#,
            index + 1,
            transform_text(transform)
        ));
    }
    xml.push_str("</build></model>");
    xml
}

fn plate_settings_xml(objects: &[(String, Vec<[f32; 3]>, Vec<[u32; 3]>, [f64; 12])]) -> String {
    let mut xml = String::from(r#"<?xml version="1.0" encoding="UTF-8"?><config>"#);
    for (index, (name, _, _, _)) in objects.iter().enumerate() {
        let id = index + 1;
        xml.push_str(&format!(
            r#"<object id="{id}"><metadata key="name" value="{name}"/><metadata key="extruder" value="1"/><part id="{id}" subtype="normal_part"><metadata key="name" value="{name}"/><metadata key="matrix" value="1 0 0 0 0 1 0 0 0 0 1 0 0 0 0 1"/></part></object>"#
        ));
    }
    xml.push_str(r#"<plate><metadata key="plater_id" value="1"/><metadata key="plater_name" value=""/><metadata key="locked" value="false"/>"#);
    for (index, _) in objects.iter().enumerate() {
        let id = index + 1;
        xml.push_str(&format!(
            r#"<model_instance><metadata key="object_id" value="{id}"/><metadata key="instance_id" value="0"/><metadata key="identify_id" value="{id}"/></model_instance>"#
        ));
    }
    xml.push_str("</plate><assemble>");
    for (index, (_, _, _, transform)) in objects.iter().enumerate() {
        xml.push_str(&format!(
            r#"<assemble_item object_id="{}" instance_id="0" transform="{}" offset="0 0 0"/>"#,
            index + 1,
            transform_text(transform)
        ));
    }
    xml.push_str("</assemble></config>");
    xml
}

fn transform_text(transform: &[f64; 12]) -> String {
    transform.map(coord64).join(" ")
}

fn coord64(value: f64) -> String {
    if value == 0.0 {
        return "0".to_string();
    }
    trim_number(format!("{value:.6}"))
}

fn trim_number(mut text: String) -> String {
    if text.contains('.') {
        while text.ends_with('0') {
            text.pop();
        }
        if text.ends_with('.') {
            text.pop();
        }
    }
    if text == "-0" { "0".to_string() } else { text }
}

fn xml_text(value: &str) -> String {
    let mut text = String::new();
    for character in value.chars().filter(|character| !character.is_control()) {
        match character {
            '&' => text.push_str("&amp;"),
            '<' => text.push_str("&lt;"),
            '>' => text.push_str("&gt;"),
            '"' => text.push_str("&quot;"),
            _ => text.push(character),
        }
        if text.chars().count() >= 80 {
            break;
        }
    }
    if text.is_empty() {
        "Part".to_string()
    } else {
        text
    }
}

const CONTENT_TYPES: &str = r#"<?xml version="1.0" encoding="UTF-8"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="model" ContentType="application/vnd.ms-package.3dmanufacturing-3dmodel+xml"/></Types>"#;

const PLATE_CONTENT_TYPES: &str = r#"<?xml version="1.0" encoding="UTF-8"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="model" ContentType="application/vnd.ms-package.3dmanufacturing-3dmodel+xml"/><Default Extension="config" ContentType="text/xml"/></Types>"#;

const RELATIONSHIPS: &str = r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Target="/3D/3dmodel.model" Id="rel0" Type="http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel"/></Relationships>"#;

fn store_zip(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut archive = Vec::new();
    let mut directory = Vec::new();
    for (name, data) in files {
        let name = name.as_bytes();
        let offset = u32::try_from(archive.len()).expect("3MF package offset");
        let crc = crc32(data);
        let size = u32::try_from(data.len()).expect("3MF entry size");
        archive.extend_from_slice(&local_header(name, crc, size));
        archive.extend_from_slice(data);
        directory.extend_from_slice(&central_header(name, crc, size, offset));
    }
    let directory_offset = u32::try_from(archive.len()).expect("3MF directory offset");
    let directory_size = u32::try_from(directory.len()).expect("3MF directory size");
    let count = u16::try_from(files.len()).expect("3MF entry count");
    archive.extend_from_slice(&directory);
    archive.extend_from_slice(&end_of_directory(count, directory_size, directory_offset));
    archive
}

fn local_header(name: &[u8], crc: u32, size: u32) -> Vec<u8> {
    let mut header = Vec::with_capacity(30 + name.len());
    header.extend_from_slice(&0x04034b50u32.to_le_bytes());
    header.extend_from_slice(&20u16.to_le_bytes());
    header.extend_from_slice(&0u16.to_le_bytes());
    header.extend_from_slice(&0u16.to_le_bytes());
    header.extend_from_slice(&dos_time());
    header.extend_from_slice(&crc.to_le_bytes());
    header.extend_from_slice(&size.to_le_bytes());
    header.extend_from_slice(&size.to_le_bytes());
    header.extend_from_slice(&(name.len() as u16).to_le_bytes());
    header.extend_from_slice(&0u16.to_le_bytes());
    header.extend_from_slice(name);
    header
}

fn central_header(name: &[u8], crc: u32, size: u32, offset: u32) -> Vec<u8> {
    let mut header = Vec::with_capacity(46 + name.len());
    header.extend_from_slice(&0x02014b50u32.to_le_bytes());
    header.extend_from_slice(&20u16.to_le_bytes());
    header.extend_from_slice(&20u16.to_le_bytes());
    header.extend_from_slice(&0u16.to_le_bytes());
    header.extend_from_slice(&0u16.to_le_bytes());
    header.extend_from_slice(&dos_time());
    header.extend_from_slice(&crc.to_le_bytes());
    header.extend_from_slice(&size.to_le_bytes());
    header.extend_from_slice(&size.to_le_bytes());
    header.extend_from_slice(&(name.len() as u16).to_le_bytes());
    header.extend_from_slice(&0u16.to_le_bytes());
    header.extend_from_slice(&0u16.to_le_bytes());
    header.extend_from_slice(&0u16.to_le_bytes());
    header.extend_from_slice(&0u16.to_le_bytes());
    header.extend_from_slice(&0u32.to_le_bytes());
    header.extend_from_slice(&offset.to_le_bytes());
    header.extend_from_slice(name);
    header
}

fn end_of_directory(count: u16, size: u32, offset: u32) -> [u8; 22] {
    let mut header = [0u8; 22];
    header[..4].copy_from_slice(&0x06054b50u32.to_le_bytes());
    header[8..10].copy_from_slice(&count.to_le_bytes());
    header[10..12].copy_from_slice(&count.to_le_bytes());
    header[12..16].copy_from_slice(&size.to_le_bytes());
    header[16..20].copy_from_slice(&offset.to_le_bytes());
    header
}

/// 2024-01-01 00:00 in DOS date/time. Readers reject an all-zero timestamp.
fn dos_time() -> [u8; 4] {
    let date: u16 = (44 << 9) | (1 << 5) | 1;
    let mut bytes = [0u8; 4];
    bytes[2..].copy_from_slice(&date.to_le_bytes());
    bytes
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}

#[cfg(test)]
mod tests {
    use super::*;

    fn triangle_stl() -> Vec<u8> {
        let mut stl = vec![0u8; 84];
        stl[80..84].copy_from_slice(&1u32.to_le_bytes());
        let mut record = [0u8; 50];
        // Vertices start at byte 12: origin, (1, 0, 0), (0, 1, 0). The normal stays zero.
        for (offset, value) in [(24, 1.0f32), (40, 1.0)] {
            record[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }
        stl.extend_from_slice(&record);
        stl
    }

    #[test]
    fn binary_stl_becomes_a_millimetre_3mf_mesh() {
        let package = package_stl(&triangle_stl()).unwrap();
        let model = entry(&package, "3D/3dmodel.model");
        let xml = String::from_utf8(model).unwrap();
        assert!(xml.contains(r#"unit="millimeter""#));
        assert!(xml.contains(r#"<vertex x="0" y="0" z="0"/>"#));
        assert!(xml.contains(r#"<vertex x="1" y="0" z="0"/>"#));
        assert!(xml.contains(r#"<vertex x="0" y="1" z="0"/>"#));
        assert!(xml.contains(r#"<triangle v1="0" v2="1" v3="2"/>"#));
        assert!(entry(&package, "[Content_Types].xml").starts_with(b"<?xml"));
        assert!(
            String::from_utf8(entry(&package, "_rels/.rels"))
                .unwrap()
                .contains("/3D/3dmodel.model")
        );
    }

    #[test]
    fn identical_vertices_weld_and_degenerate_triangles_drop() {
        let mut stl = vec![0u8; 84];
        stl[80..84].copy_from_slice(&2u32.to_le_bytes());
        let point = |value: f32| value.to_le_bytes();
        for vertices in [
            [(0.0, 0.0, 0.0), (1.0, 0.0, 0.0), (0.0, 1.0, 0.0)],
            [(0.0, 0.0, 0.0), (1.0, 0.0, 0.0), (0.0, 0.0, 0.0)],
        ] {
            let mut record = [0u8; 50];
            for (index, (x, y, z)) in vertices.into_iter().enumerate() {
                let offset = 12 + index * 12;
                record[offset..offset + 4].copy_from_slice(&point(x));
                record[offset + 4..offset + 8].copy_from_slice(&point(y));
                record[offset + 8..offset + 12].copy_from_slice(&point(z));
            }
            stl.extend_from_slice(&record);
        }
        let xml =
            String::from_utf8(entry(&package_stl(&stl).unwrap(), "3D/3dmodel.model")).unwrap();
        assert_eq!(xml.matches("<vertex ").count(), 3);
        assert_eq!(xml.matches("<triangle ").count(), 1);
    }

    #[test]
    fn incomplete_stl_is_rejected() {
        assert!(package_stl(&[0u8; 10]).is_err());
        assert!(package_stl(&vec![0u8; 84]).is_err());
    }

    #[test]
    fn selected_parts_keep_their_pose_on_plate_one() {
        let mut shift = [0.0; 12];
        shift[0] = 1.0;
        shift[4] = 1.0;
        shift[8] = 1.0;
        shift[9] = 30.0;
        let package = package_plate(&[
            PlatePart {
                name: r#"base & "left""#,
                stl: &triangle_stl(),
                transform: pose_transform([0.0, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0]).unwrap(),
            },
            PlatePart {
                name: "lid",
                stl: &triangle_stl(),
                transform: shift,
            },
        ])
        .unwrap();
        let xml = String::from_utf8(entry(&package, "3D/3dmodel.model")).unwrap();
        assert_eq!(xml.matches("<object ").count(), 2);
        assert!(
            xml.contains("</mesh></object></resources><build>"),
            "resources must close before build so Bambu/Expat can parse the model"
        );
        assert!(xml.contains(r#"name="base &amp; &quot;left&quot;""#));
        assert!(
            xml.contains(
                r#"<item objectid="1" transform="1 0 0 0 1 0 0 0 1 0 0 0" printable="1"/>"#
            )
        );
        assert!(xml.contains(
            r#"<item objectid="2" transform="1 0 0 0 1 0 0 0 1 30 0 0" printable="1"/>"#
        ));
        let settings =
            String::from_utf8(entry(&package, "Metadata/model_settings.config")).unwrap();
        assert!(settings.contains(r#"<metadata key="plater_id" value="1"/>"#));
        assert!(settings.contains(r#"<metadata key="object_id" value="1"/>"#));
        assert!(settings.contains(r#"<metadata key="object_id" value="2"/>"#));
        assert!(settings.contains(
            r#"<assemble_item object_id="2" instance_id="0" transform="1 0 0 0 1 0 0 0 1 30 0 0" offset="0 0 0"/>"#
        ));
        assert!(package_plate(&[]).is_err());
    }

    #[test]
    fn overlapping_and_elevated_plate_parts_separate_flat_on_plate_one() {
        let package = package_plate(&[
            PlatePart {
                name: "lower",
                stl: &triangle_stl(),
                transform: pose_transform([0.0, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0]).unwrap(),
            },
            PlatePart {
                name: "upper",
                stl: &triangle_stl(),
                transform: pose_transform([0.0, 0.0, 15.0], [0.0, 0.0, 0.0, 1.0]).unwrap(),
            },
        ])
        .unwrap();
        let xml = String::from_utf8(entry(&package, "3D/3dmodel.model")).unwrap();
        assert_eq!(xml.matches("<object ").count(), 2);
        assert_eq!(xml.matches("<item ").count(), 2);
        assert!(xml.contains(
            r#"<item objectid="1" transform="1 0 0 0 1 0 0 0 1 0 0 0" printable="1"/>"#
        ));
        assert!(xml.contains(
            r#"<item objectid="2" transform="1 0 0 0 1 0 0 0 1 11 0 0" printable="1"/>"#
        ));
        let settings =
            String::from_utf8(entry(&package, "Metadata/model_settings.config")).unwrap();
        assert!(settings.contains(
            r#"<assemble_item object_id="2" instance_id="0" transform="1 0 0 0 1 0 0 0 1 11 0 0" offset="0 0 0"/>"#
        ));
    }

    #[test]
    fn combined_plate_merges_parts_into_one_object_at_published_poses() {
        let package = package_plate_combined(
            "assembly",
            &[
                PlatePart {
                    name: "base",
                    stl: &triangle_stl(),
                    transform: pose_transform([0.0, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0]).unwrap(),
                },
                PlatePart {
                    name: "lid",
                    stl: &triangle_stl(),
                    transform: pose_transform([30.0, 0.0, 15.0], [0.0, 0.0, 0.0, 1.0]).unwrap(),
                },
            ],
        )
        .unwrap();
        let xml = String::from_utf8(entry(&package, "3D/3dmodel.model")).unwrap();
        assert_eq!(xml.matches("<object ").count(), 1);
        assert_eq!(xml.matches("<item ").count(), 1);
        assert!(xml.contains(r#"name="assembly""#));
        assert!(xml.contains(r#"<vertex x="0" y="0" z="0"/>"#));
        assert!(xml.contains(r#"<vertex x="30" y="0" z="15"/>"#));
        assert!(xml.contains(r#"<vertex x="31" y="0" z="15"/>"#));
        assert!(xml.contains(r#"<vertex x="30" y="1" z="15"/>"#));
        assert_eq!(xml.matches("<triangle ").count(), 2);
        let settings =
            String::from_utf8(entry(&package, "Metadata/model_settings.config")).unwrap();
        assert_eq!(settings.matches("<object ").count(), 1);
        assert!(package_plate_combined("empty", &[]).is_err());
    }

    #[test]
    fn combine_binary_stls_concatenates_triangles_and_rejects_invalid() {
        let a = triangle_stl();
        let mut b = triangle_stl();
        let x = 20.0f32.to_le_bytes();
        b[84 + 12..84 + 16].copy_from_slice(&x);
        let combined = combine_binary_stls(&[&a, &b]).unwrap();
        assert_eq!(combined.len(), 84 + 2 * 50);
        assert_eq!(u32::from_le_bytes(combined[80..84].try_into().unwrap()), 2);
        assert_eq!(&combined[84..84 + 50], &a[84..]);
        assert_eq!(&combined[84 + 50..], &b[84..]);
        assert!(combine_binary_stls(&[]).is_err());
        assert!(combine_binary_stls(&[&a[..10]]).is_err());
        assert!(combine_binary_stls(&[&vec![0u8; 84]]).is_err());
    }

    #[test]
    fn pose_transform_is_the_3mf_column_order() {
        let quarter = 0.5f64.sqrt();
        let transform = pose_transform([4.0, 5.0, 6.0], [0.0, 0.0, quarter, quarter]).unwrap();
        let text = transform.map(|value| {
            if value.abs() < 1e-6 {
                0.0
            } else {
                (value * 1e6).round() / 1e6
            }
        });
        assert_eq!(text[0], 0.0);
        assert_eq!(text[1], 1.0);
        assert_eq!(text[2], 0.0);
        assert_eq!(text[3], -1.0);
        assert_eq!(text[4], 0.0);
        assert_eq!(text[9], 4.0);
        assert_eq!(text[10], 5.0);
        assert_eq!(text[11], 6.0);
        assert!(pose_transform([0.0, 0.0, 0.0], [2.0, 0.0, 0.0, 0.0]).is_err());
    }

    fn entry(package: &[u8], name: &str) -> Vec<u8> {
        let needle = name.as_bytes();
        let mut offset = 0;
        while offset + 30 < package.len() {
            if package[offset..offset + 4] != 0x04034b50u32.to_le_bytes() {
                break;
            }
            let size =
                u32::from_le_bytes(package[offset + 18..offset + 22].try_into().unwrap()) as usize;
            let name_len =
                u16::from_le_bytes(package[offset + 26..offset + 28].try_into().unwrap()) as usize;
            let extra =
                u16::from_le_bytes(package[offset + 28..offset + 30].try_into().unwrap()) as usize;
            let start = offset + 30 + name_len + extra;
            if &package[offset + 30..offset + 30 + name_len] == needle {
                return package[start..start + size].to_vec();
            }
            offset = start + size;
        }
        panic!("missing {name}");
    }
}
