//! Pictures attached to chats, each stored once beside the chats that show it.
//!
//! Held inline they made up nearly all of a project's chat file, and every
//! message rewrote the whole file. A stored message names its pictures by hash.
use crate::runner::ChatMessage;
use cadpad_core::{Result, portable};
use std::{collections::HashSet, path::Path};

/// Not part of the base64 alphabet, so a reference never reads as a picture.
const REFERENCE: &str = "sha256:";

/// Replace every picture with a reference, storing the ones not yet on disk.
/// Returns the names in use. Pictures are written before the chats naming them.
pub(crate) fn detach<'a>(
    directory: &Path,
    messages: impl Iterator<Item = &'a mut ChatMessage>,
) -> Result<HashSet<String>> {
    let mut used = HashSet::new();
    for message in messages {
        for image in message.image.iter_mut().chain(&mut message.images) {
            let name = portable::bytes_hash(image.as_bytes());
            let path = directory.join(&name);
            if used.insert(name.clone()) && !path.is_file() {
                crate::service::write_private(&path, image.as_bytes())?;
            }
            *image = format!("{REFERENCE}{name}");
        }
    }
    Ok(used)
}

/// Put the pictures back. One that is missing or damaged is left out, so the
/// rest of the chat still opens. Older chats hold their pictures inline.
pub(crate) fn attach(directory: &Path, message: &mut ChatMessage) {
    let restore = |image: String| {
        let Some(name) = image.strip_prefix(REFERENCE) else {
            return Some(image);
        };
        if !portable::valid_hash(name) {
            return None;
        }
        let text = std::fs::read_to_string(directory.join(name)).ok()?;
        (portable::bytes_hash(text.as_bytes()) == name).then_some(text)
    };
    message.image = message.image.take().and_then(restore);
    message.images = std::mem::take(&mut message.images)
        .into_iter()
        .filter_map(restore)
        .collect();
}

/// Delete pictures no saved chat shows any more, such as those of a removed chat.
pub(crate) fn prune(directory: &Path, used: &HashSet<String>) {
    for entry in std::fs::read_dir(directory).into_iter().flatten().flatten() {
        let name = entry.file_name();
        if name
            .to_str()
            .is_some_and(|name| portable::valid_hash(name) && !used.contains(name))
        {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(image: Option<&str>, images: &[&str]) -> ChatMessage {
        serde_json::from_value(serde_json::json!({
            "role": "user", "text": "Look", "image": image, "images": images,
        }))
        .unwrap()
    }

    #[test]
    fn pictures_are_stored_once_restored_and_pruned() {
        let temp = tempfile::tempdir().unwrap();
        let directory = temp.path().join("pictures");
        let original = [message(Some("AAAA"), &["AAAA", "BBBB"]), message(Some("CCCC"), &[])];
        let mut stored = original.to_vec();
        let used = detach(&directory, stored.iter_mut()).unwrap();
        assert_eq!(used.len(), 3);
        assert_eq!(std::fs::read_dir(&directory).unwrap().count(), 3);
        assert!(!serde_json::to_string(&stored).unwrap().contains("AAAA"));

        let mut restored = stored.clone();
        restored.iter_mut().for_each(|message| attach(&directory, message));
        assert_eq!(
            serde_json::to_value(&restored).unwrap(),
            serde_json::to_value(&original).unwrap()
        );

        let used = detach(&directory, restored[..1].iter_mut()).unwrap();
        prune(&directory, &used);
        assert_eq!(std::fs::read_dir(&directory).unwrap().count(), 2);
        let mut removed = stored[1].clone();
        attach(&directory, &mut removed);
        assert_eq!(removed.image, None);
    }

    #[test]
    fn inline_pictures_stay_and_references_cannot_leave_the_directory() {
        let temp = tempfile::tempdir().unwrap();
        let mut inline = message(Some("AAAA"), &[]);
        attach(temp.path(), &mut inline);
        assert_eq!(inline.image.as_deref(), Some("AAAA"));
        let mut escaping = message(Some("sha256:../settings.json"), &[]);
        attach(temp.path(), &mut escaping);
        assert_eq!(escaping.image, None);
    }
}
