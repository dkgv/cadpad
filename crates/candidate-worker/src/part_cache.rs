//! Finished parts offered by the host and handed back to it.
//!
//! The host decides which parts may be reused: it names a key per part and a
//! directory inside this worker's writable folder. The key covers the part's
//! features and this exact executable, so an entry is only ever read by the
//! build of the kernel that wrote it.
use crate::brep::BrepShape;
use crate::primitives::Shape;
use cadpad_kernel::snapshot::{Reader, Snapshot};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::PathBuf;

const MAGIC: &[u8; 8] = b"CPPART01";
const HEADER: usize = MAGIC.len() + 32;

pub struct PartCache<'a> {
    directory: PathBuf,
    keys: &'a serde_json::Map<String, Value>,
}

impl<'a> PartCache<'a> {
    pub fn from_params(params: &'a Value) -> Option<Self> {
        let offer = params.get("part_cache")?;
        Some(Self {
            directory: offer.get("directory")?.as_str()?.into(),
            keys: offer.get("keys")?.as_object()?,
        })
    }

    fn path(&self, part_id: &str) -> Option<PathBuf> {
        let key = self.keys.get(part_id)?.as_str()?;
        (key.len() == 64 && key.bytes().all(|byte| byte.is_ascii_hexdigit()))
            .then(|| self.directory.join(format!("{key}.part")))
    }

    /// A finished part from an earlier build, or `None` to build it.
    pub fn load(&self, part_id: &str) -> Option<Shape> {
        let bytes = std::fs::read(self.path(part_id)?).ok()?;
        let (header, body) = bytes.split_at_checked(HEADER)?;
        if &header[..MAGIC.len()] != MAGIC || Sha256::digest(body)[..] != header[MAGIC.len()..] {
            return None;
        }
        let mut input = Reader::new(body);
        let brep = BrepShape::read(&mut input)?;
        input.is_empty().then(|| Shape::Brep(Box::new(brep)))
    }

    /// Keep a validated part. Only general B-reps are stored; the other shapes
    /// are cheap to rebuild. A failure only means the part is built again.
    pub fn store(&self, part_id: &str, shape: &Shape) {
        let (Some(path), Shape::Brep(brep)) = (self.path(part_id), shape) else {
            return;
        };
        let mut bytes = vec![0; HEADER];
        if brep.write(&mut bytes).is_none() {
            return;
        }
        let digest = Sha256::digest(&bytes[HEADER..]);
        bytes[..MAGIC.len()].copy_from_slice(MAGIC);
        bytes[MAGIC.len()..HEADER].copy_from_slice(&digest);
        // Two parts with equal features share a key and may finish together.
        let temporary = path.with_extension(format!("{:?}.tmp", std::thread::current().id()));
        if std::fs::write(&temporary, bytes)
            .and_then(|()| cadpad_core::platform::rename(&temporary, &path))
            .is_err()
        {
            let _ = std::fs::remove_file(&temporary);
        }
    }
}
