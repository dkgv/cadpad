//! Motion recordings saved in projects by earlier versions. Cadpad no longer
//! records or plays them, but keeps them intact when a project is opened and saved.
use crate::{
    Error, Result,
    kinematics::{Mechanism, Pose},
    portable,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const MAX_FRAMES: usize = 3600;
const MAX_BODY_FRAMES: usize = 32768;
const MAX_BYTES: usize = 8 * 1024 * 1024;
fn invalid(message: impl Into<String>) -> Error {
    Error::domain("INVALID_RECORDING", message)
}
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Sample {
    pub time_s: f64,
    pub pose_version: u64,
    pub poses: BTreeMap<String, Pose>,
    pub coordinates: Vec<f64>,
    pub constraints: Option<crate::constraints::Report>,
}
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Metadata {
    pub id: String,
    pub name: String,
    pub revision: String,
    pub input_fingerprint: String,
    pub source_mode: String,
    pub digest: String,
    pub bytes: usize,
    pub frame_count: usize,
    pub duration_s: f64,
    pub capacity_reached: bool,
}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Recording {
    schema_version: u32,
    revision: String,
    input_fingerprint: String,
    source_mode: String,
    samples: Vec<Sample>,
}
fn validate_samples(
    record: &Recording,
    metadata: &Metadata,
    mechanism: Option<&Mechanism>,
) -> Result<()> {
    let instance_ids = if let Some(mechanism) = mechanism {
        mechanism.evaluate()?.poses.into_keys().collect::<Vec<_>>()
    } else {
        record.samples[0].poses.keys().cloned().collect()
    };
    let coordinate_count = mechanism.map_or(record.samples[0].coordinates.len(), |m| {
        m.definition().joints.len()
    });
    if instance_ids.is_empty() || coordinate_count > 128 {
        return Err(invalid("Invalid recording body/joint count"));
    }
    let mut previous = -1.;
    let mut body_frames = 0;
    for sample in &record.samples {
        body_frames += sample.poses.len();
        if !sample.time_s.is_finite()
            || sample.time_s < previous
            || sample.coordinates.len() != coordinate_count
            || sample.coordinates.iter().any(|q| !q.is_finite())
            || sample.poses.keys().ne(instance_ids.iter())
            || sample.poses.values().any(|p| {
                p.position.iter().any(|v| !v.is_finite() || v.abs() > 1e9)
                    || p.quaternion.iter().any(|v| !v.is_finite())
                    || (p.quaternion.iter().map(|v| v * v).sum::<f64>() - 1.).abs() > 1e-6
            })
        {
            return Err(invalid("Invalid recorded sample"));
        }
        previous = sample.time_s;
    }
    if body_frames > MAX_BODY_FRAMES || record.samples.last().unwrap().time_s != metadata.duration_s
    {
        return Err(invalid("Recording capacity/duration mismatch"));
    }
    if record.samples[0].time_s != 0.
        || !matches!(record.source_mode.as_str(), "manipulate" | "simulate")
    {
        return Err(invalid("Invalid recording time origin/mode"));
    }
    Ok(())
}
fn decode_recording(
    bytes: &[u8],
    metadata: &Metadata,
    mechanism: Option<&Mechanism>,
) -> Result<Recording> {
    if uuid::Uuid::parse_str(&metadata.id).is_err()
        || uuid::Uuid::parse_str(&metadata.revision).is_err()
        || !portable::valid_hash(&metadata.input_fingerprint)
        || !portable::valid_hash(&metadata.digest)
        || metadata.name.trim().is_empty()
        || metadata.name.len() > 120
        || metadata.name.chars().any(char::is_control)
        || metadata.bytes > MAX_BYTES
        || bytes.len() != metadata.bytes
        || portable::bytes_hash(bytes) != metadata.digest
    {
        return Err(invalid("Recording digest or manifest mismatch"));
    }
    let record: Recording = serde_json::from_slice(bytes)?;
    if record.schema_version != 1
        || record.revision != metadata.revision
        || record.input_fingerprint != metadata.input_fingerprint
        || record.source_mode != metadata.source_mode
        || record.samples.len() != metadata.frame_count
        || record.samples.is_empty()
        || record.samples.len() > MAX_FRAMES
    {
        return Err(invalid("Recording metadata mismatch"));
    }
    validate_samples(&record, metadata, mechanism)?;
    Ok(record)
}
pub(crate) fn validate_recording_bytes(bytes: &[u8], metadata: &Metadata) -> Result<()> {
    decode_recording(bytes, metadata, None).map(|_| ())
}
pub(crate) fn rebase_recording(
    bytes: &[u8],
    metadata: &Metadata,
    revision: &str,
    mechanism: &Mechanism,
) -> Result<(Metadata, Vec<u8>)> {
    let mut record = decode_recording(bytes, metadata, Some(mechanism))?;
    record.revision = revision.into();
    let bytes = serde_json::to_vec(&record)?;
    if bytes.len() > MAX_BYTES {
        return Err(invalid("Rebound recording exceeds 8 MiB"));
    }
    let mut metadata = metadata.clone();
    metadata.revision = revision.into();
    metadata.digest = portable::bytes_hash(&bytes);
    metadata.bytes = bytes.len();
    Ok((metadata, bytes))
}
pub(crate) fn metadata_fingerprint(
    recordings: &BTreeMap<String, Metadata>,
) -> Result<Option<String>> {
    if recordings.is_empty() {
        Ok(None)
    } else {
        Ok(Some(portable::bytes_hash(&serde_json::to_vec(recordings)?)))
    }
}
