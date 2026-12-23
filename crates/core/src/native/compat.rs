//! Producer, cache format and protocol compatibility (N6/C3).
//!
//! One module owns the producer identifiers, exact fingerprint format,
//! display-policy prefixes and protocol version. Publication, cache reuse,
//! recovery, annotations and worker responses compare through this module
//! instead of repeating string literals. The pure-Rust candidate kernel is the
//! only shipped producer; the legacy OCCT producer stays registered for
//! explicit migration of existing projects and history.
use crate::{Error, Result};

/// Private JSON-RPC protocol version shared with the worker.
pub const PROTOCOL: &str = "cadpad-native-1";

/// Exact cache schema version. Display caches are versioned separately by
/// `crate::artifacts::MESH_FORMAT` and the display policy digest.
pub const EXACT_CACHE_VERSION: u32 = 3;

/// Display cache format version.
pub const DISPLAY_CACHE_FORMAT: &str = crate::artifacts::MESH_FORMAT;

/// One registered geometry producer and the formats it may publish.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProducerSpec {
    pub producer: &'static str,
    pub fingerprint_format: &'static str,
    pub protocol: &'static str,
    pub exact_cache_version: u32,
}

/// Legacy OCCT producer retained only for explicit migration of existing
/// annotations, publications and fixtures. It is never selected for new work.
pub const OCCT_PRODUCER: ProducerSpec = ProducerSpec {
    producer: "occt-7.8.1",
    fingerprint_format: "occt-brep-v3-no-display-v1",
    protocol: PROTOCOL,
    exact_cache_version: EXACT_CACHE_VERSION,
};

/// Active pure-Rust producer. Registered here so the candidate worker can
/// publish and be validated without string-prefix matching; force-candidate
/// mode never falls back to another worker when its executable is absent.
pub const CANDIDATE_PRODUCER: ProducerSpec = ProducerSpec {
    producer: "cadpad-kernel-0.1",
    fingerprint_format: "cadpad-brep-v1-no-display-v1",
    protocol: PROTOCOL,
    exact_cache_version: 1,
};

pub const PRODUCERS: &[ProducerSpec] = &[CANDIDATE_PRODUCER, OCCT_PRODUCER];

/// True when the test/runtime environment demands the candidate producer.
pub fn candidate_forced() -> bool {
    std::env::var("CADPAD_FORCE_CANDIDATE").is_ok_and(|value| value == "1")
        || std::env::var("CADPAD_KERNEL_PRODUCER")
            .is_ok_and(|value| matches!(value.as_str(), "candidate" | "rust"))
}

/// Producer selected for this process. The pure-Rust candidate kernel is the
/// only producer; a removed producer request is an error, never a fallback.
pub fn requested_producer() -> Result<ProducerSpec> {
    if candidate_forced() {
        return Ok(CANDIDATE_PRODUCER);
    }
    match std::env::var("CADPAD_KERNEL_PRODUCER").ok().as_deref() {
        None | Some("") | Some("candidate") | Some("rust") => Ok(CANDIDATE_PRODUCER),
        Some(other) => Err(Error::domain(
            "INVALID_PARAMETER",
            format!(
                "Unsupported CADPAD_KERNEL_PRODUCER `{other}`; the pure-Rust candidate kernel is the only producer"
            ),
        )),
    }
}

/// Human-readable routing line recorded in build diagnostics: selected
/// producer plus why it was selected (whole-build routing).
pub fn selection_log() -> String {
    if candidate_forced() {
        return format!(
            "producer={} reason=forced_candidate\n",
            CANDIDATE_PRODUCER.producer
        );
    }
    match std::env::var("CADPAD_KERNEL_PRODUCER").ok().as_deref() {
        Some("candidate") | Some("rust") => format!(
            "producer={} reason=requested_candidate\n",
            CANDIDATE_PRODUCER.producer
        ),
        Some(other) if !other.is_empty() => format!(
            "producer={} reason=unknown_producer\n",
            CANDIDATE_PRODUCER.producer
        ),
        _ => format!(
            "producer={} reason=default_candidate\n",
            CANDIDATE_PRODUCER.producer
        ),
    }
}

/// Resolve a producer selection from explicit values without reading the
/// environment. Used by compatibility tests and C3 routing.
pub fn resolve_producer(requested: Option<&str>, force_candidate: bool) -> Result<ProducerSpec> {
    if force_candidate {
        return Ok(CANDIDATE_PRODUCER);
    }
    match requested {
        None | Some("") | Some("candidate") | Some("rust") => Ok(CANDIDATE_PRODUCER),
        Some(other) => Err(Error::domain(
            "INVALID_PARAMETER",
            format!(
                "Unsupported kernel producer `{other}`; the pure-Rust candidate kernel is the only producer"
            ),
        )),
    }
}

/// Default and candidate worker location. Searches explicit test overrides,
/// the configured executable's directory, the current executable's directory
/// and the workspace debug/release targets. Packaged bundles keep the worker
/// at `worker/native/cadpad-native-worker`.
pub fn candidate_worker_executable(base: &crate::WorkerConfig) -> Option<std::path::PathBuf> {
    if let Some(path) = std::env::var_os("CADPAD_CANDIDATE_WORKER").map(std::path::PathBuf::from)
        && path.is_file()
    {
        return Some(path);
    }
    let mut directories = Vec::new();
    if let Some(directory) = base
        .executable
        .parent()
        .filter(|directory| !directory.as_os_str().is_empty())
    {
        directories.push(directory.to_path_buf());
    }
    if let Some(directory) = std::env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(std::path::Path::to_path_buf))
    {
        directories.push(directory);
    }
    if let Ok(directory) = std::env::current_dir() {
        directories.push(directory);
    }
    directories.push(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/debug"),
    );
    directories.push(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/release"),
    );
    const NAMES: &[&str] = &[
        "cadpad-native-worker",
        "cadpad-native-worker-candidate",
        "cadpad-candidate-worker",
        "native/cadpad-native-worker",
        "native/cadpad-native-worker-candidate",
        "native/cadpad-candidate-worker",
        "../native/cadpad-native-worker",
        "../native/cadpad-native-worker-candidate",
        "../native/cadpad-candidate-worker",
        "worker/native/cadpad-native-worker",
        "cadpad-kernel-worker",
    ];
    for directory in directories {
        for name in NAMES {
            let candidate = directory.join(crate::platform::executable_name(name));
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// Active producer identifier.
pub const PRODUCER: &str = CANDIDATE_PRODUCER.producer;
/// Active kernel identifier (same as `PRODUCER`).
pub const KERNEL_ID: &str = PRODUCER;
/// Active exact fingerprint format.
pub const FINGERPRINT_FORMAT: &str = CANDIDATE_PRODUCER.fingerprint_format;

pub fn producer_spec(producer: &str) -> Option<&'static ProducerSpec> {
    PRODUCERS.iter().find(|spec| spec.producer == producer)
}

/// True when the exact fingerprint format belongs to a registered producer and
/// the optional producer id (if present) names that same producer.
pub fn exact_fingerprint_compatible(producer: Option<&str>, format: &str) -> bool {
    PRODUCERS.iter().any(|spec| {
        spec.fingerprint_format == format && producer.is_none_or(|id| id == spec.producer)
    })
}

/// True when the display mesh format and policy were produced by a compatible
/// producer. Display policy digests embed the producer, kernel, fingerprint
/// format and mesh format.
pub fn display_compatible(format: &str) -> bool {
    format == DISPLAY_CACHE_FORMAT
}

/// Validate a published geometry fingerprint. A missing producer is tolerated
/// only for legacy publications whose format matches a registered producer;
/// a present producer must match the same producer as the format.
pub fn validate_fingerprint(producer: Option<&str>, format: &str) -> Result<()> {
    if exact_fingerprint_compatible(producer, format) {
        return Ok(());
    }
    let label = producer.unwrap_or("<missing>");
    Err(Error::domain(
        "INCOMPATIBLE_GEOMETRY",
        format!(
            "Geometry fingerprint producer `{label}` and format `{format}` are not a compatible pair; rebuild is required"
        ),
    ))
}

/// Validate an exact geometry cache payload's producer/format pair.
pub fn validate_exact_cache_payload(
    producer: &str,
    format: &str,
    version: Option<u32>,
) -> Result<()> {
    validate_fingerprint(Some(producer), format)?;
    if let Some(version) = version
        && version != EXACT_CACHE_VERSION
    {
        return Err(Error::domain(
            "INCOMPATIBLE_GEOMETRY",
            format!(
                "Exact geometry cache version {version} is not supported (expected {EXACT_CACHE_VERSION})"
            ),
        ));
    }
    Ok(())
}

/// Validate a display cache payload separately from exact geometry. The policy
/// is an opaque digest that embeds the producer, kernel, exact format, mesh
/// format and tessellation quality.
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn producer_and_format_pairs_are_validated_not_prefixed() {
        assert!(exact_fingerprint_compatible(
            Some(CANDIDATE_PRODUCER.producer),
            CANDIDATE_PRODUCER.fingerprint_format
        ));
        assert!(exact_fingerprint_compatible(None, CANDIDATE_PRODUCER.fingerprint_format));
        assert!(exact_fingerprint_compatible(
            Some(OCCT_PRODUCER.producer),
            OCCT_PRODUCER.fingerprint_format
        ));
        assert!(!exact_fingerprint_compatible(
            Some(OCCT_PRODUCER.producer),
            CANDIDATE_PRODUCER.fingerprint_format
        ));
        assert!(!exact_fingerprint_compatible(
            Some(CANDIDATE_PRODUCER.producer),
            OCCT_PRODUCER.fingerprint_format
        ));
        assert!(validate_fingerprint(Some("cadpad-kernel-0.1"), "cadpad-brep-v1-no-display-v1").is_ok());
        assert!(validate_fingerprint(Some("unknown"), "cadpad-brep-v1-no-display-v1").is_err());
    }

    #[test]
    fn producer_selection_never_falls_back_from_forced_candidate() {
        assert_eq!(resolve_producer(None, false).unwrap().producer, CANDIDATE_PRODUCER.producer);
        assert_eq!(
            resolve_producer(Some("candidate"), false).unwrap().producer,
            CANDIDATE_PRODUCER.producer
        );
        assert_eq!(
            resolve_producer(Some("occt"), true).unwrap().producer,
            CANDIDATE_PRODUCER.producer
        );
        assert!(resolve_producer(Some("occt"), false).is_err());
        assert!(resolve_producer(Some("bogus"), false).is_err());
    }

    #[test]
    fn exact_and_display_cache_payloads_are_versioned_separately() {
        assert!(validate_exact_cache_payload(
            CANDIDATE_PRODUCER.producer,
            CANDIDATE_PRODUCER.fingerprint_format,
            Some(EXACT_CACHE_VERSION)
        )
        .is_ok());
        assert!(validate_exact_cache_payload(
            CANDIDATE_PRODUCER.producer,
            CANDIDATE_PRODUCER.fingerprint_format,
            Some(EXACT_CACHE_VERSION - 1)
        )
        .is_err());
        assert!(validate_display_cache_payload(DISPLAY_CACHE_FORMAT, &"a".repeat(64)).is_ok());
        assert!(validate_display_cache_payload(DISPLAY_CACHE_FORMAT, "not-a-digest").is_err());
    }
}

pub fn validate_display_cache_payload(format: &str, policy: &str) -> Result<()> {
    if !display_compatible(format) {
        return Err(Error::domain(
            "INCOMPATIBLE_DISPLAY_CACHE",
            format!("Display mesh format `{format}` is not compatible"),
        ));
    }
    if !crate::portable::valid_hash(policy) {
        return Err(Error::domain(
            "INCOMPATIBLE_DISPLAY_CACHE",
            "Display cache policy digest is missing or malformed",
        ));
    }
    Ok(())
}
