# Cadpad

A macOS app for building 3D models with AI. Describe a part, inspect it, ask for changes, and export STEP or STL. New models are native `.cadpad` documents evaluated by a bundled pure-Rust native worker. Local modeling does not require Python, Homebrew or network access. Older CadQuery Python projects can be converted with the migration assistant; Cadpad no longer runs them.

Still a work in progress.

## Run it

You'll need Rust, Node.js and npm, and the Xcode Command Line Tools.

```sh
npm ci
make dev
```

`make dev` compiles the pure-Rust native worker and starts the desktop app. `npm run desktop` runs the same target.

The first build compiles the Rust workspace once; later builds are incremental.

## Native models

New scratchpads and Explorer → **New Model** create native `.cadpad` documents: bounded JSON parameters, ordered typed features and occurrences, evaluated by a bundled pure-Rust native worker. Native models need no project environment and reopen from the saved project folder. Box, cylinder, sphere, cone, holes, counterbores, countersinks, pockets, fillets, chamfers, shells, offsets, add/cut/intersect/split booleans, per-instance poses, linear/circular occurrence patterns, mirrors, materials, exact face/edge inspection and STEP/STL export are supported. Fillet and chamfer edges are selected by keyword or by face-role queries: `{"between":["feat:base/top","feat:hole/wall"],"count":1}` (edges shared by two named faces, here the plate rim), `{"of":"feat:base/x_max"}` / `{"of":"feat:base/top"}` (every boundary edge of a named face), and `{"of":"feat:base/top","keyword":"top"}` (that face's boundary filtered by an edge keyword), with an optional exact `count`; `native_graph` lists each feature's published face roles under `face_roles`. A query that resolves no edges fails with `EDGE_QUERY_MISSING` and a `count` mismatch fails with `EDGE_QUERY_AMBIGUOUS`; see [native schema](docs/native-procedural-schema.md#edge-query-grammar-s1). The assistant edits them through `get_native_document`, `native_graph`, `native_schema` and `edit_native`; see [native modeling](NATIVE-MODELING.md).

Building the native worker needs only the Rust toolchain:

```sh
cargo build --locked -p cadpad-candidate-worker --bin cadpad-native-worker
```

`make native` builds the worker together with the core and MCP binaries. Release builds run in the `Draft release` workflow (`.github/workflows/release.yml`). See [moving from Python projects](MIGRATING.md) for the export-and-recreate path and what does not carry over.

## Use it

Create a project (`Cmd+N`) or open an existing project folder (`Cmd+O`). Opening a folder of CadQuery `.py` files offers to migrate it to native models. Choose an LLM backend in **Settings** (`Cmd+,`), then open the **Assistant** and describe what you want to make.

Click a model in the **Explorer** to build it. Click faces and edges to inspect them, use `Cmd+0` to fit the view, and `Cmd+R` to rebuild. Save with `Cmd+S` and export through **File → Export**.

You can work without an assistant, too. To connect an external agent, copy the MCP config from **Settings → External agents** and keep Cadpad running.

Model discovery can miss entries or include helpers; building one confirms whether it produces geometry.

## LLM support

The built-in Assistant supports these backends:

| Backend | Authentication | Model selection |
| --- | --- | --- |
| Claude Code CLI (`claude`) | Sign in with `claude auth login` | Aliases discovered from CLI help, with fallback aliases; custom IDs supported |
| Codex CLI (`codex`) | Sign in with `codex login` | Catalog from `codex debug models`; custom IDs supported |
| Cursor CLI (`cursor-agent` or `agent`) | Sign in with `agent login` | Catalog from `--list-models`; custom IDs supported |
| OpenCode CLI (`opencode`, version 2+) | Existing OpenCode provider configuration and accounts; use `opencode auth login` to connect a provider | Catalog from `opencode models`; custom `provider/model#variant` IDs supported |
| Antigravity CLI (`agy`) | Sign in by running `agy`, or configure a Gemini API key in Antigravity | Catalog from `agy models`; custom IDs supported |
| Anthropic API | API key saved in the system keychain | Catalog from the Anthropic Models API; an explicit model ID is required |
| OpenRouter API | OpenRouter API key saved in the system keychain | Catalog from the OpenRouter Models API (tool-capable models); an explicit model ID is required |

Install and authenticate a CLI before selecting it in Settings. Cadpad must be able to find its executable on `PATH`. CLI backends use the CLI's existing account and configuration; Cadpad supplies its modeling tools through MCP. OpenCode uses global configuration and runs a private server for each turn. Antigravity receives a private workspace MCP configuration for each turn. Providers and local models configured in OpenCode are usable when OpenCode exposes them; the selected model must support the tool calls needed for modeling. Direct API integration is available for Anthropic and OpenRouter.

For CLIs, **Provider default** leaves model choice to the harness. A selected model is passed to new turns with `--model`. **Custom model ID** remains available when catalog discovery fails or misses a model. Model pickers can be searched by displayed name or model ID. Discovery does not guarantee that your account can use every listed model, and Claude's aliases are not an account-specific catalog. Settings currently saves one backend/model pair, rather than remembering a separate choice for each harness.

All backends can read project source, stage edits, build geometry, inspect results, and export through Cadpad's tools. The Assistant displays text, reasoning, and tool activity when the backend reports them, and supports stopping a turn. OpenCode reports tool activity after each tool finishes. CLI turns start fresh harness sessions with recent conversation text supplied as context. Selection references are passed as text; automatic reference screenshot attachments currently go to the direct API backends (Anthropic and OpenRouter). CLI agents can request viewport captures through MCP, subject to the harness and model's image support.

Agents can use `capture_views` for up to four labeled angles (isometric, front, right, and top by default). Set `single=true` for a standalone screenshot using the current camera, a named preset, or an explicit camera. For a before/after comparison, capture before editing, then pass the returned `capture_id` to `compare_views` after building. Comparisons reuse the original cameras and return paired images with revision and pose context. Captures require the open desktop viewport and are temporary: the last eight sets are retained in memory, scoped to the originating tool session. Built-in Assistant sessions end with each turn, so capture and compare within the same request. Screenshots support visual checks; use exact inspection for measurements.

Saving changes to a bound project folder is detected automatically. Agents that edit project files or managed STL assets outside Cadpad can call `redraw_canvas` to re-present the viewport and re-check the folder; external reloads and builds finish asynchronously, so poll `get_project` for the new revision before capturing.

Other agents can connect through **Settings → External agents** using the supplied MCP configuration. This exposes Cadpad's tools to an MCP-compatible client without adding that client's harness to the built-in Assistant.

Use `export_stl` to save binary STL files from a committed revision directly into a saved project. Pass `workspace_id`, `revision`, and an `outputs` list such as `[{"path":"parts/bolt.stl","instance_id":"bolt"},{"path":"assembly.stl"}]`. Use instance IDs from `get_project` to export individual parts in local coordinates. An output without an instance ID exports the posed assembly. Set `directory` to a project-relative folder to use a shared destination for the batch. Supply the current `pose_version` for mechanisms. Parent directories must exist, and each file result reports whether it was saved. Use `export` for downloadable STEP or STL files.

## Keyboard and menu shortcuts

| Shortcut | Action |
| --- | --- |
| `Cmd+N` / `Cmd+O` | New project / open project |
| `Cmd+S` | Save the current project |
| `Cmd+Z` | Undo the last successful build (when focus is not in a text field) |
| `Cmd+R` | Rebuild the open model |
| `Cmd+0` | Fit the model in the viewport |
| `Cmd+W` | Close the focused tab |
| `Cmd+Shift+[` / `Cmd+Shift+]` | Previous / next tab |
| `Ctrl+Tab` | Switch tabs |
| `Cmd+\` | Split the canvas |
| `Cmd+,` | Settings |

Undo is revision-based: it creates a new revision from the previous successful input state and never discards the geometry currently shown until the replacement builds.

## Troubleshooting

- **New Model is missing.** Run `make dev` (or `make native` before `npm run desktop`); native creation needs the locally built native worker.
- **The native worker cannot start.** Rebuild it with `cargo build --locked -p cadpad-candidate-worker --bin cadpad-native-worker`.
- **A native build failed.** Native errors name the feature and parameter. The previously committed revision stays on screen; repair the draft and build again.
- **A project changed outside Cadpad.** Use **File → Reload** or ask the assistant to call `redraw_canvas`, then wait for the new revision before inspecting.
- **Export is blocked by a dirty or stale revision.** Save/build the model first. Export uses the committed revision, not an unbuilt draft.
- **An assistant cannot see the workspace.** Open the project in the desktop app and connect through **Settings → External agents**.

## Native document example

A minimal native document is human-readable JSON. Export the authoritative schema with the `native_schema` tool or generate the desktop types with `npm run native:types`.

```json
{
  "schema": "cadpad.native/1",
  "version": 1,
  "name": "Bracket",
  "units": "mm",
  "parameters": {
    "width": {"value": 80, "unit": "mm", "minimum": 10, "maximum": 500}
  },
  "parts": [{
    "id": "part:body",
    "name": "body",
    "features": [
      {"id": "feat:base", "kind": "box", "params": {"size": [80, 50, 6]}},
      {"id": "feat:hole", "kind": "hole", "params": {"diameter": 8, "at": [20, 25]}},
      {"id": "feat:rim", "kind": "fillet", "params": {"radius": 1, "edges": [{"between": ["feat:base/top", "feat:hole/wall"], "count": 1}]}}
    ]
  }],
  "occurrences": [{"id": "occ:body", "name": "body", "part": "part:body"}],
  "outputs": [{"id": "out:main", "occurrences": ["occ:body"], "formats": ["step", "stl"]}]
}
```

Expressions can reference parameters, for example `"size": ["width", 50, 6]`. The expression language is bounded: units `mm`, `cm`, `m`, `in`, `deg`, `rad`; functions such as `min`, `max`, `abs`, `sqrt` and trigonometry; no arbitrary code or I/O.

The `edges` query list above selects the plate rim by the faces that meet there: `feat:base/top` and `feat:hole/wall`. Use `{"of":"feat:base/top"}` for every boundary edge of a face and add `"keyword":"top"` to keep only edges matching an edge keyword; `{"between":[...]}` takes the edges shared by two face roles. The result is the union of all queries in the list, and an optional `"count": n` requires that query to resolve to exactly `n` edges. Roles are `<feature-id>/<role>` (for example `feat:base/x_max` or `feat:extrude/inner` for the L profile's inner edge, queried as `{"between":["feat:extrude/inner","feat:extrude/inner"],"count":1}`). Missing matches fail with `EDGE_QUERY_MISSING`; wrong counts fail with `EDGE_QUERY_AMBIGUOUS`. `native_graph` reports each part's published face roles under `face_roles` so queries never guess a role name. The full grammar, examples and failure rules are in [docs/native-procedural-schema.md](docs/native-procedural-schema.md#edge-query-grammar-s1).

## Contributing

Start with [NATIVE-MODELING.md](NATIVE-MODELING.md) for the document/evaluator/worker boundary and [NATIVE-MODELING-TODO.md](NATIVE-MODELING-TODO.md) for the migration ledger. Before opening a change, run the Rust core/native tests, `npm run build`, and `npm run native:types:check`. Add a native fixture or integration test for every new operation; do not mark a TODO item complete without a command or artifact that proves it.

## Development

The app is Tauri + React with a Rust core and a pure-Rust native worker for `.cadpad` models.

- `apps/desktop` — desktop app
- `packages/viewer` — 3D viewer
- `crates/core`, `crates/agent`, `crates/mcp` — core, assistant, and MCP server
- `crates/candidate-worker` — pure-Rust native modeling worker
- `crates/cadpad-kernel` — pure-Rust geometry kernel used by the worker

Checks from the repo root:

```sh
cargo test --locked -p cadpad-core -p cadpad-agent -p cadpad-mcp
cargo clippy --locked -p cadpad-core -p cadpad-agent -p cadpad-mcp --all-targets -- -D warnings
npm run build
npm run test:viewer
npm run test:ui
bash scripts/check_no_occt.sh
cargo check --locked -p cadpad-desktop
```
