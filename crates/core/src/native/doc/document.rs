use super::*;
use super::helpers::*;
use super::plan::resolve_feature_params;
use super::super::expr::{self, Dim, ExprValue, Typed};
use super::super::registry;
use crate::{Error, Result};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

fn scalar_expression(value: &Value) -> bool {
    match value {
        Value::Number(number) => number.as_f64().is_some_and(f64::is_finite),
        Value::String(text) => !text.is_empty() && text.len() <= 1024,
        _ => false,
    }
}

/// Structural check of one stored parameter value against its registry type.
/// Value ranges and expression evaluation are checked when the plan resolves;
/// malformed JSON shapes fail document validation with `INVALID_DOCUMENT`.
fn param_shape_matches(param: &registry::ParamSpec, value: &Value) -> bool {
    use registry::ParamType;
    match param.ty {
        ParamType::Length
        | ParamType::Angle
        | ParamType::Scalar
        | ParamType::Count => scalar_expression(value),
        ParamType::Lengths => value.as_array().is_some_and(|items| {
            (2..=3).contains(&items.len()) && items.iter().all(scalar_expression)
        }),
        ParamType::Lengths3 | ParamType::Angles3 | ParamType::UnitVector => {
            value.as_array().is_some_and(|items| {
                items.len() == 3 && items.iter().all(scalar_expression)
            })
        }
        ParamType::Bool => value.is_boolean(),
        ParamType::Axis | ParamType::Anchor => value.is_string(),
        ParamType::EdgeSelector => {
            value.is_string()
                || (param.name == "edges"
                    && value.as_array().is_some_and(|items| {
                        !items.is_empty() && items.len() <= 64 && items.iter().all(Value::is_object)
                    }))
        }
        ParamType::Text => value
            .as_str()
            .is_some_and(|text| !text.is_empty() && text.len() <= 1024),
        ParamType::Profile => value.is_object(),
        ParamType::Path => value.is_object() || value.is_array(),
        ParamType::Sections => value.as_array().is_some_and(|sections| {
            sections.len() >= 2 && sections.len() <= 32 && sections.iter().all(Value::is_object)
        }),
    }
}

impl Document {
    pub fn blank(name: &str) -> Self {
        Self {
            schema: SCHEMA.into(),
            version: VERSION,
            name: name.into(),
            description: String::new(),
            based_on: None,
            units: "mm".into(),
            parameters: BTreeMap::new(),
            materials: BTreeMap::new(),
            assets: BTreeMap::new(),
            frames: BTreeMap::new(),
            generators: BTreeMap::new(),
            measurements: BTreeMap::new(),
            parts: Vec::new(),
            occurrences: Vec::new(),
            outputs: Vec::new(),
            annotations: Vec::new(),
            mates: Vec::new(),
            joints: Vec::new(),
            constraints: Vec::new(),
            mounts: Vec::new(),
        }
    }

    pub fn parse(bytes: &[u8]) -> Result<Self> {
        if bytes.len() > MAX_DOCUMENT_BYTES {
            return Err(invalid(
                "INVALID_DOCUMENT",
                format!("Native document exceeds {MAX_DOCUMENT_BYTES} bytes"),
            ));
        }
        if looks_like_python(bytes) {
            return Err(Error::domain(
                "LEGACY_PYTHON_MODEL",
                "This file is a Python CadQuery model. Open it as a legacy project; Cadpad will not replace it with an empty native document.",
            ));
        }
        let value: Value = serde_json::from_slice(bytes).map_err(|error| {
            invalid(
                "INVALID_DOCUMENT",
                format!("Native document is not valid JSON: {error}"),
            )
        })?;
        Self::from_value(value)
    }

    /// Upgrade legacy document envelopes before typed deserialization. Version 0
    /// is an early scratch format with the same typed body but no schema marker;
    /// current versions pass through unchanged. Unknown future versions fail closed.
    pub fn upgrade(mut value: Value) -> Result<Value> {
        let Some(object) = value.as_object_mut() else {
            return Err(invalid(
                "INVALID_DOCUMENT",
                "Native document must be a JSON object",
            ));
        };
        let version = object.get("version").and_then(Value::as_u64).unwrap_or(0);
        match version {
            0 => {
                if let Some(schema) = object.get("schema").and_then(Value::as_str)
                    && schema != SCHEMA
                {
                    return Err(invalid(
                        "UNSUPPORTED_DOCUMENT_VERSION",
                        format!("Unsupported native schema `{schema}`"),
                    )
                    .with_details(json!({"schema":schema,"supported":SCHEMA})));
                }
                object.insert("schema".into(), json!(SCHEMA));
                object.insert("version".into(), json!(VERSION));
                object.entry("units").or_insert_with(|| json!("mm"));
            }
            1 => {
                let schema = object
                    .get("schema")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if schema != SCHEMA {
                    return Err(invalid(
                        "UNSUPPORTED_DOCUMENT_VERSION",
                        format!("Document version 1 requires schema `{SCHEMA}`"),
                    )
                    .with_details(json!({"schema":schema,"supported":SCHEMA})));
                }
            }
            other => {
                return Err(invalid(
                    "UNSUPPORTED_DOCUMENT_VERSION",
                    format!(
                        "Native document version {other} is newer than this app supports ({VERSION})"
                    ),
                )
                .with_details(json!({"version":other,"supported":VERSION})));
            }
        }
        Ok(value)
    }

    pub fn from_value(value: Value) -> Result<Self> {
        let value = Self::upgrade(value)?;
        super::super::generator::validate_generators_value(&value)?;
        let document: Self = serde_json::from_value(value).map_err(|error| {
            invalid(
                "INVALID_DOCUMENT",
                format!("Native document does not match the schema: {error}"),
            )
        })?;
        document.validate()?;
        Ok(document)
    }

    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        let mut bytes = serde_json::to_vec_pretty(self)?;
        bytes.push(b'\n');
        Ok(bytes)
    }

    pub fn digest(&self) -> Result<String> {
        let canonical = serde_json::to_vec(self)?;
        Ok(format!("{:x}", Sha256::digest(canonical)))
    }

    pub fn validate(&self) -> Result<()> {
        if self.name.trim().is_empty() || self.name.chars().count() > 128 {
            return Err(invalid(
                "INVALID_DOCUMENT",
                "Document name must be 1 to 128 characters",
            ));
        }
        if self.units != "mm" {
            return Err(invalid(
                "UNSUPPORTED_DOCUMENT_VERSION",
                "Native documents use millimetres",
            ));
        }
        // The file may since have been deleted, so only its path is checked.
        if let Some(path) = &self.based_on {
            // Imported originals can live in the project's assets folder.
            let checked = match path.split_once('/') {
                Some((folder, rest)) if folder.eq_ignore_ascii_case("assets") => rest,
                _ => path.as_str(),
            };
            crate::portable::relative(checked)?;
            let lower = path.to_ascii_lowercase();
            if ![".stl", ".step", ".stp"]
                .iter()
                .any(|extension| lower.ends_with(extension))
            {
                return Err(invalid(
                    "INVALID_DOCUMENT",
                    "based_on must name an STL or STEP file",
                ));
            }
        }
        super::super::generator::validate_document(self)?;
        self.validate_measurements()?;
        if self.parts.len() > MAX_PARTS {
            return Err(invalid(
                "INVALID_DOCUMENT",
                format!("A document may contain at most {MAX_PARTS} parts"),
            ));
        }
        if self.occurrences.len() > MAX_OCCURRENCES {
            return Err(invalid(
                "INVALID_DOCUMENT",
                format!("A document may contain at most {MAX_OCCURRENCES} occurrences"),
            ));
        }
        let mut ids = BTreeSet::new();
        for (name, parameter) in &self.parameters {
            if !valid_id(name) {
                return Err(invalid(
                    "INVALID_DOCUMENT",
                    format!("Invalid parameter name `{name}`"),
                ));
            }
            if parameter.value.is_some() && parameter.expression.is_some() {
                return Err(invalid(
                    "INVALID_PARAMETER",
                    format!("Parameter `{name}` has both value and expression"),
                ));
            }
            if parameter.minimum.is_some_and(|v| !v.is_finite())
                || parameter.maximum.is_some_and(|v| !v.is_finite())
            {
                return Err(invalid(
                    "INVALID_PARAMETER",
                    format!("Parameter `{name}` has a non-finite limit"),
                ));
            }
            if let (Some(min), Some(max)) = (parameter.minimum, parameter.maximum)
                && min > max
            {
                return Err(invalid(
                    "INVALID_PARAMETER",
                    format!("Parameter `{name}` minimum exceeds maximum"),
                ));
            }
        }
        // Parameter expressions are bounded and unit-checked at validation;
        // malformed documents fail on open instead of waiting for a build.
        self.resolve_parameters()?;
        for (name, material) in &self.materials {
            if !material.density_kg_m3.is_finite() || material.density_kg_m3 <= 0.0 {
                return Err(invalid(
                    "INVALID_PARAMETER",
                    format!("Material `{name}` needs a positive finite density"),
                ));
            }
        }
        for (id, frame) in &self.frames {
            if !valid_id(id) {
                return Err(invalid(
                    "INVALID_DOCUMENT",
                    format!("Invalid frame ID `{id}`"),
                ));
            }
            if !matches!(frame.kind.as_str(), "frame" | "plane" | "axis" | "point") {
                return Err(invalid(
                    "INVALID_DOCUMENT",
                    format!("Frame `{id}` kind must be frame, plane, axis or point"),
                ));
            }
            if !frame.origin.is_empty() && frame.origin.len() != 3 {
                return Err(invalid(
                    "INVALID_DOCUMENT",
                    format!("Frame `{id}` origin needs three values"),
                ));
            }
            if !frame.rotation.is_empty() && frame.rotation.len() != 3 {
                return Err(invalid(
                    "INVALID_DOCUMENT",
                    format!("Frame `{id}` rotation needs three values"),
                ));
            }
            if !frame.direction.is_empty() && frame.direction.len() != 3 {
                return Err(invalid(
                    "INVALID_DOCUMENT",
                    format!("Frame `{id}` direction needs three values"),
                ));
            }
            if matches!(frame.kind.as_str(), "plane" | "axis") {
                let direction = if frame.direction.is_empty() {
                    vec![json!(0.0), json!(0.0), json!(1.0)]
                } else {
                    frame.direction.clone()
                };
                let components = direction
                    .iter()
                    .filter_map(Value::as_f64)
                    .collect::<Vec<_>>();
                if components.len() == 3 && components.iter().all(|value| *value == 0.0) {
                    return Err(invalid(
                        "INVALID_DOCUMENT",
                        format!("Frame `{id}` has a degenerate {} direction", frame.kind),
                    ));
                }
            }
            if let Some(target) = &frame.project_onto {
                if target == id {
                    return Err(invalid(
                        "INVALID_DOCUMENT",
                        format!("Frame `{id}` cannot project onto itself"),
                    ));
                }
                let Some(plane) = self.frames.get(target) else {
                    return Err(invalid(
                        "UNKNOWN_REFERENCE",
                        format!("Frame `{id}` project_onto `{target}` is missing"),
                    ));
                };
                if plane.kind != "plane" {
                    return Err(invalid(
                        "INVALID_DOCUMENT",
                        format!("Frame `{id}` project_onto `{target}` must be a plane"),
                    ));
                }
                if plane.project_onto.is_some() {
                    return Err(invalid(
                        "INVALID_DOCUMENT",
                        format!("Frame `{id}` cannot project onto a projected frame `{target}`"),
                    ));
                }
            }
        }
        for (name, asset) in &self.assets {
            if !valid_id(name) {
                return Err(invalid(
                    "INVALID_DOCUMENT",
                    format!("Invalid asset key `{name}`"),
                ));
            }
            crate::portable::relative(&asset.path)?;
            if let Some(sha256) = &asset.sha256
                && !crate::portable::valid_hash(sha256)
            {
                return Err(invalid(
                    "INVALID_DOCUMENT",
                    format!("Asset `{name}` has an invalid digest"),
                ));
            }
            if let Some(kind) = &asset.kind
                && !matches!(kind.as_str(), "step" | "stl")
            {
                return Err(invalid(
                    "UNSUPPORTED_OPERATION",
                    format!("Asset `{name}` has unsupported kind `{kind}`"),
                ));
            }
        }
        for part in &self.parts {
            if !valid_id(&part.id) || !ids.insert(part.id.clone()) {
                return Err(invalid(
                    "DUPLICATE_ID",
                    format!("Part ID `{}` is invalid or duplicated", part.id),
                ));
            }
            if part.name.trim().is_empty() || part.name.chars().count() > 128 {
                return Err(invalid(
                    "INVALID_DOCUMENT",
                    format!("Part `{}` needs a display name", part.id),
                ));
            }
            if let Some(material) = &part.material
                && !self.materials.contains_key(material)
            {
                return Err(invalid(
                    "UNKNOWN_REFERENCE",
                    format!("Part `{}` uses unknown material `{material}`", part.id),
                ));
            }
            if let Some(color) = part.color
                && color.iter().any(|v| !v.is_finite() || *v < 0.0 || *v > 1.0)
            {
                return Err(invalid(
                    "INVALID_DOCUMENT",
                    format!("Part `{}` color must be three values in 0..=1", part.id),
                ));
            }
            if let Some(link) = &part.link {
                crate::portable::relative(&link.path)?;
                if link
                    .digest
                    .as_ref()
                    .is_some_and(|digest| !crate::portable::valid_hash(digest))
                {
                    return Err(invalid(
                        "INVALID_DOCUMENT",
                        format!("Linked part `{}` digest must be 64 lowercase hex", part.id),
                    ));
                }
                if link
                    .revision
                    .as_ref()
                    .is_some_and(|revision| revision.is_empty() || revision.len() > 128)
                {
                    return Err(invalid(
                        "INVALID_DOCUMENT",
                        format!("Linked part `{}` revision must be 1 to 128 characters", part.id),
                    ));
                }
                if !super::super::project::is_native_path(&link.path)
                    || link.part.as_ref().is_some_and(|id| !valid_id(id))
                    || !part.features.is_empty()
                    || !part.references.is_empty()
                    || !part.parameter_overrides.is_empty()
                {
                    return Err(invalid(
                        "INVALID_DOCUMENT",
                        format!(
                            "Linked part `{}` requires a .cadpad path and optional valid part ID; edit features and references in the source file",
                            part.id
                        ),
                    ));
                }
            }
            for (name, value) in &part.parameter_overrides {
                if !self.parameters.contains_key(name) {
                    return Err(invalid(
                        "UNKNOWN_REFERENCE",
                        format!(
                            "Part `{}` overrides unknown parameter `{name}`",
                            part.id
                        ),
                    ));
                }
                let valid = match value {
                    Value::Number(number) => number.as_f64().is_some_and(f64::is_finite),
                    Value::String(text) => !text.is_empty() && text.len() <= 1024,
                    _ => false,
                };
                if !valid {
                    return Err(invalid(
                        "INVALID_PARAMETER",
                        format!(
                            "Part `{}` override `{name}` must be a finite number or bounded expression",
                            part.id
                        ),
                    ));
                }
            }
            if part.features.len() > MAX_FEATURES {
                return Err(invalid(
                    "INVALID_DOCUMENT",
                    format!("Part `{}` has too many features", part.id),
                ));
            }
            let mut feature_ids = BTreeSet::new();
            let mut generator_features: BTreeMap<String, String> = BTreeMap::new();
            for feature in &part.features {
                if !valid_id(&feature.id) || !feature_ids.insert(feature.id.clone()) {
                    return Err(invalid(
                        "DUPLICATE_ID",
                        format!("Feature ID `{}` is invalid or duplicated", feature.id),
                    ));
                }
                if feature.kind == "generator" {
                    // Generator feature params and references are checked by the
                    // generator validator; generated children are expanded at compile.
                    if let Some(generator_id) = feature.params.get("generator").and_then(Value::as_str) {
                        generator_features.insert(feature.id.clone(), generator_id.to_owned());
                    }
                    continue;
                }
                let spec = registry::check_operation(&feature.kind, feature.operation.as_deref())?;
                if feature.kind == "step_import" {
                    let asset = feature
                        .params
                        .get("asset")
                        .and_then(Value::as_str)
                        .ok_or_else(|| {
                            invalid(
                                "MISSING_PARAMETER",
                                format!("Feature `{}` needs an asset key", feature.id),
                            )
                        })?;
                    crate::portable::relative(asset)?;
                    let declaration = self.assets.get(asset).ok_or_else(|| {
                        invalid(
                            "UNKNOWN_REFERENCE",
                            format!(
                                "Feature `{}` imports undeclared asset `{asset}`",
                                feature.id
                            ),
                        )
                    })?;
                    if declaration.kind.as_deref() == Some("stl") {
                        return Err(invalid(
                            "UNSUPPORTED_OPERATION",
                            format!("Asset `{asset}` is a mesh, not a STEP solid"),
                        ));
                    }
                }
                for (key, value) in &feature.params {
                    let Some(param) = registry::param(spec, key) else {
                        return Err(invalid(
                            "UNKNOWN_PARAMETER",
                            format!(
                                "Feature `{}` ({}) has unknown parameter `{key}`",
                                feature.id, feature.kind
                            ),
                        ));
                    };
                    if !param_shape_matches(param, value) {
                        return Err(invalid(
                            "INVALID_DOCUMENT",
                            format!(
                                "Feature `{}` ({}) parameter `{key}` has the wrong shape",
                                feature.id, feature.kind
                            ),
                        )
                        .with_details(json!({
                            "feature": feature.id,
                            "kind": feature.kind,
                            "parameter": key
                        })));
                    }
                    if param.ty == registry::ParamType::EdgeSelector
                        && let Err(message) =
                            registry::validate_edge_selector(value, param.name == "edges")
                    {
                        return Err(invalid(
                            "INVALID_PARAMETER",
                            format!(
                                "Feature `{}` ({}) parameter `{key}`: {message}",
                                feature.id, feature.kind
                            ),
                        )
                        .with_details(json!({
                            "feature": feature.id,
                            "kind": feature.kind,
                            "parameter": key
                        })));
                    }
                }
            }
            let mut reference_ids = BTreeSet::new();
            for reference in &part.references {
                if !valid_id(&reference.id) || !reference_ids.insert(reference.id.clone()) {
                    return Err(invalid(
                        "DUPLICATE_ID",
                        format!("Reference ID `{}` is invalid or duplicated", reference.id),
                    ));
                }
                if let Some(generator_id) = generator_features.get(&reference.feature) {
                    let generator = self.generators.get(generator_id).expect("validated generator");
                    if !generator.outputs.contains(&reference.role) {
                        return Err(invalid(
                            "UNKNOWN_REFERENCE",
                            format!(
                                "Reference `{}` output `{}` is not declared by generator feature `{}`",
                                reference.id, reference.role, reference.feature
                            ),
                        )
                        .with_details(json!({"outputs":generator.outputs})));
                    }
                    if let Some(slot) = reference.slot
                        && slot != ReferenceSlot::Output
                    {
                        return Err(invalid(
                            "INVALID_REFERENCE_SLOT",
                            format!(
                                "Reference `{}` names generator output `{}` but declares slot `{}`",
                                reference.id,
                                reference.role,
                                slot.as_str()
                            ),
                        )
                        .with_details(json!({"reference":reference.id,"slot":slot.as_str()})));
                    }
                    continue;
                }
                if let Some(slot) = reference.slot {
                    let implied = ReferenceSlot::of_role(&reference.role);
                    if slot != implied {
                        return Err(invalid(
                            "INVALID_REFERENCE_SLOT",
                            format!(
                                "Reference `{}` role `{}` is a {} reference, not {}",
                                reference.id,
                                reference.role,
                                implied.as_str(),
                                slot.as_str()
                            ),
                        )
                        .with_details(json!({
                            "reference":reference.id,
                            "slot":slot.as_str(),
                            "implied":implied.as_str()
                        })));
                    }
                }
                if feature_ids.contains(&reference.feature) {
                    let feature = part
                        .features
                        .iter()
                        .find(|feature| feature.id == reference.feature)
                        .unwrap();
                    let spec = registry::check_operation(&feature.kind, feature.operation.as_deref())?;
                    if !spec.roles.contains(&reference.role.as_str()) {
                        return Err(invalid(
                            "UNKNOWN_REFERENCE",
                            format!(
                                "Reference `{}` role `{}` is not published by feature `{}`",
                                reference.id, reference.role, reference.feature
                            ),
                        )
                        .with_details(json!({"roles":spec.roles})));
                    }
                    continue;
                }
                // A generated child ID is `<generator-feature-id>:<emitted-key>`.
                // Role and existence are verified after expansion so removing an
                // emitted feature fails visibly instead of rebinding a neighbour.
                if generator_features
                    .keys()
                    .any(|owner| reference.feature.starts_with(&format!("{owner}:")))
                {
                    continue;
                }
                return Err(invalid(
                    "UNKNOWN_REFERENCE",
                    format!(
                        "Reference `{}` points at missing feature `{}`",
                        reference.id, reference.feature
                    ),
                ));
            }
        }
        let mut occurrence_names = BTreeSet::new();
        for occurrence in &self.occurrences {
            if !valid_id(&occurrence.id) || !ids.insert(occurrence.id.clone()) {
                return Err(invalid(
                    "DUPLICATE_ID",
                    format!("Occurrence ID `{}` is invalid or duplicated", occurrence.id),
                ));
            }
            if occurrence.name.trim().is_empty()
                || !occurrence_names.insert(occurrence.name.clone())
            {
                return Err(invalid(
                    "DUPLICATE_NAME",
                    format!(
                        "Occurrence name `{}` is missing or duplicated",
                        occurrence.name
                    ),
                ));
            }
            if !occurrence.placements.is_empty()
                && !self.parts.iter().any(|p| {
                    p.id == occurrence.part && p.link.as_ref().is_some_and(|l| l.part.is_none())
                })
            {
                return Err(invalid(
                    "INVALID_DOCUMENT",
                    "Placement overrides require a whole-file link",
                ));
            }
            if !self.parts.iter().any(|part| part.id == occurrence.part) {
                return Err(invalid(
                    "UNKNOWN_REFERENCE",
                    format!(
                        "Occurrence `{}` points at missing part `{}`",
                        occurrence.id, occurrence.part
                    ),
                ));
            }
            if let Some(parent) = &occurrence.parent {
                if parent == &occurrence.id {
                    return Err(invalid(
                        "INVALID_DOCUMENT",
                        format!("Occurrence `{}` cannot parent itself", occurrence.id),
                    ));
                }
                let Some(parent_occurrence) =
                    self.occurrences.iter().find(|item| &item.id == parent)
                else {
                    return Err(invalid(
                        "UNKNOWN_REFERENCE",
                        format!(
                            "Occurrence `{}` parents to missing occurrence `{parent}`",
                            occurrence.id
                        ),
                    ));
                };
                if parent_occurrence.pattern.is_some() {
                    return Err(invalid(
                        "INVALID_DOCUMENT",
                        format!(
                            "Occurrence `{}` cannot parent to patterned occurrence `{parent}`",
                            occurrence.id
                        ),
                    ));
                }
            }
            if let Some(frame) = &occurrence.frame
                && !self.frames.contains_key(frame)
            {
                return Err(invalid(
                    "UNKNOWN_REFERENCE",
                    format!(
                        "Occurrence `{}` points at missing frame `{frame}`",
                        occurrence.id
                    ),
                ));
            }
            if !occurrence.position.is_empty() && occurrence.position.len() != 3 {
                return Err(invalid(
                    "INVALID_DOCUMENT",
                    format!("Occurrence `{}` position needs three values", occurrence.id),
                ));
            }
            if !occurrence.rotation.is_empty() && occurrence.rotation.len() != 3 {
                return Err(invalid(
                    "INVALID_DOCUMENT",
                    format!("Occurrence `{}` rotation needs three values", occurrence.id),
                ));
            }
            if let Some(pattern) = &occurrence.pattern {
                let (count, extra) = match pattern {
                    OccurrencePattern::Linear { count, step } => (count, step.len()),
                    OccurrencePattern::Circular { count, .. } => (count, 3),
                };
                let _ = extra;
                // A pattern count is either a literal integer or an expression
                // (for example `"blade_count"` / `"360 / blade_count"`-style
                // parameter references). Expressions are resolved and range-
                // checked at compile time against MAX_OCCURRENCES; parse only
                // rejects values that can never be a bounded scalar expression.
                let count_valid = match count {
                    Value::Number(number) => number
                        .as_u64()
                        .is_some_and(|value| value > 0 && value <= MAX_OCCURRENCES as u64),
                    Value::String(text) => {
                        let trimmed = text.trim();
                        if trimmed.is_empty() || trimmed.len() > 1024 {
                            false
                        } else if let Ok(literal) = trimmed.parse::<u64>() {
                            literal > 0 && literal <= MAX_OCCURRENCES as u64
                        } else {
                            true
                        }
                    }
                    _ => false,
                };
                if !count_valid {
                    return Err(invalid(
                        "INVALID_DOCUMENT",
                        format!(
                            "Occurrence `{}` pattern count is out of range",
                            occurrence.id
                        ),
                    ));
                }
                if let OccurrencePattern::Linear { step, .. } = pattern
                    && !step.is_empty()
                    && step.len() != 3
                {
                    return Err(invalid(
                        "INVALID_DOCUMENT",
                        format!(
                            "Occurrence `{}` pattern step needs three values",
                            occurrence.id
                        ),
                    ));
                }
            }
            if let Some(mirror) = &occurrence.mirror
                && !matches!(mirror.plane.as_str(), "x" | "y" | "z")
            {
                return Err(invalid(
                    "INVALID_DOCUMENT",
                    format!(
                        "Occurrence `{}` mirror plane must be x, y or z",
                        occurrence.id
                    ),
                ));
            }
            if let Some(fastener) = &occurrence.fastener {
                if fastener.kind.trim().is_empty() || fastener.size.trim().is_empty() {
                    return Err(invalid(
                        "INVALID_DOCUMENT",
                        format!(
                            "Occurrence `{}` fastener needs a kind and size",
                            occurrence.id
                        ),
                    ));
                }
                if fastener
                    .length
                    .is_some_and(|length| !length.is_finite() || length <= 0.0)
                {
                    return Err(invalid(
                        "INVALID_DOCUMENT",
                        format!(
                            "Occurrence `{}` fastener length must be a positive finite millimetre value",
                            occurrence.id
                        ),
                    ));
                }
            }
        }
        if self.occurrences.is_empty() && !self.parts.is_empty() {
            return Err(invalid(
                "INVALID_DOCUMENT",
                "A document with parts needs at least one occurrence",
            ));
        }
        let mut output_ids = BTreeSet::new();
        for output in &self.outputs {
            if !valid_id(&output.id) || !output_ids.insert(output.id.clone()) {
                return Err(invalid(
                    "DUPLICATE_ID",
                    format!("Output ID `{}` is invalid or duplicated", output.id),
                ));
            }
            for id in &output.occurrences {
                if !self
                    .occurrences
                    .iter()
                    .any(|occurrence| &occurrence.id == id)
                {
                    return Err(invalid(
                        "UNKNOWN_REFERENCE",
                        format!("Output `{}` lists missing occurrence `{id}`", output.id),
                    ));
                }
            }
            for format in &output.formats {
                if !matches!(format.as_str(), "step" | "stl") {
                    return Err(invalid(
                        "UNSUPPORTED_OPERATION",
                        format!(
                            "Output `{}` requests unsupported format `{format}`",
                            output.id
                        ),
                    ));
                }
            }
        }
        for part in &self.parts {
            for feature in &part.features {
                ensure_finite(&Value::Object(feature.params.clone().into_iter().collect()))?;
            }
        }
        for occurrence in &self.occurrences {
            ensure_finite(&Value::Array(occurrence.position.clone()))?;
            ensure_finite(&Value::Array(occurrence.rotation.clone()))?;
        }
        for occurrence in &self.occurrences {
            let mut seen = BTreeSet::new();
            let mut current = occurrence.parent.as_deref();
            while let Some(parent) = current {
                if !seen.insert(parent) || parent == occurrence.id {
                    return Err(invalid(
                        "INVALID_DOCUMENT",
                        format!("Occurrence `{}` has a cyclic parent chain", occurrence.id),
                    ));
                }
                current = self
                    .occurrences
                    .iter()
                    .find(|item| item.id == parent)
                    .and_then(|item| item.parent.as_deref());
            }
        }
        let mut annotation_ids = BTreeSet::new();
        for annotation in &self.annotations {
            if !valid_id(&annotation.id) || !annotation_ids.insert(annotation.id.clone()) {
                return Err(invalid(
                    "DUPLICATE_ID",
                    format!("Annotation ID `{}` is invalid or duplicated", annotation.id),
                ));
            }
            if let Some(part) = &annotation.part
                && !self.parts.iter().any(|item| &item.id == part)
            {
                return Err(invalid(
                    "UNKNOWN_REFERENCE",
                    format!(
                        "Annotation `{}` points at missing part `{part}`",
                        annotation.id
                    ),
                ));
            }
            if let Some(parameter) = &annotation.parameter
                && !self.parameters.contains_key(parameter)
            {
                return Err(invalid(
                    "UNKNOWN_REFERENCE",
                    format!(
                        "Annotation `{}` points at missing parameter `{parameter}`",
                        annotation.id
                    ),
                ));
            }
            if let Some(value) = &annotation.value {
                ensure_finite(value)?;
            }
        }
        let mut mate_ids = BTreeSet::new();
        let occurrence_ids = self
            .occurrences
            .iter()
            .map(|item| item.id.as_str())
            .collect::<BTreeSet<_>>();
        for mate in &self.mates {
            if !valid_id(&mate.id) || !mate_ids.insert(mate.id.clone()) {
                return Err(invalid(
                    "DUPLICATE_ID",
                    format!("Mate ID `{}` is invalid or duplicated", mate.id),
                ));
            }
            if !matches!(
                mate.kind.as_str(),
                "coincident" | "concentric" | "tangent" | "centered" | "flush"
            ) {
                return Err(invalid(
                    "INVALID_DOCUMENT",
                    format!(
                        "Mate `{}` kind must be coincident, concentric, tangent, centered or flush",
                        mate.id
                    ),
                ));
            }
            if mate.moving == mate.fixed {
                return Err(invalid(
                    "INVALID_DOCUMENT",
                    format!("Mate `{}` cannot mate an occurrence to itself", mate.id),
                ));
            }
            for (label, occurrence) in [("moving", &mate.moving), ("fixed", &mate.fixed)] {
                if !occurrence_ids.contains(occurrence.as_str()) {
                    return Err(invalid(
                        "UNKNOWN_REFERENCE",
                        format!(
                            "Mate `{}` {label} occurrence `{occurrence}` is missing",
                            mate.id
                        ),
                    ));
                }
            }
            if mate.offset_mm.is_some_and(|offset| !offset.is_finite()) {
                return Err(invalid(
                    "INVALID_DOCUMENT",
                    format!("Mate `{}` offset must be finite millimetres", mate.id),
                ));
            }
            if mate
                .axis
                .is_some_and(|axis| !axis.iter().all(|v| v.is_finite()) || axis == [0.0, 0.0, 0.0])
            {
                return Err(invalid(
                    "INVALID_DOCUMENT",
                    format!("Mate `{}` axis must be finite and non-zero", mate.id),
                ));
            }
            if mate.angle_deg.is_some_and(|angle| !angle.is_finite()) {
                return Err(invalid(
                    "INVALID_DOCUMENT",
                    format!("Mate `{}` angle must be finite degrees", mate.id),
                ));
            }
        }
        let mut joint_ids = BTreeSet::new();
        for joint in &self.joints {
            if !valid_id(&joint.id) || !joint_ids.insert(joint.id.clone()) {
                return Err(invalid(
                    "DUPLICATE_ID",
                    format!("Joint ID `{}` is invalid or duplicated", joint.id),
                ));
            }
            if !matches!(
                joint.kind.as_str(),
                "fixed" | "prismatic" | "revolute" | "path"
            ) {
                return Err(invalid(
                    "INVALID_DOCUMENT",
                    format!(
                        "Joint `{}` kind must be fixed, prismatic, revolute or path",
                        joint.id
                    ),
                ));
            }
            if !occurrence_ids.contains(joint.child.as_str()) {
                return Err(invalid(
                    "UNKNOWN_REFERENCE",
                    format!(
                        "Joint `{}` child occurrence `{}` is missing",
                        joint.id, joint.child
                    ),
                ));
            }
            if let Some(parent) = &joint.parent {
                if parent == &joint.child {
                    return Err(invalid(
                        "INVALID_DOCUMENT",
                        format!("Joint `{}` cannot join an occurrence to itself", joint.id),
                    ));
                }
                if !occurrence_ids.contains(parent.as_str()) {
                    return Err(invalid(
                        "UNKNOWN_REFERENCE",
                        format!(
                            "Joint `{}` parent occurrence `{parent}` is missing",
                            joint.id
                        ),
                    ));
                }
            }
            for frame_ref in [&joint.parent_frame, &joint.child_frame]
                .into_iter()
                .flatten()
            {
                if !self.frames.contains_key(frame_ref) {
                    return Err(invalid(
                        "UNKNOWN_REFERENCE",
                        format!(
                            "Joint `{}` references unknown frame `{frame_ref}`",
                            joint.id
                        ),
                    ));
                }
            }
            if joint
                .axis
                .is_some_and(|axis| !axis.iter().all(|v| v.is_finite()) || axis == [0.0, 0.0, 0.0])
            {
                return Err(invalid(
                    "INVALID_DOCUMENT",
                    format!("Joint `{}` axis must be finite and non-zero", joint.id),
                ));
            }
            if matches!(joint.kind.as_str(), "prismatic" | "revolute") && joint.axis.is_none() {
                return Err(invalid(
                    "INVALID_DOCUMENT",
                    format!(
                        "Joint `{}` of kind `{}` requires an axis",
                        joint.id, joint.kind
                    ),
                ));
            }
            if joint.initial.is_some_and(|v| !v.is_finite()) {
                return Err(invalid(
                    "INVALID_DOCUMENT",
                    format!("Joint `{}` initial value must be finite", joint.id),
                ));
            }
            if let Some([min, max]) = joint.limits {
                if !min.is_finite() || !max.is_finite() || min > max {
                    return Err(invalid(
                        "INVALID_DOCUMENT",
                        format!("Joint `{}` limits must be finite with min <= max", joint.id),
                    ));
                }
            }
        }
        let mut constraint_ids = BTreeSet::new();
        for constraint in &self.constraints {
            if !valid_id(&constraint.id) || !constraint_ids.insert(constraint.id.clone()) {
                return Err(invalid(
                    "DUPLICATE_ID",
                    format!("Constraint ID `{}` is invalid or duplicated", constraint.id),
                ));
            }
            if !matches!(
                constraint.kind.as_str(),
                "gear" | "coincident" | "distance" | "angle" | "parallel" | "perpendicular"
            ) {
                return Err(invalid(
                    "INVALID_DOCUMENT",
                    format!(
                        "Constraint `{}` kind `{}` is unsupported",
                        constraint.id, constraint.kind
                    ),
                ));
            }
            if let (Some(a), Some(b)) = (&constraint.target_a, &constraint.target_b)
                && a == b
            {
                return Err(invalid(
                    "INVALID_DOCUMENT",
                    format!(
                        "Constraint `{}` cannot reference the same target `{a}` twice",
                        constraint.id
                    ),
                ));
            }
            for target in [&constraint.target_a, &constraint.target_b]
                .into_iter()
                .flatten()
            {
                let valid_target = if constraint.kind == "gear" {
                    joint_ids.contains(target.as_str())
                } else {
                    occurrence_ids.contains(target.as_str()) || joint_ids.contains(target.as_str())
                };
                if !valid_target {
                    return Err(invalid(
                        "UNKNOWN_REFERENCE",
                        format!(
                            "Constraint `{}` target `{target}` is missing",
                            constraint.id
                        ),
                    ));
                }
            }
            for num in [
                constraint.value,
                constraint.ratio,
                constraint.offset,
                constraint.backlash,
            ]
            .into_iter()
            .flatten()
            {
                if !num.is_finite() {
                    return Err(invalid(
                        "INVALID_DOCUMENT",
                        format!(
                            "Constraint `{}` numeric parameters must be finite",
                            constraint.id
                        ),
                    ));
                }
            }
        }
        let mut mount_ids = BTreeSet::new();
        for mount in &self.mounts {
            if !valid_id(&mount.id) || !mount_ids.insert(mount.id.clone()) {
                return Err(invalid(
                    "DUPLICATE_ID",
                    format!("Mount ID `{}` is invalid or duplicated", mount.id),
                ));
            }
            if !occurrence_ids.contains(mount.occurrence.as_str()) {
                return Err(invalid(
                    "UNKNOWN_REFERENCE",
                    format!(
                        "Mount `{}` occurrence `{}` is missing",
                        mount.id, mount.occurrence
                    ),
                ));
            }
            if mount.face_ref.trim().is_empty() {
                return Err(invalid(
                    "INVALID_DOCUMENT",
                    format!("Mount `{}` face_ref must not be empty", mount.id),
                ));
            }
            if mount.opening_refs.iter().any(|r| r.trim().is_empty()) {
                return Err(invalid(
                    "INVALID_DOCUMENT",
                    format!("Mount `{}` opening_refs must not be empty", mount.id),
                ));
            }
        }
        for occurrence in &self.occurrences {
            if let Some(fastener) = &occurrence.fastener {
                for mate_ref in fastener.mates.iter().flatten() {
                    if !mate_ids.contains(mate_ref.as_str())
                        && !occurrence_ids.contains(mate_ref.as_str())
                        && !mount_ids.contains(mate_ref.as_str())
                    {
                        return Err(invalid(
                            "UNKNOWN_REFERENCE",
                            format!(
                                "Fastener on occurrence `{}` references missing mate/occurrence `{mate_ref}`",
                                occurrence.id
                            ),
                        ));
                    }
                }
            }
        }
        // Placement dependency loops across occurrence parenting, mates, and joints.
        let mut edges: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for occurrence in &self.occurrences {
            if let Some(parent) = &occurrence.parent {
                edges
                    .entry(occurrence.id.as_str())
                    .or_default()
                    .push(parent.as_str());
            }
        }
        for mate in &self.mates {
            edges
                .entry(mate.moving.as_str())
                .or_default()
                .push(mate.fixed.as_str());
        }
        for joint in &self.joints {
            if let Some(parent) = &joint.parent {
                edges
                    .entry(joint.child.as_str())
                    .or_default()
                    .push(parent.as_str());
            }
        }
        let mut color = BTreeMap::<&str, u8>::new();
        fn visit<'a>(
            node: &'a str,
            edges: &BTreeMap<&str, Vec<&'a str>>,
            color: &mut BTreeMap<&'a str, u8>,
        ) -> bool {
            color.insert(node, 1);
            if let Some(next) = edges.get(node) {
                for child in next {
                    match color.get(child).copied().unwrap_or(0) {
                        1 => return true,
                        2 => {}
                        _ if visit(child, edges, color) => return true,
                        _ => {}
                    }
                }
            }
            color.insert(node, 2);
            false
        }
        for start in occurrence_ids.iter().copied() {
            if color.get(start).copied().unwrap_or(0) == 0 && visit(start, &edges, &mut color) {
                return Err(invalid(
                    "DEPENDENCY_CYCLE",
                    format!("Mate chain cycles through occurrence `{start}`"),
                ));
            }
        }
        Ok(())
    }

    pub fn resolve_parameters(&self) -> Result<BTreeMap<String, Typed>> {
        expr::resolve_parameters(&self.parameters)
    }

    /// Origin of a named frame in millimetres, in model coordinates.
    pub(in crate::native) fn frame_origin(
        &self,
        name: &str,
        resolved: &BTreeMap<String, Typed>,
    ) -> Result<[f64; 3]> {
        let frame = self
            .frames
            .get(name)
            .ok_or_else(|| invalid("UNKNOWN_REFERENCE", format!("Frame `{name}` is missing")))?;
        resolve_frame_origin(frame, &self.frames, resolved)
    }

    pub fn public_parameters(
        &self,
        resolved: &BTreeMap<String, Typed>,
    ) -> BTreeMap<String, ResolvedParameter> {
        let mut result = BTreeMap::new();
        for (name, parameter) in &self.parameters {
            let (_, factor) = parameter.dim().expect("validated unit");
            let value = resolved[name];
            result.insert(
                name.clone(),
                ResolvedParameter {
                    value: value.value / factor,
                    unit: parameter.unit.clone(),
                    minimum: parameter.minimum,
                    maximum: parameter.maximum,
                    description: parameter.description.clone(),
                },
            );
        }
        result
    }

    /// Compile parameters, features, assembly and identity into a worker plan.
    /// Local compilation for document validation and editing. Worker requests
    /// must use project::compile_entry to bind links against the revision.
    pub fn compile(&self) -> Result<Compiled> {
        self.compile_with_sources(&BTreeMap::new())
    }

    /// Declared upstream measurements resolved in millimetres and degrees. A
    /// geometry-dependent generator input binds to one of these records, never
    /// to an implicit read of an upstream solid.
    pub fn resolve_measurements(
        &self,
        resolved: &BTreeMap<String, Typed>,
    ) -> Result<BTreeMap<String, Typed>> {
        let mut measurements = BTreeMap::new();
        for (name, measurement) in &self.measurements {
            let (dim, factor) = Dim::from_unit(&measurement.unit).ok_or_else(|| {
                Error::domain(
                    "INVALID_PARAMETER",
                    format!("Measurement `{name}` uses unsupported unit `{}`", measurement.unit),
                )
            })?;
            let typed = match &measurement.value {
                Value::Number(number) => {
                    let number = number.as_f64().ok_or_else(|| {
                        invalid("INVALID_PARAMETER", format!("Measurement `{name}` is not finite"))
                    })?;
                    if !number.is_finite() {
                        return Err(invalid(
                            "INVALID_PARAMETER",
                            format!("Measurement `{name}` is not finite"),
                        ));
                    }
                    Typed::new(number * factor, dim)?
                }
                Value::String(text) => {
                    let value = expr::evaluate(text, Some(dim), resolved)?;
                    if value.dim != dim {
                        return Err(invalid(
                            "INVALID_PARAMETER",
                            format!(
                                "Measurement `{name}` declares {} but its expression is {}",
                                dim.label(),
                                value.dim.label()
                            ),
                        ));
                    }
                    value
                }
                _ => {
                    return Err(invalid(
                        "INVALID_PARAMETER",
                        format!("Measurement `{name}` needs a number or parameter expression"),
                    ));
                }
            };
            measurements.insert(name.clone(), typed);
        }
        Ok(measurements)
    }

    /// Validate declared measurements: the upstream feature must exist, the role
    /// must be published by that feature and the value must be finite in a
    /// known unit. A missing edge names its complete dependency path.
    fn validate_measurements(&self) -> Result<()> {
        for (name, measurement) in &self.measurements {
            if !valid_id(name) || name.len() > 128 {
                return Err(invalid(
                    "INVALID_DOCUMENT",
                    format!("Measurement `{name}` needs a valid ID"),
                ));
            }
            if Dim::from_unit(&measurement.unit).is_none() {
                return Err(invalid(
                    "INVALID_PARAMETER",
                    format!(
                        "Measurement `{name}` uses unsupported unit `{}`",
                        measurement.unit
                    ),
                ));
            }
            let path = [format!("measurement:{name}"), format!("feature:{}", measurement.feature)];
            let feature = self
                .parts
                .iter()
                .flat_map(|part| part.features.iter().map(move |feature| (part, feature)))
                .find(|(_, feature)| feature.id == measurement.feature)
                .ok_or_else(|| {
                    invalid(
                        "MISSING_DEPENDENCY",
                        format!(
                            "Measurement `{name}` reads missing upstream feature `{}`",
                            measurement.feature
                        ),
                    )
                    .with_details(json!({"path": path, "measurement": name}))
                })?;
            if feature.1.kind != "generator" {
                let spec = registry::check_operation(&feature.1.kind, feature.1.operation.as_deref())?;
                if !spec.roles.contains(&measurement.role.as_str()) {
                    return Err(invalid(
                        "MISSING_DEPENDENCY",
                        format!(
                            "Measurement `{name}` reads role `{}` which feature `{}` does not publish",
                            measurement.role, measurement.feature
                        ),
                    )
                    .with_details(json!({
                        "path": path,
                        "measurement": name,
                        "roles": spec.roles
                    })));
                }
            }
            match &measurement.value {
                Value::Number(number) if number.as_f64().is_some_and(f64::is_finite) => {}
                Value::String(text) => {
                    if text.len() > expr::MAX_EXPRESSION_BYTES {
                        return Err(invalid(
                            "INVALID_PARAMETER",
                            format!("Measurement `{name}` expression is too long"),
                        ));
                    }
                    for dependency in expr::ExprValue::Text(text.clone()).references() {
                        if !self.parameters.contains_key(&dependency) {
                            return Err(invalid(
                                "MISSING_DEPENDENCY",
                                format!(
                                    "Measurement `{name}` reads undeclared parameter `{dependency}`"
                                ),
                            )
                            .with_details(json!({
                                "path": [format!("measurement:{name}"), format!("parameter:{dependency}")],
                                "measurement": name
                            })));
                        }
                    }
                }
                _ => {
                    return Err(invalid(
                        "INVALID_PARAMETER",
                        format!("Measurement `{name}` needs a finite value or parameter expression"),
                    ));
                }
            }
        }
        Ok(())
    }

    /// Compile with project-relative generator sources available for digest
    /// verification. Standalone documents can only resolve inline generators.
    pub fn compile_with_sources(&self, sources: &BTreeMap<String, String>) -> Result<Compiled> {
        self.compile_with_links_and_sources(
            &BTreeMap::new(),
            &BTreeMap::new(),
            sources,
            &BTreeMap::new(),
        )
    }

    pub(in crate::native) fn compile_with_links(
        &self,
        links: &BTreeMap<String, PlanPart>,
        groups: &BTreeMap<String, std::sync::Arc<Plan>>,
    ) -> Result<Compiled> {
        self.compile_with_links_and_sources(links, groups, &BTreeMap::new(), &BTreeMap::new())
    }

    pub(in crate::native) fn compile_with_links_and_sources(
        &self,
        links: &BTreeMap<String, PlanPart>,
        groups: &BTreeMap<String, std::sync::Arc<Plan>>,
        sources: &BTreeMap<String, String>,
        asset_digests: &BTreeMap<String, String>,
    ) -> Result<Compiled> {
        self.validate()?;
        record_compile();
        let resolved = self.resolve_parameters()?;
        let digest = self.digest()?;
        let parameters = self.public_parameters(&resolved);
        let mut nodes = Vec::new();
        let mut reverse: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut parameter_keys = BTreeMap::new();
        for (name, parameter) in &self.parameters {
            let dependencies = parameter
                .source()
                .map(|source| source.references())
                .unwrap_or_default()
                .into_iter()
                .filter(|dependency| dependency != name)
                .map(|dependency| format!("parameter:{dependency}"))
                .collect::<Vec<_>>();
            let key = key_of(&json!({
                "kind":"parameter",
                "name":name,
                "source":parameter.source(),
                "unit":parameter.unit,
                "minimum":parameter.minimum,
                "maximum":parameter.maximum,
            }))?;
            add_node(
                &mut nodes,
                &mut reverse,
                format!("parameter:{name}"),
                "parameter",
                key.clone(),
                dependencies,
            )?;
            parameter_keys.insert(name.clone(), key);
        }
        for (id, frame) in &self.frames {
            let mut dependencies = Vec::new();
            for name in frame
                .origin
                .iter()
                .chain(frame.rotation.iter())
                .chain(frame.direction.iter())
                .chain(frame.offset.iter())
                .flat_map(|value| match value {
                    Value::String(text) => ExprValue::Text(text.clone()).references(),
                    _ => BTreeSet::new(),
                })
            {
                if parameter_keys.contains_key(&name) {
                    dependencies.push(format!("parameter:{name}"));
                } else {
                    return Err(invalid(
                        "UNKNOWN_REFERENCE",
                        format!("Frame `{id}` references unknown parameter `{name}`"),
                    ));
                }
            }
            if let Some(target) = &frame.project_onto {
                dependencies.push(format!("frame:{target}"));
            }
            if matches!(frame.kind.as_str(), "plane" | "axis") || frame.offset.is_some() {
                frame_direction(frame, &resolved, &format!("Frame `{id}`"))?;
            }
            let key = key_of(
                &json!({"kind":"frame","id":id,"frame_kind":frame.kind,"origin":frame.origin,"rotation":frame.rotation,"direction":frame.direction,"offset":frame.offset,"project_onto":frame.project_onto}),
            )?;
            add_node(
                &mut nodes,
                &mut reverse,
                format!("frame:{id}"),
                "frame",
                key,
                dependencies,
            )?;
        }
        // Declared measurements are graph nodes: each depends on the parameters
        // in its expression and, once parts are compiled, on its upstream
        // feature. An undeclared read never becomes an edge.
        let mut measurement_keys: BTreeMap<String, String> = BTreeMap::new();
        for (name, measurement) in &self.measurements {
            let mut dependencies = Vec::new();
            if let Value::String(text) = &measurement.value {
                for dependency in ExprValue::Text(text.clone()).references() {
                    if parameter_keys.contains_key(&dependency) {
                        dependencies.push(format!("parameter:{dependency}"));
                    } else {
                        return Err(invalid(
                            "MISSING_DEPENDENCY",
                            format!(
                                "Measurement `{name}` reads undeclared parameter `{dependency}`"
                            ),
                        )
                        .with_details(json!({
                            "path": [
                                format!("measurement:{name}"),
                                format!("parameter:{dependency}")
                            ],
                            "measurement": name
                        })));
                    }
                }
            }
            let key = key_of(&json!({
                "kind":"measurement",
                "name":name,
                "feature":measurement.feature,
                "role":measurement.role,
                "unit":measurement.unit,
                "value":measurement.value,
            }))?;
            add_node(
                &mut nodes,
                &mut reverse,
                format!("measurement:{name}"),
                "measurement",
                key.clone(),
                dependencies,
            )?;
            measurement_keys.insert(name.clone(), key);
        }
        let mut plan_parts = Vec::new();
        let mut part_keys = BTreeMap::new();
        let mut generator_time = std::time::Duration::ZERO;
        for part in &self.parts {
            if let Some(link) = &part.link {
                let source = links.get(&part.id);
                let key = key_of(
                    &json!({"id":part.id,"link":link,"source":source.map(|p| &p.key),"assembly":groups.get(&part.id).map(|p|p.as_ref())}),
                )?;
                let dependency = format!("link:{}", part.id);
                add_node(
                    &mut nodes,
                    &mut reverse,
                    dependency.clone(),
                    "link",
                    key.clone(),
                    vec![],
                )?;
                add_node(
                    &mut nodes,
                    &mut reverse,
                    format!("part:{}", part.id),
                    "part",
                    key.clone(),
                    vec![dependency],
                )?;
                part_keys.insert(part.id.clone(), key.clone());
                plan_parts.push(PlanPart {
                    id: part.id.clone(),
                    name: part.name.clone(),
                    key,
                    color: part.color.or_else(|| source.and_then(|p| p.color)),
                    density_kg_m3: part
                        .material
                        .as_ref()
                        .and_then(|m| self.materials.get(m))
                        .map(|m| m.density_kg_m3)
                        .or_else(|| source.map(|p| p.density_kg_m3))
                        .unwrap_or(1000.0),
                    features: source.map(|p| p.features.clone()).unwrap_or_default(),
                    references: source.map(|p| p.references.clone()).unwrap_or_default(),
                });
                continue;
            }
            let mut part_resolved = resolved.clone();
            for (name, value) in &part.parameter_overrides {
                let parameter = self.parameters.get(name).ok_or_else(|| {
                    invalid(
                        "UNKNOWN_REFERENCE",
                        format!("Part `{}` overrides unknown parameter `{name}`", part.id),
                    )
                })?;
                let (dim, factor) = parameter.dim()?;
                let spec = registry::ParamSpec {
                    name: "override",
                    ty: match dim {
                        Dim::Length => registry::ParamType::Length,
                        Dim::Angle => registry::ParamType::Angle,
                        Dim::Scalar => registry::ParamType::Scalar,
                    },
                    required: true,
                    default: None,
                    minimum: None,
                    maximum: None,
                    description: "",
                };
                let plan_value = resolve_scalar(value, dim, &spec, &resolved).map_err(|error| {
                    error.with_details(json!({
                        "part": part.id,
                        "parameter": name,
                        "override": value
                    }))
                })?;
                let number = plan_value.as_f64().ok_or_else(|| {
                    invalid(
                        "INVALID_PARAMETER",
                        format!("Part `{}` override `{name}` is not numeric", part.id),
                    )
                })?;
                let base = if dim == Dim::Angle {
                    number.to_radians()
                } else {
                    number
                };
                let public = base / factor;
                if parameter.minimum.is_some_and(|min| public < min)
                    || parameter.maximum.is_some_and(|max| public > max)
                {
                    return Err(invalid(
                        "PARAMETER_OUT_OF_RANGE",
                        format!(
                            "Part `{}` override `{name}` is outside its declared range",
                            part.id
                        ),
                    )
                    .with_details(json!({
                        "part": part.id,
                        "parameter": name,
                        "value": public,
                        "minimum": parameter.minimum,
                        "maximum": parameter.maximum
                    })));
                }
                part_resolved.insert(name.clone(), Typed::new(base, dim)?);
            }
            let mut plan_features = Vec::new();
            let mut feature_nodes: Vec<String> = Vec::new();
            let mut occupied_feature_ids: BTreeSet<String> =
                part.features.iter().map(|feature| feature.id.clone()).collect();
            let mut generated_feature_kinds: BTreeMap<String, String> = BTreeMap::new();
            let mut generator_outputs: BTreeMap<String, BTreeMap<String, String>> =
                BTreeMap::new();
            let mut upstream: Option<String> = None;
            let mut upstream_id: Option<String> = None;
            for feature in &part.features {
                if feature.kind == "generator" {
                    let generator_id = feature
                        .params
                        .get("generator")
                        .and_then(Value::as_str)
                        .ok_or_else(|| {
                            invalid(
                                "MISSING_PARAMETER",
                                format!("Generator feature `{}` needs `generator`", feature.id),
                            )
                        })?;
                    let generator = self.generators.get(generator_id).ok_or_else(|| {
                        invalid(
                            "UNKNOWN_REFERENCE",
                            format!(
                                "Generator feature `{}` references missing generator `{generator_id}`",
                                feature.id
                            ),
                        )
                    })?;
                    let inputs = super::super::generator::resolve_inputs(generator, self, &part_resolved)?;
                    let (_, source_digest, _, _) =
                        super::super::generator::resolve_source(generator_id, generator, sources)?;
                    let mut dependencies = Vec::new();
                    for binding in generator.inputs.values() {
                        match binding {
                            super::super::generator::GeneratorBinding::Parameter { parameter } => {
                                dependencies.push(format!("parameter:{parameter}"));
                            }
                            super::super::generator::GeneratorBinding::Measurement { measurement } => {
                                if !measurement_keys.contains_key(measurement) {
                                    return Err(invalid(
                                        "UNDECLARED_MEASUREMENT",
                                        format!(
                                            "Generator `{generator_id}` reads undeclared measurement `{measurement}`"
                                        ),
                                    )
                                    .with_details(json!({
                                        "path": [
                                            format!("feature:{}/{}", part.id, feature.id),
                                            format!("measurement:{measurement}")
                                        ]
                                    })));
                                }
                                dependencies.push(format!("measurement:{measurement}"));
                            }
                            super::super::generator::GeneratorBinding::Value { .. } => {}
                        }
                    }
                    if let Some(previous_id) = &upstream_id {
                        dependencies.push(previous_id.clone());
                    }
                    let expansion = if feature.suppressed {
                        None
                    } else {
                        let before = super::super::generator::evaluation_count();
                        let started = std::time::Instant::now();
                        let expansion = super::super::generator::expand(
                            generator_id,
                            generator,
                            &inputs,
                            sources,
                            upstream.as_deref().unwrap_or(""),
                        )?;
                        super::super::generator::charge_total_time(
                            &mut generator_time,
                            started.elapsed(),
                            generator_id,
                        )?;
                        record_generator_expansion(
                            super::super::generator::evaluation_count() == before,
                        );
                        Some(expansion)
                    };
                    let generator_key = key_of(&json!({
                        "kind":"generator",
                        "part":part.id,
                        "id":feature.id,
                        "generator":generator_id,
                        "api":generator.api,
                        "source_digest":source_digest,
                        "inputs":inputs,
                        "outputs":generator.outputs,
                        "suppressed":feature.suppressed,
                        "expansion":expansion.as_ref().map(|item| &item.cache_key),
                        "kernel":KERNEL_ID,
                        "tolerance_mm":1.0e-6,
                        "upstream":upstream,
                    }))?;
                    let generator_node_id = format!("feature:{}/{}", part.id, feature.id);
                    upstream = Some(generator_key.clone());
                    upstream_id = Some(generator_node_id.clone());
                    add_node(
                        &mut nodes,
                        &mut reverse,
                        generator_node_id.clone(),
                        "generator",
                        generator_key.clone(),
                        dependencies,
                    )?;
                    feature_nodes.push(generator_node_id.clone());
                    if let Some(expansion) = expansion {
                        let mut previous_key = generator_key;
                        let mut previous_id = generator_node_id;
                        let mut output_map = BTreeMap::new();
                        for emitted in &expansion.features {
                            let generated_id =
                                super::super::generator::generated_feature_id(
                                    &feature.id,
                                    &emitted.key,
                                );
                            if !valid_id(&generated_id)
                                || !occupied_feature_ids.insert(generated_id.clone())
                            {
                                return Err(invalid(
                                    "GENERATOR_KEY_COLLISION",
                                    format!(
                                        "Generator feature `{}` emits key `{}` which collides with another feature",
                                        feature.id, emitted.key
                                    ),
                                )
                                .with_details(json!({
                                    "part":part.id,
                                    "feature":feature.id,
                                    "generated":generated_id,
                                    "key":emitted.key
                                })));
                            }
                            let generated_key = key_of(&json!({
                                "kind":"feature",
                                "part":part.id,
                                "id":generated_id,
                                "kind_name":emitted.kind,
                                "operation":emitted.operation,
                                "params":emitted.params,
                                "suppressed":false,
                                "op_version":emitted.version,
                                "kernel":KERNEL_ID,
                                "tolerance_mm":1.0e-6,
                                "generator":expansion.cache_key,
                                "upstream":previous_key,
                            }))?;
                            let node_id = format!("feature:{}/{}", part.id, generated_id);
                            add_node(
                                &mut nodes,
                                &mut reverse,
                                node_id.clone(),
                                "feature",
                                generated_key.clone(),
                                vec![previous_id.clone()],
                            )?;
                            generated_feature_kinds
                                .insert(generated_id.clone(), emitted.kind.clone());
                            if let Some(output) = &emitted.output {
                                output_map.insert(output.clone(), generated_id.clone());
                            }
                            plan_features.push(PlanFeature {
                                id: generated_id.clone(),
                                kind: emitted.kind.clone(),
                                operation: emitted.operation.clone(),
                                params: emitted.params.clone(),
                                suppressed: false,
                                version: emitted.version,
                                generated: Some(GeneratedFeatureInfo {
                                    generator: generator_id.to_owned(),
                                    owner_feature: feature.id.clone(),
                                    generator_key: expansion.cache_key.clone(),
                                    key: emitted.key.clone(),
                                    line: emitted.line,
                                    column: emitted.column,
                                    source_digest: expansion.source_digest.clone(),
                                    source_kind: expansion.source_kind.clone(),
                                    source_path: expansion.source_path.clone(),
                                    document_revision: digest.clone(),
                                    output: emitted.output.clone(),
                                }),
                            });
                            feature_nodes.push(node_id.clone());
                            previous_key = generated_key;
                            previous_id = node_id;
                        }
                        for output in &generator.outputs {
                            if !output_map.contains_key(output) {
                                return Err(invalid(
                                    "GENERATOR_OUTPUT",
                                    format!(
                                        "Generator feature `{}` is missing output `{output}`",
                                        feature.id
                                    ),
                                )
                                .with_details(json!({
                                    "part":part.id,
                                    "feature":feature.id,
                                    "generator":generator_id,
                                    "output":output
                                })));
                            }
                        }
                        generator_outputs.insert(feature.id.clone(), output_map);
                        upstream = Some(previous_key);
                        upstream_id = Some(previous_id);
                    }
                    continue;
                }
                let spec = registry::check_operation(&feature.kind, feature.operation.as_deref())?;
                let operation = feature
                    .operation
                    .as_deref()
                    .unwrap_or(match spec.class {
                        registry::OperationClass::Cut => "cut",
                        _ => "add",
                    })
                    .to_owned();
                let params = resolve_feature_params(feature, spec, &part_resolved)?;
                // An imported solid's bytes are part of its exact geometry even
                // when the asset key and declaration stay unchanged.
                let asset_digest = if feature.kind == "step_import" {
                    let asset = params
                        .get("asset")
                        .and_then(Value::as_str)
                        .or_else(|| feature.params.get("asset").and_then(Value::as_str))
                        .unwrap_or_default();
                    asset_digests
                        .get(asset)
                        .cloned()
                        .or_else(|| {
                            self.assets
                                .get(asset)
                                .and_then(|declaration| declaration.sha256.clone())
                        })
                        .unwrap_or_default()
                } else {
                    String::new()
                };
                let mut dependencies = Vec::new();
                for name in param_references(feature, spec) {
                    if let Some(key) = parameter_keys.get(&name) {
                        dependencies.push(format!("parameter:{name}"));
                        let _ = key;
                    } else {
                        return Err(invalid(
                            "UNKNOWN_REFERENCE",
                            format!(
                                "Feature `{}` references unknown parameter `{name}`",
                                feature.id
                            ),
                        ));
                    }
                }
                if let Some(previous) = &upstream {
                    if let Some(previous_id) = &upstream_id {
                        dependencies.push(previous_id.clone());
                    }
                    let mut key_value = json!({
                        "kind":"feature",
                        "part":part.id,
                        "id":feature.id,
                        "kind_name":feature.kind,
                        "operation":operation,
                        "params":params,
                        "suppressed":feature.suppressed,
                        "op_version":spec.version,
                        "kernel":KERNEL_ID,
                        "tolerance_mm":1.0e-6,
                        "upstream":previous,
                    });
                    if feature.kind == "step_import" {
                        key_value["asset_digest"] = json!(asset_digest);
                    }
                    upstream = Some(key_of(&key_value)?);
                } else {
                    let mut key_value = json!({
                        "kind":"feature",
                        "part":part.id,
                        "id":feature.id,
                        "kind_name":feature.kind,
                        "operation":operation,
                        "params":params,
                        "suppressed":feature.suppressed,
                        "op_version":spec.version,
                        "kernel":KERNEL_ID,
                        "tolerance_mm":1.0e-6,
                    });
                    if feature.kind == "step_import" {
                        key_value["asset_digest"] = json!(asset_digest);
                    }
                    upstream = Some(key_of(&key_value)?);
                }
                // Insert the node with the key just computed.
                let key = upstream.clone().unwrap();
                let id = format!("feature:{}/{}", part.id, feature.id);
                upstream_id = Some(id.clone());
                add_node(&mut nodes, &mut reverse, id.clone(), "feature", key, dependencies)?;
                feature_nodes.push(id);
                plan_features.push(PlanFeature {
                    id: feature.id.clone(),
                    kind: feature.kind.clone(),
                    operation,
                    params,
                    suppressed: feature.suppressed,
                    version: spec.version,
                    generated: None,
                });
            }
            // The part key covers exact geometry only. Labels, material and
            // colour are appearance/metadata and must not force a solid rebuild.
            let part_key = key_of(&json!({
                "kind":"part",
                "id":part.id,
                "parameter_overrides":part.parameter_overrides,
                "features":feature_nodes.iter().map(|id| (&nodes.iter().find(|n| &n.id == id).unwrap().key, id)).collect::<Vec<_>>(),
            }))?;
            record_part_key(&part_key);
            add_node(
                &mut nodes,
                &mut reverse,
                format!("part:{}", part.id),
                "part",
                part_key.clone(),
                feature_nodes.clone(),
            )?;
            part_keys.insert(part.id.clone(), part_key.clone());
            let mut plan_references = Vec::new();
            for reference in &part.references {
                let authored = part
                    .features
                    .iter()
                    .find(|feature| feature.id == reference.feature);
                let resolved_feature = if let Some(feature) = authored
                    && feature.kind == "generator"
                {
                    let output = generator_outputs
                        .get(&feature.id)
                        .and_then(|outputs| outputs.get(&reference.role))
                        .cloned()
                        .ok_or_else(|| {
                            invalid(
                                "UNKNOWN_REFERENCE",
                                format!(
                                    "Reference `{}` output `{}` is missing from generator feature `{}`; it does not silently rebind",
                                    reference.id, reference.role, reference.feature
                                ),
                            )
                            .with_details(json!({
                                "part":part.id,
                                "reference":reference.id,
                                "feature":reference.feature,
                                "output":reference.role,
                                "generator_suppressed":feature.suppressed
                            }))
                        })?;
                    output
                } else if let Some(kind) = generated_feature_kinds.get(&reference.feature) {
                    let spec = registry::check_operation(kind, None)?;
                    if !spec.roles.contains(&reference.role.as_str()) {
                        return Err(invalid(
                            "UNKNOWN_REFERENCE",
                            format!(
                                "Reference `{}` role `{}` is not published by generated feature `{}`",
                                reference.id, reference.role, reference.feature
                            ),
                        )
                        .with_details(json!({"roles":spec.roles})));
                    }
                    reference.feature.clone()
                } else if feature_nodes
                    .iter()
                    .any(|id| *id == format!("feature:{}/{}", part.id, reference.feature))
                {
                    reference.feature.clone()
                } else {
                    return Err(invalid(
                        "UNKNOWN_REFERENCE",
                        format!(
                            "Reference `{}` points at generated feature `{}` which is no longer emitted; it does not rebind to another key",
                            reference.id, reference.feature
                        ),
                    )
                    .with_details(json!({
                        "part":part.id,
                        "reference":reference.id,
                        "feature":reference.feature
                    })));
                };
                let feature_id = format!("feature:{}/{}", part.id, resolved_feature);
                let feature_key = nodes
                    .iter()
                    .find(|node| &node.id == &feature_id)
                    .map(|node| node.key.clone())
                    .ok_or_else(|| {
                        invalid(
                            "UNKNOWN_REFERENCE",
                            format!(
                                "Reference `{}` points at missing feature `{}`",
                                reference.id, resolved_feature
                            ),
                        )
                        .with_details(json!({"part":part.id,"reference":reference.id}))
                    })?;
                let key = key_of(&json!({
                    "kind":"reference",
                    "part":part.id,
                    "id":reference.id,
                    "feature":resolved_feature,
                    "declared_feature":reference.feature,
                    "role":reference.role,
                    "expected":reference.expected,
                    "feature_key":feature_key,
                }))?;
                add_node(
                    &mut nodes,
                    &mut reverse,
                    format!("reference:{}/{}", part.id, reference.id),
                    "reference",
                    key,
                    vec![feature_id, format!("part:{}", part.id)],
                )?;
                plan_references.push(PlanReference {
                    id: reference.id.clone(),
                    feature: resolved_feature,
                    role: reference.role.clone(),
                    expected: reference.expected,
                });
            }
            let density = part
                .material
                .as_ref()
                .and_then(|name| self.materials.get(name))
                .map(|material| material.density_kg_m3)
                .unwrap_or(1000.0);
            plan_parts.push(PlanPart {
                id: part.id.clone(),
                name: part.name.clone(),
                key: part_key,
                density_kg_m3: density,
                color: part.color,
                features: plan_features,
                references: plan_references,
            });
        }
        // Measurement source edges join the measurement node to the upstream
        // feature once every part node exists, so ordering reports missing
        // edges and cycles with the complete dependency path.
        for (name, measurement) in &self.measurements {
            let Some(part) = self
                .parts
                .iter()
                .find(|part| part.features.iter().any(|feature| feature.id == measurement.feature))
            else {
                continue;
            };
            let feature_id = format!("feature:{}/{}", part.id, measurement.feature);
            let Some(feature_key) = nodes
                .iter()
                .find(|node| node.id == feature_id)
                .map(|node| node.key.clone())
            else {
                continue;
            };
            let key = key_of(&json!({
                "kind":"measurement_source",
                "measurement":name,
                "feature":measurement.feature,
                "role":measurement.role,
                "feature_key":feature_key,
            }))?;
            add_node(
                &mut nodes,
                &mut reverse,
                format!("measurement-source:{name}"),
                "measurement",
                key,
                vec![format!("measurement:{name}"), feature_id],
            )?;
        }
        let mut plan_occurrences = Vec::new();
        for occurrence in &self.occurrences {
            let position = resolve_vector(&occurrence.position, Dim::Length, 0.0, &resolved)?;
            let rotation = resolve_vector(&occurrence.rotation, Dim::Angle, 0.0, &resolved)?;
            let instances = occurrence_instances(occurrence, position, rotation, &resolved)?;
            if plan_occurrences.len() + instances.len() > MAX_OCCURRENCES {
                return Err(invalid(
                    "INVALID_PARAMETER",
                    format!("Patterns expand beyond {MAX_OCCURRENCES} occurrences"),
                ));
            }
            let (frame_position, frame_rotation) = if let Some(frame_id) = &occurrence.frame {
                let frame = self.frames.get(frame_id).expect("validated frame");
                (
                    resolve_frame_origin(frame, &self.frames, &resolved)?,
                    resolve_vector(&frame.rotation, Dim::Angle, 0.0, &resolved)?,
                )
            } else {
                ([0.0; 3], [0.0; 3])
            };
            let world_position = [
                frame_position[0] + position[0],
                frame_position[1] + position[1],
                frame_position[2] + position[2],
            ];
            let world_instances = instances
                .iter()
                .map(|(id, name, position, rotation, mirror)| {
                    (
                        id.clone(),
                        name.clone(),
                        [
                            frame_position[0] + position[0],
                            frame_position[1] + position[1],
                            frame_position[2] + position[2],
                        ],
                        *rotation,
                        mirror.clone(),
                    )
                })
                .collect::<Vec<_>>();
            let mut dependencies = vec![format!("part:{}", occurrence.part)];
            fn collect_refs(value: &Value, out: &mut BTreeSet<String>) {
                match value {
                    Value::String(text) => {
                        out.extend(ExprValue::Text(text.clone()).references());
                    }
                    Value::Array(items) => {
                        for item in items {
                            collect_refs(item, out);
                        }
                    }
                    Value::Object(map) => {
                        for item in map.values() {
                            collect_refs(item, out);
                        }
                    }
                    _ => {}
                }
            }
            let mut occurrence_refs = BTreeSet::new();
            for value in &occurrence.position {
                collect_refs(value, &mut occurrence_refs);
            }
            for value in &occurrence.rotation {
                collect_refs(value, &mut occurrence_refs);
            }
            if let Some(pattern) = &occurrence.pattern {
                match pattern {
                    OccurrencePattern::Linear { count, step } => {
                        collect_refs(count, &mut occurrence_refs);
                        for value in step {
                            collect_refs(value, &mut occurrence_refs);
                        }
                    }
                    OccurrencePattern::Circular {
                        count,
                        angle,
                        center,
                        ..
                    } => {
                        collect_refs(count, &mut occurrence_refs);
                        collect_refs(angle, &mut occurrence_refs);
                        for value in center {
                            collect_refs(value, &mut occurrence_refs);
                        }
                    }
                }
            }
            if let Some(mirror) = &occurrence.mirror {
                collect_refs(&mirror.offset, &mut occurrence_refs);
            }
            for name in occurrence_refs {
                if parameter_keys.contains_key(&name) {
                    dependencies.push(format!("parameter:{name}"));
                }
            }
            if let Some(frame) = &occurrence.frame {
                dependencies.push(format!("frame:{frame}"));
            }
            if let Some(parent) = &occurrence.parent {
                dependencies.push(format!("occurrence:{parent}"));
            }
            let mate_pose: Vec<Value> = self
                .mates
                .iter()
                .filter(|mate| {
                    mate.moving == occurrence.id
                        && matches!(mate.kind.as_str(), "coincident" | "flush")
                })
                .map(|mate| {
                    json!({
                        "id":mate.id,
                        "kind":mate.kind,
                        "fixed":mate.fixed,
                        "offset_mm":mate.offset_mm,
                    })
                })
                .collect();
            let position_key = key_of(&json!({"position":position}))?;
            let rotation_key = key_of(&json!({"rotation":rotation}))?;
            let instances_key = key_of(&json!(
                instances
                    .iter()
                    .map(|(id, name, position, rotation, mirror)| json!({
                        "id": id,
                        "name": name,
                        "position": position,
                        "rotation": rotation,
                        "mirror": mirror,
                    }))
                    .collect::<Vec<_>>()
            ))?;
            let key = key_of(&json!({
            "kind":"occurrence",
            "id":occurrence.id,
            "part":part_keys.get(&occurrence.part),
            "parent":occurrence.parent,
            "position":position_key,
            "rotation":rotation_key,
            "instances":instances_key,
            "pattern":occurrence.pattern,
            "mirror":occurrence.mirror,
            "frame":occurrence.frame,
                "visible":occurrence.visible,
                "color":occurrence.color,
                "fastener":occurrence.fastener,
                "mate_pose":mate_pose,
                "placements":occurrence.placements,
            }))?;
            for mate in &mate_pose {
                if let Some(fixed) = mate.get("fixed").and_then(Value::as_str) {
                    dependencies.push(format!("occurrence:{fixed}"));
                }
            }
            dependencies.sort();
            dependencies.dedup();
            add_node(
                &mut nodes,
                &mut reverse,
                format!("occurrence:{}", occurrence.id),
                "occurrence",
                key,
                dependencies,
            )?;
            for (id, name, world_position, rotation, mirror) in world_instances {
                plan_occurrences.push(PlanOccurrence {
                    id,
                    name,
                    part: occurrence.part.clone(),
                    parent: occurrence.parent.clone(),
                    position: world_position,
                    rotation,
                    frame_rotation,
                    mirror,
                    visible: occurrence.visible,
                    color: occurrence.color.or_else(|| {
                        self.parts
                            .iter()
                            .find(|part| part.id == occurrence.part)
                            .and_then(|part| part.color)
                    }),
                    fastener: occurrence.fastener.clone(),
                });
            }
            let _ = world_position;
        }
        let assembly_report = super::super::assembly::solve_assembly(
            &self.mates,
            &self.joints,
            &self.constraints,
            &mut plan_occurrences,
        );
        let mut plan_outputs = Vec::new();
        for output in &self.outputs {
            let mut occurrences = Vec::new();
            for id in &output.occurrences {
                let prefix = format!("{id}[");
                let mut matched = plan_occurrences
                    .iter()
                    .filter(|occurrence| &occurrence.id == id || occurrence.id.starts_with(&prefix))
                    .map(|occurrence| occurrence.id.clone())
                    .collect::<Vec<_>>();
                if matched.is_empty() {
                    matched.push(id.clone());
                }
                occurrences.extend(matched);
            }
            plan_outputs.push(Output {
                id: output.id.clone(),
                occurrences: occurrences.clone(),
                formats: output.formats.clone(),
            });
            let dependencies = occurrences
                .iter()
                .map(|id| format!("occurrence:{id}"))
                .collect::<Vec<_>>();
            let key = key_of(&json!({
                "kind":"output",
                "id":output.id,
                "occurrences":dependencies,
                "formats":output.formats,
            }))?;
            add_node(
                &mut nodes,
                &mut reverse,
                format!("output:{}", output.id),
                "output",
                key,
                dependencies,
            )?;
        }
        for mate in &self.mates {
            let dependencies = vec![
                format!("occurrence:{}", mate.moving),
                format!("occurrence:{}", mate.fixed),
            ];
            let key = key_of(&json!({
                "kind":"mate",
                "id":mate.id,
                "mate_kind":mate.kind,
                "moving":mate.moving,
                "fixed":mate.fixed,
                "moving_feature":mate.moving_feature,
                "fixed_feature":mate.fixed_feature,
                "offset_mm":mate.offset_mm,
                "axis":mate.axis,
                "angle_deg":mate.angle_deg,
            }))?;
            add_node(
                &mut nodes,
                &mut reverse,
                format!("mate:{}", mate.id),
                "mate",
                key,
                dependencies,
            )?;
        }
        for joint in &self.joints {
            let mut dependencies = vec![format!("occurrence:{}", joint.child)];
            if let Some(parent) = &joint.parent {
                dependencies.push(format!("occurrence:{parent}"));
            }
            for frame_ref in [&joint.parent_frame, &joint.child_frame]
                .into_iter()
                .flatten()
            {
                dependencies.push(format!("frame:{frame_ref}"));
            }
            let key = key_of(&json!({
                "kind":"joint",
                "id":joint.id,
                "joint_kind":joint.kind,
                "parent":joint.parent,
                "child":joint.child,
                "parent_frame":joint.parent_frame,
                "child_frame":joint.child_frame,
                "axis":joint.axis,
                "initial":joint.initial,
                "limits":joint.limits,
            }))?;
            add_node(
                &mut nodes,
                &mut reverse,
                format!("joint:{}", joint.id),
                "joint",
                key,
                dependencies,
            )?;
        }
        for constraint in &self.constraints {
            let mut dependencies = Vec::new();
            for target in [&constraint.target_a, &constraint.target_b]
                .into_iter()
                .flatten()
            {
                if constraint.kind == "gear" || self.joints.iter().any(|j| &j.id == target) {
                    dependencies.push(format!("joint:{target}"));
                } else {
                    dependencies.push(format!("occurrence:{target}"));
                }
            }
            let key = key_of(&json!({
                "kind":"constraint",
                "id":constraint.id,
                "constraint_kind":constraint.kind,
                "target_a":constraint.target_a,
                "target_b":constraint.target_b,
                "feature_a":constraint.feature_a,
                "feature_b":constraint.feature_b,
                "value":constraint.value,
                "ratio":constraint.ratio,
                "offset":constraint.offset,
                "backlash":constraint.backlash,
            }))?;
            add_node(
                &mut nodes,
                &mut reverse,
                format!("constraint:{}", constraint.id),
                "constraint",
                key,
                dependencies,
            )?;
        }
        for mount in &self.mounts {
            let dependencies = vec![format!("occurrence:{}", mount.occurrence)];
            let key = key_of(&json!({
                "kind":"mount",
                "id":mount.id,
                "occurrence":mount.occurrence,
                "face_ref":mount.face_ref,
                "opening_refs":mount.opening_refs,
                "fastener":mount.fastener,
            }))?;
            add_node(
                &mut nodes,
                &mut reverse,
                format!("mount:{}", mount.id),
                "mount",
                key,
                dependencies,
            )?;
        }
        let plan = Plan {
            plan_version: PLAN_VERSION,
            kernel: KERNEL_ID.into(),
            units: "mm".into(),
            document_digest: digest.clone(),
            parameters: parameters
                .iter()
                .map(|(name, value)| {
                    (
                        name.clone(),
                        serde_json::to_value(value).unwrap_or(Value::Null),
                    )
                })
                .collect(),
            parts: plan_parts,
            occurrences: plan_occurrences,
            outputs: plan_outputs,
            joints: self.joints.clone(),
            constraints: self.constraints.clone(),
            mounts: self.mounts.clone(),
            assembly: if self.mates.is_empty()
                && self.joints.is_empty()
                && self.constraints.is_empty()
            {
                None
            } else {
                Some(assembly_report.to_json())
            },
        };
        Ok(Compiled {
            source_placements: BTreeMap::new(),
            digest,
            parameters,
            plan,
            nodes,
            reverse,
        })
    }

    /// Inspect every semantic reference across parts, annotations/dimensions,
    /// frames, mates and mounts, returning repair candidates for broken or
    /// suppressed bindings.
    pub fn diagnose_references(&self) -> Vec<ReferenceDiagnostic> {
        let mut out = Vec::new();
        for part in &self.parts {
            for reference in &part.references {
                let feature = part.features.iter().find(|f| f.id == reference.feature);
                let candidates: Vec<String> = feature
                    .and_then(|f| registry::operation(&f.kind))
                    .map(|spec| spec.roles.iter().map(|r| (*r).to_string()).collect())
                    .unwrap_or_default();
                let (status, message) = match feature {
                    None => (
                        "broken".to_string(),
                        format!(
                            "Reference `{}` targets missing feature `{}`",
                            reference.id, reference.feature
                        ),
                    ),
                    Some(f) if f.suppressed => (
                        "suppressed".to_string(),
                        format!(
                            "Reference `{}` targets suppressed feature `{}`",
                            reference.id, reference.feature
                        ),
                    ),
                    Some(_)
                        if !reference.role.is_empty()
                            && !candidates.iter().any(|c| c == &reference.role) =>
                    {
                        (
                            "broken".to_string(),
                            format!(
                                "Reference `{}` role `{}` is not published by `{}`",
                                reference.id, reference.role, reference.feature
                            ),
                        )
                    }
                    Some(_) => (
                        "ok".to_string(),
                        format!(
                            "Reference `{}` resolves to `{}/{}`",
                            reference.id, reference.feature, reference.role
                        ),
                    ),
                };
                out.push(ReferenceDiagnostic {
                    scope: "part_reference".into(),
                    owner: part.id.clone(),
                    id: reference.id.clone(),
                    target: format!("{}/{}", reference.feature, reference.role),
                    status,
                    candidates,
                    message,
                });
            }
        }
        for annotation in &self.annotations {
            if let Some(part_id) = &annotation.part {
                let exists = self.parts.iter().any(|p| &p.id == part_id);
                out.push(ReferenceDiagnostic {
                    scope: "annotation".into(),
                    owner: annotation.id.clone(),
                    id: annotation.id.clone(),
                    target: part_id.clone(),
                    status: if exists { "ok" } else { "broken" }.into(),
                    candidates: self.parts.iter().map(|p| p.id.clone()).collect(),
                    message: if exists {
                        format!("Annotation `{}` bound to part `{part_id}`", annotation.id)
                    } else {
                        format!(
                            "Annotation `{}` targets missing part `{part_id}`",
                            annotation.id
                        )
                    },
                });
            }
        }
        for mate in &self.mates {
            for (side, occ_id, feat_ref) in [
                ("moving", &mate.moving, &mate.moving_feature),
                ("fixed", &mate.fixed, &mate.fixed_feature),
            ] {
                let Some(feat_ref) = feat_ref else { continue };
                let Some(occ) = self.occurrences.iter().find(|o| &o.id == occ_id) else {
                    continue;
                };
                let Some(part) = self.parts.iter().find(|p| p.id == occ.part) else {
                    continue;
                };
                let feat_id = feat_ref.split('/').next().unwrap_or(feat_ref.as_str());
                let matched_feat = part.features.iter().find(|f| f.id == feat_id);
                let matched_ref = part.references.iter().find(|r| r.id == *feat_ref);
                let candidates = part
                    .features
                    .iter()
                    .flat_map(|f| {
                        registry::operation(&f.kind)
                            .map(|spec| {
                                spec.roles
                                    .iter()
                                    .map(|r| format!("{}/{r}", f.id))
                                    .collect::<Vec<_>>()
                            })
                            .unwrap_or_default()
                    })
                    .collect();
                let ok = matched_feat.is_some_and(|f| !f.suppressed) || matched_ref.is_some();
                out.push(ReferenceDiagnostic {
                    scope: format!("mate_{side}"),
                    owner: mate.id.clone(),
                    id: mate.id.clone(),
                    target: feat_ref.clone(),
                    status: if ok { "ok" } else { "broken" }.into(),
                    candidates,
                    message: if ok {
                        format!("Mate `{}` {side} feature `{feat_ref}` resolved", mate.id)
                    } else {
                        format!(
                            "Mate `{}` {side} feature `{feat_ref}` could not be resolved",
                            mate.id
                        )
                    },
                });
            }
        }
        out
    }
}

// ---------------------------------------------------------------------------
// Reuse measurement and bounded checkpoints (C06)
// ---------------------------------------------------------------------------

use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};

static COMPILES: AtomicU64 = AtomicU64::new(0);
static PART_KEYS_SEEN: AtomicU64 = AtomicU64::new(0);
static PART_KEY_REUSES: AtomicU64 = AtomicU64::new(0);
static GENERATOR_EXPANSION_CACHE_HITS: AtomicU64 = AtomicU64::new(0);
static GENERATOR_EXPANSIONS: AtomicU64 = AtomicU64::new(0);

/// Bounded process-level set of part keys already compiled. Hitting an entry
/// means the identical part geometry was produced before, which is the reuse
/// the kernel can be asked for.
fn part_key_cache() -> &'static std::sync::Mutex<std::collections::BTreeMap<String, u64>> {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<std::collections::BTreeMap<String, u64>>> =
        std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::BTreeMap::new()))
}

/// Record one compiled part key and count whether it was already known.
pub(super) fn record_part_key(key: &str) {
    PART_KEYS_SEEN.fetch_add(1, AtomicOrdering::SeqCst);
    if let Ok(mut cache) = part_key_cache().lock() {
        if cache.contains_key(key) {
            PART_KEY_REUSES.fetch_add(1, AtomicOrdering::SeqCst);
        }
        let tick = COMPILES.load(AtomicOrdering::SeqCst);
        cache.insert(key.to_owned(), tick);
        // Bound the counter cache; the oldest part key is evicted first.
        while cache.len() > 512 {
            if let Some(oldest) = cache
                .iter()
                .min_by_key(|(_, tick)| **tick)
                .map(|(key, _)| key.clone())
            {
                cache.remove(&oldest);
            } else {
                break;
            }
        }
    }
}

pub(super) fn record_compile() {
    COMPILES.fetch_add(1, AtomicOrdering::SeqCst);
}

pub(super) fn record_generator_expansion(cached: bool) {
    GENERATOR_EXPANSIONS.fetch_add(1, AtomicOrdering::SeqCst);
    if cached {
        GENERATOR_EXPANSION_CACHE_HITS.fetch_add(1, AtomicOrdering::SeqCst);
    }
}

/// Current reuse counters. Measurements only: they never influence a key, a
/// plan or a cache decision.
pub fn reuse_counters() -> Value {
    json!({
        "compiles": COMPILES.load(AtomicOrdering::SeqCst),
        "part_keys": PART_KEYS_SEEN.load(AtomicOrdering::SeqCst),
        "part_key_reuses": PART_KEY_REUSES.load(AtomicOrdering::SeqCst),
        "generator_expansions": GENERATOR_EXPANSIONS.load(AtomicOrdering::SeqCst),
        "generator_expansion_cache_hits": GENERATOR_EXPANSION_CACHE_HITS.load(AtomicOrdering::SeqCst),
    })
}

pub fn reset_reuse_counters() {
    COMPILES.store(0, AtomicOrdering::SeqCst);
    PART_KEYS_SEEN.store(0, AtomicOrdering::SeqCst);
    PART_KEY_REUSES.store(0, AtomicOrdering::SeqCst);
    GENERATOR_EXPANSIONS.store(0, AtomicOrdering::SeqCst);
    GENERATOR_EXPANSION_CACHE_HITS.store(0, AtomicOrdering::SeqCst);
    if let Ok(mut cache) = part_key_cache().lock() {
        cache.clear();
    }
}
