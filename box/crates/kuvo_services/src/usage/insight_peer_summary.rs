//! A screen can arrive days before its daily copy. Ask for this query's
//! groups at the origin. They are neither records nor a cursor receipt.
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use flate2::{Compression, read::ZlibDecoder, write::ZlibEncoder};
use std::io::{Read, Write};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(in super::super) struct Want {
    key: String,
    period: i32,
    zone: String,
    start: i64,
    filters: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    computer: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Sheet {
    pub(super) groups: Groups,
    pub(super) titles: BTreeMap<String, String>,
}

struct Part {
    at: i64,
    ready: bool,
    // A complete copy can take over only if it includes every record
    // this answer covers. The origin's older rollups have no page.
    through: Option<u64>,
    digest: String,
    sheet: Arc<Sheet>,
}

// Like the local answer cache, bounded even when someone drills through a long list.
#[derive(Default)]
pub(in super::super) struct Book {
    received: BTreeMap<(String, String), Part>,
    // One small receipt per reader. An unchanged twenty-second check
    // needn't group the same half million calls again.
    sent: BTreeMap<String, (u64, Value)>,
}
const MAX_PLAIN: u64 = 8 << 20;

impl Book {
    pub(in super::super) fn committed(&mut self, sender: &str, cursor: u64) {
        self.received
            .retain(|(peer, _), part| peer != sender || part.through.is_none_or(|through| through > cursor));
    }

    pub(in super::super) fn retain(&mut self, scope: &crate::usage::insight_mail::Scope, same: bool) {
        self.sent.retain(|peer, _| same && scope.peers.contains_key(peer));
        self.received
            .retain(|(peer, _), _| same && scope.peers.contains_key(peer));
    }
}

impl Looks {
    pub fn summary_key(&self) -> Option<&str> {
        self.summary.as_ref().map(|q| q.key.as_str())
    }

    pub fn includes(&self, peer: &str) -> bool {
        self.summary
            .as_ref()
            .and_then(|q| q.computer.as_deref())
            .is_none_or(|id| id == peer)
    }
}

impl Query {
    fn screen_key(&self) -> String {
        // Scope, filters and the local midnight, independent of a reconnect.
        hash(&json!([self.kept_key, self.bounds[self.period as usize].1]))
    }

    pub(super) fn want(&self) -> Want {
        let mut filters = self.params.clone();
        filters.retain(|k, _| matches!(k.as_str(), "model" | "provider" | "account" | "bot" | "session"));
        Want {
            key: self.screen_key(),
            period: self.period,
            zone: self.zone.iana_name().unwrap_or("UTC").to_owned(),
            start: self.bounds[self.period as usize].1,
            filters,
            computer: self.params.get("computer").cloned(),
        }
    }
}

impl Service {
    pub fn summary_pull(&self, peer: &str, looks: &Looks) -> Option<Value> {
        let want = looks.summary.as_ref()?;
        let book = self.peer_summaries.lock().expect("peer summaries");
        let mut request = json!(want);
        if let Some(held) = book.received.get(&(peer.into(), want.key.clone())) {
            request["known"] = json!(held.digest);
        }
        Some(request)
    }

    pub(super) fn sheets(&self, q: &Query) -> (BTreeMap<String, Arc<Sheet>>, BTreeSet<String>) {
        let book = self.peer_summaries.lock().expect("peer summaries");
        let mut sheets = BTreeMap::new();
        let mut current = BTreeSet::new();
        let key = q.screen_key();
        for id in &q.selected {
            if !q.scope.peers.contains_key(id) {
                continue;
            }
            if let Some(part) = book.received.get(&(id.clone(), key.clone())) {
                sheets.insert(id.clone(), part.sheet.clone());
                if q.scope.connected.contains(id)
                    && part.ready
                    && (0..peers::LOOKING).contains(&(q.now - part.at))
                {
                    current.insert(id.clone());
                }
            }
        }
        (sheets, current)
    }

    /// Only the sender's own usage. Never forward a different computer's
    /// copy, a local conversation checkpoint or a list of individual calls.
    pub fn peer_summary(&self, peer: &str, request: Value, after: u64) -> Result<Option<Value>> {
        let scope = self.scope();
        if !peers::valid_sender(&scope, peer) {
            return Ok(None);
        }
        let known = request.get("known").and_then(Value::as_str).map(str::to_owned);
        let q: Want = serde_json::from_value(request)?;
        if !PERIODS.contains(&q.period)
            || q.key.len() != 64
            || q.computer.as_deref().is_some_and(|id| id != self.own_key())
        {
            return Ok(None);
        }
        let now = kuvo_store::now_ms();
        let bounds = time_bounds(now, &TimeZone::get(&q.zone)?, q.period * 2)?;
        if bounds[q.period as usize].1 != q.start {
            return Ok(None);
        }
        let revision = self.summary_revision.load(std::sync::atomic::Ordering::Acquire);
        if let Some(known) = &known
            && let Some((at, receipt)) = self.peer_summaries.lock().expect("peer summaries").sent.get(peer)
            && *at == revision
            && receipt["key"] == q.key
            && receipt["digest"] == *known
            && receipt["ready"] == true
            && self.ready()
        {
            return Ok(Some(receipt.clone()));
        }
        let mut db =
            kuvo_store::sqlite::open_saved(&index_path(&self.home), std::time::Duration::from_millis(100))?;
        let db = db.transaction()?;
        let sequence = get(&db, "sequence")?.and_then(|s| s.as_u64()).unwrap_or(0);
        let own = [self.own_key().to_owned(), self.alias().to_owned()];
        let folded: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM insight_rollup WHERE computer IN (?,?) AND at>=?)",
            params![own[0], own[1], bounds[0].1],
            |r| r.get(0),
        )?;
        // If the entire answer is one in-period page, it can double as
        // the durable copy. Never start a traversal for a summary.
        if !folded
            && q.filters.is_empty()
            && after <= sequence
            && sequence - after <= 100
            && !db.query_row(
                "SELECT EXISTS(SELECT 1 FROM event WHERE seq>? AND at<?)",
                params![after, q.start],
                |r| r.get::<_, bool>(0),
            )?
        {
            return Ok(None);
        }
        let params = self.account_slots(q.filters);
        let filter = where_summary(&db, &own, &own, &params, q.start, now, bounds[0].1, folded)?;
        let groups = groups(&db, &filter, &bounds, now, params.contains_key("session"), folded)?;
        let titles = newest::record_titles(&db, groups.sessions.iter().map(|s| s.id.as_str()), &own, folded)?;
        drop(db);
        let plain = serde_json::to_vec(&Sheet { groups, titles })?;
        if plain.len() as u64 > MAX_PLAIN {
            return Ok(None);
        }
        let digest = hex::encode(Sha256::digest(&plain));
        let mut reply =
            json!({"kind":"insights","action":"summary","key":q.key,"digest":digest,"ready":self.ready()});
        if !folded {
            reply["through"] = json!(sequence);
        }
        self.peer_summaries
            .lock()
            .expect("peer summaries")
            .sent
            .insert(peer.to_owned(), (revision, reply.clone()));
        if known.as_ref() != Some(&digest) {
            let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
            encoder.write_all(&plain)?;
            reply["groups"] = json!(STANDARD.encode(encoder.finish()?));
            if serde_json::to_vec(&reply)?.len() > kuvo_peers::parts::MOST_PEER_MAIL {
                return Ok(None);
            }
        }
        Ok(Some(reply))
    }

    /// Never mark the record copy complete on a screen reply. Only the
    /// outstanding query from this setup may install a replacement.
    pub fn take_summary(&self, peer: &str, reply: Value, now: i64) -> Result<bool> {
        let Some(q) = self.looks.borrow().summary.clone() else {
            return Ok(false);
        };
        if reply["key"] != q.key {
            return Ok(false);
        }
        let Some(digest) = reply["digest"].as_str() else {
            return Ok(false);
        };
        let ready = reply["ready"] == true;
        let through = reply["through"].as_u64();
        let sheet = if let Some(packed) = reply["groups"].as_str() {
            let bytes = STANDARD.decode(packed)?;
            let mut plain = Vec::new();
            ZlibDecoder::new(&bytes[..])
                .take(MAX_PLAIN + 1)
                .read_to_end(&mut plain)?;
            if plain.len() as u64 > MAX_PLAIN || hex::encode(Sha256::digest(&plain)) != digest {
                return Ok(false);
            }
            let sheet: Sheet = serde_json::from_slice(&plain)?;
            if sheet.groups.trend.len() != q.period as usize {
                return Ok(false);
            }
            Some(Arc::new(sheet))
        } else {
            None
        };
        let scope = self.scope.lock().expect("Insights origins");
        if !peers::valid_sender(&scope, peer) {
            return Ok(false);
        }
        let mut book = self.peer_summaries.lock().expect("peer summaries");
        let key = (peer.to_owned(), q.key);
        let changed = if let Some(sheet) = sheet {
            if book.received.len() >= 24 && !book.received.contains_key(&key) {
                if let Some(old) = book
                    .received
                    .iter()
                    .min_by_key(|(_, p)| p.at)
                    .map(|(k, _)| k.clone())
                {
                    book.received.remove(&old);
                }
            }
            book.received.insert(
                key,
                Part {
                    at: now,
                    ready,
                    through,
                    digest: digest.into(),
                    sheet,
                },
            );
            true
        } else if let Some(held) = book.received.get_mut(&key).filter(|held| held.digest == digest) {
            let changed = held.ready != ready || now - held.at >= peers::LOOKING;
            held.through = through;
            held.at = now;
            held.ready = ready;
            changed
        } else {
            return Ok(false);
        };
        if changed {
            self.changed_summary();
        }
        Ok(ready)
    }
}
