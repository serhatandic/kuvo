//! Activity stays on the computer that recorded it. Read a bounded page from
//! each currently paired computer and merge it here; nothing is replicated.
use super::*;
use crate::vault::activity::Filter;
use futures_util::{StreamExt, stream};
use kuvo_protocol::{JsonStatus, routes::get_kuvo_vault_activity};

pub(super) const ACTIVITY_FEATURE: &str = "vault.activity-merged";
const READ_WITHIN: Duration = Duration::from_secs(5);
const MAX_WAITERS: usize = 128;

#[derive(Serialize, Deserialize)]
pub(super) struct ActivityQuery {
    pub setup: String,
    pub id: String,
    pub filter: Filter,
    pub by: String,
}

#[derive(Serialize, Deserialize)]
pub(super) struct ActivityReply {
    pub setup: String,
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entries: Option<Vec<Value>>,
}

pub(super) type ActivityWaiters =
    Mutex<HashMap<String, (ComputerKey, String, oneshot::Sender<Option<Vec<Value>>>)>>;

// An HTTP request may be cancelled while waiting for a peer. Its waiter must
// not retain a channel until the resident is restarted.
struct ReadGuard<'a> {
    waiting: &'a ActivityWaiters,
    id: String,
}

impl Drop for ReadGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut waiting) = self.waiting.lock() {
            waiting.remove(&self.id);
        }
    }
}

impl Fleet {
    pub async fn activity(&self, resident: &Resident, filter: Filter, by: String) -> Result<Value> {
        let view = self.peers.view();
        let local = view.roster.local();
        let limit = filter.page_size();
        let (listed, mine) = (filter.clone(), by.clone());
        let mut entries = resident
            .block(move |local| {
                local.vault.recover_if_pending()?;
                local
                    .activity
                    .list(listed, &mine, super::super::helper::millis())
            })
            .await?;
        label(&mut entries, &local.name, &local.id);
        let mut notes = Vec::new();
        if let Some(setup) = self.setup.vault_setup() {
            let now = self.peers.now();
            let peers = view
                .roster
                .members_by_name()
                .into_iter()
                .map(|peer| {
                    let host = if view.relay_connected
                        && !view.standing(peer.key, now).away()
                        && view.advertises(&peer.key, ACTIVITY_FEATURE)
                    {
                        self.host(&peer.key)
                    } else {
                        None
                    };
                    (peer.name.clone(), encode(&peer.key), host)
                })
                .collect::<Vec<_>>();
            // "mac" is the local app, not a setup-wide client identity. Only
            // a stable paired or signed client identity can match a peer row.
            let remote_by = if by == "mac" {
                "another-computer".into()
            } else {
                by
            };
            let reads = stream::iter(peers)
                .map(|(name, key, host)| {
                    let setup = setup.id.clone();
                    let filter = filter.clone();
                    let by = remote_by.clone();
                    async move {
                        let reply = match host {
                            Some(host) => self.ask_activity(host, setup, filter, by).await,
                            None => None,
                        };
                        (name, key, reply)
                    }
                })
                .buffer_unordered(8);
            tokio::pin!(reads);
            while let Some((name, key, answer)) = reads.next().await {
                if let Some(mut rows) = answer {
                    label(&mut rows, &name, &key);
                    entries.extend(rows);
                } else {
                    notes.push(format!(
                        "{name} isn't answering, so its uses aren't listed."
                    ));
                }
            }
            // A setup replacement while reading must not put its former
            // members' activity into the new setup's answer.
            if !self
                .setup
                .vault_setup()
                .is_some_and(|current| current.id == setup.id)
            {
                return Err(Error::refused(
                    409,
                    "Your setup changed while Kuvo was reading vault activity. Try again.",
                ));
            }
        }
        entries.sort_by(|a, b| {
            b["at"]
                .as_u64()
                .unwrap_or_default()
                .cmp(&a["at"].as_u64().unwrap_or_default())
                .then_with(|| a["computerKey"].as_str().cmp(&b["computerKey"].as_str()))
                .then_with(|| a["id"].as_str().cmp(&b["id"].as_str()))
        });
        entries.truncate(limit);
        notes.sort();
        let mut answer = json!({"entries":entries});
        if !notes.is_empty() {
            answer["notes"] = json!(notes);
        }
        Ok(answer)
    }

    async fn ask_activity(
        &self,
        host: Host,
        setup: String,
        filter: Filter,
        by: String,
    ) -> Option<Vec<Value>> {
        let id = token().ok()?;
        let (send, read) = oneshot::channel();
        {
            let mut waiting = self.activity_waiters.lock().ok()?;
            if waiting.len() >= MAX_WAITERS {
                return None;
            }
            waiting.insert(id.clone(), (host.key, setup.clone(), send));
        }
        let _guard = ReadGuard {
            waiting: &self.activity_waiters,
            id: id.clone(),
        };
        let query = ActivityQuery {
            setup,
            id,
            filter,
            by,
        };
        tokio::time::timeout(READ_WITHIN, async {
            self.send(host, &json!({"kind":"activityQuery","query":query}))
                .await
                .ok()?;
            read.await.ok()?
        })
        .await
        .ok()
        .flatten()
    }

    pub(super) async fn serve_activity(
        &self,
        resident: &Resident,
        key: ComputerKey,
        query: ActivityQuery,
    ) {
        if decode_exact::<16>(&query.id).is_none()
            || query.by.len() > 300
            || !self
                .setup
                .vault_setup()
                .is_some_and(|setup| setup.id == query.setup)
        {
            return;
        }
        // Revalidate membership just before answering the authenticated query.
        let Some(host) = self.host(&key) else { return };
        let (filter, by) = (query.filter, query.by.clone());
        let entries = resident
            .block(move |local| {
                local.vault.recover_if_pending()?;
                local
                    .activity
                    .list(filter, &by, super::super::helper::millis())
            })
            .await
            .ok();
        let reply = ActivityReply {
            setup: query.setup,
            id: query.id,
            entries,
        };
        let _ = self
            .send(host, &json!({"kind":"activityReply","reply":reply}))
            .await;
    }

    pub(super) fn receive_activity_reply(&self, key: ComputerKey, reply: ActivityReply) {
        if !self
            .setup
            .vault_setup()
            .is_some_and(|setup| setup.id == reply.setup)
            || self.host(&key).is_none()
        {
            return;
        }
        if let Ok(mut waiters) = self.activity_waiters.lock()
            && waiters
                .get(&reply.id)
                .is_some_and(|(sender, setup, _)| *sender == key && setup == &reply.setup)
            && let Some((_, _, ready)) = waiters.remove(&reply.id)
        {
            // Reparse through the ordinary activity shape; a malformed
            // response or an unexpected field does not enter the merged list.
            let entries = reply.entries.and_then(|entries| {
                if entries.len() > 500 {
                    return None;
                }
                let typed: <get_kuvo_vault_activity::Spec as JsonStatus<200>>::Body =
                    serde_json::from_value(json!({"entries": entries})).ok()?;
                serde_json::to_value(typed)
                    .ok()?
                    .get("entries")?
                    .as_array()
                    .cloned()
            });
            let _ = ready.send(entries);
        }
    }
}

pub(super) fn label(entries: &mut [Value], name: &str, key: &str) {
    for entry in entries {
        entry["computer"] = json!(name);
        entry["computerKey"] = json!(key);
    }
}
