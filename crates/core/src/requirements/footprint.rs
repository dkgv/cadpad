//! Per-requirement library footprint: which library items a requirement
//! actually uses, and the digest of each at approval time. Staleness is judged
//! on the footprint, so adding rules or primitives never invalidates an
//! approval that does not use them. `library_version` stays as provenance.
//!
//! Item keys: `rule:<name>`, `primitive:<name>`, `dataset:iso286`,
//! `dataset:fasteners`. A rule's digest covers its definition without
//! `expands_to`: the expansion a requirement really got is captured by the
//! primitives in its footprint.
use super::expand::PrimitiveClaim;
use super::ir::{Requirement, canonical};
use super::library::{Library, library, library_version};
use crate::portable;
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::OnceLock;

/// Item key to digest.
pub type Footprint = BTreeMap<String, String>;

/// Library versions that are ADDITIVE predecessors of the current one: every
/// rule (without `expands_to`), primitive and dataset that existed then is
/// identical now. Legacy approvals (stored before footprints existed) at such a
/// version stay valid unless their requirement now uses one of `added`.
///
/// When the library changes additively next time (items added, nothing else
/// touched): append `(<version before the change>, &[<every item added since
/// it>])` and add the new items to the entries already here. Never add a
/// version whose existing items changed in meaning. New approvals carry a
/// footprint and do not need this table.
pub const ADDITIVE_PREDECESSORS: &[(&str, &[&str])] = &[(
    // The library at the commit that introduced the placed STL primitives.
    "4dcfaf851485a08309fa506b8e408481a055c78f6532ef47d99991e1417528b8",
    &["primitive:placed_overlap", "primitive:placed_clearance"],
)];

fn digest(value: &Value) -> String {
    let mut text = String::new();
    canonical(value, &mut text);
    portable::bytes_hash(text.as_bytes())
}

/// Digest of every item of a library and the reference datasets.
pub(crate) fn item_digests(lib: &Library, iso286: &Value, fasteners: &Value) -> Footprint {
    let mut out = Footprint::new();
    for rule in &lib.rules {
        let mut v = serde_json::to_value(rule).expect("rule serializes");
        if let Some(o) = v.as_object_mut() {
            o.remove("expands_to");
        }
        out.insert(format!("rule:{}", rule.name), digest(&v));
    }
    for p in &lib.primitives {
        let v = serde_json::to_value(p).expect("primitive serializes");
        out.insert(format!("primitive:{}", p.name), digest(&v));
    }
    out.insert("dataset:iso286".into(), digest(iso286));
    out.insert("dataset:fasteners".into(), digest(fasteners));
    out
}

fn current_items() -> &'static Footprint {
    static ITEMS: OnceLock<Footprint> = OnceLock::new();
    ITEMS.get_or_init(|| {
        item_digests(
            library(),
            &super::iso286::reference_data(),
            &super::fasteners::reference_data(),
        )
    })
}

/// Reference datasets a rule reads.
fn datasets_of(rule: &str) -> &'static [&'static str] {
    match rule {
        "fit" => &["dataset:iso286", "dataset:fasteners"],
        "bolted" => &["dataset:fasteners"],
        _ => &[],
    }
}

/// The footprint of a requirement: the rules its claims name, the primitives
/// its expanded plan uses and the datasets those read.
pub fn build(req: &Requirement, primitives: &[PrimitiveClaim]) -> Footprint {
    footprint_in(req, primitives, current_items())
}

fn footprint_in(req: &Requirement, primitives: &[PrimitiveClaim], items: &Footprint) -> Footprint {
    let mut keys: Vec<String> = Vec::new();
    for claim in &req.claims {
        keys.push(format!("rule:{}", claim.rule));
        keys.push(format!("primitive:{}", claim.rule));
        keys.extend(datasets_of(&claim.rule).iter().map(|d| (*d).to_owned()));
    }
    keys.extend(
        primitives
            .iter()
            .map(|p| format!("primitive:{}", p.primitive)),
    );
    keys.into_iter()
        .filter_map(|k| items.get(&k).map(|d| (k.clone(), d.clone())))
        .collect()
}

/// A reason the library changed for one requirement, in words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Drift {
    /// The item concerned (`rule:no_overlap`) or `library`.
    pub at: String,
    pub message: String,
}

fn describe(key: &str) -> (&'static str, String) {
    match key.split_once(':') {
        Some(("rule", name)) => ("rule", name.to_owned()),
        Some(("primitive", name)) => ("primitive", name.to_owned()),
        Some(("dataset", "iso286")) => ("dataset", "ISO 286 tolerance table".into()),
        Some(("dataset", "fasteners")) => ("dataset", "fastener size table".into()),
        _ => ("item", key.to_owned()),
    }
}

fn changed_message(key: &str) -> String {
    match describe(key) {
        ("rule", n) => format!("the definition of the {n} rule changed since approval"),
        ("primitive", n) => format!("the definition of the {n} check changed since approval"),
        (_, n) => format!("the {n} changed since approval"),
    }
}

fn removed_message(key: &str) -> String {
    match describe(key) {
        ("rule", n) => format!("the {n} rule no longer exists"),
        ("primitive", n) => format!("the {n} check no longer exists"),
        (_, n) => format!("the {n} no longer exists"),
    }
}

fn new_use_message(key: &str) -> String {
    match describe(key) {
        ("rule", n) => {
            format!("this requirement now uses the {n} rule, which it did not when approved")
        }
        ("primitive", n) => {
            format!("this requirement now uses the {n} check, which it did not when approved")
        }
        (_, n) => format!("this requirement now uses the {n}, which it did not when approved"),
    }
}

/// Why the library makes an approval stale, if it does.
///
/// `approved`: the footprint stored with the approval (`None`: legacy).
/// `current`: the footprint of the requirement's current plan, when known.
pub fn drift(
    approved_version: &str,
    approved: Option<&Footprint>,
    current: Option<&Footprint>,
) -> Vec<Drift> {
    drift_in(
        approved_version,
        approved,
        current,
        current_items(),
        library_version(),
    )
}

fn drift_in(
    approved_version: &str,
    approved: Option<&Footprint>,
    current: Option<&Footprint>,
    items: &Footprint,
    version: &str,
) -> Vec<Drift> {
    let mut out = Vec::new();
    let new_use = |out: &mut Vec<Drift>, key: &str| {
        out.push(Drift {
            at: key.to_owned(),
            message: new_use_message(key),
        })
    };
    match approved {
        Some(approved) => {
            for (key, was) in approved {
                match items.get(key) {
                    None => out.push(Drift {
                        at: key.clone(),
                        message: removed_message(key),
                    }),
                    Some(now) if now != was => out.push(Drift {
                        at: key.clone(),
                        message: changed_message(key),
                    }),
                    Some(_) => {}
                }
            }
            for key in current.into_iter().flat_map(|c| c.keys()) {
                if !approved.contains_key(key) {
                    new_use(&mut out, key);
                }
            }
        }
        None if approved_version == version => {}
        None => match ADDITIVE_PREDECESSORS
            .iter()
            .find(|(v, _)| *v == approved_version)
        {
            Some((_, added)) => {
                for key in current.into_iter().flat_map(|c| c.keys()) {
                    if added.contains(&key.as_str()) {
                        new_use(&mut out, key);
                    }
                }
            }
            None => out.push(Drift {
                at: "library".into(),
                message: "Cadpad's rule definitions changed since this was approved".into(),
            }),
        },
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const HEAD: &str = "4dcfaf851485a08309fa506b8e408481a055c78f6532ef47d99991e1417528b8";

    fn req(rules: &[&str]) -> Requirement {
        let claims: Vec<Value> = rules
            .iter()
            .enumerate()
            .map(|(i, r)| json!({"id": format!("c{i}"), "rule": r}))
            .collect();
        serde_json::from_value(json!({
            "ir_version": 1, "id": "r", "name": "r", "text": "t", "claims": claims
        }))
        .expect("requirement")
    }

    fn items_of(lib: &Library) -> Footprint {
        item_digests(
            lib,
            &super::super::iso286::reference_data(),
            &super::super::fasteners::reference_data(),
        )
    }

    fn fp(rules: &[&str], prims: &[&str], items: &Footprint) -> Footprint {
        let mut keys: Footprint = Footprint::new();
        for k in rules
            .iter()
            .map(|r| format!("rule:{r}"))
            .chain(prims.iter().map(|p| format!("primitive:{p}")))
        {
            keys.insert(k.clone(), items[&k].clone());
        }
        keys
    }

    /// The library as it was at version `4dcf...`: today's definitions without
    /// the placed primitives, and the old `expands_to` lists.
    fn head_library() -> Library {
        let mut lib = Library::build();
        lib.primitives.retain(|p| !p.name.starts_with("placed_"));
        for rule in &mut lib.rules {
            rule.expands_to.retain(|p| !p.starts_with("placed_"));
        }
        lib
    }

    #[test]
    fn listed_predecessor_is_additive_and_its_added_items_are_exact() {
        let head = head_library();
        // The reconstruction really is the library that version named.
        assert_eq!(
            head.version(),
            HEAD,
            "reconstructed HEAD library must hash to the table key"
        );
        let (_, added) = ADDITIVE_PREDECESSORS
            .iter()
            .find(|(v, _)| *v == HEAD)
            .expect("HEAD is listed");
        let then = items_of(&head);
        let now = items_of(library());
        for (key, digest) in &then {
            assert_eq!(now.get(key), Some(digest), "{key} changed since {HEAD}");
        }
        let new: Vec<&str> = now
            .keys()
            .filter(|k| !then.contains_key(*k))
            .map(String::as_str)
            .collect();
        let mut listed = added.to_vec();
        listed.sort_unstable();
        assert_eq!(new, listed);
    }

    #[test]
    fn footprint_names_rules_primitives_and_datasets_used() {
        let r = req(&["no_overlap", "fit"]);
        let f = footprint_in(&r, &[], current_items());
        assert!(f.contains_key("rule:no_overlap"));
        assert!(f.contains_key("dataset:iso286") && f.contains_key("dataset:fasteners"));
        assert!(!f.contains_key("rule:bolted") && !f.contains_key("primitive:placed_overlap"));
        assert!(f.values().all(|d| d.len() == 64));
    }

    #[test]
    fn rule_digest_ignores_expands_to_but_not_the_definition() {
        let base = items_of(library());
        let mut lib = Library::build();
        lib.rules[0].expands_to.push("interference");
        assert_eq!(items_of(&lib), base);
        lib.rules[0].template = "changed";
        assert_ne!(
            items_of(&lib)[&format!("rule:{}", lib.rules[0].name)],
            base[&format!("rule:{}", lib.rules[0].name)]
        );
    }

    #[test]
    fn unrelated_additions_do_not_stale_an_approval() {
        let before = items_of(library());
        let approved = fp(&["no_overlap"], &["interference"], &before);
        let mut lib = Library::build();
        let mut extra = lib.primitives[0].clone();
        extra.name = "unrelated_primitive";
        lib.primitives.push(extra);
        let mut rule = lib.rules[0].clone();
        rule.name = "unrelated_rule";
        lib.rules.push(rule);
        let after = items_of(&lib);
        let current = fp(&["no_overlap"], &["interference"], &after);
        assert!(drift_in("old", Some(&approved), Some(&current), &after, "new").is_empty());
    }

    #[test]
    fn changed_rule_definition_is_reported_in_words_without_hashes() {
        let before = items_of(library());
        let approved = fp(&["no_overlap"], &["interference"], &before);
        let mut lib = Library::build();
        lib.rules
            .iter_mut()
            .find(|r| r.name == "no_overlap")
            .unwrap()
            .summary = "different";
        let after = items_of(&lib);
        let d = drift_in("old", Some(&approved), None, &after, "new");
        assert_eq!(
            d,
            vec![Drift {
                at: "rule:no_overlap".into(),
                message: "the definition of the no_overlap rule changed since approval".into()
            }]
        );
        let mut iso = super::super::iso286::reference_data();
        iso["it_grades_um"][2][2] = json!(15.1);
        let with_iso = item_digests(library(), &iso, &super::super::fasteners::reference_data());
        let mut approved = approved;
        approved.insert("dataset:iso286".into(), before["dataset:iso286"].clone());
        let d = drift_in("old", Some(&approved), None, &with_iso, "new");
        assert_eq!(
            d[0].message,
            "the ISO 286 tolerance table changed since approval"
        );
        for item in &d {
            assert!(!item.message.split_whitespace().any(|w| w.len() >= 32));
        }
    }

    #[test]
    fn plan_gaining_a_primitive_needs_review() {
        let items = items_of(library());
        let approved = fp(&["no_overlap"], &["interference"], &items);
        let current = fp(&["no_overlap"], &["interference", "placed_overlap"], &items);
        let d = drift_in("old", Some(&approved), Some(&current), &items, "new");
        assert_eq!(d.len(), 1);
        assert_eq!(
            d[0].message,
            "this requirement now uses the placed_overlap check, which it did not when approved"
        );
    }

    #[test]
    fn legacy_approvals_use_the_additive_table() {
        let items = items_of(library());
        let plain = fp(&["no_overlap"], &["interference"], &items);
        let placed = fp(&["no_overlap"], &["interference", "placed_overlap"], &items);
        assert!(drift_in(HEAD, None, Some(&plain), &items, "new").is_empty());
        assert!(drift_in("new", None, Some(&placed), &items, "new").is_empty());
        let d = drift_in(HEAD, None, Some(&placed), &items, "new");
        assert_eq!(d.len(), 1);
        assert!(d[0].message.contains("placed_overlap"));
        let d = drift_in("unknown", None, Some(&plain), &items, "new");
        assert_eq!(
            d,
            vec![Drift {
                at: "library".into(),
                message: "Cadpad's rule definitions changed since this was approved".into()
            }]
        );
    }
}
