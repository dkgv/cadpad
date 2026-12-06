//! Claims across separate model files, evaluated on meshes.
//!
//! A requirement that mentions two model files, STL or STEP ("the nut does
//! not overlap `screw.stl`") needs them placed together first. A STEP file
//! is placed through its tessellation ([`tessellate`]). Placements are
//! project-level records (`crate::placements`), shared by every requirement;
//! a requirement only refers to *placed instances*, by id, never by name.
//!
//! * [`world`]: the project's placements, reconciled and posed, attached to
//!   the compile snapshot.
//! * [`resolve`]: which instance a reference means, the compile diagnostics
//!   (`E_INSTANCE_AMBIGUOUS`, `E_INSTANCE_UNKNOWN`, `E_NEEDS_PLACEMENT`) and
//!   the status of requirements whose placements need attention.
//! * [`candidates`]: the engine's candidate placements between two models
//!   (or a model and a posed assembly), with stable ids, distinguishing
//!   facts and a check of the whole free range.
//! * [`motion`]: the free motion left by a placement's mates, and sampling it.
//! * [`eval`]: `placed_overlap` and `placed_clearance`, measured in Rust on
//!   the meshes with `crate::mates::measure`.
//! * [`commands`]: `list_placements`, `suggest_placements`, `place_model`,
//!   `remove_placement`.
//! * [`fixes`]: applying the user's choice of a placed copy to the saved
//!   draft, and the placement choices of a requirement without a stored fix.
//! * [`sync`]: bookkeeping after files change (`placements_changed`).
pub mod candidates;
pub mod commands;
pub mod eval;
pub mod faces;
pub mod fixes;
pub mod intent;
pub mod motion;
pub mod replay;
pub mod resolve;
pub mod sync;
mod tessellate;
#[cfg(test)]
mod tests;
pub mod world;

use super::ir::{Arg, Claim, FaceRef, ModelRef, PartRef, Requirement};

/// Primitives evaluated here, never by the Python worker.
pub const PRIMITIVES: [&str; 2] = ["placed_overlap", "placed_clearance"];

pub fn is_placed_primitive(name: &str) -> bool {
    PRIMITIVES.contains(&name)
}

/// The two sides of a placed-capable rule, as argument names.
pub fn side_args(rule: &str) -> Option<[&'static str; 2]> {
    match rule {
        "no_overlap" => Some(["a", "b"]),
        "clear_of" => Some(["a", "envelope"]),
        "moves_freely" => Some(["moving", "against"]),
        _ => None,
    }
}

/// A model file placed as a mesh (builder `$file`): an `.stl`, or a STEP
/// file through its tessellation.
pub fn is_mesh_model(model: &ModelRef) -> bool {
    model.builder == "$file"
        && (model.entry.to_ascii_lowercase().ends_with(".stl")
            || crate::placements::is_step_path(&model.entry))
}

/// A code model (a builder of a Python entry), placed through a
/// tessellation of what its builder publishes.
pub fn is_code_model(model: &ModelRef) -> bool {
    model.builder != "$file" && model.entry.to_ascii_lowercase().ends_with(".py")
}

/// A model the placement engine can place: a mesh file or a code model.
pub fn is_placeable_model(model: &ModelRef) -> bool {
    is_mesh_model(model) || is_code_model(model)
}

/// The path placements know a model by: a mesh file's project path, or a
/// code model's `entry#builder`.
pub fn placement_key(model: &ModelRef) -> String {
    if model.builder == "$file" {
        model.entry.clone()
    } else {
        crate::placements::code_key(&model.entry, &model.builder)
    }
}

/// How a placement path reads to the user: the file name, and for a code
/// model other than the default `model` builder, the builder first
/// (`slab5 (frame.py)`). Never an instance id.
pub fn display_name(path: &str) -> String {
    let file = |entry: &str| entry.rsplit('/').next().unwrap_or(entry).to_string();
    match crate::placements::split_code_key(path) {
        Some((entry, "model")) => file(entry),
        Some((entry, builder)) => format!("{builder} ({})", file(entry)),
        None => file(path),
    }
}

/// The model a placement path stands for.
pub fn model_of_key(path: &str) -> ModelRef {
    match crate::placements::split_code_key(path) {
        Some((entry, builder)) => ModelRef {
            entry: entry.to_string(),
            builder: builder.to_string(),
        },
        None => ModelRef {
            entry: path.to_string(),
            builder: "$file".to_string(),
        },
    }
}

/// The part references of both sides of a placed-capable rule, when each
/// side is exactly one part.
pub fn sides_of(claim: &Claim) -> Option<[&PartRef; 2]> {
    let names = side_args(&claim.rule)?;
    let part = |n: &str| match claim.args.get(n) {
        Some(Arg::Part(p)) => Some(p),
        _ => None,
    };
    Some([part(names[0])?, part(names[1])?])
}

/// A claim between two parts of separate models, at least one of them a
/// mesh file (STL or STEP), that are not the same placed instance: its
/// meaning needs the models placed together, so it is checked on the
/// meshes, in Rust. The other side may be a code model ("the nut fits the
/// slot of frame.py"), placed through its tessellation. Two code models are
/// assembled in source instead.
pub fn is_placed_claim(claim: &Claim) -> bool {
    let Some([a, b]) = sides_of(claim) else {
        return false;
    };
    if !is_placeable_model(&a.model)
        || !is_placeable_model(&b.model)
        || !(is_mesh_model(&a.model) || is_mesh_model(&b.model))
    {
        return false;
    }
    a.model != b.model || matches!((&a.instance, &b.instance), (Some(x), Some(y)) if x != y)
}

/// Fill `placement_faces` (and the span) of placed claims from the face chips
/// of the text; see [`normalize_fits`].
fn take_chip_faces(req: &mut Requirement) {
    let chips: Vec<_> = super::bind::parse_chips(&req.text)
        .into_iter()
        .filter(|chip| chip.face.is_some())
        .collect();
    if chips.is_empty() {
        return;
    }
    for claim in &mut req.claims {
        if !claim.placement_faces.is_empty() || !is_placed_claim(claim) {
            continue;
        }
        let Some([a, b]) = sides_of(claim) else {
            continue;
        };
        let (a, b) = (a.model.clone(), b.model.clone());
        let mut faces: Vec<FaceRef> = Vec::new();
        let mut span: Option<[usize; 2]> = claim.span;
        for chip in chips.iter().filter(|c| c.model == a || c.model == b) {
            let face = FaceRef {
                model: chip.model.clone(),
                face: chip.face.clone().unwrap_or_default(),
            };
            if !faces.contains(&face) {
                faces.push(face);
            }
            span = Some(match span {
                Some([s, e]) => [s.min(chip.span[0]), e.max(chip.span[1])],
                None => chip.span,
            });
        }
        if !faces.is_empty() {
            claim.placement_faces = faces;
            claim.span = span;
        }
    }
}

/// Whether every model the claim names is a mesh file (so the BRep
/// "assembly skeleton" suggestion makes no sense for it).
pub fn all_mesh(models: &std::collections::BTreeSet<ModelRef>) -> bool {
    !models.is_empty() && models.iter().all(is_mesh_model)
}

/// An `inside` claim between parts of separate models that are placed
/// together (a nut "fits in the slot" of a frame): placed, the part sits in
/// a cavity of the other, outside its material, so `inside` (inside the
/// other part's material) cannot hold. What is meant is that it sits there
/// without overlapping: `no_overlap`, judged once the models are placed.
/// The rewrite is deterministic and loses nothing (`envelope` becomes `b`,
/// every other field is kept), so the compiler makes it itself instead of
/// asking: the returned requirement is what is bound, checked, printed and
/// hashed, so the user approves exactly what is judged.
///
/// Faces the user picked on the canvas are chips that carry the engine's face
/// id (`face:A=plane_3@entry#builder/part`, resolved by the app when the
/// request is sent). A placed claim with no `placement_faces` takes the faces
/// of the chips on its two models, in text order, without duplicates, so the
/// picked faces decide the placement instead of depending on the drafting
/// assistant to copy them over. The claim's span grows to cover those chips,
/// so they count as understood. Chips without an id are left alone: a face is
/// never invented, and a claim that already names its faces keeps them.
pub fn normalize_fits(req: &Requirement) -> Requirement {
    let mut out = req.clone();
    take_chip_faces(&mut out);
    for claim in &mut out.claims {
        if claim.rule != "inside" {
            continue;
        }
        let mut rewritten = claim.clone();
        rewritten.rule = "no_overlap".to_string();
        let Some(envelope) = rewritten.args.remove("envelope") else {
            continue;
        };
        rewritten.args.insert("b".to_string(), envelope);
        if is_placed_claim(&rewritten) {
            *claim = rewritten;
        }
    }
    out
}

#[cfg(test)]
mod chip_face_tests {
    use super::*;
    use serde_json::json;

    fn requirement(text: &str, faces: serde_json::Value, b_builder: &str) -> Requirement {
        let part = |entry: &str, builder: &str| json!({"part": {"model": {"entry": entry, "builder": builder}, "part": {"name": "p"}}});
        let mut claim = json!({"id": "c1", "rule": "no_overlap", "span": [0, 6],
            "args": {"a": part("nut.stl", "$file"), "b": part("frame.py", b_builder)}});
        if !faces.is_null() {
            claim["placement_faces"] = faces;
        }
        serde_json::from_value(json!({
            "ir_version": 1, "id": "r1", "name": "n", "text": text, "claims": [claim]
        }))
        .unwrap()
    }

    const TEXT: &str = "ensure @[nut.stl](nut.stl#$file) fits @[f](face:A=plane_3@frame.py#slab/model) @[f](face:B=plane_3@frame.py#slab/model) @[f](face:C=plane_7@frame.py#slab/model) @[x](face:D@frame.py#slab/model) @[o](face:E=plane_1@other.stl#$file)";

    #[test]
    fn chip_faces_fill_the_placed_claim_and_its_span() {
        let req = requirement(TEXT, serde_json::Value::Null, "slab");
        let out = normalize_fits(&req);
        let claim = &out.claims[0];
        let model = |entry: &str, builder: &str| ModelRef {
            entry: entry.into(),
            builder: builder.into(),
        };
        assert_eq!(
            claim.placement_faces,
            vec![
                FaceRef {
                    model: model("frame.py", "slab"),
                    face: "plane_3".into()
                },
                FaceRef {
                    model: model("frame.py", "slab"),
                    face: "plane_7".into()
                },
            ]
        );
        // From the claim's own start to the end of the last chip it took.
        let end = TEXT.find(" @[x]").unwrap();
        let end = TEXT[..end].chars().count();
        assert_eq!(claim.span, Some([0, end]));
    }

    #[test]
    fn explicit_faces_and_idless_chips_are_left_alone() {
        let faces = json!([{"model": {"entry": "frame.py", "builder": "slab"}, "face": "plane_9"}]);
        let req = requirement(TEXT, faces, "slab");
        assert_eq!(normalize_fits(&req), req);
        let plain = requirement(
            "ensure @[nut.stl](nut.stl#$file) fits @[f](face:A@frame.py#slab/model)",
            serde_json::Value::Null,
            "slab",
        );
        assert_eq!(normalize_fits(&plain), plain);
    }
}
