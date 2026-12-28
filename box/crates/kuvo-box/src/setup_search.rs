//! A live search asks the owner. Only when a rental is unreachable does it ask for saved words.
mod copy;
mod sandboxes;

use std::{collections::BTreeMap, path::Path, sync::Arc};

use kuvo_engine::{
    ComputerKey, Engine, PeerSearch, SearchAvailability, SearchComputer, SearchFound, SearchPeer, SearchPeers,
    SearchResult,
};
use kuvo_peers::{
    memory_read::{Answer, Handle, Kind, Read, SEARCH_FEATURE, Standing},
    setup_lists::Reader,
};
use kuvo_wire::keys::{decode_exact, encode};
use serde_json::{Value, json};

pub(crate) struct SetupSearch {
    peers: Reader,
    reads: Handle,
    copies: Arc<sandboxes::Copies>,
}

fn availability(standing: Standing) -> SearchAvailability {
    match standing {
        Standing::Ready => SearchAvailability::Ready,
        Standing::Unavailable => SearchAvailability::Unavailable,
        Standing::Away => SearchAvailability::Away,
    }
}

impl SearchPeers for SetupSearch {
    fn local(&self) -> SearchComputer {
        let local = self.peers.view().roster.local();
        SearchComputer { id: local.id, name: local.name }
    }

    fn peers(&self) -> Vec<SearchPeer> {
        self.peers
            .view()
            .roster
            .members
            .iter()
            .map(|member| {
                let computer = member.computer();
                SearchPeer {
                    key: member.key,
                    computer: SearchComputer { id: computer.id, name: computer.name },
                    availability: if self.rental(&member.key) {
                        SearchAvailability::Ready
                    } else {
                        availability(self.reads.standing(member.key, SEARCH_FEATURE))
                    },
                }
            })
            .collect()
    }

    fn moved(&self, sessions: &[&str]) -> BTreeMap<String, ComputerKey> {
        self.reads.moved_sessions(sessions)
    }

    fn search(&self, key: ComputerKey, words: String, limit: usize, brief: bool) -> PeerSearch<'_> {
        Box::pin(async move {
            if self.reads.standing(key, SEARCH_FEATURE) == Standing::Ready
                && let Some(found) = self.remote(key, words.clone(), limit, brief, None).await
            {
                return Ok(found);
            }
            if self.rental(&key) {
                return Ok(self.standby(key, words, limit).await);
            }
            Err(availability(self.reads.missed(key)))
        })
    }
}

impl SetupSearch {
    pub(crate) fn new(home: &Path, peers: Reader, reads: Handle) -> Arc<Self> {
        Arc::new(Self { peers, reads, copies: Arc::new(sandboxes::Copies::new(home)) })
    }

    async fn remote(
        &self,
        key: ComputerKey,
        words: String,
        limit: usize,
        brief: bool,
        owner: Option<ComputerKey>,
    ) -> Option<SearchFound> {
        let mut body = json!({"words": words, "limit": limit, "brief": brief});
        if let Some(owner) = owner {
            body["owner"] = json!(encode(&owner));
        }
        let read = Read {
            area: Some("search".into()),
            // An older computer must never accidentally answer with its own results.
            item: if owner.is_some() { "saved" } else { "conversations" }.into(),
            kind: Kind::Record,
            body: body.as_object().cloned(),
        };
        let mut answer = self.reads.request(key, read).await.ok()?;
        if answer.status != 200 {
            return None;
        }
        Some(SearchFound {
            results: serde_json::from_value(answer.value.get_mut("results")?.take()).ok()?,
            incomplete: answer.value["incomplete"] == true,
            note: None,
        })
    }

    pub(crate) async fn answer(self: Arc<Self>, engine: Engine, from: ComputerKey, read: Read) -> Answer {
        if read.kind == Kind::SearchCopy {
            return self.accept(from, read).await;
        }
        if read.area.as_deref() != Some("search")
            || !matches!(read.item.as_str(), "conversations" | "saved")
            || read.kind != Kind::Record
        {
            return Answer { status: 404, value: Value::Null };
        }
        let body = read.body.unwrap_or_default();
        let words = body.get("words").and_then(Value::as_str).unwrap_or_default().trim();
        if words.is_empty() || words.encode_utf16().count() > 512 {
            return Answer { status: 400, value: json!({"message": "Say what to search for (q)."}) };
        }
        let limit = body.get("limit").and_then(Value::as_f64).filter(|limit| *limit != 0.).unwrap_or(20.).clamp(1., 50.)
            as usize;
        let brief = body.get("brief").and_then(Value::as_bool) == Some(true);
        if read.item == "saved" {
            let Some(owner) = body.get("owner").and_then(Value::as_str).and_then(decode_exact::<32>) else {
                return Answer { status: 400, value: Value::Null };
            };
            let Some(found) = self.saved(owner, words.into(), limit).await else {
                return Answer { status: 404, value: Value::Null };
            };
            return Answer { status: 200, value: json!({"results": found.results, "incomplete": found.incomplete}) };
        }
        match engine.search_conversations(words, limit).await {
            Ok(SearchFound { mut results, incomplete, .. }) => {
                if brief {
                    results = results.into_iter().map(SearchResult::brief).collect();
                }
                Answer { status: 200, value: json!({"results": results, "incomplete": incomplete}) }
            }
            Err(refusal) => Answer {
                status: refusal.reply().status.as_u16(),
                value: json!({"message": "This computer's engine didn't answer. Search again in a moment."}),
            },
        }
    }
}
