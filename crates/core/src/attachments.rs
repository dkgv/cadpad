//! Images the user attached to a chat message, held for agents that cannot
//! receive them in the prompt itself.
//!
//! The in-app agent sends attached images to its model directly. A CLI agent
//! (Claude Code, Codex, …) only gets a text prompt, so the host stashes the
//! images here and names the stash in the prompt; the agent reads them back
//! through the `view_attachments` tool, whose reply the MCP bridge turns into
//! image content. A stash is found by its random id and belongs to one
//! workspace; only the most recent few are kept, in memory.
use crate::{Core, Error, Result};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::sync::Mutex;

/// Stashes kept at once; older ones are dropped first.
const KEPT: usize = 16;

#[derive(Default)]
pub struct AttachmentStore {
    stashes: Mutex<VecDeque<Stash>>,
}

struct Stash {
    id: String,
    workspace: String,
    images: Vec<String>,
}

impl AttachmentStore {
    /// Keep `images` (base64 PNG) for `workspace`; returns the stash id.
    pub fn stash(&self, workspace: &str, images: Vec<String>) -> String {
        let hex = uuid::Uuid::new_v4().simple().to_string();
        let id = format!("att_{}", &hex[..16]);
        let mut stashes = self.stashes.lock().unwrap_or_else(|e| e.into_inner());
        while stashes.len() >= KEPT {
            stashes.pop_front();
        }
        stashes.push_back(Stash {
            id: id.clone(),
            workspace: workspace.to_string(),
            images,
        });
        id
    }

    fn images(&self, workspace: &str, id: &str) -> Option<Vec<String>> {
        let stashes = self.stashes.lock().unwrap_or_else(|e| e.into_inner());
        stashes
            .iter()
            .find(|s| s.id == id && s.workspace == workspace)
            .map(|s| s.images.clone())
    }
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ViewAttachments {
    pub workspace_id: String,
    /// The attachment id given in the user's message (`att_…`).
    pub attachment_id: String,
}

#[derive(Serialize, Deserialize, JsonSchema)]
pub struct AttachedImage {
    pub label: String,
    pub mime_type: crate::views::ImageMime,
    pub data: String,
}

/// What the reply says besides the images (the MCP bridge sends the images
/// as image content, not structured content).
#[derive(Serialize, Deserialize, JsonSchema)]
pub struct AttachmentsMetadata {
    pub attachment_id: String,
    pub count: usize,
}

#[derive(Serialize, Deserialize, JsonSchema)]
pub struct AttachmentsReply {
    #[serde(flatten)]
    pub metadata: AttachmentsMetadata,
    pub images: Vec<AttachedImage>,
}

impl Core {
    /// Keep images the user attached to a message for `view_attachments`.
    pub fn stash_attachments(&self, workspace: &str, images: Vec<String>) -> String {
        self.attachments.stash(workspace, images)
    }

    pub fn view_attachments(&self, args: ViewAttachments) -> Result<AttachmentsReply> {
        let images = self
            .attachments
            .images(&args.workspace_id, &args.attachment_id)
            .ok_or_else(|| {
                Error::domain(
                    "NOT_FOUND",
                    "No attachment with that id for this workspace; it may have expired",
                )
            })?;
        let count = images.len();
        Ok(AttachmentsReply {
            metadata: AttachmentsMetadata {
                attachment_id: args.attachment_id,
                count,
            },
            images: images
                .into_iter()
                .enumerate()
                .map(|(i, data)| AttachedImage {
                    label: format!("Attached image {} of {count}", i + 1),
                    mime_type: crate::views::ImageMime::Png,
                    data,
                })
                .collect(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stash_is_scoped_to_workspace_and_bounded() {
        let store = AttachmentStore::default();
        let id = store.stash("w1", vec!["iVBOR".into()]);
        assert_eq!(store.images("w1", &id), Some(vec!["iVBOR".to_string()]));
        assert_eq!(store.images("w2", &id), None);
        for _ in 0..KEPT {
            store.stash("w1", vec![]);
        }
        assert_eq!(store.images("w1", &id), None);
    }
}
