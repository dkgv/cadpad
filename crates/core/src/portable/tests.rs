use super::*;

#[cfg(test)]
mod mesh_tests {
    use super::super::{list_mesh_files, list_project_model_tree, mesh_path, summarize_stl};
    use std::fs;
    use std::io::Write;

    fn put_f32(bytes: &mut [u8], offset: usize, value: f32) {
        bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    #[test]
    fn stl_summary_reads_binary_and_ascii_without_keeping_the_mesh() {
        let mut binary = vec![0u8; 84 + 50];
        binary[80..84].copy_from_slice(&1u32.to_le_bytes());
        put_f32(&mut binary, 96, 0.0);
        put_f32(&mut binary, 100, 0.0);
        put_f32(&mut binary, 104, 0.0);
        put_f32(&mut binary, 108, 10.0);
        put_f32(&mut binary, 124, 20.0);
        put_f32(&mut binary, 128, 5.0);
        let summary = summarize_stl(&binary).unwrap();
        assert_eq!(summary.format, "binary");
        assert_eq!(summary.triangles, 1);
        assert_eq!(summary.min, [0.0, 0.0, 0.0]);
        assert_eq!(summary.max, [10.0, 20.0, 5.0]);
        assert_eq!(summary.size, [10.0, 20.0, 5.0]);

        let ascii = b"solid part\nfacet normal 0 0 1\nouter loop\nvertex 0 0 0\nvertex 4 0 0\nvertex 0 3 1\nendloop\nendfacet\nendsolid\n";
        let summary = summarize_stl(ascii).unwrap();
        assert_eq!(summary.format, "ascii");
        assert_eq!(summary.triangles, 1);
        assert_eq!(summary.size, [4.0, 3.0, 1.0]);
        assert!(summarize_stl(b"not a mesh").is_err());
        assert!(mesh_path("../part.stl").is_err());
        assert!(mesh_path("model.py").is_err());
        assert!(mesh_path("assets/part.stl").is_ok());
    }

    #[test]
    fn project_metadata_hashes_assets_without_retaining_bodies() {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("model.py"), b"# source\n").unwrap();
        super::initialize_folder(root.path(), "model.py").unwrap();
        fs::create_dir_all(root.path().join("assets")).unwrap();
        fs::write(root.path().join("assets/mesh.stl"), vec![7; 128 * 1024 + 1]).unwrap();

        let full = super::read_project(root.path()).unwrap();
        let metadata = super::read_project_metadata(root.path()).unwrap();
        assert_eq!(metadata.fingerprint, full.fingerprint);
        assert_eq!(metadata.inputs.assets, full.inputs.assets);
        assert_eq!(full.blobs.len(), 1);
        assert!(metadata.blobs.is_empty());
    }

    #[test]
    fn project_mesh_list_includes_assets_and_skips_sources_and_revisions() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir_all(root.path().join("refs")).unwrap();
        fs::create_dir_all(root.path().join("assets")).unwrap();
        fs::create_dir_all(root.path().join("revisions")).unwrap();
        fs::write(root.path().join("refs/part.stl"), b"solid\n").unwrap();
        fs::write(root.path().join("assets/mesh.stl"), b"solid\n").unwrap();
        fs::write(root.path().join("model.py"), b"print(1)\n").unwrap();
        fs::write(root.path().join("revisions/old.stl"), b"solid\n").unwrap();
        let mut hidden = fs::File::create(root.path().join(".secret.stl")).unwrap();
        hidden.write_all(b"solid\n").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(
            root.path().join("refs/part.stl"),
            root.path().join("linked.stl"),
        )
        .unwrap();

        let files = list_mesh_files(root.path()).unwrap();
        assert_eq!(
            files,
            vec!["assets/mesh.stl".to_string(), "refs/part.stl".to_string()]
        );
    }

    #[test]
    fn project_model_tree_hides_generated_import_copies() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir_all(root.path().join("assets/imports/project")).unwrap();
        fs::create_dir_all(root.path().join("parts")).unwrap();
        fs::write(
            root.path().join("assets/imports/project").join("abc.stl"),
            b"solid\n",
        )
        .unwrap();
        fs::write(root.path().join("assets/named.stl"), b"solid\n").unwrap();
        fs::write(root.path().join("parts/bracket.stl"), b"solid\n").unwrap();

        let (files, directories) = list_project_model_tree(root.path()).unwrap();
        assert_eq!(
            files,
            vec![
                "assets/named.stl".to_string(),
                "parts/bracket.stl".to_string()
            ]
        );
        assert!(directories.iter().any(|path| path == "assets"));
        assert!(directories.iter().any(|path| path == "parts"));
        assert!(
            directories
                .iter()
                .all(|path| !path.starts_with("assets/imports"))
        );
    }

    #[test]
    fn project_model_tree_omits_assets_that_only_hold_generated_imports() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir_all(root.path().join("assets/imports/project")).unwrap();
        fs::create_dir_all(root.path().join("parts")).unwrap();
        fs::write(
            root.path().join("assets/imports/project").join("abc.stl"),
            b"solid\n",
        )
        .unwrap();
        fs::write(root.path().join("parts/bracket.stl"), b"solid\n").unwrap();

        let (files, directories) = list_project_model_tree(root.path()).unwrap();
        assert_eq!(files, vec!["parts/bracket.stl".to_string()]);
        assert!(
            directories
                .iter()
                .all(|path| path != "assets" && !path.starts_with("assets/"))
        );
    }

    #[test]
    fn folder_projects_do_not_store_generated_import_copies() {
        let root = tempfile::tempdir().unwrap();
        let blobs = tempfile::tempdir().unwrap();
        let bytes = b"solid mesh\n";
        let hash = super::bytes_hash(bytes);
        std::fs::write(blobs.path().join(&hash), bytes).unwrap();
        let entry = "parts/bracket.stl";
        let copy = super::project_import_key(entry).unwrap();
        std::fs::create_dir_all(root.path().join("parts")).unwrap();
        std::fs::write(root.path().join(entry), bytes).unwrap();
        std::fs::create_dir_all(root.path().join("assets/imports/project")).unwrap();
        std::fs::write(
            root.path()
                .join("assets/imports/project")
                .join(format!("{}.stl", crate::hash(entry))),
            b"stale copy\n",
        )
        .unwrap();

        let mut inputs = crate::Inputs::default();
        inputs.files.insert(
            "cadpad_view_0.py".into(),
            "# Generated Cadpad entry point.\n# Project model file: \"parts/bracket.stl\"\nshow(import_stl(\"imports/project/ignored.stl\"), name=\"model\", kind=\"surface\")\n".into(),
        );
        inputs.entry_point = "cadpad_view_0.py".into();
        inputs.assets.insert(copy.clone(), hash.clone());
        inputs.assets.insert("named.stl".into(), hash.clone());
        super::write_inputs(root.path(), &inputs, "rev", blobs.path(), None, None, true).unwrap();

        assert!(root.path().join("assets/named.stl").is_file());
        assert!(!root.path().join("assets/imports").exists());
        assert!(!root.path().join(".cadpad/imports").exists());
        assert!(root.path().join(entry).is_file());

        let loaded = super::read_project(root.path()).unwrap();
        assert_eq!(loaded.inputs.assets.get(&copy), Some(&hash));
        assert_eq!(loaded.inputs.assets.get("named.stl"), Some(&hash));
        assert_eq!(
            loaded.blobs.get(&hash).map(Vec::as_slice),
            Some(bytes.as_slice())
        );

        std::fs::create_dir_all(root.path().join(".cadpad/imports/project")).unwrap();
        let stale = root
            .path()
            .join(".cadpad/imports/project")
            .join(format!("{}.stl", crate::hash(entry)));
        std::fs::write(&stale, b"stale copy\n").unwrap();
        let reread = super::read_project(root.path()).unwrap();
        assert_eq!(reread.inputs.assets.get(&copy), Some(&hash));
        super::write_inputs(
            root.path(),
            &reread.inputs,
            "rev",
            blobs.path(),
            None,
            None,
            true,
        )
        .unwrap();
        assert!(!root.path().join(".cadpad/imports").exists());

        std::fs::write(root.path().join(entry), b"solid edited\n").unwrap();
        let edited = super::bytes_hash(b"solid edited\n");
        let changed = super::read_project(root.path()).unwrap();
        assert_eq!(changed.inputs.assets.get(&copy), Some(&edited));
    }
}

#[cfg(test)]
mod hash_tests {
    use super::{ASSET_LIMIT, file_hash};

    #[test]
    fn streamed_file_hash_matches_bytes_hash_past_the_asset_limit() {
        use sha2::{Digest, Sha256};
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("big.step");
        let mut file = std::fs::File::create(&path).unwrap();
        let mut hasher = Sha256::new();
        let mut chunk = vec![0u8; 1024 * 1024];
        let total = ASSET_LIMIT + 4096;
        let mut offset = 0usize;
        while offset < total {
            let count = (total - offset).min(chunk.len());
            for (index, byte) in chunk[..count].iter_mut().enumerate() {
                *byte = ((offset + index) % 251) as u8;
            }
            file.write_all(&chunk[..count]).unwrap();
            hasher.update(&chunk[..count]);
            offset += count;
        }
        drop(file);
        assert_eq!(
            file_hash(&path).unwrap(),
            format!("{:x}", hasher.finalize())
        );
    }
}

#[cfg(test)]
mod entry_scan_tests {
    #[test]
    fn cad_files_are_found_in_visible_folders_only() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("notes.md"), b"# skip\n").unwrap();
        for folder in [".cadpad/imports", "node_modules/pkg", "prints/v1"] {
            std::fs::create_dir_all(root.path().join(folder)).unwrap();
        }
        std::fs::write(root.path().join(".cadpad/imports/a.stl"), b"solid").unwrap();
        std::fs::write(root.path().join("node_modules/pkg/b.stl"), b"solid").unwrap();
        assert!(!super::has_cad_files(root.path()));
        std::fs::write(root.path().join("prints/v1/Box.STL"), b"solid").unwrap();
        assert!(super::has_cad_files(root.path()));
    }

    #[test]
    fn model_entry_points_list_native_and_python_sources() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(
            root.path().join("model.cadpad"),
            b"{\"schema\":\"cadpad.native/1\"}\n",
        )
        .unwrap();
        std::fs::write(root.path().join("legacy.py"), b"show()\n").unwrap();
        std::fs::write(root.path().join("notes.md"), b"# skip\n").unwrap();
        let listed = super::model_entry_points(root.path()).unwrap();
        assert_eq!(
            listed,
            vec!["legacy.py".to_string(), "model.cadpad".to_string()]
        );
        assert_eq!(listed, super::model_entry_points(root.path()).unwrap());
    }
}

#[cfg(test)]
mod manifest_recovery_tests {
    use super::*;

    #[test]
    fn corrupt_or_unsupported_manifests_never_present_an_empty_project() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("model.py"), b"# original\n").unwrap();
        initialize_folder(root.path(), "model.py").unwrap();
        let metadata = metadata_directory(root.path()).unwrap();
        let manifest = metadata.join("project.json");
        assert!(manifest.is_file());
        let original = std::fs::read(&manifest).unwrap();

        std::fs::write(&manifest, b"{not json").unwrap();
        let error = read_project(root.path()).unwrap_err();
        assert!(
            ["INVALID_REQUEST", "IO_ERROR", "INVALID_DOCUMENT"].contains(&error.code()),
            "{error}"
        );
        assert_eq!(
            std::fs::read(root.path().join("model.py")).unwrap(),
            b"# original\n"
        );

        let mut unsupported: serde_json::Value = serde_json::from_slice(&original).unwrap();
        unsupported["schema_version"] = serde_json::json!(99);
        std::fs::write(&manifest, serde_json::to_vec_pretty(&unsupported).unwrap()).unwrap();
        let error = read_manifest(root.path()).unwrap_err();
        assert_eq!(error.code(), "UNSUPPORTED_OPERATION");
        assert_eq!(
            std::fs::read(root.path().join("model.py")).unwrap(),
            b"# original\n"
        );

        std::fs::write(&manifest, &original).unwrap();
        let reopened = read_project(root.path()).unwrap();
        assert_eq!(reopened.inputs.entry_point, "model.py");
        assert!(reopened.inputs.files.contains_key("model.py"));
    }
}
