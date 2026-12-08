//! 3MF package of a binary STL mesh. Coordinates stay millimetres; the mesh is
//! the STL Cadpad already tessellated, welded on identical float32 vertices.
use std::collections::HashMap;

const MAX_TRIANGLES: usize = 5_000_000;

/// Build a stored (uncompressed) 3MF package from a binary STL.
pub fn package_stl(stl: &[u8]) -> Result<Vec<u8>, &'static str> {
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
    let model = model_xml(&points, &indices);
    let files = [
        ("[Content_Types].xml", CONTENT_TYPES.as_bytes()),
        ("_rels/.rels", RELATIONSHIPS.as_bytes()),
        ("3D/3dmodel.model", model.as_bytes()),
    ];
    Ok(store_zip(&files))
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

const CONTENT_TYPES: &str = r#"<?xml version="1.0" encoding="UTF-8"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="model" ContentType="application/vnd.ms-package.3dmanufacturing-3dmodel+xml"/></Types>"#;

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
