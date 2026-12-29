//! Bounded Insight metadata at the authenticated peer-mail edge. Prompts,
//! replies, and provider credentials are not part of this protocol.
use base64::{Engine, engine::general_purpose::STANDARD};
use flate2::{Compression, read::ZlibDecoder, write::ZlibEncoder};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{self, Read, Write},
};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub struct Cursor {
    pub after: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub epoch: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "lowercase")]
pub enum Mail {
    Pull {
        #[serde(flatten)]
        cursor: Cursor,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        refresh: bool,
    },
    Page {
        after: u64,
        next: u64,
        more: bool,
        epoch: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        reset: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        scanned: Option<i64>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        issues: Vec<String>,
        records: Vec<Record>,
    },
}
/// The most a packed page's records may be once unpacked. A sender stops a page at 400,000 bytes.
const MOST_UNPACKED: u64 = 1 << 20;
impl Mail {
    /// The mail as it's sent. A pull says this computer reads packed pages; a page's records go
    /// packed (compressed, without the keys the reader works out) to a computer that said so. A
    /// first copy is every record there is, so its size is what a new computer costs the relay.
    pub fn into_wire(self, packed: bool) -> io::Result<Value> {
        let pull = matches!(self, Self::Pull { .. });
        let mut wire = serde_json::to_value(self)?;
        wire["kind"] = json!("insights");
        if pull {
            wire["packed"] = json!(true);
        } else if packed
            && let Some(records) = wire["records"].as_array()
            && !records.is_empty()
        {
            let packed = pack(records)?;
            // (Never both, and never an empty list in its place: a computer that can't read
            // packed pages must refuse the page, not take it as one with nothing in it.)
            wire.as_object_mut().expect("page").remove("records");
            wire["packed"] = json!(packed);
        }
        Ok(wire)
    }

    /// The mail that came, and for a pull whether its sender reads packed pages.
    pub fn from_wire(mut wire: Value) -> Option<(Self, bool)> {
        let reads_packed = wire["packed"] == true;
        if let Some(records) = wire["packed"].as_str().map(unpack) {
            wire["records"] = Value::Array(records?);
        }
        Some((serde_json::from_value(wire).ok()?, reads_packed))
    }
}
/// How a record's key is made from what it says: the word that stands for it in a packed page.
const MADE: [&str; 3] = ["engine", "kuvo", "native"];
fn made(how: &str, record: &Value) -> Option<String> {
    let of = match how {
        "engine" | "kuvo" => json!([how, record["session"], record["call"]]),
        "native" => json!([record["provider"], record["nativeSession"], record["call"]]),
        _ => return None,
    };
    Some(hex::encode(Sha256::digest(serde_json::to_vec(&of).ok()?)))
}
fn pack(records: &[Value]) -> io::Result<String> {
    let records = records
        .iter()
        .map(|record| {
            let mut record = record.clone();
            if let Some(how) = MADE
                .into_iter()
                .find(|how| made(how, &record).as_deref() == record["key"].as_str())
            {
                record["key"] = json!(how);
            }
            record
        })
        .collect::<Vec<_>>();
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(&serde_json::to_vec(&records)?)?;
    Ok(STANDARD.encode(encoder.finish()?))
}
fn unpack(packed: &str) -> Option<Vec<Value>> {
    let bytes = STANDARD.decode(packed).ok()?;
    let mut plain = Vec::new();
    ZlibDecoder::new(&bytes[..])
        .take(MOST_UNPACKED + 1)
        .read_to_end(&mut plain)
        .ok()?;
    if plain.len() as u64 > MOST_UNPACKED {
        return None;
    }
    let mut records: Vec<Value> = serde_json::from_slice(&plain).ok()?;
    for record in &mut records {
        let key = record["key"].as_str().and_then(|how| made(how, &*record));
        if let Some(key) = key {
            record["key"] = json!(key);
        }
    }
    Some(records)
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Record {
    pub key: String,
    pub at: i64,
    pub session: String,
    pub call: String,
    pub computer: String,
    pub provider: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub native_session: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bot: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bot_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub root: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub supersedes: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skills: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pricing_models: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reported_total: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub observed_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tokens: Option<Buckets>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub attributed: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub account_observed: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub bot_own: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub human: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub partial: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Buckets {
    pub input: Option<u64>,
    pub output: Option<u64>,
    pub cache_read: Option<u64>,
    pub cache_write_5m: Option<u64>,
    pub cache_write_1h: Option<u64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fast: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ultrafast: bool,
}
impl Buckets {
    pub fn complete(&self) -> Option<super::pricing::Tokens> {
        Some(super::pricing::Tokens {
            input: self.input?,
            output: self.output?,
            cache_read: self.cache_read?,
            cache_write_5m: self.cache_write_5m?,
            cache_write_1h: self.cache_write_1h?,
            fast: self.fast,
        })
    }
    pub fn fields(&self) -> [Option<u64>; 5] {
        [
            self.input,
            self.output,
            self.cache_read,
            self.cache_write_5m,
            self.cache_write_1h,
        ]
    }
}
pub fn total(fields: impl IntoIterator<Item = Option<u64>>) -> Option<u64> {
    fields.into_iter().flatten().reduce(u64::saturating_add)
}
fn key(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}
fn small(s: &str) -> bool {
    !s.is_empty() && s.len() <= 512
}
const DAY: i64 = 86_400_000;
impl Record {
    pub(crate) fn is_partial(&self) -> bool {
        !self.human && (self.partial || self.tokens.as_ref().and_then(Buckets::complete).is_none())
    }
    /// Peers can identify only origins authorised by the current signed setup.
    pub fn validate(&mut self, now: i64, origin: &BTreeSet<String>) -> bool {
        if !key(&self.key)
            || self.supersedes.as_ref().is_some_and(|s| !key(s))
            || self.at < now - 366 * DAY
            || self.at > now + DAY
            || ![&self.session, &self.call, &self.provider, &self.computer]
                .into_iter()
                .all(|s| small(s))
            || !origin.contains(&self.computer)
            || [&self.skills, &self.pricing_models]
                .into_iter()
                .flatten()
                .any(|list| list.len() > 32 || !list.iter().all(|x| small(x)))
            || self.tokens.as_ref().is_some_and(|t| {
                t.fields()
                    .into_iter()
                    .flatten()
                    .any(|n| n > 9_007_199_254_740_991)
            })
            || self
                .reported_total
                .is_some_and(|n| n > 9_007_199_254_740_991)
        {
            return false;
        }
        for text in [
            &mut self.account,
            &mut self.agent,
            &mut self.title,
            &mut self.bot,
            &mut self.bot_name,
            &mut self.root,
            &mut self.model,
            &mut self.native_session,
        ] {
            if let Some(value) = text.as_mut() {
                *value = value.chars().take(512).collect();
                if value.is_empty() {
                    *text = None;
                }
            }
        }
        if self.root.as_ref() == Some(&self.session) {
            self.root = None;
        }
        self.account_observed &= self.account.is_some();
        true
    }
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Scope {
    pub setup: Option<String>,
    pub own: Option<String>,
    pub peers: BTreeMap<String, String>,
    pub historical: BTreeMap<String, String>,
    pub connected: BTreeSet<String>,
    pub rentals: BTreeSet<String>,
    /// Those in reach whose version doesn't send its usage.
    pub unsupported: BTreeSet<String>,
    /// Those that send it only when asked, and so say nothing new until then.
    pub on_demand: BTreeSet<String>,
    /// This computer reaches none of them now, so it can't say anything of theirs.
    pub cut_off: bool,
}
impl Scope {
    pub fn eligible(&self) -> BTreeSet<String> {
        self.own
            .iter()
            .chain(self.peers.keys())
            .chain(self.historical.keys())
            .cloned()
            .collect()
    }
}
