//! J01-J07: folder project closure and portable `.cadpack` archive exchange.
use cadpad_core::Inputs;
use cadpad_core::cadpack::{
    self, ArchiveEntry, FIXED_CREATED, MANIFEST_NAME, MAX_FILES, Role, SCHEMA, UnpackOptions,
    VERSION,
};
use cadpad_core::portable::bytes_hash;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

fn make_inputs(
    files: BTreeMap<String, String>,
    entry: &str,
    assets: BTreeMap<String, String>,
) -> Inputs {
    serde_json::from_value(json!({
        "files": files,
        "parameters": {},
        "annotations": [],
        "mechanism": {},
        "entry_point": entry,
        "assets": assets,
        "dependencies": {}
    }))
    .expect("inputs deserialize")
}

fn simple_document(name: &str) -> String {
    json!({
        "schema": "cadpad.native/1",
        "version": 1,
        "name": name,
        "units": "mm",
        "parts": [{"id": "part:main", "name": "main", "features": []}],
        "occurrences": [],
        "outputs": []
    })
    .to_string()
}

fn linked_document(name: &str, links: &[&str]) -> String {
    let parts: Vec<Value> = links
        .iter()
        .enumerate()
        .map(|(index, link)| {
            json!({
                "id": format!("part:{index}"),
                "name": format!("linked {index}"),
                "link": {"path": link}
            })
        })
        .collect();
    json!({
        "schema": "cadpad.native/1",
        "version": 1,
        "name": name,
        "units": "mm",
        "parts": parts,
        "occurrences": [],
        "outputs": []
    })
    .to_string()
}

struct Fixture {
    inputs: Inputs,
    blobs: BTreeMap<String, Vec<u8>>,
    asset_digest: String,
    font_digest: String,
}

fn fixture() -> Fixture {
    let plate = b"ISO-10303-21;\nSTEP PLATE DATA\n".to_vec();
    let plate_digest = bytes_hash(&plate);
    let font = b"FONT DATA FOR LABEL\n".to_vec();
    let font_digest = bytes_hash(&font);
    let script = "def blade(radius):\n    return radius * 9\n";
    let script_digest = bytes_hash(script.as_bytes());

    let entry = json!({
        "schema": "cadpad.native/1",
        "version": 1,
        "name": "Fixture",
        "units": "mm",
        "assets": {
            "plate.step": {"path": "plate.step", "kind": "step", "sha256": plate_digest},
            "plate-copy.step": {"path": "plate-copy.step", "kind": "step", "sha256": plate_digest},
            "label.ttf": {"path": "font/label.ttf", "kind": "font", "sha256": font_digest}
        },
        "generators": {
            "blade": {"source": {"kind": "project", "path": "scripts/blade.py", "sha256": script_digest}}
        },
        "parts": [
            {"id": "part:rotor", "name": "Rotor", "link": {"path": "parts/rotor.cadpad"}},
            {"id": "part:import", "name": "Plate", "features": [
                {"id": "feat:import", "kind": "step_import", "params": {"asset": "plate.step"}}
            ]}
        ],
        "occurrences": [],
        "outputs": []
    })
    .to_string();

    let mut files = BTreeMap::new();
    files.insert("model.cadpad".into(), entry);
    files.insert(
        "parts/rotor.cadpad".into(),
        linked_document("Rotor", &["parts/bearing.cadpad"]),
    );
    files.insert(
        "parts/bearing.cadpad".into(),
        simple_document("Bearing"),
    );
    files.insert("scripts/blade.py".into(), script.to_string());
    files.insert("fonts/Display.ttf".into(), "DISPLAY FONT BYTES".into());
    files.insert("helpers.py".into(), "def helper():\n    return 1\n".into());
    // Secrets, caches, trust decisions and unrelated tool files stay excluded.
    files.insert(".env".into(), "CADPAD_SECRET=top-secret\n".into());
    files.insert(".cadpad/approvals.json".into(), "{\"approved\":true}".into());
    files.insert("node_modules/pkg/index.py".into(), "cached".into());
    files.insert("revisions/old.py".into(), "old".into());

    let mut assets = BTreeMap::new();
    assets.insert("plate.step".into(), plate_digest.clone());
    assets.insert("plate-copy.step".into(), plate_digest.clone());
    assets.insert("font/label.ttf".into(), font_digest.clone());

    let mut blobs = BTreeMap::new();
    blobs.insert(plate_digest.clone(), plate);
    blobs.insert(font_digest.clone(), font);

    Fixture {
        inputs: make_inputs(files, "model.cadpad", assets),
        blobs,
        asset_digest: plate_digest,
        font_digest,
    }
}

fn paths(closure: &cadpack::Closure) -> BTreeMap<String, Role> {
    closure
        .entries
        .iter()
        .map(|entry| (entry.path.clone(), entry.role))
        .collect()
}

fn issues_by_kind(closure: &cadpack::Closure) -> BTreeSet<(&'static str, String)> {
    closure
        .issues
        .iter()
        .map(|issue| {
            let kind = match issue.kind {
                cadpack::IssueKind::Missing => "missing",
                cadpack::IssueKind::Circular => "circular",
                cadpack::IssueKind::Changed => "changed",
                cadpack::IssueKind::Invalid => "invalid",
                cadpack::IssueKind::Collision => "collision",
            };
            (kind, issue.path.clone())
        })
        .collect()
}

fn temp_dir() -> tempfile::TempDir {
    tempfile::tempdir().expect("tempdir")
}

fn write_project(root: &Path, files: &[(&str, &[u8])]) {
    for (path, data) in files {
        let full = root.join(path);
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        fs::write(full, data).unwrap();
    }
}

// ---------------------------------------------------------------------------
// Minimal ZIP builder for adversarial archives
// ---------------------------------------------------------------------------

fn test_crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for byte in data {
        crc ^= *byte as u32;
        for _ in 0..8 {
            let mask = if crc & 1 != 0 { 0xEDB8_8320 } else { 0 };
            crc = (crc >> 1) ^ mask;
        }
    }
    !crc
}

struct TestMember {
    name: String,
    data: Vec<u8>,
    method: u16,
    crc: u32,
    compressed: u32,
    uncompressed: u32,
    external: u32,
}

impl TestMember {
    fn stored(name: &str, data: &[u8]) -> Self {
        Self {
            name: name.into(),
            data: data.to_vec(),
            method: 0,
            crc: test_crc32(data),
            compressed: data.len() as u32,
            uncompressed: data.len() as u32,
            external: 0,
        }
    }
    fn stored_bad_crc(name: &str, data: &[u8]) -> Self {
        let mut member = Self::stored(name, data);
        member.crc ^= 1;
        member
    }
    fn symlink(name: &str, data: &[u8]) -> Self {
        let mut member = Self::stored(name, data);
        member.external = 0o120777 << 16;
        member
    }
    fn deflate_bomb(name: &str, compressed: u32, uncompressed: u32) -> Self {
        Self {
            name: name.into(),
            data: vec![0; compressed as usize],
            method: 8,
            crc: 0,
            compressed,
            uncompressed,
            external: 0,
        }
    }
}

fn test_zip(members: &[TestMember]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for member in members {
        let name = member.name.as_bytes();
        let offset = out.len() as u32;
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0x0800u16.to_le_bytes());
        out.extend_from_slice(&member.method.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0x0021u16.to_le_bytes());
        out.extend_from_slice(&member.crc.to_le_bytes());
        out.extend_from_slice(&member.compressed.to_le_bytes());
        out.extend_from_slice(&member.uncompressed.to_le_bytes());
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name);
        out.extend_from_slice(&member.data);

        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&0x0800u16.to_le_bytes());
        central.extend_from_slice(&member.method.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0x0021u16.to_le_bytes());
        central.extend_from_slice(&member.crc.to_le_bytes());
        central.extend_from_slice(&member.compressed.to_le_bytes());
        central.extend_from_slice(&member.uncompressed.to_le_bytes());
        central.extend_from_slice(&(name.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&member.external.to_le_bytes());
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name);
    }
    let central_offset = out.len() as u32;
    let central_size = central.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(members.len() as u16).to_le_bytes());
    out.extend_from_slice(&(members.len() as u16).to_le_bytes());
    out.extend_from_slice(&central_size.to_le_bytes());
    out.extend_from_slice(&central_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

fn manifest_bytes(
    version: u32,
    schema: &str,
    root: &str,
    entries: Value,
    blobs: Value,
    assets: Value,
) -> Vec<u8> {
    let manifest = json!({
        "schema": schema,
        "version": version,
        "root_entry": root,
        "tool": {"name": "cadpad", "version": "0.1.0"},
        "created": FIXED_CREATED,
        "entries": entries,
        "blobs": blobs,
        "assets": assets
    });
    let mut bytes = serde_json::to_vec_pretty(&manifest).unwrap();
    bytes.push(b'\n');
    bytes
}

fn valid_stored_archive() -> Vec<u8> {
    let data = simple_document("Stored");
    let sha = bytes_hash(data.as_bytes());
    let manifest = manifest_bytes(
        1,
        SCHEMA,
        "model.cadpad",
        json!([{
            "path": "model.cadpad",
            "role": "entry",
            "bytes": data.len(),
            "sha256": sha
        }]),
        json!({}),
        json!({}),
    );
    test_zip(&[
        TestMember::stored(MANIFEST_NAME, &manifest),
        TestMember::stored("model.cadpad", data.as_bytes()),
    ])
}

fn assert_no_leftovers(parent: &Path) {
    for entry in fs::read_dir(parent).unwrap() {
        let name = entry.unwrap().file_name().to_string_lossy().to_string();
        assert!(
            !name.contains("cadpack-staging")
                && !name.contains("cadpack-backup")
                && !name.ends_with(".tmp"),
            "leftover temporary artifact `{name}` in {}",
            parent.display()
        );
    }
}

// ---------------------------------------------------------------------------
// J01/J02: closure resolution
// ---------------------------------------------------------------------------

#[test]
fn closure_resolves_links_generators_assets_fonts_and_excludes_secrets() {
    let fixture = fixture();
    let closure = cadpack::resolve_closure_from_inputs(&fixture.inputs, &fixture.blobs).unwrap();
    assert!(closure.is_clean(), "issues: {:?}", closure.issues);
    assert_eq!(closure.entry, "model.cadpad");
    let roles = paths(&closure);
    assert_eq!(roles["model.cadpad"], Role::Entry);
    assert_eq!(roles["parts/rotor.cadpad"], Role::Linked);
    assert_eq!(roles["parts/bearing.cadpad"], Role::Linked);
    assert_eq!(roles["scripts/blade.py"], Role::Generator);
    assert_eq!(roles["assets/plate.step"], Role::Asset);
    assert_eq!(roles["assets/plate-copy.step"], Role::Asset);
    assert_eq!(roles["assets/font/label.ttf"], Role::Font);
    assert_eq!(roles["fonts/Display.ttf"], Role::Font);
    assert_eq!(roles["helpers.py"], Role::Source);
    assert_eq!(roles[".cadpad/project.json"], Role::Metadata);
    assert_eq!(roles[".cadpad/parameters.json"], Role::Metadata);
    assert_eq!(roles[".cadpad/annotations.json"], Role::Metadata);
    assert_eq!(roles[".cadpad/mechanism.json"], Role::Metadata);
    for excluded in [
        ".env",
        ".cadpad/approvals.json",
        "node_modules/pkg/index.py",
        "revisions/old.py",
    ] {
        assert!(!roles.contains_key(excluded), "excluded `{excluded}` leaked");
    }
    let plate = closure
        .entries
        .iter()
        .find(|entry| entry.path == "assets/plate.step")
        .unwrap();
    assert_eq!(plate.sha256, fixture.asset_digest);
    assert_eq!(plate.digest, fixture.asset_digest);
    assert!(!plate.changed);
    let label = closure
        .entries
        .iter()
        .find(|entry| entry.path == "assets/font/label.ttf")
        .unwrap();
    assert_eq!(label.sha256, fixture.font_digest);
    let entry_references = &closure.references["model.cadpad"];
    assert!(entry_references.contains(&"parts/rotor.cadpad".to_string()));
    assert!(entry_references.contains(&"scripts/blade.py".to_string()));
    assert!(entry_references.contains(&"assets/plate.step".to_string()));
    assert!(entry_references.contains(&"assets/plate-copy.step".to_string()));
}

#[test]
fn closure_reports_missing_circular_and_changed_inputs() {
    // Missing linked model.
    let mut files = BTreeMap::new();
    files.insert(
        "model.cadpad".into(),
        linked_document("Root", &["parts/missing.cadpad"]),
    );
    let inputs = make_inputs(files, "model.cadpad", BTreeMap::new());
    let closure = cadpack::resolve_closure_from_inputs(&inputs, &BTreeMap::new()).unwrap();
    assert!(!closure.is_clean());
    assert!(
        issues_by_kind(&closure).contains(&("missing", "parts/missing.cadpad".to_string())),
        "{:?}",
        closure.issues
    );

    // Circular links through the entry.
    let mut files = BTreeMap::new();
    files.insert("a.cadpad".into(), linked_document("A", &["b.cadpad"]));
    files.insert("b.cadpad".into(), linked_document("B", &["a.cadpad"]));
    let inputs = make_inputs(files, "a.cadpad", BTreeMap::new());
    let closure = cadpack::resolve_closure_from_inputs(&inputs, &BTreeMap::new()).unwrap();
    let issues = issues_by_kind(&closure);
    assert!(issues.contains(&("circular", "a.cadpad".to_string())), "{:?}", closure.issues);
    assert!(!closure.is_clean());

    // Declared asset digest differs from the bytes.
    let data = b"actual asset bytes".to_vec();
    let declared = "0".repeat(64);
    let entry = json!({
        "schema": "cadpad.native/1", "version": 1, "name": "Changed", "units": "mm",
        "assets": {"part.step": {"path": "part.step", "kind": "step", "sha256": declared}},
        "parts": [{"id": "part:main", "name": "main", "features": []}],
        "occurrences": [], "outputs": []
    })
    .to_string();
    let mut files = BTreeMap::new();
    files.insert("model.cadpad".into(), entry);
    let mut assets = BTreeMap::new();
    assets.insert("part.step".into(), declared.clone());
    let mut blobs = BTreeMap::new();
    blobs.insert(declared.clone(), data.clone());
    let inputs = make_inputs(files, "model.cadpad", assets);
    let closure = cadpack::resolve_closure_from_inputs(&inputs, &blobs).unwrap();
    let entry = closure
        .entries
        .iter()
        .find(|entry| entry.path == "assets/part.step")
        .unwrap();
    assert!(entry.changed);
    assert_eq!(entry.digest, declared);
    assert_eq!(entry.sha256, bytes_hash(&data));
    assert!(issues_by_kind(&closure).contains(&("changed", "assets/part.step".to_string())));

    // Missing managed asset bytes.
    let mut assets = BTreeMap::new();
    assets.insert("gone.step".into(), bytes_hash(b"gone"));
    let inputs = make_inputs(
        BTreeMap::from([("model.cadpad".into(), simple_document("Gone"))]),
        "model.cadpad",
        assets,
    );
    let closure = cadpack::resolve_closure_from_inputs(&inputs, &BTreeMap::new()).unwrap();
    assert!(issues_by_kind(&closure).contains(&("missing", "assets/gone.step".to_string())));

    // Case-insensitive path collisions are reported instead of silently merged.
    let mut files = BTreeMap::new();
    files.insert(
        "model.cadpad".into(),
        linked_document("Case", &["Parts/Rotor.cadpad", "parts/rotor.cadpad"]),
    );
    files.insert("Parts/Rotor.cadpad".into(), simple_document("Upper"));
    files.insert("parts/rotor.cadpad".into(), simple_document("Lower"));
    let inputs = make_inputs(files, "model.cadpad", BTreeMap::new());
    let closure = cadpack::resolve_closure_from_inputs(&inputs, &BTreeMap::new()).unwrap();
    assert!(
        closure
            .issues
            .iter()
            .any(|issue| issue.kind == cadpack::IssueKind::Collision),
        "{:?}",
        closure.issues
    );
}

#[test]
fn closure_supports_unicode_names_moved_folders_and_relinking() {
    let temp = temp_dir();
    let project = temp.path().join("proj-ñ");
    let asset = b"ASSET FOR UNICODE PROJECT".to_vec();
    let asset_digest = bytes_hash(&asset);
    let entry_name = "modelo-ñ.cadpad";
    let linked = "piezas/pièce-é.cadpad";
    let nested = "piezas/anidado/零件.cadpad";
    let asset_path = "assets/placa-ñ.step";

    let entry = json!({
        "schema": "cadpad.native/1", "version": 1, "name": "Proyecto", "units": "mm",
        "assets": {"placa-ñ.step": {"path": "placa-ñ.step", "kind": "step", "sha256": asset_digest}},
        "parts": [{"id": "part:linked", "name": "Pieza", "link": {"path": linked}}],
        "occurrences": [], "outputs": []
    })
    .to_string();
    write_project(
        &project,
        &[
            (entry_name, entry.as_bytes()),
            (linked, linked_document("Pièce", &[nested]).as_bytes()),
            (nested, simple_document("零件").as_bytes()),
            ("assets/placa-ñ.step", asset.as_slice()),
            // Unrelated files a folder scan would pick up must stay out.
            ("unrelated.cadpad", simple_document("Unrelated").as_bytes()),
            ("notes.txt", b"notes"),
            (".env", b"SECRET=1"),
            (".cadpad/approvals.json", b"{}"),
            ("node_modules/pkg/index.py", b"cached"),
        ],
    );

    let closure = cadpack::resolve_closure_from_folder(&project, entry_name).unwrap();
    assert!(closure.is_clean(), "issues: {:?}", closure.issues);
    let roles = paths(&closure);
    assert_eq!(roles.len(), 4, "{roles:?}");
    assert_eq!(roles[entry_name], Role::Entry);
    assert_eq!(roles[linked], Role::Linked);
    assert_eq!(roles[nested], Role::Linked);
    assert_eq!(roles[asset_path], Role::Asset);
    assert!(!roles.contains_key("unrelated.cadpad"));
    assert!(!roles.contains_key(".env"));
    assert!(!roles.contains_key("notes.txt"));

    // Export before moving the folder.
    let mut files = BTreeMap::new();
    files.insert(entry_name.to_string(), entry.clone());
    files.insert(
        linked.to_string(),
        linked_document("Pièce", &[nested]),
    );
    files.insert(nested.to_string(), simple_document("零件"));
    let mut assets = BTreeMap::new();
    assets.insert("placa-ñ.step".into(), asset_digest.clone());
    let inputs = make_inputs(files, entry_name, assets);
    let before = temp.path().join("before.cadpack");
    cadpack::export_archive(&inputs, entry_name, &closure, &before).unwrap();

    // Moved folders keep resolving with relative paths only.
    let moved = temp.path().join("moved-project");
    fs::rename(&project, &moved).unwrap();
    let moved_closure = cadpack::resolve_closure_from_folder(&moved, entry_name).unwrap();
    assert!(moved_closure.is_clean(), "{:?}", moved_closure.issues);
    assert_eq!(moved_closure.entries, closure.entries);
    let after = temp.path().join("after.cadpack");
    cadpack::export_archive(&inputs, entry_name, &moved_closure, &after).unwrap();
    assert_eq!(
        fs::read(&before).unwrap(),
        fs::read(&after).unwrap(),
        "moved folders must produce identical deterministic archives"
    );

    // A moved archive unpacks across directories.
    let relocated = temp.path().join("relocated").join("share.cadpack");
    fs::create_dir_all(relocated.parent().unwrap()).unwrap();
    fs::copy(&before, &relocated).unwrap();
    let restored = temp.path().join("restored-from-relocated");
    let report = cadpack::unpack_archive(&relocated, &restored, &UnpackOptions::fail()).unwrap();
    assert_eq!(report.root_entry, entry_name);
    assert_eq!(
        fs::read(restored.join(asset_path)).unwrap(),
        asset
    );
    assert_eq!(
        fs::read_to_string(restored.join(nested)).unwrap(),
        simple_document("零件")
    );

    // Relinking rewrites only project-relative links, never machine paths.
    let mut files = BTreeMap::new();
    files.insert(
        "model.cadpad".into(),
        linked_document("Relink", &["parts/old.cadpad"]),
    );
    files.insert("parts/new.cadpad".into(), simple_document("New"));
    let mut inputs = make_inputs(files, "model.cadpad", BTreeMap::new());
    let closure = cadpack::resolve_closure_from_inputs(&inputs, &BTreeMap::new()).unwrap();
    assert!(issues_by_kind(&closure).contains(&("missing", "parts/old.cadpad".to_string())));
    assert_eq!(
        cadpack::relink_links(&mut inputs, "parts/old.cadpad", "parts/new.cadpad").unwrap(),
        1
    );
    let relinked = cadpack::resolve_closure_from_inputs(&inputs, &BTreeMap::new()).unwrap();
    assert!(relinked.is_clean(), "{:?}", relinked.issues);
    assert_eq!(paths(&relinked)["parts/new.cadpad"], Role::Linked);
    assert!(!inputs.files["model.cadpad"].contains(temp.path().to_str().unwrap()));
}

// ---------------------------------------------------------------------------
// J04/J06: deterministic archive roundtrip and inspection
// ---------------------------------------------------------------------------

#[test]
fn archive_roundtrip_is_deterministic_and_deduplicates_assets() {
    let fixture = fixture();
    let closure = cadpack::resolve_closure_from_inputs(&fixture.inputs, &fixture.blobs).unwrap();
    assert!(closure.is_clean());
    let temp = temp_dir();
    let first = temp.path().join("first.cadpack");
    let second = temp.path().join("second.cadpack");
    let report = cadpack::export_archive(&fixture.inputs, "model.cadpad", &closure, &first)
        .unwrap();
    cadpack::export_archive(&fixture.inputs, "model.cadpad", &closure, &second).unwrap();
    let first_bytes = fs::read(&first).unwrap();
    let second_bytes = fs::read(&second).unwrap();
    assert_eq!(first_bytes, second_bytes, "exports must be byte deterministic");
    assert_eq!(report.format, SCHEMA);
    assert_eq!(report.version, VERSION);
    assert_eq!(report.root_entry, "model.cadpad");
    assert_eq!(report.sha256, bytes_hash(&first_bytes));
    assert_eq!(report.bytes, first_bytes.len() as u64);
    assert!(report.entries.iter().any(|entry| entry.path == "model.cadpad"));
    assert!(report.entries.iter().any(|entry| entry.path == "parts/rotor.cadpad"));
    assert!(report.entries.iter().any(|entry| entry.path == "scripts/blade.py"));
    assert!(report.entries.iter().any(|entry| entry.path == "fonts/Display.ttf"));
    assert!(!report.entries.iter().any(|entry| entry.path == ".env"));
    // Both logical asset links share one deduplicated blob.
    assert_eq!(
        report.assets["assets/plate.step"],
        report.assets["assets/plate-copy.step"]
    );
    assert_eq!(report.blobs.len(), 2, "plate and font blobs only");
    assert!(
        report
            .blobs
            .contains_key(&report.assets["assets/plate.step"])
    );
    assert!(
        report
            .blobs
            .contains_key(&report.assets["assets/font/label.ttf"])
    );

    // Fixed 1980 timestamps on the first local header.
    let position = first_bytes
        .windows(4)
        .position(|window| window == 0x0403_4b50u32.to_le_bytes())
        .unwrap();
    assert_eq!(&first_bytes[position + 10..position + 14], &[0, 0, 0x21, 0]);

    let inspection = cadpack::inspect_archive(&first).unwrap();
    assert_eq!(inspection.format, SCHEMA);
    assert_eq!(inspection.version, VERSION);
    assert_eq!(inspection.created, FIXED_CREATED);
    assert_eq!(inspection.tool.name, "cadpad");
    assert_eq!(inspection.root_entry, "model.cadpad");
    assert_eq!(inspection.entries, report.entries);
    let sorted: Vec<&str> = inspection
        .entries
        .iter()
        .map(|entry| entry.path.as_str())
        .collect();
    let mut expected = sorted.clone();
    expected.sort();
    assert_eq!(sorted, expected);
    assert_eq!(inspection.sha256, report.sha256);

    // Roundtrip into a fresh directory.
    let restored = temp.path().join("restored");
    let unpacked = cadpack::unpack_archive(&first, &restored, &UnpackOptions::fail()).unwrap();
    assert_eq!(unpacked.root_entry, "model.cadpad");
    assert_eq!(unpacked.format, SCHEMA);
    assert_eq!(unpacked.version, VERSION);
    assert_eq!(unpacked.archive_sha256, report.sha256);
    for entry in &report.entries {
        let target = restored.join(&entry.path);
        let data = fs::read(&target).unwrap();
        assert_eq!(data.len() as u64, entry.bytes, "{}", entry.path);
        assert_eq!(bytes_hash(&data), entry.sha256, "{}", entry.path);
    }
    assert_eq!(
        fs::read(restored.join("assets/plate.step")).unwrap(),
        b"ISO-10303-21;\nSTEP PLATE DATA\n"
    );
    assert_eq!(
        fs::read(restored.join("assets/plate-copy.step")).unwrap(),
        b"ISO-10303-21;\nSTEP PLATE DATA\n"
    );
    assert_eq!(
        fs::read_to_string(restored.join("parts/rotor.cadpad")).unwrap(),
        linked_document("Rotor", &["parts/bearing.cadpad"])
    );
    // Importing never executes scripts or generators.
    assert!(!temp.path().join("PWNED").exists());
    assert!(!restored.join("PWNED").exists());
    assert_no_leftovers(temp.path());
}

// ---------------------------------------------------------------------------
// J05/J07: malformed archives rejected
// ---------------------------------------------------------------------------

#[test]
fn inspect_and_unpack_reject_unsafe_or_malformed_archives() {
    let temp = temp_dir();

    // A hand-built stored archive is accepted by the reader too.
    let stored = valid_stored_archive();
    let inspection = cadpack::inspect_archive_bytes(&stored).unwrap();
    assert_eq!(inspection.root_entry, "model.cadpad");

    let cases: Vec<(&str, Vec<u8>, &str)> = vec![
        (
            "traversal",
            {
                let manifest = manifest_bytes(
                    1,
                    SCHEMA,
                    "model.cadpad",
                    json!([{"path": "model.cadpad", "role": "entry", "bytes": 1, "sha256": bytes_hash(b"x")}]),
                    json!({}),
                    json!({}),
                );
                test_zip(&[
                    TestMember::stored(MANIFEST_NAME, &manifest),
                    TestMember::stored("../evil.txt", b"x"),
                ])
            },
            "INVALID_ARCHIVE_PATH",
        ),
        (
            "absolute",
            test_zip(&[
                TestMember::stored(MANIFEST_NAME, &manifest_bytes(1, SCHEMA, "model.cadpad", json!([]), json!({}), json!({}))),
                TestMember::stored("/abs.txt", b"x"),
            ]),
            "INVALID_ARCHIVE_PATH",
        ),
        (
            "backslash",
            test_zip(&[
                TestMember::stored(MANIFEST_NAME, &manifest_bytes(1, SCHEMA, "model.cadpad", json!([]), json!({}), json!({}))),
                TestMember::stored("dir\\evil.txt", b"x"),
            ]),
            "INVALID_ARCHIVE_PATH",
        ),
        (
            "control",
            test_zip(&[
                TestMember::stored(MANIFEST_NAME, &manifest_bytes(1, SCHEMA, "model.cadpad", json!([]), json!({}), json!({}))),
                TestMember::stored("bad\u{0001}.txt", b"x"),
            ]),
            "INVALID_ARCHIVE_PATH",
        ),
        (
            "duplicate",
            test_zip(&[
                TestMember::stored(MANIFEST_NAME, &manifest_bytes(1, SCHEMA, "model.cadpad", json!([]), json!({}), json!({}))),
                TestMember::stored("model.cadpad", b"x"),
                TestMember::stored("model.cadpad", b"y"),
            ]),
            "ARCHIVE_DUPLICATE",
        ),
        (
            "symlink",
            test_zip(&[
                TestMember::stored(MANIFEST_NAME, &manifest_bytes(1, SCHEMA, "model.cadpad", json!([]), json!({}), json!({}))),
                TestMember::symlink("model.cadpad", b"x"),
            ]),
            "ARCHIVE_LINK",
        ),
        (
            "ratio",
            test_zip(&[
                TestMember::stored(MANIFEST_NAME, &manifest_bytes(1, SCHEMA, "model.cadpad", json!([]), json!({}), json!({}))),
                TestMember::deflate_bomb("bomb.bin", 1, 1000),
            ]),
            "ARCHIVE_COMPRESSION_RATIO",
        ),
        (
            "corrupt",
            {
                let manifest = manifest_bytes(
                    1,
                    SCHEMA,
                    "model.cadpad",
                    json!([{"path": "model.cadpad", "role": "entry", "bytes": 1, "sha256": bytes_hash(b"x")}]),
                    json!({}),
                    json!({}),
                );
                test_zip(&[
                    TestMember::stored(MANIFEST_NAME, &manifest),
                    TestMember::stored_bad_crc("model.cadpad", b"x"),
                ])
            },
            "ARCHIVE_CORRUPT",
        ),
        (
            "digest",
            {
                let manifest = manifest_bytes(
                    1,
                    SCHEMA,
                    "model.cadpad",
                    json!([{"path": "model.cadpad", "role": "entry", "bytes": 1, "sha256": bytes_hash(b"other")}]),
                    json!({}),
                    json!({}),
                );
                test_zip(&[
                    TestMember::stored(MANIFEST_NAME, &manifest),
                    TestMember::stored("model.cadpad", b"x"),
                ])
            },
            "ARCHIVE_DIGEST_MISMATCH",
        ),
        (
            "truncated",
            {
                let mut bytes = valid_stored_archive();
                bytes.truncate(bytes.len() / 2);
                bytes
            },
            "INVALID_ARCHIVE",
        ),
        (
            "too many files",
            {
                let mut members = vec![TestMember::stored(
                    MANIFEST_NAME,
                    &manifest_bytes(1, SCHEMA, "model.cadpad", json!([]), json!({}), json!({})),
                )];
                for index in 0..=MAX_FILES {
                    members.push(TestMember::stored(
                        &format!("f{index}.txt"),
                        b"x",
                    ));
                }
                test_zip(&members)
            },
            "ARCHIVE_LIMIT",
        ),
    ];

    for (name, bytes, code) in cases {
        let err = cadpack::inspect_archive_bytes(&bytes).expect_err(name);
        assert_eq!(err.code(), code, "{name}: {err}");
        let destination = temp.path().join(format!("restore-{name}"));
        let err = cadpack::unpack_archive_bytes(&bytes, &destination, &UnpackOptions::fail())
            .expect_err(name);
        assert_eq!(err.code(), code, "{name}: {err}");
        assert!(!destination.exists(), "{name} left a destination behind");
        assert_no_leftovers(temp.path());
    }

    // Duplicate manifest paths (not just duplicate ZIP members).
    let manifest = manifest_bytes(
        1,
        SCHEMA,
        "model.cadpad",
        json!([
            {"path": "model.cadpad", "role": "entry", "bytes": 1, "sha256": bytes_hash(b"x")},
            {"path": "model.cadpad", "role": "source", "bytes": 1, "sha256": bytes_hash(b"x")}
        ]),
        json!({}),
        json!({}),
    );
    let duplicate_manifest = test_zip(&[
        TestMember::stored(MANIFEST_NAME, &manifest),
        TestMember::stored("model.cadpad", b"x"),
    ]);
    assert_eq!(
        cadpack::inspect_archive_bytes(&duplicate_manifest)
            .unwrap_err()
            .code(),
        "ARCHIVE_DUPLICATE"
    );

    // Stricter per-call expanded limit rejects before staging.
    let mut options = UnpackOptions::fail();
    options.max_expanded_bytes = Some(1);
    let destination = temp.path().join("limit");
    assert_eq!(
        cadpack::unpack_archive_bytes(&stored, &destination, &options)
            .unwrap_err()
            .code(),
        "ARCHIVE_LIMIT"
    );
    assert!(!destination.exists());
}

#[test]
fn future_archive_version_is_rejected_intact() {
    let temp = temp_dir();
    let data = simple_document("Future");
    let sha = bytes_hash(data.as_bytes());
    let manifest = manifest_bytes(
        VERSION + 1,
        SCHEMA,
        "model.cadpad",
        json!([{
            "path": "model.cadpad",
            "role": "entry",
            "bytes": data.len(),
            "sha256": sha
        }]),
        json!({}),
        json!({}),
    );
    let future = test_zip(&[
        TestMember::stored(MANIFEST_NAME, &manifest),
        TestMember::stored("model.cadpad", data.as_bytes()),
    ]);
    assert_eq!(
        cadpack::inspect_archive_bytes(&future).unwrap_err().code(),
        "UNSUPPORTED_ARCHIVE_VERSION"
    );

    let destination = temp.path().join("existing-project");
    fs::create_dir_all(&destination).unwrap();
    fs::write(destination.join("keep.txt"), b"sacred").unwrap();
    let archive_path = temp.path().join("future.cadpack");
    fs::write(&archive_path, &future).unwrap();
    let error = cadpack::unpack_archive(&archive_path, &destination, &UnpackOptions::replace())
        .expect_err("future versions must be rejected");
    assert_eq!(error.code(), "UNSUPPORTED_ARCHIVE_VERSION");
    // Neither the archive nor the existing destination is modified.
    assert_eq!(fs::read(&archive_path).unwrap(), future);
    assert_eq!(fs::read(destination.join("keep.txt")).unwrap(), b"sacred");
    assert_eq!(
        fs::read_dir(&destination).unwrap().count(),
        1,
        "rejected restore must not add files"
    );
    assert_no_leftovers(temp.path());

    // A newer schema under a supported version is rejected the same way.
    let schema_future = manifest_bytes(
        VERSION,
        "cadpack/2",
        "model.cadpad",
        json!([{
            "path": "model.cadpad",
            "role": "entry",
            "bytes": data.len(),
            "sha256": sha
        }]),
        json!({}),
        json!({}),
    );
    let schema_archive = test_zip(&[
        TestMember::stored(MANIFEST_NAME, &schema_future),
        TestMember::stored("model.cadpad", data.as_bytes()),
    ]);
    assert_eq!(
        cadpack::inspect_archive_bytes(&schema_archive)
            .unwrap_err()
            .code(),
        "UNSUPPORTED_ARCHIVE_VERSION"
    );
}

// ---------------------------------------------------------------------------
// J06/J07: collisions, cleanup and read-only destinations
// ---------------------------------------------------------------------------

#[test]
fn unpack_handles_collisions_and_cleans_up_staging() {
    let fixture = fixture();
    let closure = cadpack::resolve_closure_from_inputs(&fixture.inputs, &fixture.blobs).unwrap();
    let temp = temp_dir();
    let archive = temp.path().join("project.cadpack");
    cadpack::export_archive(&fixture.inputs, "model.cadpad", &closure, &archive).unwrap();

    // Fail on an existing destination, leaving it untouched.
    let destination = temp.path().join("destination");
    fs::create_dir_all(&destination).unwrap();
    fs::write(destination.join("old.txt"), b"old").unwrap();
    let error = cadpack::unpack_archive(&archive, &destination, &UnpackOptions::fail())
        .expect_err("collision must fail");
    assert_eq!(error.code(), "DESTINATION_EXISTS");
    assert_eq!(fs::read(destination.join("old.txt")).unwrap(), b"old");
    assert!(!destination.join("model.cadpad").exists());
    assert_no_leftovers(temp.path());

    // Replace swaps the destination atomically and removes the backup.
    let report =
        cadpack::unpack_archive(&archive, &destination, &UnpackOptions::replace()).unwrap();
    assert_eq!(report.root_entry, "model.cadpad");
    assert!(destination.join("model.cadpad").is_file());
    assert!(!destination.join("old.txt").exists());
    assert!(!destination.join("../old.txt").exists());
    assert_no_leftovers(temp.path());

    // A symlink destination is never followed.
    let symlink_destination = temp.path().join("link-destination");
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&destination, &symlink_destination).unwrap();
        let error = cadpack::unpack_archive(&archive, &symlink_destination, &UnpackOptions::fail())
            .expect_err("symlink collision must fail");
        assert_eq!(error.code(), "DESTINATION_EXISTS");
    }
    assert_no_leftovers(temp.path());
}

#[test]
fn unpack_cleans_up_after_failures_and_read_only_destinations() {
    let fixture = fixture();
    let closure = cadpack::resolve_closure_from_inputs(&fixture.inputs, &fixture.blobs).unwrap();
    let temp = temp_dir();
    let archive = temp.path().join("project.cadpack");
    cadpack::export_archive(&fixture.inputs, "model.cadpad", &closure, &archive).unwrap();

    // Corrupt archive leaves an existing destination and the parent untouched.
    let mut corrupt = fs::read(&archive).unwrap();
    let len = corrupt.len();
    corrupt[len / 2] ^= 0xff;
    let destination = temp.path().join("keep");
    fs::create_dir_all(&destination).unwrap();
    fs::write(destination.join("keep.txt"), b"keep").unwrap();
    let error = cadpack::unpack_archive_bytes(&corrupt, &destination, &UnpackOptions::replace())
        .expect_err("corrupt archive must be rejected");
    assert!(matches!(
        error.code(),
        "ARCHIVE_CORRUPT" | "ARCHIVE_DIGEST_MISMATCH" | "INVALID_ARCHIVE"
    ));
    assert_eq!(fs::read(destination.join("keep.txt")).unwrap(), b"keep");
    assert_no_leftovers(temp.path());

    // Read-only destination parent fails without partial output.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let readonly = temp.path().join("readonly");
        fs::create_dir_all(&readonly).unwrap();
        let original = fs::metadata(&readonly).unwrap().permissions();
        let mut permissions = original.clone();
        permissions.set_mode(0o555);
        fs::set_permissions(&readonly, permissions).unwrap();
        let target = readonly.join("restored");
        let result = cadpack::unpack_archive(&archive, &target, &UnpackOptions::fail());
        assert!(result.is_err());
        assert!(!target.exists());
        fs::set_permissions(&readonly, original).unwrap();
        assert_eq!(fs::read_dir(&readonly).unwrap().count(), 0);
    }
}

#[test]
fn export_failure_and_interruption_leave_no_partial_archive() {
    let fixture = fixture();
    let closure = cadpack::resolve_closure_from_inputs(&fixture.inputs, &fixture.blobs).unwrap();
    let temp = temp_dir();

    // A destination that already exists as a directory fails after staging the
    // temporary archive; the temporary file must be removed and the directory
    // left intact.
    let directory_destination = temp.path().join("target.cadpack");
    fs::create_dir_all(&directory_destination).unwrap();
    fs::write(directory_destination.join("keep.txt"), b"keep").unwrap();
    let error = cadpack::export_archive(
        &fixture.inputs,
        "model.cadpad",
        &closure,
        &directory_destination,
    )
    .expect_err("directory destination must fail");
    assert_eq!(error.code(), "IO_ERROR");
    assert_eq!(
        fs::read(directory_destination.join("keep.txt")).unwrap(),
        b"keep"
    );
    assert_no_leftovers(temp.path());

    // Missing destination parent is rejected before writing.
    let missing = temp.path().join("missing").join("out.cadpack");
    assert_eq!(
        cadpack::export_archive(&fixture.inputs, "model.cadpad", &closure, &missing)
            .unwrap_err()
            .code(),
        "INVALID_DESTINATION"
    );

    // Read-only destination parent leaves nothing behind.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let readonly = temp.path().join("export-readonly");
        fs::create_dir_all(&readonly).unwrap();
        let original = fs::metadata(&readonly).unwrap().permissions();
        let mut permissions = original.clone();
        permissions.set_mode(0o555);
        fs::set_permissions(&readonly, permissions).unwrap();
        let target = readonly.join("out.cadpack");
        let error = cadpack::export_archive(&fixture.inputs, "model.cadpad", &closure, &target)
            .expect_err("read-only destination must fail");
        assert_eq!(error.code(), "IO_ERROR");
        fs::set_permissions(&readonly, original).unwrap();
        assert!(!target.exists());
        assert_eq!(fs::read_dir(&readonly).unwrap().count(), 0);
    }

    // Missing dependencies block export before anything is written.
    let mut files = BTreeMap::new();
    files.insert(
        "model.cadpad".into(),
        linked_document("Broken", &["parts/missing.cadpad"]),
    );
    let broken = make_inputs(files, "model.cadpad", BTreeMap::new());
    let broken_closure =
        cadpack::resolve_closure_from_inputs(&broken, &BTreeMap::new()).unwrap();
    let destination = temp.path().join("blocked.cadpack");
    let error =
        cadpack::export_archive(&broken, "model.cadpad", &broken_closure, &destination)
            .expect_err("missing dependencies must block export");
    assert_eq!(error.code(), "INCOMPLETE_CLOSURE");
    assert!(!destination.exists());

    // Changed digests also block export.
    let mut files = BTreeMap::new();
    let entry = json!({
        "schema": "cadpad.native/1", "version": 1, "name": "Changed", "units": "mm",
        "assets": {"part.step": {"path": "part.step", "kind": "step", "sha256": "1".repeat(64)}},
        "parts": [{"id": "part:main", "name": "main", "features": []}],
        "occurrences": [], "outputs": []
    })
    .to_string();
    files.insert("model.cadpad".into(), entry);
    let mut assets = BTreeMap::new();
    assets.insert("part.step".into(), "1".repeat(64));
    let mut blobs = BTreeMap::new();
    blobs.insert("1".repeat(64), b"different".to_vec());
    let changed = make_inputs(files, "model.cadpad", assets);
    let changed_closure = cadpack::resolve_closure_from_inputs(&changed, &blobs).unwrap();
    assert_eq!(
        cadpack::export_archive(
            &changed,
            "model.cadpad",
            &changed_closure,
            &temp.path().join("changed.cadpack"),
        )
        .unwrap_err()
        .code(),
        "INCOMPLETE_CLOSURE"
    );
}

#[test]
fn report_entries_are_the_included_file_list_before_sharing() {
    let fixture = fixture();
    let closure = cadpack::resolve_closure_from_inputs(&fixture.inputs, &fixture.blobs).unwrap();
    let temp = temp_dir();
    let archive = temp.path().join("share.cadpack");
    let report = cadpack::export_archive(&fixture.inputs, "model.cadpad", &closure, &archive)
        .unwrap();
    let listed: BTreeSet<&str> = report.entries.iter().map(|entry| entry.path.as_str()).collect();
    let closure_paths: BTreeSet<&str> = closure.paths().into_iter().collect();
    assert_eq!(listed, closure_paths);
    for entry in &report.entries {
        assert!(matches!(
            entry.role,
            Role::Entry
                | Role::Linked
                | Role::Generator
                | Role::Metadata
                | Role::MeshEdit
                | Role::Delta
                | Role::Asset
                | Role::Font
                | Role::Source
        ));
        assert_eq!(entry.bytes, closure.payload(&entry.path).unwrap().len() as u64);
        assert_eq!(entry.sha256, bytes_hash(closure.payload(&entry.path).unwrap()));
    }
    // Report summarizes direct references per owning model for sharing review.
    assert_eq!(
        report.references.get("model.cadpad"),
        closure.references.get("model.cadpad")
    );
    // Serialized closure reports expose the documented fields.
    let value = serde_json::to_value(&closure).unwrap();
    let first = &value["entries"][0];
    for key in ["path", "role", "bytes", "sha256", "digest"] {
        assert!(first.get(key).is_some(), "missing closure field `{key}`");
    }
    let report_entries: Vec<&ArchiveEntry> = report.entries.iter().collect();
    assert!(!report_entries.is_empty());
}

// ---------------------------------------------------------------------------
// J01/J04/J07 + S05: managed generator sidecars and malformed projects
// ---------------------------------------------------------------------------

#[test]
fn closure_includes_managed_generator_sidecar_and_roundtrips_it() {
    let source = "function generate(inputs) {\n  return [];\n}\n";
    let digest = bytes_hash(source.as_bytes());
    let managed = format!(".cadpad/generators/{digest}.js");
    let orphan_digest = bytes_hash(b"function generate() { return []; }\n");
    let orphan = format!(".cadpad/generators/{orphan_digest}.js");
    let entry = json!({
        "schema": "cadpad.native/1",
        "version": 1,
        "name": "Managed",
        "units": "mm",
        "generators": {
            "blade": {
                "api": 1,
                "source": {"kind": "project", "path": managed, "digest": digest},
                "inputs": {},
                "outputs": ["blade"]
            }
        },
        "parts": [{"id": "part:main", "name": "main", "features": []}],
        "occurrences": [],
        "outputs": []
    })
    .to_string();
    let mut files = BTreeMap::new();
    files.insert("model.cadpad".into(), entry.clone());
    files.insert(managed.clone(), source.to_string());
    files.insert(orphan.clone(), "function generate() { return []; }\n".into());
    files.insert(".env".into(), "SECRET=1".into());
    files.insert(".cadpad/approvals.json".into(), "{\"approved\":true}".into());
    let inputs = make_inputs(files, "model.cadpad", BTreeMap::new());
    let closure = cadpack::resolve_closure_from_inputs(&inputs, &BTreeMap::new()).unwrap();
    assert!(closure.is_clean(), "{:?}", closure.issues);
    let roles = paths(&closure);
    assert_eq!(roles[&managed], Role::Generator);
    assert!(!roles.contains_key(&orphan), "orphan managed source leaked");
    assert!(!roles.contains_key(".env"));
    assert!(!roles.contains_key(".cadpad/approvals.json"));
    assert!(cadpack::is_managed_generator_path(&managed));
    assert!(!cadpack::is_managed_generator_path("scripts/blade.py"));

    let temp = temp_dir();
    let archive = temp.path().join("managed.cadpack");
    let report = cadpack::export_archive(&inputs, "model.cadpad", &closure, &archive).unwrap();
    assert!(report.entries.iter().any(|entry| entry.path == managed && entry.role == Role::Generator));
    assert!(!report.entries.iter().any(|entry| entry.path == orphan));
    let restored = temp.path().join("restored");
    cadpack::unpack_archive(&archive, &restored, &UnpackOptions::fail()).unwrap();
    assert_eq!(
        fs::read_to_string(restored.join(&managed)).unwrap(),
        source
    );
    assert!(!restored.join(&orphan).exists());

    // Reopened from the restored folder the closure still resolves the sidecar.
    let reopened = cadpack::resolve_closure_from_folder(&restored, "model.cadpad").unwrap();
    assert!(reopened.is_clean(), "{:?}", reopened.issues);
    assert_eq!(paths(&reopened)[&managed], Role::Generator);

    // Folder resolution includes the managed file only through its reference.
    let project = temp.path().join("folder");
    write_project(
        &project,
        &[
            ("model.cadpad", entry.as_bytes()),
            (managed.as_str(), source.as_bytes()),
            (orphan.as_str(), b"function generate() { return []; }\n"),
        ],
    );
    let folder = cadpack::resolve_closure_from_folder(&project, "model.cadpad").unwrap();
    assert!(folder.is_clean(), "{:?}", folder.issues);
    let roles = paths(&folder);
    assert_eq!(roles[&managed], Role::Generator);
    assert!(!roles.contains_key(&orphan));
}

#[test]
fn two_models_share_one_managed_sidecar_through_archive_roundtrip() {
    use cadpad_core::native::doc::Document;
    use cadpad_core::native::generator::{
        self, GENERATOR_API_VERSION, Generator, GeneratorBinding, GeneratorSource,
    };
    use cadpad_core::native::project;
    use cadpad_core::native::store::{self, ManagedStore};

    let source = "function generate(inputs) { const b = cad.box(\"base\", { size: [inputs.w, 4, 2] }); return { outputs: { base: b } }; }";
    let orphan_source = "function generate(inputs) { const b = cad.box(\"orphan\", { size: [1, 1, 1] }); return { outputs: { base: b } }; }";
    let digest = bytes_hash(source.as_bytes());
    let orphan_digest = bytes_hash(orphan_source.as_bytes());
    let managed = format!(".cadpad/generators/{digest}.js");
    let orphan = format!(".cadpad/generators/{orphan_digest}.js");

    let generator = Generator {
        api: GENERATOR_API_VERSION,
        source: GeneratorSource::managed(digest.clone()),
        inputs: BTreeMap::from([(
            "w".to_owned(),
            GeneratorBinding::Parameter {
                parameter: "w".to_owned(),
            },
        )]),
        outputs: vec!["base".to_owned()],
        description: None,
    };
    let model = |name: &str, feature: &str| {
        json!({
            "schema": "cadpad.native/1", "version": 1, "name": name, "units": "mm",
            "parameters": {"w": {"value": 12.0, "unit": "mm"}},
            "generators": {"gen:blade": {
                "api": GENERATOR_API_VERSION,
                "source": {"kind": "project", "path": managed.clone(), "digest": digest.clone()},
                "inputs": {"w": {"kind": "parameter", "parameter": "w"}},
                "outputs": ["base"]
            }},
            "parts": [{
                "id": "part:body", "name": "body",
                "features": [{"id": feature, "kind": "generator", "params": {"generator": "gen:blade"}}],
                "references": [{"id": "ref:base", "feature": feature, "role": "base", "expected": "one"}]
            }],
            "occurrences": [{"id": "occ:body", "name": "body", "part": "part:body"}],
            "outputs": [{"id": "out:main", "occurrences": ["occ:body"], "formats": ["step"]}]
        })
    };

    let temp = temp_dir();
    let project_root = temp.path().join("source");
    fs::create_dir_all(&project_root).unwrap();
    let managed_store = ManagedStore::open(&project_root).unwrap();
    assert_eq!(managed_store.write(source).unwrap(), digest);
    assert_eq!(managed_store.write(orphan_source).unwrap(), orphan_digest);
    for (file, name, feature) in [
        ("first.cadpad", "First", "feat:a"),
        ("second.cadpad", "Second", "feat:b"),
    ] {
        let document = Document::from_value(model(name, feature)).unwrap();
        project::save(&project_root.join(file), &document).unwrap();
    }

    // Local approval belongs to the source machine only.
    let first_document = project::read(&project_root.join("first.cadpad")).unwrap();
    let source_map = managed_store.source_map(&[first_document]).unwrap();
    generator::approve_generator(&project_root, "gen:blade", &generator, &source_map).unwrap();
    assert!(generator::is_approved(&project_root, "gen:blade", &generator, &source_map));

    // Folder closure includes the shared sidecar once and never the orphan or
    // the local trust store.
    let folder = cadpack::resolve_closure_from_folder(&project_root, "first.cadpad").unwrap();
    assert!(folder.is_clean(), "{:?}", folder.issues);
    let roles = paths(&folder);
    assert_eq!(roles[&managed], Role::Generator);
    assert!(!roles.contains_key(orphan.as_str()));
    assert!(!roles.contains_key("second.cadpad"));
    assert!(roles.keys().all(|path| !path.contains("approvals")));
    assert_eq!(
        folder
            .entries
            .iter()
            .filter(|entry| entry.path.starts_with(".cadpad/generators/"))
            .count(),
        1
    );

    // Revision inputs also capture the sidecar exactly once, with orphans and
    // trust decisions left behind.
    let (inputs, blobs) =
        project::read_file_inputs_with_blobs(&project_root.join("first.cadpad")).unwrap();
    assert!(inputs.files.contains_key(&managed));
    assert!(!inputs.files.contains_key(&orphan));
    assert!(!inputs.files.keys().any(|path| path.contains("approvals")));
    let closure = cadpack::resolve_closure_from_inputs(&inputs, &blobs).unwrap();
    assert!(closure.is_clean(), "{:?}", closure.issues);
    let roles = paths(&closure);
    assert_eq!(roles[&managed], Role::Generator);
    assert_eq!(roles["second.cadpad"], Role::Source);
    assert!(!roles.contains_key(orphan.as_str()));
    assert_eq!(
        closure
            .entries
            .iter()
            .filter(|entry| entry.path.starts_with(".cadpad/generators/"))
            .count(),
        1
    );

    let archive = temp.path().join("shared.cadpack");
    let report = cadpack::export_archive(&inputs, "first.cadpad", &closure, &archive).unwrap();
    let managed_entries: Vec<_> = report
        .entries
        .iter()
        .filter(|entry| entry.path.starts_with(".cadpad/generators/"))
        .collect();
    assert_eq!(managed_entries.len(), 1);
    assert_eq!(managed_entries[0].path, managed);
    assert_eq!(managed_entries[0].role, Role::Generator);
    assert!(!report.entries.iter().any(|entry| entry.path == orphan));
    assert!(!report
        .entries
        .iter()
        .any(|entry| entry.path.contains("approvals")));
    assert!(report.blobs.is_empty(), "no managed assets are involved");

    let inspection = cadpack::inspect_archive(&archive).unwrap();
    assert_eq!(inspection.entries, report.entries);

    // Unpack restores the sidecar bytes and both models.
    let restored = temp.path().join("restored");
    let unpacked = cadpack::unpack_archive(&archive, &restored, &UnpackOptions::fail()).unwrap();
    assert_eq!(unpacked.root_entry, "first.cadpad");
    assert_eq!(fs::read_to_string(restored.join(&managed)).unwrap(), source);
    assert!(!restored.join(&orphan).exists());
    assert!(!restored.join(".cadpad/generator-approvals.json").exists());
    assert!(restored.join("first.cadpad").is_file());
    assert!(restored.join("second.cadpad").is_file());

    // Every restored digest is verified, and two models sharing one digest
    // report it once.
    let restored_digests =
        store::verify_restored(&restored, &["first.cadpad", "second.cadpad"]).unwrap();
    assert_eq!(restored_digests, vec![digest.clone()]);

    // Trust never transfers: the restored project must approve locally before
    // offline regeneration.
    let restored_store = ManagedStore::open(&restored).unwrap();
    let restored_first = project::read(&restored.join("first.cadpad")).unwrap();
    let restored_sources = restored_store.source_map(&[restored_first.clone()]).unwrap();
    assert!(!generator::is_approved(
        &restored,
        "gen:blade",
        &generator,
        &restored_sources
    ));
    restored_first.compile_with_sources(&restored_sources).unwrap();
    generator::approve_generator(&restored, "gen:blade", &generator, &restored_sources).unwrap();
    assert!(generator::is_approved(
        &restored,
        "gen:blade",
        &generator,
        &restored_sources
    ));
    restored_first.compile_with_sources(&restored_sources).unwrap();

    // Changed bytes are rejected by both closure resolution and hash
    // verification.
    let restored_path = restored.join(&managed);
    fs::write(&restored_path, b"tampered").unwrap();
    let changed = cadpack::resolve_closure_from_folder(&restored, "first.cadpad").unwrap();
    assert!(
        issues_by_kind(&changed).contains(&("changed", managed.clone())),
        "{:?}",
        changed.issues
    );
    assert_eq!(
        store::verify_restored(&restored, &["first.cadpad"])
            .unwrap_err()
            .code(),
        "SOURCE_DIGEST_MISMATCH"
    );

    // Missing bytes are rejected before any trust can be established.
    fs::remove_file(&restored_path).unwrap();
    let missing = cadpack::resolve_closure_from_folder(&restored, "first.cadpad").unwrap();
    assert!(
        issues_by_kind(&missing).contains(&("missing", managed.clone())),
        "{:?}",
        missing.issues
    );
    assert_eq!(
        store::verify_restored(&restored, &["first.cadpad"])
            .unwrap_err()
            .code(),
        "GENERATOR_SOURCE_MISSING"
    );
}

#[test]
fn managed_generator_paths_must_match_their_content_digest() {
    let code = "function generate(inputs) { return []; }\n";
    let actual = bytes_hash(code.as_bytes());
    let claimed = "a".repeat(64);
    let wrong_path = format!(".cadpad/generators/{claimed}.js");
    let model = simple_document("Wrong digest");
    let manifest = manifest_bytes(
        1,
        SCHEMA,
        "model.cadpad",
        json!([
            {"path": wrong_path.clone(), "role": "generator", "bytes": code.len(), "sha256": actual.clone()},
            {"path": "model.cadpad", "role": "entry", "bytes": model.len(), "sha256": bytes_hash(model.as_bytes())}
        ]),
        json!({}),
        json!({}),
    );
    let archive = test_zip(&[
        TestMember::stored(MANIFEST_NAME, &manifest),
        TestMember::stored("model.cadpad", model.as_bytes()),
        TestMember::stored(&wrong_path, code.as_bytes()),
    ]);
    assert_eq!(
        cadpack::inspect_archive_bytes(&archive)
            .unwrap_err()
            .code(),
        "ARCHIVE_DIGEST_MISMATCH"
    );

    // A document that names a different digest than its managed path is
    // rejected before the closure captures bytes under a misleading address.
    let temp = temp_dir();
    let project = temp.path().join("wrong-digest");
    let document = json!({
        "schema": "cadpad.native/1",
        "version": 1,
        "name": "Wrong digest",
        "units": "mm",
        "generators": {
            "blade": {"source": {"kind": "project", "path": wrong_path.clone(), "digest": actual.clone()}}
        },
        "parts": [{"id": "part:main", "name": "main", "features": []}],
        "occurrences": [],
        "outputs": []
    })
    .to_string();
    write_project(
        &project,
        &[
            ("model.cadpad", document.as_bytes()),
            (wrong_path.as_str(), code.as_bytes()),
        ],
    );
    assert_eq!(
        cadpack::resolve_closure_from_folder(&project, "model.cadpad")
            .unwrap_err()
            .code(),
        "INVALID_DOCUMENT"
    );
}

#[test]
fn malformed_manifests_and_members_are_rejected() {
    let data = simple_document("Stored");
    let sha = bytes_hash(data.as_bytes());
    let entry = json!([{
        "path": "model.cadpad",
        "role": "entry",
        "bytes": data.len(),
        "sha256": sha
    }]);

    // Missing manifest.
    let missing_manifest = test_zip(&[TestMember::stored("model.cadpad", data.as_bytes())]);
    assert_eq!(
        cadpack::inspect_archive_bytes(&missing_manifest).unwrap_err().code(),
        "INVALID_ARCHIVE"
    );

    // Manifest that is not JSON.
    let bad_json = test_zip(&[
        TestMember::stored(MANIFEST_NAME, b"not json"),
        TestMember::stored("model.cadpad", data.as_bytes()),
    ]);
    assert_eq!(
        cadpack::inspect_archive_bytes(&bad_json).unwrap_err().code(),
        "INVALID_ARCHIVE"
    );

    // Manifest with an unknown field.
    let mut manifest: Value = serde_json::from_slice(&manifest_bytes(
        1,
        SCHEMA,
        "model.cadpad",
        Value::Array(vec![entry[0].clone()]),
        json!({}),
        json!({}),
    ))
    .unwrap();
    manifest["unexpected"] = json!(true);
    let unknown = test_zip(&[
        TestMember::stored(MANIFEST_NAME, &serde_json::to_vec_pretty(&manifest).unwrap()),
        TestMember::stored("model.cadpad", data.as_bytes()),
    ]);
    assert_eq!(
        cadpack::inspect_archive_bytes(&unknown).unwrap_err().code(),
        "INVALID_ARCHIVE"
    );

    // Manifest entries not sorted by path.
    let second = simple_document("Second");
    let second_sha = bytes_hash(second.as_bytes());
    let unsorted = test_zip(&[
        TestMember::stored(
            MANIFEST_NAME,
            &manifest_bytes(
                1,
                SCHEMA,
                "model.cadpad",
                json!([
                    {"path": "model.cadpad", "role": "entry", "bytes": data.len(), "sha256": sha},
                    {"path": "a.cadpad", "role": "source", "bytes": second.len(), "sha256": second_sha}
                ]),
                json!({}),
                json!({}),
            ),
        ),
        TestMember::stored("model.cadpad", data.as_bytes()),
        TestMember::stored("a.cadpad", second.as_bytes()),
    ]);
    assert_eq!(
        cadpack::inspect_archive_bytes(&unsorted).unwrap_err().code(),
        "INVALID_ARCHIVE"
    );

    // Unexpected member not listed in the manifest.
    let unexpected = test_zip(&[
        TestMember::stored(
            MANIFEST_NAME,
            &manifest_bytes(1, SCHEMA, "model.cadpad", Value::Array(vec![entry[0].clone()]), json!({}), json!({})),
        ),
        TestMember::stored("model.cadpad", data.as_bytes()),
        TestMember::stored("extra.txt", b"extra"),
    ]);
    assert_eq!(
        cadpack::inspect_archive_bytes(&unexpected).unwrap_err().code(),
        "INVALID_ARCHIVE"
    );

    // Member listed in the manifest but missing from the ZIP.
    let missing_member = test_zip(&[
        TestMember::stored(
            MANIFEST_NAME,
            &manifest_bytes(1, SCHEMA, "model.cadpad", Value::Array(vec![entry[0].clone()]), json!({}), json!({})),
        ),
    ]);
    assert_eq!(
        cadpack::inspect_archive_bytes(&missing_member).unwrap_err().code(),
        "INVALID_ARCHIVE"
    );

    // Blob present but not linked by any asset.
    let blob = b"unlinked blob bytes".to_vec();
    let blob_digest = bytes_hash(&blob);
    let unreferenced = test_zip(&[
        TestMember::stored(
            MANIFEST_NAME,
            &manifest_bytes(
                1,
                SCHEMA,
                "model.cadpad",
                Value::Array(vec![entry[0].clone()]),
                json!({blob_digest.clone(): blob.len()}),
                json!({}),
            ),
        ),
        TestMember::stored("model.cadpad", data.as_bytes()),
        TestMember::stored(&format!("blobs/{blob_digest}"), &blob),
    ]);
    assert_eq!(
        cadpack::inspect_archive_bytes(&unreferenced).unwrap_err().code(),
        "INVALID_ARCHIVE"
    );

    // Asset link must live under assets/.
    let asset_digest = bytes_hash(b"asset");
    let bad_asset_link = test_zip(&[
        TestMember::stored(
            MANIFEST_NAME,
            &manifest_bytes(
                1,
                SCHEMA,
                "model.cadpad",
                json!([
                    {"path": "model.cadpad", "role": "entry", "bytes": data.len(), "sha256": sha},
                    {"path": "model.step", "role": "asset", "bytes": 5, "sha256": asset_digest}
                ]),
                json!({asset_digest.clone(): 5}),
                json!({"model.step": asset_digest}),
            ),
        ),
        TestMember::stored("model.cadpad", data.as_bytes()),
        TestMember::stored("model.step", b"asset"),
        TestMember::stored(&format!("blobs/{asset_digest}"), b"asset"),
    ]);
    assert_eq!(
        cadpack::inspect_archive_bytes(&bad_asset_link).unwrap_err().code(),
        "INVALID_ARCHIVE"
    );

    // Managed generator path with a non-generator role is rejected.
    let managed = format!(".cadpad/generators/{sha}.js");
    let managed_wrong_role = test_zip(&[
        TestMember::stored(
            MANIFEST_NAME,
            &manifest_bytes(
                1,
                SCHEMA,
                "model.cadpad",
                json!([
                    {"path": "model.cadpad", "role": "entry", "bytes": data.len(), "sha256": sha},
                    {"path": managed, "role": "source", "bytes": data.len(), "sha256": sha}
                ]),
                json!({}),
                json!({}),
            ),
        ),
        TestMember::stored("model.cadpad", data.as_bytes()),
        TestMember::stored(&managed, data.as_bytes()),
    ]);
    // Either path or role validation rejects first; both are malformed archives.
    assert!(matches!(
        cadpack::inspect_archive_bytes(&managed_wrong_role).unwrap_err().code(),
        "INVALID_ARCHIVE" | "INVALID_ARCHIVE_PATH"
    ));

    // A managed path that is not a digest-addressed .js file stays forbidden.
    for bad in [
        ".cadpad/generators/not-a-digest.js",
        ".cadpad/approvals.json",
        ".cadpad/generators/nested/file.js",
        ".cadpad/other.json",
        ".cadpad/mesh-edits/not-a-digest.stl",
        ".cadpad/mesh-edits/deltas/not-a-digest.delta",
        ".cadpad/mesh-sources.json",
    ] {
        let bytes = test_zip(&[
            TestMember::stored(
                MANIFEST_NAME,
                &manifest_bytes(
                    1,
                    SCHEMA,
                    "model.cadpad",
                    json!([
                        {"path": "model.cadpad", "role": "entry", "bytes": data.len(), "sha256": sha},
                        {"path": bad, "role": "generator", "bytes": data.len(), "sha256": sha}
                    ]),
                    json!({}),
                    json!({}),
                ),
            ),
            TestMember::stored("model.cadpad", data.as_bytes()),
            TestMember::stored(bad, data.as_bytes()),
        ]);
        assert_eq!(
            cadpack::inspect_archive_bytes(&bytes).unwrap_err().code(),
            "INVALID_ARCHIVE_PATH",
            "{bad}"
        );
    }

    // Future native document version in a closure is reported and blocks export.
    let future = json!({
        "schema": "cadpad.native/1",
        "version": 99,
        "name": "Future",
        "units": "mm",
        "parts": [{"id": "part:main", "name": "main", "features": []}],
        "occurrences": [],
        "outputs": []
    })
    .to_string();
    let inputs = make_inputs(
        BTreeMap::from([("model.cadpad".into(), future)]),
        "model.cadpad",
        BTreeMap::new(),
    );
    assert_eq!(
        cadpack::resolve_closure_from_inputs(&inputs, &BTreeMap::new())
            .unwrap_err()
            .code(),
        "UNSUPPORTED_DOCUMENT_VERSION"
    );
}

#[test]
fn malformed_projects_and_mutated_archives_never_panic_or_leave_partial_output() {
    let temp = temp_dir();
    let project = temp.path().join("malformed");
    write_project(
        &project,
        &[
            ("broken.cadpad", b"{not json"),
            ("invalid.cadpad", br#"{"schema":"cadpad.native/1","version":1,"parts":"not-an-array"}"#),
        ],
    );
    assert_eq!(
        cadpack::resolve_closure_from_folder(&project, "broken.cadpad")
            .unwrap_err()
            .code(),
        "INVALID_DOCUMENT"
    );
    let mut files = BTreeMap::new();
    files.insert(
        "model.cadpad".into(),
        linked_document("Root", &["parts/broken.cadpad"]),
    );
    files.insert("parts/broken.cadpad".into(), "{not json".into());
    let inputs = make_inputs(files, "model.cadpad", BTreeMap::new());
    let closure = cadpack::resolve_closure_from_inputs(&inputs, &BTreeMap::new()).unwrap();
    assert!(!closure.is_clean());
    assert!(issues_by_kind(&closure).contains(&("invalid", "parts/broken.cadpad".to_string())));

    // Deterministic mutation fuzz over a valid archive: every mutation either
    // parses cleanly or returns a structured error, never a panic or leftover.
    let valid = valid_stored_archive();
    let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut next = || {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        state
    };
    let destination = temp.path().join("mutated-restore");
    for round in 0..256 {
        let mut bytes = valid.clone();
        let mutations = 1 + (next() % 4) as usize;
        for _ in 0..mutations {
            let index = (next() as usize) % bytes.len();
            bytes[index] ^= (next() & 0xFF) as u8;
        }
        if round % 7 == 0 {
            let length = (next() as usize) % bytes.len();
            bytes.truncate(length);
        }
        let _ = cadpack::inspect_archive_bytes(&bytes);
        let _ = cadpack::unpack_archive_bytes(&bytes, &destination, &UnpackOptions::fail());
        if destination.exists() {
            let _ = fs::remove_dir_all(&destination);
        }
        assert_no_leftovers(temp.path());
    }
}

// ---------------------------------------------------------------------------
// V2 folder metadata, mesh edits and high-level folder archive API
// ---------------------------------------------------------------------------

fn tri(a: [f32; 3], b: [f32; 3], c: [f32; 3]) -> [u8; 36] {
    let mut out = [0u8; 36];
    for (vertex, point) in [a, b, c].iter().enumerate() {
        for (axis, value) in point.iter().enumerate() {
            let offset = (vertex * 3 + axis) * 4;
            out[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }
    }
    out
}

fn mesh_fixture() -> (Vec<u8>, Vec<u8>, String, String) {
    let t0 = tri([0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [0.0, 8.0, 0.0]);
    let t1 = tri([0.0, 0.0, 0.0], [0.0, 8.0, 0.0], [0.0, 0.0, 4.0]);
    let t2 = tri([10.0, 0.0, 0.0], [10.0, 8.0, 0.0], [10.0, 0.0, 4.0]);
    let source = cadpad_core::mesh_canonical::from_triangles(vec![t0, t1]).unwrap();
    let edited = cadpad_core::mesh_canonical::from_triangles(vec![t0, t2]).unwrap();
    let source_digest = bytes_hash(&source);
    let mesh_digest = bytes_hash(&edited);
    (source, edited, source_digest, mesh_digest)
}

fn mesh_edit_record(
    source_digest: &str,
    mesh_digest: &str,
    delta: Option<&str>,
) -> Value {
    let mut step = json!({
        "kind": "mesh_edit",
        "operations": [],
        "input_digest": source_digest,
        "output_digest": mesh_digest,
        "at_ms": 0
    });
    if let Some(delta) = delta {
        step["delta"] = json!(delta);
    }
    json!({
        "source_digest": source_digest,
        "mesh_digest": mesh_digest,
        "operations": [],
        "steps": [step]
    })
}

#[test]
fn archive_metadata_roles_and_version_v1_are_validated() {
    let model = simple_document("Meta");
    let model_sha = bytes_hash(model.as_bytes());
    let metadata = b"{\"schema_version\":3,\"units\":\"mm\"}\n";
    let metadata_sha = bytes_hash(metadata);

    // A v2 archive carries explicit project metadata with the metadata role.
    let manifest = manifest_bytes(
        VERSION,
        SCHEMA,
        "model.cadpad",
        json!([
            {
                "path": ".cadpad/project.json",
                "role": "metadata",
                "bytes": metadata.len(),
                "sha256": metadata_sha
            },
            {
                "path": "model.cadpad",
                "role": "entry",
                "bytes": model.len(),
                "sha256": model_sha
            }
        ]),
        json!({}),
        json!({}),
    );
    let archive = test_zip(&[
        TestMember::stored(MANIFEST_NAME, &manifest),
        TestMember::stored(".cadpad/project.json", metadata),
        TestMember::stored("model.cadpad", model.as_bytes()),
    ]);
    let inspection = cadpack::inspect_archive_bytes(&archive).unwrap();
    assert_eq!(inspection.version, VERSION);
    assert_eq!(inspection.entries[0].role, Role::Metadata);

    // A project metadata path using another role is rejected.
    let wrong_role = manifest_bytes(
        VERSION,
        SCHEMA,
        "model.cadpad",
        json!([
            {
                "path": ".cadpad/project.json",
                "role": "source",
                "bytes": metadata.len(),
                "sha256": metadata_sha
            },
            {
                "path": "model.cadpad",
                "role": "entry",
                "bytes": model.len(),
                "sha256": model_sha
            }
        ]),
        json!({}),
        json!({}),
    );
    let wrong_role_archive = test_zip(&[
        TestMember::stored(MANIFEST_NAME, &wrong_role),
        TestMember::stored(".cadpad/project.json", metadata),
        TestMember::stored("model.cadpad", model.as_bytes()),
    ]);
    assert_eq!(
        cadpack::inspect_archive_bytes(&wrong_role_archive)
            .unwrap_err()
            .code(),
        "INVALID_ARCHIVE"
    );

    // Mesh-edit blobs must use the mesh_edit role and match their digest path.
    let mesh_digest = "a".repeat(64);
    let mesh_path = format!(".cadpad/mesh-edits/{mesh_digest}.stl");
    let wrong_mesh_role = manifest_bytes(
        VERSION,
        SCHEMA,
        "model.cadpad",
        json!([
            {
                "path": mesh_path,
                "role": "source",
                "bytes": metadata.len(),
                "sha256": metadata_sha
            },
            {
                "path": "model.cadpad",
                "role": "entry",
                "bytes": model.len(),
                "sha256": model_sha
            }
        ]),
        json!({}),
        json!({}),
    );
    let wrong_mesh_archive = test_zip(&[
        TestMember::stored(MANIFEST_NAME, &wrong_mesh_role),
        TestMember::stored(&mesh_path, metadata),
        TestMember::stored("model.cadpad", model.as_bytes()),
    ]);
    assert_eq!(
        cadpack::inspect_archive_bytes(&wrong_mesh_archive)
            .unwrap_err()
            .code(),
        "INVALID_ARCHIVE"
    );

    // Version 1 archives do not carry project metadata entries.
    let v1_manifest = manifest_bytes(
        1,
        SCHEMA,
        "model.cadpad",
        json!([
            {
                "path": ".cadpad/project.json",
                "role": "metadata",
                "bytes": metadata.len(),
                "sha256": metadata_sha
            },
            {
                "path": "model.cadpad",
                "role": "entry",
                "bytes": model.len(),
                "sha256": model_sha
            }
        ]),
        json!({}),
        json!({}),
    );
    let v1_archive = test_zip(&[
        TestMember::stored(MANIFEST_NAME, &v1_manifest),
        TestMember::stored(".cadpad/project.json", metadata),
        TestMember::stored("model.cadpad", model.as_bytes()),
    ]);
    assert_eq!(
        cadpack::inspect_archive_bytes(&v1_archive)
            .unwrap_err()
            .code(),
        "INVALID_ARCHIVE"
    );
    // The v1 manifest without metadata remains readable.
    assert!(
        cadpack::inspect_archive_bytes(&valid_stored_archive())
            .unwrap()
            .version
            == 1
    );
}

#[test]
fn input_closure_carries_project_metadata_and_mesh_edit_blobs() {
    let (source, edited, source_digest, mesh_digest) = mesh_fixture();
    let model = json!({
        "schema": "cadpad.native/1",
        "version": 1,
        "name": "Input Metadata",
        "units": "mm",
        "assets": {
            "part.stl": {"path": "part.stl", "kind": "stl", "sha256": mesh_digest}
        },
        "parts": [{"id": "part:main", "name": "main", "features": []}],
        "occurrences": [],
        "outputs": []
    })
    .to_string();
    let mut files: BTreeMap<String, String> = BTreeMap::new();
    files.insert("model.cadpad".into(), model);
    files.insert(".cadpad/approvals.json".into(), "{\"approved\":true}".into());
    files.insert(".env".into(), "SECRET=1".into());
    let inputs: Inputs = serde_json::from_value(json!({
        "files": files,
        "parameters": {"w": {"value": 3.0, "unit": "mm"}},
        "annotations": [],
        "mechanism": {},
        "entry_point": "model.cadpad",
        "assets": {"part.stl": mesh_digest},
        "mesh_edits": {
            "part.stl": mesh_edit_record(&source_digest, &mesh_digest, None)
        },
        "dependencies": {}
    }))
    .expect("inputs deserialize");
    let blobs = BTreeMap::from([
        (source_digest.clone(), source.clone()),
        (mesh_digest.clone(), edited.clone()),
    ]);
    let closure = cadpack::resolve_closure_from_inputs(&inputs, &blobs).unwrap();
    assert!(closure.is_clean(), "{:?}", closure.issues);
    let roles = paths(&closure);
    assert_eq!(roles[".cadpad/project.json"], Role::Metadata);
    assert_eq!(roles[".cadpad/parameters.json"], Role::Metadata);
    assert_eq!(roles[".cadpad/annotations.json"], Role::Metadata);
    assert_eq!(roles[".cadpad/mechanism.json"], Role::Metadata);
    assert_eq!(roles["assets/part.stl"], Role::Asset);
    let mesh_path = format!(".cadpad/mesh-edits/{mesh_digest}.stl");
    let source_path = format!(".cadpad/mesh-edits/{source_digest}.stl");
    assert_eq!(roles[&mesh_path], Role::MeshEdit);
    assert_eq!(roles[&source_path], Role::MeshEdit);
    assert!(!roles.contains_key(".cadpad/approvals.json"));
    assert!(!roles.contains_key(".env"));

    let temp = temp_dir();
    let archive = temp.path().join("input-metadata.cadpack");
    let report = cadpack::export_archive(&inputs, "model.cadpad", &closure, &archive).unwrap();
    assert_eq!(report.version, VERSION);
    let inspection = cadpack::inspect_archive_file(&archive).unwrap();
    assert_eq!(inspection.version, VERSION);
    let restored = temp.path().join("restored");
    cadpack::unpack_archive_file(&archive, &restored, UnpackOptions::fail()).unwrap();
    assert!(restored.join(".cadpad/project.json").is_file());
    assert!(restored.join(".cadpad/parameters.json").is_file());
    assert!(!restored.join(".cadpad/approvals.json").exists());
    assert!(!restored.join(".env").exists());
    let loaded = cadpad_core::portable::read_project(&restored).unwrap();
    assert_eq!(loaded.inputs.parameters["w"]["value"].as_f64(), Some(3.0));
    assert_eq!(loaded.inputs.assets.get("part.stl"), Some(&mesh_digest));
    assert_eq!(
        loaded.blobs.get(&mesh_digest).map(Vec::as_slice),
        Some(edited.as_slice())
    );
}

#[tokio::test]
async fn folder_archive_roundtrip_reopens_with_metadata_mesh_edits_generators_and_assets() {
    use cadpad_core::native::generator::{
        self, GENERATOR_API_VERSION, Generator, GeneratorBinding, GeneratorSource,
    };
    use cadpad_core::native::project;
    use cadpad_core::native::store::{self, ManagedStore};
    use cadpad_core::worker::WorkerConfig;

    let temp = temp_dir();
    let source_project = temp.path().join("source");
    fs::create_dir_all(&source_project).unwrap();

    let (source_stl, edited_stl, source_digest, mesh_digest) = mesh_fixture();
    let delta_path = format!(".cadpad/mesh-edits/deltas/{mesh_digest}.delta");
    let delta = cadpad_core::mesh_delta::build(&source_stl, &edited_stl).unwrap();
    let record = mesh_edit_record(&source_digest, &mesh_digest, Some(&delta_path));

    let js_source = "function generate(inputs) { const b = cad.box(\"base\", { size: [inputs.w, 4, 2] }); return { outputs: { base: b } }; }";
    let orphan_source = "function generate(inputs) { const b = cad.box(\"orphan\", { size: [1, 1, 1] }); return { outputs: { base: b } }; }";
    let managed_store = ManagedStore::open(&source_project).unwrap();
    let digest = managed_store.write(js_source).unwrap();
    let orphan_digest = managed_store.write(orphan_source).unwrap();
    let managed = format!(".cadpad/generators/{digest}.js");
    let orphan = format!(".cadpad/generators/{orphan_digest}.js");

    let plate = b"ISO-10303-21;\nSTEP PLATE FOR ARCHIVE\n".to_vec();
    let plate_digest = bytes_hash(&plate);

    let model = json!({
        "schema": "cadpad.native/1",
        "version": 1,
        "name": "Portable",
        "units": "mm",
        "parameters": {"w": {"value": 12.0, "unit": "mm"}},
        "assets": {
            "part.stl": {"path": "part.stl", "kind": "stl", "sha256": mesh_digest},
            "plate.step": {"path": "plate.step", "kind": "step", "sha256": plate_digest}
        },
        "generators": {
            "gen:blade": {
                "api": GENERATOR_API_VERSION,
                "source": {"kind": "project", "path": managed, "digest": digest},
                "inputs": {"w": {"kind": "parameter", "parameter": "w"}},
                "outputs": ["base"]
            }
        },
        "parts": [
            {
                "id": "part:body",
                "name": "body",
                "features": [{"id": "feat:blade", "kind": "generator", "params": {"generator": "gen:blade"}}],
                "references": [{"id": "ref:base", "feature": "feat:blade", "role": "base", "expected": "one"}]
            },
            {
                "id": "part:linked",
                "name": "linked",
                "link": {"path": "parts/linked.cadpad", "part": "part:arm"}
            }
        ],
        "occurrences": [
            {"id": "occ:body", "name": "body", "part": "part:body"},
            {"id": "occ:linked", "name": "linked", "part": "part:linked"}
        ],
        "outputs": [{"id": "out:main", "occurrences": ["occ:body", "occ:linked"], "formats": ["step"]}]
    })
    .to_string();
    let linked = json!({
        "schema": "cadpad.native/1",
        "version": 1,
        "name": "Linked",
        "units": "mm",
        "parts": [
            {
                "id": "part:arm",
                "name": "arm",
                "features": [{"id": "feat:base", "kind": "box", "params": {"size": [10, 4, 2]}}]
            }
        ],
        "occurrences": [],
        "outputs": []
    })
    .to_string();
    let parameters = json!({"w": {"value": 12.0, "unit": "mm"}});
    let annotations = json!([]);
    let mechanism = json!({});
    let manifest = json!({
        "schema_version": 3,
        "units": "mm",
        "entry_point": "model.cadpad",
        "dependencies": {"cadpad-native": "1"},
        "source_files": ["model.cadpad", "parts/linked.cadpad", managed],
        "assets": ["part.stl", "plate.step"],
        "mesh_edits": {"part.stl": record},
        "saved_revision": "",
        "retained_sources": {},
        "retained_assets": {}
    });
    let manifest_bytes = serde_json::to_vec_pretty(&manifest).unwrap();
    let parameters_bytes = serde_json::to_vec_pretty(&parameters).unwrap();
    let annotations_bytes = serde_json::to_vec_pretty(&annotations).unwrap();
    let mechanism_bytes = serde_json::to_vec_pretty(&mechanism).unwrap();

    let write = |relative: &str, bytes: &[u8]| {
        let full = source_project.join(relative);
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        fs::write(full, bytes).unwrap();
    };
    write("model.cadpad", model.as_bytes());
    write("parts/linked.cadpad", linked.as_bytes());
    write("assets/plate.step", &plate);
    write(".cadpad/project.json", &manifest_bytes);
    write(".cadpad/parameters.json", &parameters_bytes);
    write(".cadpad/annotations.json", &annotations_bytes);
    write(".cadpad/mechanism.json", &mechanism_bytes);
    write(&format!(".cadpad/mesh-edits/{mesh_digest}.stl"), &edited_stl);
    write(&format!(".cadpad/mesh-edits/{source_digest}.stl"), &source_stl);
    write(&delta_path, &delta);
    write(".cadpad/approvals.json", b"{\"approved\":true}");
    write(".env", b"CADPAD_SECRET=1\n");

    // Source-machine trust exists locally and must not travel in the archive.
    let document = project::read(&source_project.join("model.cadpad")).unwrap();
    let generator = Generator {
        api: GENERATOR_API_VERSION,
        source: GeneratorSource::managed(digest.clone()),
        inputs: BTreeMap::from([(
            "w".to_owned(),
            GeneratorBinding::Parameter {
                parameter: "w".to_owned(),
            },
        )]),
        outputs: vec!["base".to_owned()],
        description: None,
    };
    let source_map = managed_store.source_map(&[document.clone()]).unwrap();
    generator::approve_generator(&source_project, "gen:blade", &generator, &source_map).unwrap();
    assert!(generator::is_approved(
        &source_project,
        "gen:blade",
        &generator,
        &source_map
    ));

    let closure = cadpack::resolve_closure_from_folder(&source_project, "model.cadpad").unwrap();
    assert!(closure.is_clean(), "{:?}", closure.issues);
    let roles = paths(&closure);
    assert_eq!(roles[".cadpad/project.json"], Role::Metadata);
    assert_eq!(roles[".cadpad/parameters.json"], Role::Metadata);
    assert_eq!(roles[".cadpad/annotations.json"], Role::Metadata);
    assert_eq!(roles[".cadpad/mechanism.json"], Role::Metadata);
    assert_eq!(roles[&managed], Role::Generator);
    assert_eq!(roles["parts/linked.cadpad"], Role::Linked);
    assert_eq!(roles["assets/plate.step"], Role::Asset);
    assert_eq!(roles["assets/part.stl"], Role::Asset);
    assert_eq!(roles[&format!(".cadpad/mesh-edits/{mesh_digest}.stl")], Role::MeshEdit);
    assert_eq!(roles[&format!(".cadpad/mesh-edits/{source_digest}.stl")], Role::MeshEdit);
    assert_eq!(roles[&delta_path], Role::Delta);
    assert!(!roles.contains_key(&orphan));
    assert!(!roles.contains_key(".cadpad/generator-approvals.json"));
    assert!(!roles.contains_key(".cadpad/approvals.json"));
    assert!(!roles.contains_key(".env"));

    let archive = temp.path().join("portable.cadpack");
    let report = cadpack::export_folder_archive(&source_project, "model.cadpad", &archive).unwrap();
    assert_eq!(report.format, SCHEMA);
    assert_eq!(report.version, VERSION);
    assert_eq!(report.root_entry, "model.cadpad");
    assert!(!report
        .entries
        .iter()
        .any(|entry| entry.path.contains("approvals") || entry.path == ".env"));
    assert!(report
        .entries
        .iter()
        .any(|entry| entry.path == ".cadpad/project.json" && entry.role == Role::Metadata));
    assert!(report
        .entries
        .iter()
        .any(|entry| entry.path == delta_path && entry.role == Role::Delta));

    let inspection = cadpack::inspect_archive_file(&archive).unwrap();
    assert_eq!(inspection.entries, report.entries);
    assert_eq!(inspection.version, VERSION);

    let restored = temp.path().join("restored");
    let unpacked =
        cadpack::unpack_archive_file(&archive, &restored, UnpackOptions::fail()).unwrap();
    assert_eq!(unpacked.root_entry, "model.cadpad");
    assert_eq!(fs::read(restored.join(".cadpad/project.json")).unwrap(), manifest_bytes);
    assert_eq!(fs::read(restored.join(".cadpad/parameters.json")).unwrap(), parameters_bytes);
    assert_eq!(fs::read(restored.join(".cadpad/annotations.json")).unwrap(), annotations_bytes);
    assert_eq!(fs::read(restored.join(".cadpad/mechanism.json")).unwrap(), mechanism_bytes);
    assert_eq!(fs::read_to_string(restored.join(&managed)).unwrap(), js_source);
    assert!(!restored.join(&orphan).exists());
    assert!(!restored.join(".cadpad/generator-approvals.json").exists());
    assert!(!restored.join(".cadpad/approvals.json").exists());
    assert!(!restored.join(".env").exists());
    assert_eq!(
        fs::read(restored.join(format!(".cadpad/mesh-edits/{mesh_digest}.stl"))).unwrap(),
        edited_stl
    );
    assert_eq!(
        fs::read(restored.join(format!(".cadpad/mesh-edits/{source_digest}.stl"))).unwrap(),
        source_stl
    );
    assert_eq!(bytes_hash(&fs::read(restored.join(&delta_path)).unwrap()), bytes_hash(&delta));
    assert_eq!(fs::read(restored.join("assets/plate.step")).unwrap(), plate);
    assert_eq!(fs::read_to_string(restored.join("parts/linked.cadpad")).unwrap(), linked);
    assert_eq!(bytes_hash(&source_stl), source_digest);

    // The unpacked directory opens as a project folder with metadata, mesh
    // edits, assets and linked models intact.
    let loaded = cadpad_core::portable::read_project(&restored).unwrap();
    assert_eq!(loaded.inputs.entry_point, "model.cadpad");
    assert_eq!(loaded.inputs.parameters["w"]["value"].as_f64(), Some(12.0));
    assert_eq!(loaded.inputs.assets.get("part.stl"), Some(&mesh_digest));
    assert_eq!(loaded.inputs.assets.get("plate.step"), Some(&plate_digest));
    assert_eq!(
        loaded.blobs.get(&mesh_digest).map(Vec::as_slice),
        Some(edited_stl.as_slice())
    );
    assert_eq!(loaded.blobs.get(&plate_digest).map(Vec::as_slice), Some(plate.as_slice()));

    // The saved step chain still verifies, and its delta rebuilds the source.
    let restored_manifest: Value =
        serde_json::from_slice(&fs::read(restored.join(".cadpad/project.json")).unwrap()).unwrap();
    let restored_record = &restored_manifest["mesh_edits"]["part.stl"];
    let steps = restored_record["steps"].as_array().unwrap();
    assert_eq!(steps.len(), 1);
    assert_eq!(steps[0]["input_digest"], source_digest.as_str());
    assert_eq!(steps[0]["output_digest"], mesh_digest.as_str());
    assert_eq!(restored_record["source_digest"], source_digest.as_str());
    assert_eq!(restored_record["mesh_digest"], mesh_digest.as_str());
    let rebuilt = cadpad_core::mesh_delta::reconstruct_input(
        &fs::read(restored.join(format!(".cadpad/mesh-edits/{mesh_digest}.stl"))).unwrap(),
        &fs::read(restored.join(&delta_path)).unwrap(),
    )
    .unwrap();
    assert_eq!(bytes_hash(&rebuilt), source_digest);

    // Generator sidecar digests verify after restore, and trust stays local.
    let restored_digests = store::verify_restored(&restored, &["model.cadpad"]).unwrap();
    assert_eq!(restored_digests, vec![digest.clone()]);
    let (inputs, _) =
        project::read_file_inputs_with_blobs(&restored.join("model.cadpad")).unwrap();
    assert_eq!(inputs.files.get(&managed).map(String::as_str), Some(js_source));
    let restored_document = project::read(&restored.join("model.cadpad")).unwrap();
    let restored_store = ManagedStore::open(&restored).unwrap();
    let restored_sources = restored_store.source_map(&[restored_document]).unwrap();
    assert!(!generator::is_approved(
        &restored,
        "gen:blade",
        &generator,
        &restored_sources
    ));

    // Core::open_project accepts the extracted folder as a project.
    let core = cadpad_core::Core::open(
        temp.path().join("app"),
        WorkerConfig::bundled("unused".into()),
    )
    .await
    .unwrap();
    let opened = core.open_project(restored.clone(), "user").await.unwrap();
    assert!(!opened.workspace_id.is_empty());

    // Tampering with a restored sidecar is still detected.
    fs::write(restored.join(&managed), b"tampered").unwrap();
    assert_eq!(
        store::verify_restored(&restored, &["model.cadpad"])
            .unwrap_err()
            .code(),
        "SOURCE_DIGEST_MISMATCH"
    );
    assert_eq!(
        project::read(&restored.join("model.cadpad")).unwrap().name,
        "Portable"
    );
}
