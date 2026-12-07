//! How a claim is checked when its parts come from one or more models, and
//! what can be checked between given models.
//!
//! [`route`] is the one place that decides it: the compiler's type check
//! uses it to accept or refuse a claim, and `list_checks_between_models`
//! asks it about every rule and primitive of the library with the given
//! models on the claim's part arguments. So the answer the agent gets is
//! the compiler's own, for every rule, without a list kept by hand.
use super::ir::{Arg, Claim, ModelRef, PartName, PartRef};
use super::library::{ArgKind, ArgSpec, library};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// How a claim over `models` is checked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Route {
    /// Every part is in one model: checked in that model's scene.
    OneModel,
    /// The check reads each part in its own model and relates them itself
    /// (it solves its own seat), so no placement or assembly is needed.
    SpansModels,
    /// Between a model file (STL or STEP) and another model: checked on the
    /// meshes once the models are placed together.
    PlacedTogether,
    /// Not checkable across these models as written. `assembly` is true
    /// when an assembly placing them together would make it checkable.
    Refused { message: String, assembly: bool },
}

/// The primitive a claim computes: its rule, or for `measure` its `fn`.
fn computed(claim: &Claim) -> &str {
    match (claim.rule.as_str(), claim.args.get("fn")) {
        ("measure", Some(Arg::Text(name))) => name,
        (rule, _) => rule,
    }
}

/// Primitives that read each side in its own model and solve how they
/// meet. They have no one scene, so a draft of them has nothing to preview
/// before it runs.
pub fn spans_models_primitive(name: &str) -> bool {
    matches!(name, "mounts" | "mount_fit")
}

/// Checks that read each side in its own model and solve how they meet.
pub fn spans_models(claim: &Claim) -> bool {
    spans_models_primitive(computed(claim))
}

fn label(m: &ModelRef) -> String {
    let file = m.entry.rsplit('/').next().unwrap_or(&m.entry);
    if m.builder == "$file" {
        file.to_string()
    } else {
        format!("{} ({file})", m.builder)
    }
}

/// How `claim`, whose parts are in `models`, is checked.
pub fn route(claim: &Claim, models: &BTreeSet<ModelRef>) -> Route {
    if super::placed::is_placed_claim(claim) {
        return Route::PlacedTogether;
    }
    if models.len() <= 1 {
        return Route::OneModel;
    }
    if spans_models(claim) {
        return Route::SpansModels;
    }
    let names: Vec<String> = models.iter().map(label).collect();
    let mesh_only = super::placed::all_mesh(models);
    let placeable_rules: Vec<&str> = library()
        .rules
        .iter()
        .map(|r| r.name)
        .filter(|r| super::placed::side_args(r).is_some())
        .collect();
    let message = if mesh_only {
        format!(
            "{} are separate mesh files; claims between them are checked on the meshes for a single {} between one part of each (this rule or these arguments are not supported)",
            names.join(" and "),
            placeable_rules.join(", ")
        )
    } else {
        format!(
            "{} are in different models, so they need an assembly that places them together",
            names.join(" and ")
        )
    };
    Route::Refused {
        message,
        assembly: !mesh_only,
    }
}

// ---------------------------------------------------------------------------
// `list_checks_between_models`

/// The answer does not depend on a workspace: it is the library and the
/// compiler's routing, so none is asked for.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ChecksBetweenArgs {
    /// The models the requirement is about (`entry` and `builder`, as in
    /// the requirement's chips; `$file` for a model file), one or more.
    pub models: Vec<ModelRef>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum How {
    /// In one model's scene.
    OneModel,
    /// The check relates the parts itself, each read in its own model.
    SpansModels,
    /// On the meshes, once the models are placed together.
    PlacedTogether,
}

#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct CheckOption {
    /// The library rule, or `measure` for a primitive.
    pub rule: String,
    /// For `measure`: the primitive (`fn`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub function: Option<String>,
    pub summary: String,
    /// The print template: what the check says.
    pub template: String,
    /// Whether a claim of this rule between parts of these models compiles
    /// as far as how the models meet (binding parts and values comes later).
    pub checkable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub how: Option<How>,
    /// Why it is not checkable, in the compiler's words.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Not checkable as is, but an assembly placing the models together
    /// would make it checkable.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub with_assembly: bool,
}

#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct ChecksReply {
    pub models: Vec<ModelRef>,
    /// Every rule and primitive of the library, checkable ones first.
    pub checks: Vec<CheckOption>,
}

fn takes_parts(kind: &ArgKind) -> bool {
    match kind {
        ArgKind::Parts { .. } | ArgKind::Entities { .. } => true,
        ArgKind::OneOf { kinds } => kinds.iter().any(takes_parts),
        _ => false,
    }
}

/// A claim of `rule` with the models on its part arguments in turn (the
/// first part argument gets the first model, and so on, wrapping), and
/// whether every model got a place. Other arguments are left out: only how
/// the models meet is asked.
fn probe(
    rule: &str,
    function: Option<&str>,
    args: &[ArgSpec],
    models: &[ModelRef],
) -> (Claim, bool) {
    let mut claim = Claim {
        id: "probe".into(),
        rule: rule.into(),
        args: Default::default(),
        quantifier: Default::default(),
        span: None,
        source: Default::default(),
        note: None,
        pins: Vec::new(),
        placement: Default::default(),
        placement_faces: Vec::new(),
    };
    if let Some(f) = function {
        claim.args.insert("fn".into(), Arg::Text(f.into()));
    }
    let mut used = 0usize;
    for spec in args.iter().filter(|s| takes_parts(&s.kind)) {
        let model = models[used % models.len()].clone();
        let part = PartName::Name(label(&model));
        claim.args.insert(
            spec.name.into(),
            Arg::Part(PartRef {
                model,
                part,
                instance: None,
            }),
        );
        used += 1;
    }
    (claim, used >= models.len())
}

fn option(
    rule: &str,
    function: Option<&str>,
    summary: &str,
    template: &str,
    available: bool,
    args: &[ArgSpec],
    models: &[ModelRef],
) -> CheckOption {
    let mut out = CheckOption {
        rule: rule.into(),
        function: function.map(Into::into),
        summary: summary.into(),
        template: template.into(),
        checkable: false,
        how: None,
        reason: None,
        with_assembly: false,
    };
    if !available {
        out.reason = Some("not available yet: the checks it needs do not exist".into());
        return out;
    }
    let (claim, all_used) = probe(rule, function, args, models);
    if !all_used {
        out.reason = Some(format!(
            "it takes parts in {} argument(s), fewer than the {} models given",
            args.iter().filter(|s| takes_parts(&s.kind)).count(),
            models.len()
        ));
        return out;
    }
    let set: BTreeSet<ModelRef> = models.iter().cloned().collect();
    match route(&claim, &set) {
        Route::OneModel => (out.checkable, out.how) = (true, Some(How::OneModel)),
        Route::SpansModels => (out.checkable, out.how) = (true, Some(How::SpansModels)),
        Route::PlacedTogether => (out.checkable, out.how) = (true, Some(How::PlacedTogether)),
        Route::Refused { message, assembly } => {
            out.reason = Some(message);
            out.with_assembly = assembly;
        }
    }
    out
}

/// What can be checked between `models` (see the module docs).
pub fn checks_between(models: &[ModelRef]) -> Result<ChecksReply, String> {
    if models.is_empty() {
        return Err("give at least one model".into());
    }
    let lib = library();
    let mut checks: Vec<CheckOption> = lib
        .rules
        .iter()
        .map(|r| {
            option(
                r.name,
                None,
                r.summary,
                r.template,
                r.available,
                &r.args,
                models,
            )
        })
        .chain(lib.primitives.iter().map(|p| {
            option(
                "measure",
                Some(p.name),
                p.summary,
                p.template,
                true,
                &p.args,
                models,
            )
        }))
        .collect();
    // Checkable first, then those an assembly would make checkable; stable.
    checks.sort_by_key(|c| (!c.checkable, !c.with_assembly));
    Ok(ChecksReply {
        models: models.to_vec(),
        checks,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(entry: &str, builder: &str) -> ModelRef {
        ModelRef {
            entry: entry.into(),
            builder: builder.into(),
        }
    }

    fn find<'a>(r: &'a ChecksReply, rule: &str, function: Option<&str>) -> &'a CheckOption {
        r.checks
            .iter()
            .find(|c| c.rule == rule && c.function.as_deref() == function)
            .unwrap()
    }

    #[test]
    fn a_model_file_and_a_code_model() {
        let r = checks_between(&[m("beam_near.stl", "$file"), m("frame.py", "slab5")]).unwrap();
        assert_eq!(find(&r, "mounts", None).how, Some(How::SpansModels));
        assert_eq!(find(&r, "no_overlap", None).how, Some(How::PlacedTogether));
        assert!(find(&r, "measure", Some("mount_fit")).checkable);
    }

    #[test]
    fn one_model_takes_every_rule_that_relates_parts() {
        let r = checks_between(&[m("frame.py", "slab5")]).unwrap();
        assert_eq!(find(&r, "no_overlap", None).how, Some(How::OneModel));
    }
}
