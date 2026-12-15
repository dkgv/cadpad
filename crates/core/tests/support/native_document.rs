//! Shared native document fixture. Keep IDs and dimensions stable so evidence
//! and expected volumes stay comparable across runs.
pub fn plate() -> serde_json::Value {
    serde_json::json!({
        "schema": "cadpad.native/1", "version": 1, "name": "Native plate", "units": "mm",
        "parameters": {
            "width": {"value": 100.0, "unit": "mm", "minimum": 10.0, "maximum": 500.0},
            "depth": {"value": 60.0, "unit": "mm", "minimum": 10.0, "maximum": 500.0},
            "thickness": {"value": 5.0, "unit": "mm", "minimum": 1.0, "maximum": 100.0},
            "hole": {"expression": "width / 10", "unit": "mm", "minimum": 1.0, "maximum": 30.0}
        },
        "materials": {"aluminium": {"density_kg_m3": 2700.0}},
        "parts": [{
            "id": "part:plate", "name": "plate", "material": "aluminium",
            "features": [
                {"id": "feat:base", "kind": "box",
                 "params": {"size": ["width", "depth", "thickness"]}},
                {"id": "feat:hole", "kind": "hole",
                 "params": {"diameter": "hole", "at": [20, 20]}}
            ],
            "references": [
                {"id": "ref:top", "feature": "feat:base", "role": "top", "expected": "one"},
                {"id": "ref:wall", "feature": "feat:hole", "role": "wall", "expected": "one"}
            ]
        }],
        "occurrences": [{"id": "occ:plate", "name": "plate", "part": "part:plate"}],
        "outputs": [{"id": "out:main", "occurrences": ["occ:plate"], "formats": ["step", "stl"]}]
    })
}
