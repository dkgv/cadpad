//! All cadpad-agent integration tests, compiled as one binary.
//! Each file in this directory is a module; test names are `<file>::<test>`.

mod cli_backends;
// `loop` is a keyword, so the module takes another name.
#[path = "loop.rs"]
mod agent_loop;
mod provider;
mod requirements_eval;
