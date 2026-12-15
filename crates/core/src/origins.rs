//! Per-file choice when changes made outside Cadpad conflict with in-app edits.
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Resolution {
    KeepCadpad,
    UseExternal,
}
