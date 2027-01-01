//! Untitled models made from one STL mesh, such as a generated image-to-CAD option.
use base64::Engine;
use cadpad_core::{Core, project_entry::UNTITLED_MESH_ENTRY, worker::WorkerConfig};

async fn open(root: &std::path::Path) -> Core {
    Core::open(
        root.join("app"),
        WorkerConfig::bundled("cadpad-native-worker".into()),
    )
    .await
    .unwrap()
}

/// A closed binary STL sphere with `4 * rings * rings` or so facets.
fn sphere(rings: usize) -> Vec<u8> {
    let point = |i: usize, j: usize| {
        let polar = std::f32::consts::PI * i as f32 / rings as f32;
        let turn = std::f32::consts::TAU * (j % (2 * rings)) as f32 / (2 * rings) as f32;
        if i == 0 || i == rings {
            return [0.0, 0.0, if i == 0 { 50.0 } else { -50.0 }];
        }
        [
            50.0 * polar.sin() * turn.cos(),
            50.0 * polar.sin() * turn.sin(),
            50.0 * polar.cos(),
        ]
    };
    let mut facets = Vec::new();
    for i in 0..rings {
        for j in 0..2 * rings {
            let (a, b, c, d) = (point(i, j), point(i + 1, j), point(i + 1, j + 1), point(i, j + 1));
            if i + 1 < rings {
                facets.push([a, b, c]);
            }
            if i > 0 {
                facets.push([a, c, d]);
            }
        }
    }
    let mut bytes = vec![0; 80];
    bytes.extend((facets.len() as u32).to_le_bytes());
    for facet in facets {
        bytes.extend([0; 12]);
        for value in facet.iter().flatten() {
            bytes.extend(f32::to_le_bytes(*value));
        }
        bytes.extend([0; 2]);
    }
    bytes
}

async fn drawn_pixels(core: &Core, workspace: &str) -> usize {
    let thumb = core
        .project_mesh_thumbnail(workspace, UNTITLED_MESH_ENTRY, 128)
        .await
        .unwrap();
    base64::engine::general_purpose::STANDARD
        .decode(thumb["pixels"].as_str().unwrap())
        .unwrap()
        .chunks(2)
        .filter(|pixel| pixel[1] > 0)
        .count()
}

#[tokio::test]
async fn an_untitled_mesh_model_previews_and_survives_a_restart() {
    let temp = tempfile::tempdir().unwrap();
    let core = open(temp.path()).await;
    let workspace = core
        .create_mesh_workspace("local-user", "Bracket", sphere(16))
        .await
        .unwrap();
    let project = core.get_project(&workspace).await.unwrap();
    assert_eq!(project["model"]["parts"].as_array().unwrap().len(), 1, "{project}");
    assert!(drawn_pixels(&core, &workspace).await > 3_500);
    drop(core);
    let core = open(temp.path()).await;
    assert!(drawn_pixels(&core, &workspace).await > 3_500);
}

#[tokio::test]
async fn an_untitled_mesh_model_can_be_saved_as_a_project() {
    let temp = tempfile::tempdir().unwrap();
    let core = open(temp.path()).await;
    let bytes = sphere(16);
    let workspace = core
        .create_mesh_workspace("local-user", "Bracket", bytes.clone())
        .await
        .unwrap();
    let revision = core.get_project(&workspace).await.unwrap()["revision"]
        .as_str()
        .unwrap()
        .to_owned();
    let folder = temp.path().join("saved");
    core.save_project_folder(&workspace, &revision, Some(folder.clone()))
        .await
        .unwrap();
    assert_eq!(std::fs::read(folder.join(UNTITLED_MESH_ENTRY)).unwrap(), bytes);
    assert!(drawn_pixels(&core, &workspace).await > 3_500);

    // A second mesh goes in as a file of its own, and never over an existing one.
    let path = core
        .create_mesh_model(workspace.clone(), "part.stl".into(), bytes.clone())
        .await
        .unwrap();
    assert_eq!(std::fs::read(folder.join(&path)).unwrap(), bytes);
    let taken = core
        .create_mesh_model(workspace.clone(), "part.stl".into(), sphere(8))
        .await
        .unwrap_err();
    assert!(taken.to_string().contains("already exists"), "{taken}");
    assert_eq!(std::fs::read(folder.join(&path)).unwrap(), bytes);
}

#[tokio::test]
async fn files_added_from_outside_never_replace_project_files() {
    let temp = tempfile::tempdir().unwrap();
    let core = open(temp.path()).await;
    let workspace = core
        .create_mesh_workspace("local-user", "Bracket", sphere(16))
        .await
        .unwrap();
    let step = b"ISO-10303-21;".to_vec();
    let unsaved = core.add_model_file(&workspace, "", "a.step", step.clone()).await;
    assert!(unsaved.unwrap_err().to_string().contains("Save this model"));
    let revision = core.get_project(&workspace).await.unwrap()["revision"]
        .as_str()
        .unwrap()
        .to_owned();
    let folder = temp.path().join("saved");
    core.save_project_folder(&workspace, &revision, Some(folder.clone()))
        .await
        .unwrap();
    std::fs::create_dir(folder.join("parts")).unwrap();

    let add = |directory: &'static str, name: &'static str, bytes: Vec<u8>| {
        core.add_model_file(&workspace, directory, name, bytes)
    };
    let first = add("parts", "My bøsning.step", step.clone()).await.unwrap();
    assert_eq!(first, "parts/My bøsning.step");
    assert_eq!(add("parts", "My bøsning.step", step.clone()).await.unwrap(), first);
    let second = add("parts", "My bøsning.step", b"other".to_vec()).await.unwrap();
    assert_eq!(second, "parts/My bøsning_2.step");
    assert_eq!(std::fs::read(folder.join(&first)).unwrap(), step);
    assert_eq!(std::fs::read(folder.join(&second)).unwrap(), b"other");

    for (directory, name) in [("..", "a.step"), ("", "../a.step"), ("", "a.pdf"), ("gone", "a.step")] {
        assert!(add(directory, name, step.clone()).await.is_err(), "{directory} {name}");
    }
    assert!(add("", "broken.stl", b"not a mesh".to_vec()).await.is_err());
}

#[tokio::test]
async fn a_generated_size_mesh_is_accepted() {
    let temp = tempfile::tempdir().unwrap();
    let core = open(temp.path()).await;
    // TRELLIS returns about 100,000 facets.
    let workspace = core
        .create_mesh_workspace("local-user", "Large", sphere(160))
        .await
        .unwrap();
    assert!(drawn_pixels(&core, &workspace).await > 3_500);
}

#[tokio::test]
async fn a_broken_mesh_is_refused_and_leaves_no_model_behind() {
    let temp = tempfile::tempdir().unwrap();
    let core = open(temp.path()).await;
    let before = core.list_workspaces().await.len();
    core.create_mesh_workspace("local-user", "Broken", b"not an stl".to_vec())
        .await
        .unwrap_err();
    assert_eq!(core.list_workspaces().await.len(), before);
}
