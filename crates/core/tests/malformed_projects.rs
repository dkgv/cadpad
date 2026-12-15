//! Malformed project/document/archive corpus and long-session stress (M02).
//! Written artifacts for the CI gate; the plan lane does not execute tests.
use cadpad_core::native::{Document, Edit, Session};
use serde_json::{Value, json};

fn minimal() -> Value {
    json!({
        "schema":"cadpad.native/1","version":1,"name":"Stress","units":"mm",
        "parameters":{"w":{"value":10.0,"unit":"mm","minimum":1.0,"maximum":100.0}},
        "parts":[{"id":"part:a","name":"a","features":[
            {"id":"feat:base","kind":"box","params":{"size":["w",4,2]}}
        ]}],
        "occurrences":[{"id":"occ:a","name":"a","part":"part:a"}],
        "outputs":[{"id":"out:a","occurrences":["occ:a"],"formats":["stl"]}]
    })
}

#[test]
fn malformed_native_documents_fail_with_typed_errors_and_never_panic() {
    let cases: Vec<(Vec<u8>, &str)> = vec![
        (b"".to_vec(), "INVALID_DOCUMENT"),
        (b"{".to_vec(), "INVALID_DOCUMENT"),
        (b"[]".to_vec(), "INVALID_DOCUMENT"),
        (b"{\"schema\":\"cadpad.native/1\",\"version\":1}".to_vec(), "INVALID_DOCUMENT"),
        (b"import cadquery\n".to_vec(), "LEGACY_PYTHON_MODEL"),
        (
            {
                let mut value = minimal();
                value["version"] = json!(99);
                serde_json::to_vec(&value).unwrap()
            },
            "UNSUPPORTED_DOCUMENT_VERSION",
        ),
        (
            {
                let mut value = minimal();
                value["mystery"] = json!(true);
                serde_json::to_vec(&value).unwrap()
            },
            "INVALID_DOCUMENT",
        ),
        (
            {
                let mut value = minimal();
                value["parameters"]["bad value"] = json!({"value":1,"unit":"mm"});
                serde_json::to_vec(&value).unwrap()
            },
            "INVALID_DOCUMENT",
        ),
        (
            {
                let mut value = minimal();
                value["parts"][0]["features"][0]["params"]["size"] = json!([1, 2]);
                serde_json::to_vec(&value).unwrap()
            },
            "INVALID_DOCUMENT",
        ),
        (
            {
                let mut value = minimal();
                value["parts"][0]["features"][0]["kind"] = json!("not_an_operation");
                serde_json::to_vec(&value).unwrap()
            },
            "UNSUPPORTED_OPERATION",
        ),
        (
            {
                let mut value = minimal();
                value["parts"][0]["references"] =
                    json!([{"id":"ref:x","feature":"feat:missing","role":"top","expected":"one"}]);
                serde_json::to_vec(&value).unwrap()
            },
            "UNKNOWN_REFERENCE",
        ),
        (
            {
                let mut value = minimal();
                value["occurrences"][0]["parent"] = json!("occ:a");
                serde_json::to_vec(&value).unwrap()
            },
            "INVALID_DOCUMENT",
        ),
        (
            {
                let mut value = minimal();
                value["parameters"]["zero"] = json!({"value":0,"unit":"mm"});
                value["parameters"]["ratio"] = json!({"expression":"w / zero","unit":"scalar"});
                serde_json::to_vec(&value).unwrap()
            },
            "INVALID_EXPRESSION",
        ),
        (
            {
                let mut value = minimal();
                value["generators"] = json!({"gen:x":{
                    "api":1,"source":{"kind":"inline","code":"function generate(){}"},"outputs":["main"]
                }});
                serde_json::to_vec(&value).unwrap()
            },
            "INVALID_GENERATOR",
        ),
        (
            {
                let mut value = minimal();
                value["generators"] = json!({"gen:x":{
                    "api":1,
                    "source":{"kind":"project","path":"../../escape.js","digest":"a".repeat(64)},
                    "outputs":["main"]
                }});
                serde_json::to_vec(&value).unwrap()
            },
            "INVALID_GENERATOR",
        ),
        (
            {
                let mut value = minimal();
                value["generators"] = json!({"gen:x":{
                    "api":99,
                    "source":{"kind":"project","path":format!(".cadpad/generators/{}.js","a".repeat(64)),"digest":"a".repeat(64)},
                    "outputs":["main"]
                }});
                serde_json::to_vec(&value).unwrap()
            },
            "UNSUPPORTED_GENERATOR_API",
        ),
    ];
    for (bytes, expected) in cases {
        let error = Document::parse(&bytes).expect_err("malformed document must fail");
        assert_eq!(error.code(), expected, "unexpected error for {:?}", String::from_utf8_lossy(&bytes));
        assert!(error.to_string().len() < 2048);
    }
}

#[test]
fn long_session_edit_stress_preserves_undo_and_last_valid_model() {
    let document = Document::from_value(minimal()).unwrap();
    let mut session = Session::new(document).unwrap();
    for step in 0..256 {
        let revision = session.revision();
        let value = 10.0 + (step % 20) as f64;
        session
            .commit(
                revision,
                Edit::SetParameter {
                    name: "w".into(),
                    value: cadpad_core::native::ExprValue::Number(value),
                },
            )
            .unwrap_or_else(|error| panic!("step {step} failed: {error:?}"));
        let compiled = session.compiled();
        assert_eq!(compiled.plan.parts[0].features[0].params["size"][0], json!(value));
        if step % 16 == 0 {
            let revision = session.revision();
            let error = session
                .commit(
                    revision,
                    Edit::SetParameter {
                        name: "w".into(),
                        value: cadpad_core::native::ExprValue::Number(0.0),
                    },
                )
                .unwrap_err();
            assert!(matches!(
                error.code(),
                "PARAMETER_OUT_OF_RANGE" | "INVALID_PARAMETER" | "INVALID_EXPRESSION"
            ));
            assert!(session.stale());
            session.revert_invalid().unwrap();
            assert_eq!(session.document().parameters["w"].value, Some(cadpad_core::native::ExprValue::Number(value)));
        }
    }
    let mut undone = 0;
    while session.can_undo() {
        session.undo().unwrap();
        undone += 1;
        assert!(undone <= 512);
    }
    assert!(session.document().parameters["w"].value == Some(cadpad_core::native::ExprValue::Number(10.0)));
}

#[test]
fn malformed_archive_and_project_inputs_reject_before_writing() {
    // Truncated / garbage archive bytes never panic and never extract.
    for bytes in [b"".as_slice(), b"PK", b"PK\x03\x04garbage", b"not a zip"] {
        let error = cadpad_core::cadpack::inspect_archive_bytes(bytes)
            .expect_err("malformed archive must be rejected");
        assert!(!error.to_string().is_empty());
        let target = tempfile::tempdir().unwrap();
        let unpack = cadpad_core::cadpack::unpack_archive_bytes(
            bytes,
            target.path(),
            &cadpad_core::cadpack::UnpackOptions::fail(),
        );
        assert!(unpack.is_err());
        assert!(!target.path().join("manifest.json").exists());
    }

    // Case-colliding project paths are rejected by Inputs validation.
    let mut inputs = cadpad_core::Inputs::default();
    inputs.entry_point = "Model.cadpad".into();
    inputs.files.clear();
    inputs.files.insert("Model.cadpad".into(), "{}".into());
    inputs.files.insert("model.cadpad".into(), "{}".into());
    let error = cadpad_core::portable::validate_inputs(&inputs)
        .expect_err("case collision must fail");
    assert_eq!(error.code(), "INVALID_REQUEST");

    // Non-finite / parent-traversal asset keys are rejected.
    let mut inputs = cadpad_core::Inputs::default();
    inputs.entry_point = "model.cadpad".into();
    inputs.files.clear();
    inputs.files.insert("model.cadpad".into(), "{}".into());
    inputs.assets.insert("../escape.step".into(), "0".repeat(64));
    assert!(cadpad_core::portable::validate_inputs(&inputs).is_err());
}
