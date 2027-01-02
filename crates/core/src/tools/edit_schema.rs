//! Compact signatures for discovery. Only requested examples enter the prompt.
use super::*;

struct Entry {
    kind: &'static str,
    fields: &'static str,
    example: fn() -> Value,
}

macro_rules! entry {
    ($kind:literal, $fields:literal, {$($args:tt)*}) => {
        Entry {
            kind: $kind,
            fields: $fields,
            example: || json!({"kind": $kind, $($args)*}),
        }
    };
}

const EDITS: &[Entry] = &[
    entry!("set_parameter", "name, value:number|expression", {"name":"width","value":24}),
    entry!("add_parameter", "name, parameter:object", {"name":"width","parameter":{"value":24,"unit":"mm"}}),
    entry!("remove_parameter", "name", {"name":"width"}),
    entry!("add_feature", "part:ID, feature:object, index?:integer", {"part":"part:plate","feature":{"id":"feat:base","kind":"box","params":{"size":[24,20,4]}}}),
    entry!("update_feature", "part:ID, feature:ID, params:patch (null removes a key)", {"part":"part:plate","feature":"feat:base","params":{"size":[30,20,4]}}),
    entry!("remove_feature", "part:ID, feature:ID", {"part":"part:plate","feature":"feat:hole"}),
    entry!("suppress_feature", "part:ID, feature:ID, suppressed:boolean", {"part":"part:plate","feature":"feat:hole","suppressed":true}),
    entry!("reorder_feature", "part:ID, feature:ID, index:integer", {"part":"part:plate","feature":"feat:hole","index":1}),
    entry!("rename_part", "part:ID, name", {"part":"part:plate","name":"Base plate"}),
    entry!("set_material", "name, material:object|null", {"name":"steel","material":{"density_kg_m3":7850}}),
    entry!("set_part_material", "part:ID, material:name|null", {"part":"part:plate","material":"steel"}),
    entry!("set_description", "description:string", {"description":"Mounting plate"}),
    entry!("set_based_on", "path:string|null", {"path":"plate.step"}),
    entry!("set_reference", "part:ID, reference:object", {"part":"part:plate","reference":{"id":"ref:top","feature":"feat:base","role":"top","expected":"one"}}),
    entry!("add_occurrence", "occurrence:object", {"occurrence":{"id":"occ:plate","name":"Plate","part":"part:plate"}}),
    entry!("update_occurrence", "occurrence:full object (copy from get_native_document and preserve unchanged fields)", {"occurrence":{"id":"occ:plate","name":"Plate","part":"part:plate","position":[0,0,5]}}),
    entry!("remove_occurrence", "occurrence:ID", {"occurrence":"occ:plate"}),
    entry!("duplicate_occurrence", "occurrence:ID, id:new occurrence ID, name", {"occurrence":"occ:plate","id":"occ:copy","name":"Copy"}),
    entry!("add_part", "part:object, occurrence:object", {"part":{"id":"part:plate","name":"Plate","features":[{"id":"feat:base","kind":"box","params":{"size":[24,20,4]}}]},"occurrence":{"id":"occ:plate","name":"Plate","part":"part:plate"}}),
    entry!("remove_part", "part:ID", {"part":"part:plate"}),
    entry!("duplicate_part", "part:ID, id:new part ID, name, occurrence:new occurrence ID, occurrence_name", {"part":"part:plate","id":"part:copy","name":"Copy","occurrence":"occ:copy","occurrence_name":"Copy"}),
    entry!("set_annotations", "annotations:array (replace all, [] clears)", {"annotations":[]}),
    entry!("set_mates", "mates:array (replace all, [] clears)", {"mates":[]}),
    entry!("set_joints", "joints:array (replace all, [] clears)", {"joints":[]}),
    entry!("set_constraints", "constraints:array (replace all, [] clears)", {"constraints":[]}),
    entry!("set_mounts", "mounts:array (replace all, [] clears)", {"mounts":[]}),
    entry!("batch", "edits:array of edit objects (atomic)", {"edits":[{"kind":"set_parameter","name":"width","value":24},{"kind":"rename_part","part":"part:plate","name":"Base plate"}]}),
    entry!("detach_generator", "part:ID, feature:ID", {"part":"part:plate","feature":"feat:gen"}),
    entry!("set_generator", "name, generator:object (use an existing managed source digest and path)", {"name":"plate","generator":{"api":crate::native::generator::GENERATOR_API_VERSION,"source":{"kind":"project","digest":"a".repeat(64),"path":format!(".cadpad/generators/{}.js","a".repeat(64))},"outputs":["main"]}}),
    entry!("remove_generator", "name", {"name":"plate"}),
    entry!("set_part_parameter", "part:ID, parameter:name, value:override|null", {"part":"part:plate","parameter":"width","value":30}),
    entry!("make_independent", "occurrence:ID, new_part:ID, new_name", {"occurrence":"occ:copy","new_part":"part:independent","new_name":"Independent"}),
];

pub(super) fn describe(all: bool, names: &[String]) -> Result<Value> {
    let mut result = serde_json::Map::new();
    if all {
        for entry in EDITS {
            result.insert(entry.kind.into(), json!({"fields":entry.fields}));
        }
    }
    for name in names {
        let Some(entry) = EDITS.iter().find(|entry| entry.kind == name) else {
            return Err(Error::domain(
                "INVALID_REQUEST",
                format!(
                    "Unknown edit `{name}`. Use native_schema(section=\"edits\") for valid kinds."
                ),
            ));
        };
        result.insert(
            name.clone(),
            json!({"fields":entry.fields,"example":(entry.example)()}),
        );
    }
    Ok(Value::Object(result))
}
