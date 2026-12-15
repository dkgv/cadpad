//! The whole compiler on one requirement (spec §2): bind, check provenance,
//! typecheck, coverage, expand, link, plan, print. Pure: the build snapshot
//! and settings come in, everything else comes out.
use super::assembly::{assembly_report, verify_covers};
use super::bind::{Bindings, bind};
use super::coverage::{check_coverage, check_vague};
use super::diagnostics::{Diagnostic, DiagnosticCode};
use super::expand::{PrimitiveClaim, expand_requirement};
use super::ir::Requirement;
use super::manifest::{Manifest, link};
use super::plan::{Plan, plan, unused_allowances};
use super::print::{Print, print_requirement};
use super::provenance::{Downgrade, check_provenance};
use super::settings::ProjectSettings;
use super::snapshot::WorkspaceSnapshot;
use super::typecheck::typecheck;
use serde::Serialize;

/// Content hashes of what the user approves (P1.43).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Hashes {
    pub requirement: String,
    pub manifest: String,
    pub plan: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct Compiled {
    /// The IR after provenance downgrades: this is what is hashed and printed.
    pub requirement: Requirement,
    pub diagnostics: Vec<Diagnostic>,
    pub downgrades: Vec<Downgrade>,
    pub bindings: Bindings,
    pub primitives: Vec<PrimitiveClaim>,
    /// Present only when there are no errors.
    pub manifest: Option<Manifest>,
    pub plan: Option<Plan>,
    pub print: Option<Print>,
    pub hashes: Option<Hashes>,
}

impl Compiled {
    pub fn has_errors(&self) -> bool {
        self.diagnostics.iter().any(Diagnostic::is_error)
    }
}

/// Compile one requirement against a workspace snapshot.
pub fn compile(
    req: &Requirement,
    snap: &WorkspaceSnapshot,
    settings: &ProjectSettings,
) -> Compiled {
    // "Fits in the slot" between separate models: `inside` is rewritten to
    // `no_overlap` before anything reads the claims.
    let mut normalized = super::placed::normalize_fits(req);
    // Faces the claims rely on are captured (first compile) or found again
    // (every compile) by identity; one that cannot be is an error.
    let face_errors = super::placed::identify::identify_faces(&mut normalized, snap);
    let req = &normalized;
    let (bindings, mut diagnostics) = bind(req, snap);
    diagnostics.extend(face_errors);
    let (requirement, downgrades) = check_provenance(req, &bindings, snap, settings);
    diagnostics.extend(settings.validate());
    diagnostics.extend(typecheck(&requirement, &bindings, snap, settings));
    diagnostics.extend(check_vague(&requirement));
    diagnostics.extend(check_coverage(&requirement, &bindings));
    diagnostics.extend(
        requirement
            .unsupported
            .iter()
            .enumerate()
            .map(|(index, item)| {
                let mut reason = item.reason.clone();
                if let Some(super::ir::UnverifiedRelationship::ThreadEngagement {
                    screw,
                    threaded_part,
                    ..
                }) = &item.relationship
                    && let Some(world) = snap.placements.as_deref()
                    && super::placed::assembly_pose::has_thread_evidence(
                        world,
                        screw,
                        threaded_part,
                    )
                {
                    reason.push_str(
                        " A fitted thread mate was found at the assembly's stored reference pose.",
                    );
                }
                Diagnostic::new(
                    DiagnosticCode::WRequirementUnverified,
                    format!("unsupported[{index}]"),
                    reason,
                )
                .with_span(Some(item.span))
            }),
    );
    // Assemblies (spec §3.2): chip mappings are verified against the build,
    // and placements the claims rely on are re-checked as inferred seating.
    diagnostics.extend(verify_covers(&requirement, &bindings, snap));
    let assembly = assembly_report(&requirement, &bindings, snap);
    diagnostics.extend(assembly.diagnostics.clone());
    // A diagnostic can come from two stages (e.g. a missing set): keep one.
    let mut seen = std::collections::BTreeSet::new();
    diagnostics.retain(|d| seen.insert((d.code, d.at.clone(), d.message.clone())));

    let mut out = Compiled {
        requirement,
        diagnostics,
        downgrades,
        bindings,
        primitives: vec![],
        manifest: None,
        plan: None,
        print: None,
        hashes: None,
    };
    if out.has_errors() {
        return out;
    }
    // Compiler-added claims are part of the IR the user reviews and approves
    // (spec §2.2 "automate and hide; never unrecord").
    out.requirement.claims.extend(assembly.claims);
    match expand_requirement(&out.requirement, settings) {
        Ok(p) => out.primitives = p,
        Err(e) => {
            out.diagnostics.extend(e);
            return out;
        }
    }
    let manifest = link(
        &out.requirement,
        &out.bindings,
        &out.primitives,
        settings,
        snap,
    );
    match plan(&out.requirement, &out.primitives, &out.bindings, &manifest) {
        Ok(mut p) => {
            // Results of claims between placed STL files depend on the
            // placement records: they are part of the plan.
            p.requires.placements =
                super::placed::resolve::dependency_digests(&out.requirement, snap);
            out.diagnostics
                .extend(unused_allowances(&out.requirement, &p));
            out.print = Some(print_requirement(
                &out.requirement,
                &out.bindings,
                &out.primitives,
                Some(&p),
                settings,
            ));
            out.hashes = Some(Hashes {
                requirement: out.requirement.content_hash(),
                manifest: manifest.content_hash(),
                plan: p.content_hash(),
            });
            out.plan = Some(p);
            out.manifest = Some(manifest);
        }
        Err(e) => out.diagnostics.extend(e),
    }
    out
}
