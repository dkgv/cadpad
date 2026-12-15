use cadpad_core::portable;

#[test]
fn folder_setup_requires_an_existing_contained_entry_and_never_replaces_config() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::write(temp.path().join("main.py"), "result = None").unwrap();
    assert!(portable::initialize_folder(temp.path(), "../other.py").is_err());
    assert!(portable::initialize_folder(temp.path(), "missing.py").is_err());
    assert!(!temp.path().join(".cadpad").exists());
    portable::initialize_folder(temp.path(), "main.py").unwrap();
    let manifest = std::fs::read(temp.path().join(".cadpad/project.json")).unwrap();
    assert!(portable::initialize_folder(temp.path(), "main.py").is_err());
    assert_eq!(
        std::fs::read(temp.path().join(".cadpad/project.json")).unwrap(),
        manifest
    );
}

#[test]
fn new_project_browsers_never_write_into_the_source_tree() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::write(temp.path().join("cadpad_view_0.py"), "# user code\n").unwrap();
    portable::initialize_project_browser(temp.path()).unwrap();
    assert_eq!(
        portable::model_entry_points(temp.path()).unwrap(),
        vec!["cadpad_view_0.py"]
    );
    let loaded = portable::read_project(temp.path()).unwrap();
    assert_eq!(loaded.inputs.entry_point, "cadpad_view_1.py");
    assert_eq!(
        loaded.inputs.files["cadpad_view_1.py"],
        portable::PROJECT_BROWSER_SOURCE
    );
    assert!(
        temp.path()
            .join(".cadpad/entries/cadpad_view_1.py")
            .is_file()
    );
}
