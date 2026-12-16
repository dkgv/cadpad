.DEFAULT_GOAL := dev
.PHONY: dev native

# Build the Rust binaries and native worker, then launch the desktop app.
dev: native
	npm run tauri -w @cadpad/desktop -- dev

# Build the Rust binaries, including the pure-Rust native worker.
native:
	cargo build --locked -p cadpad-core -p cadpad-mcp -p cadpad-candidate-worker --bins
