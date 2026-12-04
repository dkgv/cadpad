//! Automatic assembly of separate models: fit analytic surfaces to meshes,
//! infer how one model mates onto another, and measure posed meshes.
pub mod compose;
pub mod fit;
pub mod measure;
pub mod solve;
#[cfg(test)]
pub(crate) mod test_meshes;
pub mod types;

#[cfg(test)]
mod e2e_tests;

pub use types::*;
