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
    Mutex<HashMap<String, (ComputerKey, String, oneshot::Sender<ActivityAnswer>)>>;

pub(super) enum ActivityAnswer {
    Reply(Option<Vec<Value>>),
    Retry,
}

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
    fn activity_hosts(&self) -> Vec<(String, String, Option<Host>)> {
        let view = self.peers.view();
        let now = self.peers.now();
        view.roster
            .members_by_name()
            .into_iter()
            .map(|peer| {
                let host = if view.relay_connected
                    && !view.away(&peer.key)
                    && !view.standing(peer.key, now).away()
                    && view.advertises(&peer.key, ACTIVITY_FEATURE)
                {
                    self.host(&peer.key)
                } else {
                    None
                };
                (peer.name.clone(), encode(&peer.key), host)
            })
            .collect()
    }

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
            let peers = self.activity_hosts();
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
                            Some(host) => tokio::time::timeout(
                                READ_WITHIN,
                                self.ask_activity(host, setup, filter, by),
                            )
                            .await
                            .ok()
                            .flatten(),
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
                } else if kuvo_wire::keys::decode_exact::<32>(&key).is_some_and(|key|
                    view.on_standby(&key, self.peers.now()))
                {
                    notes.push(format!("{name} is on standby. Its uses aren’t listed."));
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
        let mut query = ActivityQuery {
            setup,
            id: token().ok()?,
            filter,
            by,
        };
        loop {
            let (send, read) = oneshot::channel();
            {
                let mut waiting = self.activity_waiters.lock().ok()?;
                if waiting.len() >= MAX_WAITERS {
                    return None;
                }
                waiting.insert(query.id.clone(), (host.key, query.setup.clone(), send));
            }
            let _guard = ReadGuard {
                waiting: &self.activity_waiters,
                id: query.id.clone(),
            };
            self.send(host.clone(), &json!({"kind":"activityQuery","query":query}))
                .await
                .ok()?;
            match read.await.ok()? {
                ActivityAnswer::Reply(entries) => return entries,
                ActivityAnswer::Retry => {
                    if !self
                        .setup
                        .vault_setup()
                        .is_some_and(|s| s.id == query.setup)
                    {
                        return None;
                    }
                    query.id = token().ok()?;
                }
            }
        }
    }

    // A replaced connection never shows as away. Retire its query IDs and
    // ask the new connection immediately. On a disconnect, dropping the
    // senders releases the slots until the peer view reports a return.
    pub(super) fn end_activity_reads(&self, peer: Option<ComputerKey>, retry: bool) {
        if let Ok(mut waiting) = self.activity_waiters.lock() {
            for (_, (_, _, ready)) in
                waiting.extract_if(|_, (key, _, _)| peer.is_none_or(|p| p == *key))
            {
                if retry {
                    let _ = ready.send(ActivityAnswer::Retry);
                }
            }
        }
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
            let _ = ready.send(ActivityAnswer::Reply(entries));
        }
    }
}

pub(super) fn label(entries: &mut [Value], name: &str, key: &str) {
    for entry in entries {
        entry["computer"] = json!(name);
        entry["computerKey"] = json!(key);
    }
}

/// Settings subscribes separately to each source. The ordinary one-shot
/// activity API keeps its bounded network request for older clients.
pub(crate) struct Source {
    pub standby: bool,
    pub name: String,
    pub key: String,
    pub read:
        Option<std::pin::Pin<Box<dyn Future<Output = std::result::Result<Value, String>> + Send>>>,
}

impl Resident {
    pub(crate) fn activity_sources(
        self: &Arc<Self>,
        client: &super::super::VerifiedVaultClient,
    ) -> Vec<Source> {
        let filter = Filter::from_path("kuvo/vault/activity?limit=50");
        let (name, key) = match self.fleet.get() {
            Some(fleet) => {
                let view = fleet.peers.view();
                let local = view.roster.local();
                (local.name.clone(), local.id.clone())
            }
            None => ("This computer".to_owned(), "here".to_owned()),
        };
        let resident = self.clone();
        let mine = client.0.clone();
        let listed = filter.clone();
        let mut sources = vec![Source {
            standby: false,
            name,
            key,
            read: Some(Box::pin(async move {
                let entries = resident
                    .block(move |local| {
                        local.vault.recover_if_pending()?;
                        local
                            .activity
                            .list(listed, &mine, super::super::helper::millis())
                    })
                    .await
                    .map_err(|e| e.to_string())?;
                Ok(Value::Array(entries))
            })),
        }];
        let Some(fleet) = self.fleet.get() else {
            return sources;
        };
        let Some(setup) = fleet.setup.vault_setup() else {
            return sources;
        };
        for (name, key, host) in fleet.activity_hosts() {
            let mut source = Source {
                standby: kuvo_wire::keys::decode_exact::<32>(&key).is_some_and(|peer|
                    fleet.peers.view().on_standby(&peer, fleet.peers.now())),
                name,
                key,
                read: None,
            };
            if let Some(host) = host {
                let fleet = fleet.clone();
                let id = setup.id.clone();
                let by = if client.0 == "mac" {
                    "another-computer".into()
                } else {
                    client.0.clone()
                };
                let filter = filter.clone();
                source.read = Some(Box::pin(async move {
                    let mut changes = fleet.peers.clone();
                    let peer = host.key;
                    let request = fleet.ask_activity(host, id.clone(), filter, by);
                    tokio::pin!(request);
                    loop {
                        tokio::select! {
                            answer = &mut request => {
                                if !fleet.setup.vault_setup().is_some_and(|s| s.id==id) {
                                    return Err("Your setup changed.".into());
                                }
                                return answer.map(Value::Array).ok_or_else(||"Activity couldn’t be read.".into());
                            }
                            heard = changes.changed() => {
                                let view = changes.view();
                                if heard.is_err() || !view.relay_connected || view.away(&peer) || view.standing(peer,changes.now()).away() || fleet.host(&peer).is_none() {
                                    return Err("This computer is away.".into());
                                }
                            }
                        }
                    }
                }));
            }
            sources.push(source);
        }
        sources
    }
}
