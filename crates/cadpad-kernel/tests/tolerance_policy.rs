use std::fs;
use std::path::{Path, PathBuf};

use cadpad_kernel::tolerance::{
    CONFUSION_TOLERANCE_MM, EntityTolerance, LINEAR_TOLERANCE_MM, MAX_ENTITY_TOLERANCE_MM,
    OPERATION_TOLERANCE_GROWTH_MM,
};

fn collect_rust_sources(dir: &Path, out: &mut Vec<PathBuf>) {
    let entries = fs::read_dir(dir).expect("read source directory");
    for entry in entries {
        let entry = entry.expect("read source entry");
        let path = entry.path();
        if path.is_dir() {
            collect_rust_sources(&path, out);
        } else if path.extension().and_then(|ext| ext.to_str()) == Some("rs") {
            out.push(path);
        }
    }
}

/// Replace comments and string/char literals with spaces, preserving newlines.
fn strip_comments_and_strings(source: &str) -> String {
    let bytes = source.as_bytes();
    let mut out = bytes.to_vec();
    let len = bytes.len();
    let mut i = 0usize;
    let mask = |out: &mut [u8], from: usize, to: usize| {
        for byte in &mut out[from..to] {
            if *byte != b'\n' {
                *byte = b' ';
            }
        }
    };
    while i < len {
        if bytes[i] == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            let start = i;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            mask(&mut out, start, i);
        } else if bytes[i] == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            let start = i;
            let mut depth = 0usize;
            while i < len {
                if bytes[i] == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
                    depth += 1;
                    i += 2;
                } else if bytes[i] == b'*' && i + 1 < len && bytes[i + 1] == b'/' {
                    depth -= 1;
                    i += 2;
                    if depth == 0 {
                        break;
                    }
                } else {
                    i += 1;
                }
            }
            mask(&mut out, start, i.min(len));
        } else if bytes[i] == b'"' {
            let start = i;
            i += 1;
            while i < len {
                if bytes[i] == b'\\' {
                    i += 2;
                } else if bytes[i] == b'"' {
                    i += 1;
                    break;
                } else {
                    i += 1;
                }
            }
            mask(&mut out, start, i.min(len));
        } else if bytes[i] == b'\'' {
            // Char literal, but not a lifetime such as `'static`.
            let is_escape = i + 1 < len && bytes[i + 1] == b'\\';
            let closes_soon = if is_escape {
                i + 3 < len && bytes[i + 2] != b'\'' && bytes[i + 3] == b'\''
            } else {
                i + 2 < len && bytes[i + 2] == b'\''
            };
            if closes_soon {
                let start = i;
                i += if is_escape { 4 } else { 3 };
                mask(&mut out, start, i);
            } else {
                i += 1;
            }
        } else {
            i += 1;
        }
    }
    String::from_utf8(out).expect("source remains UTF-8")
}

fn find_subslice(haystack: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if needle.is_empty() || from >= haystack.len() {
        return None;
    }
    haystack[from..]
        .windows(needle.len())
        .position(|window| window == needle)
        .map(|pos| pos + from)
}

/// Mask out `#[cfg(test)]` items so tests may use explicit expectation
/// tolerances.
fn mask_cfg_test(cleaned: &str) -> String {
    let needle = b"#[cfg(test)]";
    let mut out = cleaned.as_bytes().to_vec();
    let mut search = 0usize;
    while let Some(attribute_start) = find_subslice(&out, needle, search) {
        let mut cursor = attribute_start + needle.len();
        while cursor < out.len() && out[cursor] != b'{' && out[cursor] != b';' {
            cursor += 1;
        }
        let end = if cursor >= out.len() {
            out.len()
        } else if out[cursor] == b';' {
            cursor + 1
        } else {
            let mut depth = 0i32;
            let mut index = cursor;
            while index < out.len() {
                match out[index] {
                    b'{' => depth += 1,
                    b'}' => {
                        depth -= 1;
                        if depth == 0 {
                            index += 1;
                            break;
                        }
                    }
                    _ => {}
                }
                index += 1;
            }
            index
        };
        for byte in &mut out[attribute_start..end] {
            if *byte != b'\n' {
                *byte = b' ';
            }
        }
        search = end;
    }
    String::from_utf8(out).expect("source remains UTF-8")
}

fn is_ident_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// Find floating-point literals whose magnitude is non-zero and at most
/// `1e-3` outside `tolerance.rs`.
fn find_forbidden_literals(path: &Path, source: &str) -> Vec<String> {
    let cleaned = mask_cfg_test(&strip_comments_and_strings(source));
    let bytes = cleaned.as_bytes();
    let len = bytes.len();
    let mut violations = Vec::new();
    let mut i = 0usize;
    while i < len {
        let starts_number = bytes[i].is_ascii_digit()
            || (bytes[i] == b'.' && i + 1 < len && bytes[i + 1].is_ascii_digit());
        let prev_is_ident = i > 0 && is_ident_byte(bytes[i - 1]);
        if !starts_number || prev_is_ident {
            i += 1;
            continue;
        }
        let start = i;
        while i < len && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
            i += 1;
        }
        if i < len && bytes[i] == b'.' {
            i += 1;
            while i < len && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
                i += 1;
            }
        }
        if i < len && (bytes[i] == b'e' || bytes[i] == b'E') {
            let exp_start = i;
            i += 1;
            if i < len && (bytes[i] == b'+' || bytes[i] == b'-') {
                i += 1;
            }
            let digits_start = i;
            while i < len && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
                i += 1;
            }
            if i == digits_start {
                i = exp_start;
            }
        }
        // Consume a numeric type suffix such as `f64`.
        if i + 3 <= len && (bytes[i] == b'f' || bytes[i] == b'u' || bytes[i] == b'i') {
            while i < len && bytes[i].is_ascii_alphanumeric() {
                i += 1;
            }
        }
        let raw = &cleaned[start..i];
        let has_float_marker = raw.contains('.') || raw.contains('e') || raw.contains('E');
        if !has_float_marker {
            continue;
        }
        let mut normalized = raw.replace('_', "");
        if let Some(stripped) = normalized.strip_suffix("f32") {
            normalized = stripped.to_string();
        } else if let Some(stripped) = normalized.strip_suffix("f64") {
            normalized = stripped.to_string();
        }
        let Ok(value) = normalized.parse::<f64>() else {
            continue;
        };
        if value != 0.0 && value.abs() <= 1e-3 {
            let line = source[..start.min(source.len())]
                .bytes()
                .filter(|b| *b == b'\n')
                .count()
                + 1;
            violations.push(format!(
                "{}:{line}: `{raw}` (absolute value {value:e})",
                path.display()
            ));
        }
    }
    violations
}

#[test]
fn no_tolerance_literals_outside_tolerance_module() {
    let src_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    collect_rust_sources(&src_dir, &mut files);
    files.sort();
    assert!(!files.is_empty(), "no Rust sources discovered");

    let mut scanned = 0usize;
    let mut violations = Vec::new();
    for file in files {
        if file.file_name().and_then(|name| name.to_str()) == Some("tolerance.rs") {
            continue;
        }
        let source = fs::read_to_string(&file).expect("read Rust source");
        scanned += 1;
        violations.extend(find_forbidden_literals(&file, &source));
    }
    assert!(scanned > 0, "expected sources outside tolerance.rs");
    assert!(
        violations.is_empty(),
        "tolerance literals must live in tolerance.rs:\n{}",
        violations.join("\n")
    );
}

#[test]
fn tolerance_policy_values_and_growth_are_consistent() {
    assert_eq!(LINEAR_TOLERANCE_MM, CONFUSION_TOLERANCE_MM);
    const {
        assert!(OPERATION_TOLERANCE_GROWTH_MM > 0.0);
        assert!(MAX_ENTITY_TOLERANCE_MM > LINEAR_TOLERANCE_MM);
    }
    assert!(EntityTolerance::exact().covers(EntityTolerance::exact()));
    assert_eq!(EntityTolerance::exact().after_rigid_transform(), EntityTolerance::exact());

    let one_step = EntityTolerance::exact().grown_by(1);
    assert!(one_step.linear_mm > EntityTolerance::exact().linear_mm);
    assert_eq!(one_step.angular_rad, EntityTolerance::exact().angular_rad);
    assert_eq!(one_step.linear_mm, LINEAR_TOLERANCE_MM + OPERATION_TOLERANCE_GROWTH_MM);

    let many = EntityTolerance::exact().grown_by(u32::MAX);
    assert_eq!(many.linear_mm, MAX_ENTITY_TOLERANCE_MM);

    let merged = EntityTolerance::exact().merge(one_step);
    assert_eq!(merged, one_step);
    assert!(merged.covers(EntityTolerance::exact()));
    assert!(EntityTolerance::from_linear_mm(0.0).linear_mm >= CONFUSION_TOLERANCE_MM);
}
