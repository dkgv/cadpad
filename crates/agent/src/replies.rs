//! Trims tool replies for the assistant. The shared tools serve other clients
//! too, so they keep their full replies; here every reply is sent again with
//! each later model call, and repeated or bulky detail costs the most.
use super::{Value, json};
use serde_json::Map;

/// Per-view facts that describe the model rather than the picture.
const SHARED: &[&str] = &[
    "accuracy",
    "height",
    "joint_states",
    "numeric_context",
    "poses",
    "tolerance_mm",
    "units",
    "visible_part_ids",
    "width",
];

pub(super) fn trim(tool: &str, reply: &mut Value) {
    // Indexing a mutable value adds missing keys, so look them up instead.
    if let Some(entities) = reply
        .pointer_mut("/verification/entities")
        .and_then(Value::as_array_mut)
    {
        // Face IDs, hashes and per-axis copies of the bounds. `inspect` has them.
        for entity in entities.iter_mut().filter_map(Value::as_object_mut) {
            for key in ["features", "feature_kinds", "dimensions"] {
                entity.remove(key);
            }
        }
    }
    if matches!(tool, "capture_views" | "compare_views") && reply["views"].is_array() {
        share_view_facts(reply);
    }
}

/// Every view of a set repeats the same poses and measurements, before and
/// after. State them once, and for `before` only what the edit changed.
fn share_view_facts(reply: &mut Value) {
    let after = lift(reply, "after");
    let mut before = lift(reply, "before");
    if let Some(views) = reply.get_mut("views").and_then(Value::as_array_mut) {
        for view in views {
            // Comparisons reuse the camera of the capture they compare to.
            if view["before"]["camera"].is_object() && view["after"]["camera"].is_object() {
                view["before"].as_object_mut().unwrap().remove("camera");
            }
        }
    }
    before.retain(|key, value| after.get(key) != Some(value));
    if let (Some(Value::Array(parts)), Some(Value::Array(now))) = (
        before.get_mut("numeric_context"),
        after.get("numeric_context"),
    ) {
        parts.retain(|part| !now.contains(part));
    }
    if let (Some(Value::Object(poses)), Some(Value::Object(now))) =
        (before.get_mut("poses"), after.get("poses"))
    {
        poses.retain(|id, pose| now.get(id) != Some(pose));
    }
    if !after.is_empty() {
        reply["all_views"] = json!(after);
    }
    if !before.is_empty() {
        reply["changed_from_before"] = json!(before);
    }
}

/// Take the facts that are equal in every view's `side` out of the views.
fn lift(reply: &mut Value, side: &str) -> Map<String, Value> {
    let mut shared = Map::new();
    let Some(views) = reply.get_mut("views").and_then(Value::as_array_mut) else {
        return shared;
    };
    if views.iter().any(|view| !view[side].is_object()) {
        return shared;
    }
    for key in SHARED {
        let Some(value) = views
            .first()
            .and_then(|view| view[side].get(*key))
            .cloned()
            .filter(|value| views.iter().all(|view| view[side].get(*key) == Some(value)))
        else {
            continue;
        };
        for view in views.iter_mut() {
            view[side].as_object_mut().unwrap().remove(*key);
        }
        shared.insert((*key).into(), value);
    }
    shared
}

#[cfg(test)]
mod tests {
    use super::*;

    fn side(revision: &str, volume: f64, camera: u32) -> Value {
        json!({"revision": revision, "pose_version": 0, "units": "mm", "width": 640,
            "camera": {"zoom": camera},
            "poses": {"arm": {"position": [0, 0, 1]}, "base": {"position": [0, 0, 0]}},
            "numeric_context": [
                {"instance_id": "arm", "volume": volume},
                {"instance_id": "base", "volume": 5.0},
            ]})
    }

    #[test]
    fn a_comparison_states_model_facts_once_and_what_changed() {
        let mut reply = json!({"capture_id": "c", "images": [{"label": "iso after"}], "views": [
            {"view": "iso", "before": side("r1", 1.0, 1), "after": side("r2", 2.0, 1)},
            {"view": "front", "before": side("r1", 1.0, 2), "after": side("r2", 2.0, 2)},
        ]});
        let images = reply["images"].clone();
        trim("compare_views", &mut reply);
        assert_eq!(reply["views"][1], json!({"view": "front",
            "before": {"revision": "r1", "pose_version": 0},
            "after": {"revision": "r2", "pose_version": 0, "camera": {"zoom": 2}}}));
        assert_eq!(reply["all_views"]["numeric_context"].as_array().unwrap().len(), 2);
        assert_eq!(
            reply["changed_from_before"],
            json!({"numeric_context": [{"instance_id": "arm", "volume": 1.0}]})
        );
        assert_eq!(reply["images"], images);
    }

    #[test]
    fn a_capture_keeps_facts_that_differ_between_views() {
        let mut reply = json!({"views": [
            {"view": "iso", "before": null, "after": side("r1", 1.0, 1)},
            {"view": "front", "before": null, "after": side("r1", 2.0, 2)},
        ]});
        trim("capture_views", &mut reply);
        assert_eq!(reply["views"][0]["after"]["numeric_context"][0]["volume"], 1.0);
        assert_eq!(reply["views"][0]["after"]["camera"]["zoom"], 1);
        assert_eq!(reply["all_views"]["units"], "mm");
        assert!(reply.get("changed_from_before").is_none());
        // A single picture has no views to share facts between.
        let mut single = side("r1", 1.0, 1);
        trim("capture_views", &mut single);
        assert_eq!(single, side("r1", 1.0, 1));
    }

    #[test]
    fn verification_keeps_measurements_without_face_lists() {
        let mut reply = json!({"state": "succeeded", "verification": {"entities": [
            {"instance_id": "arm", "volume": 2.0, "bounds": {"size": [1, 2, 3]},
             "features": {"feat:a/side": ["face:1"]}, "feature_kinds": {"feat:a/side": {}},
             "dimensions": [{"axis": "x", "value": 1}]}]}});
        trim("undo", &mut reply);
        assert_eq!(reply["verification"]["entities"][0],
            json!({"instance_id": "arm", "volume": 2.0, "bounds": {"size": [1, 2, 3]}}));
        let mut other = json!({"state": "queued"});
        trim("build", &mut other);
        assert_eq!(other, json!({"state": "queued"}));
        let mut list = json!(["not an object"]);
        trim("capture_views", &mut list);
        assert_eq!(list, json!(["not an object"]));
    }
}
