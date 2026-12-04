# Integration patches (files this work was not allowed to edit)

Everything in `crates/core` that the engine needs is in place and tested. The
four patches below touch files that were off limits. None is needed for the
core tests; each wires an existing entry point to the new functions.

## 1. `crates/core/src/projects.rs`: keep placements current after external edits

`Core::scan_external_changes` is where model files changed outside the app
are noticed. Add one call before the final `Ok(json!(...))` and one field in
the reply. The call reconciles every placement with the files now on disk,
writes only the records that changed, and returns the requirement ids that
depend on them.

```rust
// after the `if inputs.entry_point != ... { changes.insert("project.json" ...) }` block
let placements = self.placements_synced(workspace_id).await?;
Ok(
    json!({"workspace_id":workspace_id,"revision":revision,"changed":changed,"fingerprint":loaded.fingerprint,"changes":changes,"placements":placements}),
)
```

`placements` is
`{"changed_instances":[...],"affected_requirements":[...],"changes":[{"instance","placement","kind","reason"}]}`.
Staleness itself needs no call: a requirement's plan carries the digest of
every placement record it depends on, so its stored result stops matching the
plan the moment a record changes. The next `list_requirements` / compile shows
`needs_placement` (dormant placement, with its reason) or `needs_review`
(placement could not be carried over, with its reason).

The function is `Core::placements_synced` in
`crates/core/src/requirements/placed/commands.rs`; the pure form is
`requirements::placed::sync::placements_changed(dir, &[(id, Requirement)])`.

## 2. Desktop: the user's choice of a placement

The agent tool `place_model` is deliberately limited: it passes
`ChosenBy::Engine`, which the engine only accepts for the single valid
candidate. The user's choice among several goes through a desktop command
(`apps/desktop/**`, off limits here). The core function is:

```rust
core.place_model(
    actor,                 // the user
    workspace_id,
    candidate_id,          // from E_NEEDS_PLACEMENT's choose_placement fix or suggest_placements
    moving,                // fix.moving   (ModelRef)
    fixed,                 // fix.fixed    (FixedRef, as returned)
    ChosenBy::User,        // crate::placements::ChosenBy
).await   // -> PlaceReply { instance, saved, chosen_by, requirements: [{id, ok, diagnostics, print}] }
```

A Tauri command is a thin wrapper, for example:

```rust
#[tauri::command]
async fn place_model_as_user(state: State<'_, AppState>, workspace_id: String,
    candidate_id: String, moving: ModelRef, fixed: FixedRef) -> Result<PlaceReply, String> {
    state.core.place_model("local-user", &workspace_id, candidate_id, moving, fixed,
        cadpad_core::placements::ChosenBy::User).await.map_err(|e| e.to_string())
}
```

(`FixedRef` is `cadpad_core::requirements::placed::candidates::FixedRef`;
`PlaceReply` is `...::placed::commands::PlaceReply`.) The UI shows
`Fix::ChoosePlacement.candidates`: each has `distinguishing` facts, `free`
motion with ranges, `penetration_mm`, `contact_area_mm2` and `valid`; only
valid candidates can be placed. `Fix::ChooseInstance.options[i].edit` is an
`IrEdit` that sets `claims[n].args.<arg>.part.instance`.
`remove_placement` and `list_placements` have `Core::remove_placement` and
`Core::list_placements` the same way.

## 3. `crates/agent/src/runner.rs`: system prompt

Append to the requirements paragraph (after "...apply edit_ir fixes and
propose edit_source changes."), and delete the sentence "A claim that names
parts of more than one model gets an edit_source fix carrying an assembly
skeleton..." only for STL models (the skeleton still applies to code models):

```
A claim between parts of two STL model files is checked on the meshes once the files are placed together. If compile reports E_NEEDS_PLACEMENT, call suggest_placements and show the user the candidates with their distinguishing facts; never choose between several valid candidates yourself: the user chooses in the app. Call place_model only when suggest_placements reports an auto_place candidate (exactly one valid candidate). list_placements shows what is placed; remove_placement refuses while placements or requirements depend on an instance. If a file is placed more than once, E_INSTANCE_AMBIGUOUS carries one fix per instance id with geometric facts: ask the user which one, then set the instance id in the IR. Placements and requirements refer to each other by ids only (inst_..., cand_..., feature ids), never by name. The needs_placement and needs_review statuses carry the placement's own reason: report it.
```

## 4. `crates/agent/src/service.rs` and `crates/agent/src/activity.rs`: activity labels

In both label tables (`service.rs` near line 1636, `activity.rs` near line 33):

```rust
"list_placements" => "Reading placements",
"suggest_placements" => "Finding placements",
"place_model" => "Placing a model",
"remove_placement" => "Removing a placement",
```

and add the four names to the read/write classification list at the top of
`activity.rs` (`list_placements` and `suggest_placements` are read-only;
`place_model` and `remove_placement` write project files).
