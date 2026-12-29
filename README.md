# Cadpad

Cadpad is a desktop app for building 3D models with an AI assistant. You describe a part, inspect it, ask for changes, and export STEP or STL.

Models are saved as `.cadpad` files and evaluated by a pure-Rust worker that ships with the app, so local modelling needs no extra runtimes, package managers, or network connection.

This is still a work in progress. macOS on Apple Silicon is the main platform. Windows 10 22H2 or later and Linux (Ubuntu 22.04 or later, x64) build from the same source, but have not been released yet.

## Getting started

You need Rust, Node.js, npm, and the build tools for your system:

- **macOS:** the Xcode Command Line Tools.
- **Windows:** Visual Studio Build Tools with the C++ workload, CMake, and NASM (or set `AWS_LC_SYS_PREBUILT_NASM=1`).
- **Linux:** a C compiler and `libwebkit2gtk-4.1-dev libgtk-3-dev librsvg2-dev libxdo-dev libdbus-1-dev libssl-dev` (Debian and Ubuntu names).

```sh
npm ci
make dev
```

`make dev` builds the Rust worker and launches the desktop app. The first build takes a while, and later builds are incremental. On Windows, or without `make`, run `npm run desktop:dev` instead.

## Using Cadpad

Create a project with `Cmd+N` or open an existing folder with `Cmd+O`. Choose an assistant backend in **Settings** (`Cmd+,`), open the **Assistant**, and describe what you want to make. Click a model in the **Explorer** to build it, click faces and edges to inspect them, press `Cmd+0` to fit the view, and `Cmd+R` to rebuild. Save with `Cmd+S` and export through **File → Export**.

You can also work without the assistant. To connect an external agent, copy the MCP configuration from **Settings → External agents** and keep Cadpad running. If project files change outside the app, use **File → Reload** to pick up the new state.

## Assistant backends

| Backend | Sign-in |
| --- | --- |
| Claude Code CLI | Run `claude auth login`. |
| Codex CLI | Run `codex login`. |
| Cursor CLI | Run `agent login`. |
| OpenCode CLI (v2+) | Reuse your existing OpenCode provider configuration. |
| Antigravity CLI | Sign in through `agy`, or set a Gemini API key. |
| Anthropic API | Provide an API key, stored in the system keychain. |
| OpenRouter API | Provide an OpenRouter key, stored in the system keychain. |

CLI backends reuse your existing account and configuration, as long as the command is available on your `PATH`. Both API backends require you to pick a model ID explicitly. Every backend can read project files, edit models, build and inspect them, and export results. The assistant can also take viewport screenshots to check its own work, though only the direct API backends attach images automatically.

## Native model files

A `.cadpad` file is readable JSON containing named parameters, a list of typed features such as boxes, holes, fillets, and booleans, and the outputs to export. Expressions can reference parameters and use basic math and units, with no arbitrary code or file access. Features can select fillet and chamfer edges by the faces they connect.

## Keyboard shortcuts

These are the defaults on macOS. Change, remove or reset any of them in **Settings → Shortcuts**.

| Shortcut | Action |
| --- | --- |
| `Cmd+N` / `Cmd+O` | Create a project or open an existing one. |
| `Cmd+S` | Save the current project. |
| `Cmd+Z` | Undo the last successful build, unless focus is in a text field. |
| `Cmd+R` | Rebuild the open model. |
| `Cmd+0` | Fit the model in the viewport. |
| `Cmd+W` | Close the focused tab. |
| `Cmd+Shift+[` / `Cmd+Shift+]` | Switch to the previous or next tab. |
| `Ctrl+Tab` | Cycle through open tabs. |
| `Cmd+\` / `Cmd+Shift+\` | Split the canvas to the right or down. |
| `Cmd+Shift+O` | Quick open a model in the project. |
| `Cmd+,` | Open Settings. |

On Windows and Linux, use `Ctrl` in place of `Cmd`, with these differences:

| Shortcut | Action |
| --- | --- |
| `Ctrl+Page Up` / `Ctrl+Page Down` | Switch to the previous or next tab. |
| `Ctrl+Shift+E` / `Ctrl+Shift+L` / `Ctrl+I` | Show the Explorer, Requirements or Assistant panel. |
| `Ctrl+Shift+A` | Show all parts. |
| `F11` | Full screen. |
| `Alt+F4` (Windows) / `Ctrl+Q` (Linux) | Quit. |

Undo is revision-based. It creates a new revision from the previous good state and keeps the current geometry on screen until the replacement finishes building.

## Troubleshooting

- **New Model is missing.** Run `make dev`, or `make native` before `npm run desktop`, because native creation needs the locally built worker.
- **The native worker will not start.** Rebuild it with `cargo build --locked -p cadpad-candidate-worker --bin cadpad-native-worker`.
- **A build failed.** The error names the feature and parameter. The last good revision stays on screen, so fix the draft and build again.
- **A project changed outside Cadpad.** Use **File → Reload**, then wait for the new revision before inspecting it.
- **Export is blocked.** Save or build the model first, because export uses the committed revision rather than an unbuilt draft.
- **"This Linux kernel does not provide Landlock."** Cadpad only builds models inside a sandbox, which needs Linux 5.13 or later with Landlock enabled. Ubuntu 22.04 and Fedora enable it.
- **API keys cannot be saved on Linux.** Cadpad stores them only in a system keyring such as GNOME Keyring or KWallet. Install one and unlock it.
- **The 3D view is blank on Linux.** Update the graphics driver, then try starting Cadpad with `WEBKIT_DISABLE_DMABUF_RENDERER=1`. This is already set for the NVIDIA driver.
- **Cadpad crashed on Windows or Linux.** `cadpad.log` says when and where in the code, without project content. It is in `%LOCALAPPDATA%\app.cadpad.desktop\logs` or `~/.local/share/app.cadpad.desktop/logs`.
- **An external agent cannot see the workspace.** Open the project in the desktop app and connect through **Settings → External agents**.

## Development

The app is built with Tauri and React, backed by a Rust core and a pure-Rust native worker:

- `apps/desktop` contains the desktop app.
- `packages/viewer` contains the 3D viewer.
- `crates/core`, `crates/agent`, and `crates/mcp` contain the core, assistant, and MCP server.
- `crates/candidate-worker` contains the native modelling worker.
- `crates/cadpad-kernel` contains the geometry kernel used by the worker.

Run these checks from the repository root:

```sh
cargo test --locked -p cadpad-core -p cadpad-agent -p cadpad-mcp -p cadpad-kernel -p cadpad-candidate-worker
cargo clippy --locked -p cadpad-core -p cadpad-agent -p cadpad-mcp --all-targets -- -D warnings
npm run build
npm run test:viewer
npm run test:ui
cargo check --locked -p cadpad-desktop
```

Before opening a change, also run `npm run native:types:check` and add a fixture or integration test for any new feature.
