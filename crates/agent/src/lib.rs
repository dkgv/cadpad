//! Bounded built-in agent. Providers own wire formats; the application core owns
//! all project mutations, geometry, revisions and actor cancellation. CLI backends
//! reuse Claude / Codex / Cursor / OpenCode / Antigravity auth and call Cadpad through MCP.
pub mod activity;
mod chat_images;
pub mod cli;
pub mod cloud;
pub mod credentials;
pub mod plan;
mod platform;
pub mod provider;
pub mod references;
pub mod runner;
pub mod service;
