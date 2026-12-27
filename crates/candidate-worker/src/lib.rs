//! Pure-Rust candidate geometry worker for Cadpad's native JSON-RPC v1
//! protocol. The slice supports additive box, cylinder, sphere or
//! truncated-cone primitives per part, axis-aligned box boolean compounds
//! (`add`/`fuse`/`cut`/`intersect`/`split`), exact analytic mass properties,
//! occurrence placement, deflection-driven display meshes, inspection, role
//! resolution and binary STL export.

pub mod booleans;
pub mod brep;
pub mod brep_build;
pub(crate) mod clearance;
pub mod compound;
pub mod cpdb;
pub mod extrude_cut;
pub mod features;
pub mod fillet;
pub mod finish;
pub mod geometry;
pub mod imported;
pub mod intersections;
pub mod mesh;
pub mod model;
pub mod part_cache;
pub mod plan;
pub mod primitives;
pub mod prism;
pub mod profile;
pub mod protocol;
pub mod rotor;
pub mod shell;
pub mod step;
pub mod step_import;
pub mod sweep_loft;
pub mod thread;
pub mod transform;

pub use protocol::Worker;

/// Producer identifier shared with `cadpad_core::native::compat`.
pub const PRODUCER: &str = "cadpad-kernel-0.1";
/// Private worker JSON-RPC protocol identifier.
pub const PROTOCOL: &str = "cadpad-native-1";
/// Exact geometry fingerprint format for the candidate kernel.
pub const FINGERPRINT_FORMAT: &str = "cadpad-brep-v1-no-display-v1";
/// Display mesh format owned by core artifacts.
pub const MESH_FORMAT: &str = "cadpad-mesh-v2";
/// Default display deflection in millimetres.
pub const DEFAULT_DEFLECTION: f64 = 0.1;
/// Largest angle, in radians, a display facet may span on a B-rep face.
pub const DEFAULT_ANGULAR_DEFLECTION: f64 = 0.25;
/// Deflection of exported meshes (STL, 3MF) in millimetres. Finer than the
/// display mesh: an exported mesh is what gets printed or machined.
pub const EXPORT_DEFLECTION: f64 = 0.025;
/// Largest angle, in radians, an exported facet may span on a B-rep face.
pub const EXPORT_ANGULAR_DEFLECTION: f64 = 0.1;
/// Core bounds every metadata request and reply to this many bytes.
pub const MAX_REQUEST_BYTES: usize = 64 * 1024 * 1024;

/// Structured worker failure. Serialized into the JSON-RPC error payload.
#[derive(Clone, Debug)]
pub struct WorkerError {
    pub code: String,
    pub message: String,
    pub feature: Option<String>,
    pub param: Option<String>,
    pub corrective_action: Option<String>,
}

impl WorkerError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        let code = code.into();
        let message = message.into();
        let corrective_action = if code == "INVALID_PARAMETER" || code == "PARAMETER_OUT_OF_RANGE" {
            Some("provide a valid parameter value".to_owned())
        } else {
            None
        };
        Self {
            code,
            message,
            feature: None,
            param: None,
            corrective_action,
        }
    }

    pub fn simple(message: impl Into<String>) -> Self {
        Self::new("BUILD_FAILED", message)
    }

    pub fn invalid_parameter(param: &str, message: impl Into<String>) -> Self {
        let mut error = Self::new("INVALID_PARAMETER", message);
        error.param = Some(param.to_owned());
        error
    }

    pub fn feature(mut self, feature_id: &str) -> Self {
        self.feature = Some(feature_id.to_owned());
        self
    }

    pub fn with_param(mut self, param: &str) -> Self {
        self.param = Some(param.to_owned());
        self
    }

    pub fn data(&self) -> serde_json::Value {
        serde_json::json!({
            "code": self.code,
            "feature": self.feature,
            "param": self.param,
            "entity": null,
            "reason": self.message,
            "corrective_action": self.corrective_action,
            "traceback": self.message,
        })
    }
}
