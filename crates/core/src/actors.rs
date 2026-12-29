//! Transport-owned session cancellation. A revoked actor cannot create new builds.
use crate::{Core, Error, Result};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use tokio::sync::watch;

#[derive(Clone)]
pub struct CliTurn {
    pub actor: String,
    pub label: String,
    pub workspace: String,
    pub opened: Arc<Mutex<BTreeMap<String, String>>>,
}

impl CliTurn {
    pub fn record_open(&self, reply: &serde_json::Value) {
        if let (Some(ws), Some(rev)) = (reply["workspace_id"].as_str(), reply["revision"].as_str())
        {
            if ws != self.workspace {
                self.opened
                    .lock()
                    .unwrap()
                    .entry(ws.to_owned())
                    .or_insert_with(|| rev.to_owned());
            }
        }
    }
}

impl Core {
    /// Only a fresh per-launch name can join a turn, never the provider label.
    pub fn register_cli_turn(&self, turn: CliTurn) -> String {
        let name = format!("cadpad-turn-{}", crate::id());
        self.cli_turns.lock().unwrap().insert(name.clone(), turn);
        name
    }

    pub fn cli_turn(&self, name: &str) -> Option<CliTurn> {
        self.cli_turns.lock().unwrap().get(name).cloned()
    }

    pub fn actor_signal(&self, actor: &str) -> watch::Receiver<bool> {
        self.actor_tokens
            .lock()
            .unwrap()
            .entry(actor.into())
            .or_insert_with(|| watch::channel(false).0)
            .subscribe()
    }
    pub fn ensure_actor_active(&self, actor: &str) -> Result<()> {
        if *self.actor_signal(actor).borrow() {
            Err(Error::domain(
                "CANCELLED",
                "Actor session was disconnected; reconnect to Cadpad with a new session",
            ))
        } else {
            Ok(())
        }
    }
    pub async fn revoke_actor(&self, actor: &str) -> usize {
        self.cli_turns
            .lock()
            .unwrap()
            .retain(|_, turn| turn.actor != actor);
        let workspaces = self.workspaces.lock().await;
        self.actor_tokens
            .lock()
            .unwrap()
            .entry(actor.into())
            .or_insert_with(|| watch::channel(false).0)
            .send_replace(true);
        let mut count =
            self.requirement_runs.cancel_actor(actor) + self.placement_searches.cancel_actor(actor);
        for workspace in workspaces.values() {
            for (job_id, cancel) in &workspace.cancellation {
                if workspace
                    .stored
                    .jobs
                    .get(job_id)
                    .is_some_and(|job| job.actor == actor)
                {
                    let _ = cancel.send(true);
                    count += 1;
                }
            }
        }
        count
    }
}

impl Core {
    pub async fn actor_jobs(&self, actor: &str) -> Vec<(String, crate::Job)> {
        let workspaces = self.workspaces.lock().await;
        workspaces
            .iter()
            .flat_map(|(workspace, state)| {
                state
                    .stored
                    .jobs
                    .values()
                    .filter(|job| job.actor == actor)
                    .cloned()
                    .map(|job| (workspace.clone(), job))
                    .collect::<Vec<_>>()
            })
            .collect()
    }
}
