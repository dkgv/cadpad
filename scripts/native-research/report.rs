//! Report runner for the L02-L05 advanced-shape research prototypes.
//!
//! Compiles the prototype module `crates/core/src/native/research.rs` directly (no
//! `cadpad-core` dependency, no OCCT, no cargo) and prints the measurement report that
//! [docs/native-procedural-advanced-shapes.md](../../docs/native-procedural-advanced-shapes.md)
//! quotes. Research only: this program publishes nothing and promotes nothing.
//!
//! ```sh
//! scripts/native-research/run.sh
//! ```
//!
//! Every number is measured in this process at runtime. Two runs agree in every line
//! except timings and peak RSS; `check_determinism.sh` masks those and diffs.

#[path = "../../crates/core/src/native/research.rs"]
mod research;

fn main() {
    let output = research::report();
    match std::env::args().nth(1) {
        Some(path) if path != "-" => {
            if let Err(error) = std::fs::write(&path, &output) {
                eprintln!("cannot write {path}: {error}");
                std::process::exit(1);
            }
        }
        _ => print!("{output}"),
    }
}
