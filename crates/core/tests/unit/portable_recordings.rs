use super::*;
use serde_json::json;

/// Cadpad no longer records motion, but what a project holds must survive.
#[test]
fn recordings_of_earlier_versions_survive_saving_and_opening_a_project() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    let blobs = temp.path().join("blobs");
    std::fs::create_dir_all(&project).unwrap();
    let id = |n: u8| uuid::Uuid::from_bytes([n; 16]).to_string();
    let inputs = Inputs::default();
    let revision = Revision {
        id: id(1),
        parent: None,
        inputs: inputs.clone(),
        model: json!({"parts":[],"rebuild_required":true}),
        actor: "test".into(),
        restored_from: None,
    };
    let input_fingerprint = portable::fingerprint(&inputs).unwrap();
    let sample = |time: f64, x: f64| json!({"time_s":time,"pose_version":1,"poses":{"arm":{"position":[x,0,0],"quaternion":[0,0,0,1]}},"coordinates":[x],"constraints":null});
    let bytes = serde_json::to_vec(&json!({
        "schema_version":1,"revision":revision.id,"input_fingerprint":input_fingerprint,
        "source_mode":"manipulate","samples":[sample(0., 0.), sample(0.5, 3.)]
    }))
    .unwrap();
    let digest = portable::bytes_hash(&bytes);
    let metadata: playback::Metadata = serde_json::from_value(json!({
        "id":id(2),"name":"Arm swing","revision":revision.id,"input_fingerprint":input_fingerprint,
        "source_mode":"manipulate","digest":digest,"bytes":bytes.len(),"frame_count":2,
        "duration_s":0.5,"capacity_reached":false
    }))
    .unwrap();
    portable::store_blobs(&blobs, &BTreeMap::from([(digest.clone(), bytes.clone())])).unwrap();
    let recordings = BTreeMap::from([(metadata.id.clone(), metadata)]);
    let imports = BTreeMap::from([(
        id(2),
        Import {
            model_fingerprint: portable::bytes_hash(b"model"),
            pending_revision: None,
        },
    )]);
    let revisions = crate::Snapshots::from(BTreeMap::from([(revision.id.clone(), revision)]));

    let archive = save(&project, &blobs, &recordings, &imports, &revisions).unwrap();
    let manifest: portable::Manifest = serde_json::from_value(json!({
        "schema_version":2,"units":"mm","entry_point":"model.cadpad","dependencies":{},"source_files":[],"assets":[],
        "saved_revision":id(1),"recordings":archive
    }))
    .unwrap();
    let loaded = load(&project, &manifest, &revisions).unwrap();
    assert_eq!(json!(loaded.recordings), json!(recordings));
    assert_eq!(loaded.blobs[&digest], bytes);

    // A model that has other joints now cannot take the recording over, which
    // must leave the recording alone and not fail the build.
    let mechanism = Mechanism::new(
        Default::default(),
        &json!([{"instance_id":"arm","position":[0,0,0]}]),
    )
    .unwrap();
    assert!(playback::rebase_recording(&bytes, &recordings[&id(2)], &id(3), &mechanism).is_err());
}
