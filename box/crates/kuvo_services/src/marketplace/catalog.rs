//! Bundled and refreshed Marketplace catalog (`catalog/index.json` and `box/marketplace/catalog-signed-v1.json`).
//!
//! A refreshed list is taken only signed with the Marketplace key, and what's kept of it is checked
//! again each time it's read. The bundled one came with the release, signed as a whole.

use std::{collections::HashSet, fs, path::{Path, PathBuf}, sync::{Mutex, OnceLock}, time::Duration};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use reqwest::header::{ETAG, HeaderValue, IF_NONE_MATCH};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::time::Instant;

use kuvo_keeper::manifest::{MARKETPLACE_DOMAIN, marketplace_keys, signed_bytes};

use crate::{
    config::in_test_folder,
    skills::{
        library::limited_bytes,
        names::is_item_id,
        store::{SkillFailure, SkillFile},
    },
};

pub(crate) const CATALOG_URL: &str = "https://api.kuvo.run/v1/marketplace/signed";
const MAX_CATALOG: usize = 16 * 1024 * 1024;
/// Of a kind.
const MAX_ENTRIES: usize = 1000;
const BUNDLED_CATALOG: &str = include_str!("../../../../../catalog/index.json");
pub(super) const DOWNLOAD_FAILED: &str = "The catalog download failed.";
pub(super) const NOT_REFRESHED: &str = "The catalog couldn’t be refreshed. Showing the last available copy.";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CatalogApp { pub id: String, pub title: String, pub category: String, pub summary: String, pub url: String, pub auth: String, #[serde(default, skip_serializing_if = "Option::is_none")] pub logo: Option<String>,
    /// Names this entry as the list has it ([`entry_digest`]): what someone was shown before adding it.
    #[serde(skip)] pub digest: String }

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CatalogSkill { pub id: String, pub title: String, pub category: String, pub summary: String, pub version: String, pub files: Vec<SkillFile> }

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Routine { pub id: String, pub title: String, pub every: String, pub note: String }

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SuggestedModel { pub id: String, #[serde(rename = "providerID")] pub provider_id: String }

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CatalogLook { pub color: String, pub shape: String, pub face: String }

impl CatalogLook {
    fn valid(&self) -> bool {
        matches!(self.color.as_str(), "mint" | "sky" | "indigo" | "violet" | "pink" | "coral" | "orange" | "amber" | "lime" | "graphite")
            && matches!(self.shape.as_str(), "round" | "squircle" | "pebble" | "gem" | "bloom" | "loaf" | "capsule" | "dome")
            && matches!(self.face.as_str(), "calm" | "happy" | "sleepy" | "wink" | "curious" | "bright")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CatalogAgent {
    pub id: String, pub title: String, pub category: String, pub summary: String, pub version: String, pub instructions: String,
    pub apps: Vec<String>, pub skills: Vec<String>, #[serde(rename = "suggestedModel")] pub suggested_model: SuggestedModel, pub routines: Vec<Routine>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub look: Option<CatalogLook>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub personality: Option<String>,
    #[serde(default, rename = "wantsProject", skip_serializing_if = "Option::is_none")]
    pub wants_project: Option<bool>,
    /// Names this entry and those of its skills, which come with it.
    #[serde(skip)]
    pub digest: String,
}

impl CatalogAgent {
    /// The compatibility New Bot route's template, with no invented defaults.
    pub fn template(&self) -> Value {
        let mut row = serde_json::json!({
            "id": self.id, "name": self.title, "job": self.summary, "instructions": self.instructions, "digest": self.digest,
        });
        if let Some(look) = &self.look { row["look"] = serde_json::json!(look); }
        if let Some(personality) = &self.personality { row["personality"] = serde_json::json!(personality); }
        if let Some(wants_project) = self.wants_project { row["wantsProject"] = serde_json::json!(wants_project); }
        row
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Catalog {
    pub format: u32,
    /// A snapshot number, independent of its file format. Unnumbered released catalogs are older.
    #[serde(default)]
    pub revision: u64,
    pub apps: Vec<CatalogApp>,
    pub agents: Vec<CatalogAgent>,
    pub skills: Vec<CatalogSkill>,
}

impl Catalog {
    pub(crate) fn offered_agents(&self) -> impl Iterator<Item = &CatalogAgent> {
        let offered: HashSet<&str> = self.apps.iter().filter(|a| a.auth != "broker").map(|a| a.id.as_str()).collect();
        self.agents.iter().filter(move |a| a.apps.iter().all(|id| offered.contains(id.as_str())))
    }
}

pub use kuvo_setup::marketplace_data::is_endpoint;

fn non_empty(s: &str, max: usize) -> bool { !s.trim().is_empty() && s.len() <= max }
fn valid_id_63(s: &str) -> bool {
    let b = s.as_bytes();
    (1..=63).contains(&b.len()) && (b[0].is_ascii_lowercase() || b[0].is_ascii_digit()) && b.iter().all(|&c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
}
fn valid_logo(raw: Option<&str>) -> bool {
    let Some(s) = raw.filter(|s| non_empty(s, 170_000)) else { return false };
    let Ok(b) = STANDARD.decode(s) else { return false };
    STANDARD.encode(&b) == s && b.len() >= 24 && &b[..8] == b"\x89PNG\r\n\x1a\n"
        && (1..=1024).contains(&u32::from_be_bytes([b[16], b[17], b[18], b[19]]))
        && (1..=1024).contains(&u32::from_be_bytes([b[20], b[21], b[22], b[23]]))
}

pub use kuvo_setup::marketplace_data::valid_catalog_skill_files;

fn distinct<'a>(mut iter: impl Iterator<Item = &'a str>) -> bool { let mut s = HashSet::new(); iter.all(|x| s.insert(x)) }

const INVALID: &str = "The catalog contains invalid items.";

/// The entries of a kind this version can read, each ID once. One it can't is left out by itself: a
/// newer kind of entry, or a mistake in one, never takes the rest of the list with it. Each comes with
/// what it was read from, so a digest is of that very entry.
fn entries<'a, T: serde::de::DeserializeOwned>(raw: &'a Value, area: &str, valid: impl Fn(&T) -> bool) -> Result<Vec<(T, &'a Value)>, String> {
    let rows = raw.get(area).and_then(Value::as_array).ok_or(INVALID)?;
    if rows.len() > MAX_ENTRIES { return Err(INVALID.into()); }
    let mut ids = HashSet::new();
    Ok(rows.iter().filter_map(|row| {
        let id = row.get("id").and_then(Value::as_str).filter(|id| valid_id_63(id))?;
        let entry = T::deserialize(row).ok().filter(&valid)?;
        ids.insert(id).then_some((entry, row))
    }).collect())
}

/// The SHA-256 of an entry with everything in it, also what this version doesn't read: every
/// computer with the same list has the same one.
fn entry_digest(entry: &Value) -> String { hex::encode(kuvo_wire::json::digest(entry)) }

/// Whether what's asked for is this entry as it was shown: `digest` names it.
///
/// COMPAT(2027-03-11): An app or computer from before digests names none, and gets the entry as this
/// computer's list has it. Goes when none of those can still ask: a missing one is refused then.
pub(super) fn as_shown(body: &Value, digest: &str) -> bool {
    body.get("digest").is_none_or(|shown| shown.as_str() == Some(digest))
}

pub fn parse_catalog(raw: &Value) -> Result<Catalog, String> {
    if raw.get("format").and_then(Value::as_u64) != Some(1) { return Err("The catalog has an unsupported format.".into()); }
    let revision = match raw.get("revision") {
        None => 0,
        Some(value) => value.as_u64().ok_or(INVALID)?,
    };
    // A new sign-in can come with different endpoint or icon requirements.
    let apps: Vec<CatalogApp> = entries(raw, "apps", |a: &CatalogApp| {
        matches!(a.auth.as_str(), "open" | "oauth" | "token" | "broker")
            && a.id.len() <= 52 && non_empty(&a.title, 100) && non_empty(&a.category, 50)
            && non_empty(&a.summary, 200) && is_endpoint(&a.url) && valid_logo(a.logo.as_deref())
    })?.into_iter().map(|(mut app, row)| { app.digest = entry_digest(row); app }).collect();
    let skills = entries(raw, "skills", |s: &CatalogSkill| {
        non_empty(&s.title, 100) && non_empty(&s.category, 50) && non_empty(&s.summary, 200) && non_empty(&s.version, 64) && valid_catalog_skill_files(&s.files)
    })?;
    // Never offer a bot without all its dependencies or silently change its routine.
    let agents: Vec<CatalogAgent> = entries(raw, "agents", |a: &CatalogAgent| {
        non_empty(&a.title, 100) && non_empty(&a.category, 50) && non_empty(&a.summary, 200) && non_empty(&a.version, 64)
            && non_empty(&a.instructions, 8000) && non_empty(&a.suggested_model.id, 200) && non_empty(&a.suggested_model.provider_id, 80)
            && distinct(a.apps.iter().map(String::as_str)) && a.apps.iter().all(|id| is_item_id(id) && apps.iter().any(|app| &app.id == id))
            && distinct(a.skills.iter().map(String::as_str)) && a.skills.iter().all(|id| is_item_id(id) && skills.iter().any(|(skill, _)| &skill.id == id))
            && a.personality.as_ref().is_none_or(|id| non_empty(id, 100))
            && a.look.as_ref().is_none_or(CatalogLook::valid)
            && a.routines.len() <= 10 && distinct(a.routines.iter().map(|r| r.id.as_str()))
            && a.routines.iter().all(|r| valid_id_63(&r.id) && non_empty(&r.title, 100) && non_empty(&r.note, 2000) && matches!(r.every.as_str(), "1d" | "1w"))
    })?.into_iter().map(|(mut agent, row)| {
        let its = agent.skills.iter().filter_map(|id| skills.iter().find(|(skill, _)| &skill.id == id)).map(|(_, row)| *row);
        agent.digest = entry_digest(&serde_json::json!(std::iter::once(row).chain(its).collect::<Vec<_>>()));
        agent
    }).collect();
    let skills = skills.into_iter().map(|(skill, _)| skill).collect();
    let cat = Catalog { format: 1, revision, apps, skills, agents };
    if cat.apps.iter().all(|a| a.auth == "broker") && cat.skills.is_empty() && cat.offered_agents().next().is_none() {
        return Err("The catalog has no available items.".into());
    }
    Ok(cat)
}

/// The list as it's served and kept: its own bytes, and who signed them.
#[derive(Serialize, Deserialize)]
struct SignedList { list: String, signature: String, key: String }

/// A list signed with one of `keys`. Nothing in it is read before that's known.
fn signed_catalog(envelope: &[u8], keys: &[String]) -> Result<Catalog, String> {
    let signed: SignedList = serde_json::from_slice(envelope).map_err(|_| "The catalog isn’t signed.")?;
    let list = signed_bytes(MARKETPLACE_DOMAIN, &signed.list, &signed.signature, &signed.key, keys).map_err(|e| e.to_string())?;
    parse_catalog(&serde_json::from_slice(&list).map_err(|e| e.to_string())?)
}

pub(crate) fn bundled_catalog() -> &'static Catalog {
    static SNAPSHOT: OnceLock<Catalog> = OnceLock::new();
    SNAPSHOT.get_or_init(|| parse_catalog(&serde_json::from_str(BUNDLED_CATALOG).expect("bundled catalog/index.json")).expect("valid bundled catalog/index.json"))
}

#[derive(Default)]
struct Checks {
    pending: bool,
    /// The last check to finish didn't get a usable catalog.
    failed: bool,
    last_read: Option<Instant>,
}

/// How far the catalog a page is drawn from can be trusted to be the latest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CatalogCheck {
    /// The last check got it, or nothing is ever checked here.
    Current,
    /// A check is outstanding: read again soon.
    Checking,
    /// The last check failed: this is the last usable copy.
    Failed,
}

pub struct CatalogStore {
    cache_file: PathBuf,
    cached: OnceLock<Mutex<Option<Catalog>>>,
    refresh_url: String,
    /// The keys a list is taken from.
    keys: Vec<String>,
    client: Option<reqwest::Client>,
    // Serialize manual and automatic checks. A validator lives only as long as this
    // process, so a new release always gets to compare its own snapshot on startup.
    etag: tokio::sync::Mutex<Option<HeaderValue>>,
    checks: Mutex<Checks>,
    opened: tokio::sync::Notify,
}

impl CatalogStore {
    pub fn new(home: &Path, account_home: &Path) -> Self {
        // Scratch residents never contact the live service. Only a scratch folder may
        // substitute an endpoint, and even there it must be a local fixture.
        let scratch = in_test_folder(home, account_home);
        let test_key = scratch.then(|| std::env::var("KUVO_TEST_MARKETPLACE_KEY").ok()).flatten();
        #[cfg(test)]
        let test_key = test_key.or_else(|| Some(fixture::KEY.into()));
        let refresh_url = if scratch {
            std::env::var("KUVO_TEST_MARKETPLACE_CATALOG").ok()
                .filter(|s| url::Url::parse(s).is_ok_and(|u| u.scheme() == "http" && u.host_str() == Some("127.0.0.1")))
                .unwrap_or_default()
        } else if std::env::var_os("KUVO_TEST_RELAY").is_some()
            || !kuvo_keeper::live_services::allows(CATALOG_URL)
        {
            String::new()
        } else {
            CATALOG_URL.into()
        };
        Self {
            cache_file: home.join("box/marketplace/catalog-signed-v1.json"),
            cached: OnceLock::new(),
            refresh_url,
            keys: marketplace_keys(test_key.as_deref()),
            client: reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(15))
                .build().ok(),
            etag: Default::default(),
            checks: Default::default(),
            opened: Default::default(),
        }
    }

    fn cached(&self) -> &Mutex<Option<Catalog>> {
        self.cached.get_or_init(|| {
            // COMPAT(2027-03-11): A list kept by a version that didn't ask for its signature. Never
            // read, whatever revision it says. Goes with the last release that wrote one.
            let _ = fs::remove_file(self.cache_file.with_file_name("catalog-v1.json"));
            let kept = fs::read(&self.cache_file).ok()
                .and_then(|bytes| signed_catalog(&bytes, &self.keys).ok())
                .filter(|cat| cat.revision > bundled_catalog().revision);
            Mutex::new(kept)
        })
    }

    pub fn catalog(&self) -> Catalog {
        self.cached().lock().ok().and_then(|g| g.clone()).unwrap_or_else(|| bundled_catalog().clone())
    }

    pub fn offered_apps(&self) -> Vec<CatalogApp> { self.catalog().apps.into_iter().filter(|a| a.auth != "broker").collect() }
    pub fn offered_agents(&self) -> Vec<CatalogAgent> {
        self.catalog().offered_agents().cloned().collect()
    }

    /// Page opens, searches and automatic re-reads share the same GET. Group a burst of
    /// reads into one check, and tell the caller to read again while it is outstanding.
    pub(super) fn page_read(&self) -> CatalogCheck {
        if self.refresh_url.is_empty() { return CatalogCheck::Current; }
        let Ok(mut checks) = self.checks.lock() else { return CatalogCheck::Failed };
        let previous = checks.last_read.replace(Instant::now());
        if !checks.pending && previous.is_none_or(|last| last.elapsed() >= Duration::from_secs(10)) {
            checks.pending = true;
            self.opened.notify_one();
        }
        if checks.pending { CatalogCheck::Checking } else if checks.failed { CatalogCheck::Failed } else { CatalogCheck::Current }
    }

    pub(super) async fn keep_current(&self) {
        use kuvo_os::timer_fires::{self, Timer};
        if self.refresh_url.is_empty() { return; }
        const DAY: Duration = Duration::from_secs(24 * 60 * 60);
        // The first tick is immediate, including after an offline restart.
        let mut daily = timer_fires::interval(Timer::MarketplaceCatalog, DAY);
        daily.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                biased;
                _ = daily.tick() => {
                    let mut checks = self.checks.lock().unwrap();
                    if checks.pending { continue; }
                    checks.pending = true;
                }
                _ = self.opened.notified() => (),
            }
            let _ = self.check().await;
            self.checks.lock().unwrap().pending = false;
        }
    }

    /// A check someone asked for. The page they read next shows what it came to, without
    /// starting another.
    pub async fn refresh(&self) -> Result<bool, SkillFailure> {
        let result = self.check().await;
        if let Ok(mut checks) = self.checks.lock() { checks.last_read = Some(Instant::now()); }
        result
    }

    /// One check at a time. How it ended is kept before the next can start.
    async fn check(&self) -> Result<bool, SkillFailure> {
        if self.refresh_url.is_empty() { return Ok(false); }
        let mut etag = self.etag.lock().await;
        let result = self.download(&mut etag).await;
        if let Ok(mut checks) = self.checks.lock() { checks.failed = result.is_err(); }
        result
    }

    async fn download(&self, etag: &mut Option<HeaderValue>) -> Result<bool, SkillFailure> {
        let client = self.client.as_ref().ok_or_else(|| SkillFailure::new(502, DOWNLOAD_FAILED))?;
        let mut request = client.get(&self.refresh_url);
        if let Some(tag) = etag.as_ref() {
            request = request.header(IF_NONE_MATCH, tag);
        }
        let resp = request.send().await.map_err(|e| SkillFailure::new(502, e.to_string()))?;
        // (Only an answer where it was told what's here: otherwise it says nothing about the list.)
        if resp.status() == reqwest::StatusCode::NOT_MODIFIED && etag.is_some() { return Ok(false); }
        if resp.status() != reqwest::StatusCode::OK { return Err(SkillFailure::new(502, DOWNLOAD_FAILED)); }
        let tag = resp.headers().get(ETAG).cloned();
        let bytes = limited_bytes(resp, MAX_CATALOG).await?;
        let next = signed_catalog(&bytes, &self.keys).map_err(|e| SkillFailure::new(422, e))?;
        let cached = self.cached();
        let unreadable = || SkillFailure::new(502, "The catalog couldn’t be read.");
        let current = cached.lock().map_err(|_| unreadable())?.as_ref().map_or(bundled_catalog().revision, |cat| cat.revision);
        if next.revision < current { return Ok(false); }
        let changed = next.revision > current;
        if changed {
            // Keep the original bytes, for the next start to check and for a later release that
            // understands more of them.
            // Readers can still take the old snapshot during the atomic write.
            kuvo_store::files::write_atomic(&self.cache_file, &bytes).map_err(|e| SkillFailure::new(502, e.to_string()))?;
            *cached.lock().map_err(|_| unreadable())? = Some(next);
        }
        *etag = tag;
        Ok(changed)
    }
}

/// Lists signed with a key of the tests' own.
#[cfg(test)]
pub(crate) mod fixture {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};

    pub(crate) const KEY: &str = "6kpsY+KcUgq+9VB7Ey7F+ZVHdq6+vnuSQh7qaRRG0iw=";

    pub(crate) fn sign_with(seed: u8, domain: &[u8], list: &str) -> String {
        let key = SigningKey::from_bytes(&[seed; 32]);
        serde_json::json!({
            "list": STANDARD.encode(list),
            "signature": STANDARD.encode(key.sign(&[domain, list.as_bytes()].concat()).to_bytes()),
            "key": STANDARD.encode(key.verifying_key().to_bytes()),
        }).to_string()
    }

    pub(crate) fn sign(list: &str) -> String { sign_with(7, MARKETPLACE_DOMAIN, list) }
}

// A real catalog worker and loopback feed. Advance Tokio time without letting the
// network fixture's readiness determine when a day has elapsed.
#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn a_development_home_stays_on_the_bundled_catalog() {
        let profile = tempfile::tempdir().unwrap();
        let home = profile.path().join(".kuvo-code");
        fs::create_dir(&home).unwrap();
        let store = CatalogStore::new(&home, profile.path());
        assert!(store.refresh_url.is_empty());
        assert!(!store.catalog().apps.is_empty());
    }

    #[test]
    fn an_entry_it_cannot_read_is_left_out_and_a_long_list_is_taken_whole() {
        let good = serde_json::to_value(bundled_catalog()).unwrap();
        let ids = |catalog: &Catalog| catalog.skills.iter().map(|skill| skill.id.clone()).collect::<Vec<_>>();
        let had = ids(bundled_catalog());
        // Our own list has nothing to leave out.
        let ours: Value = serde_json::from_str(BUNDLED_CATALOG).unwrap();
        for area in ["apps", "skills", "agents"] {
            assert_eq!(good[area].as_array().unwrap().len(), ours[area].as_array().unwrap().len(), "{area}");
        }
        let mut mixed = good.clone();
        let skill = mixed["skills"][0].clone();
        let with = |key: &str, value: Value| { let mut row = skill.clone(); row["id"] = "odd".into(); row[key] = value; row };
        mixed["skills"].as_array_mut().unwrap().extend([
            with("files", serde_json::json!([])), with("title", "".into()), with("id", "Not An ID".into()), with("id", Value::Null),
            with("files", serde_json::json!({"kind": "new"})), "words".into(), skill.clone(),
        ]);
        mixed["apps"].as_array_mut().unwrap().push(serde_json::json!({"id": "half", "auth": "token"}));
        let read = parse_catalog(&mixed).unwrap();
        assert_eq!(ids(&read), had);
        assert_eq!(read.apps.len(), bundled_catalog().apps.len());

        let mut long = good.clone();
        long["skills"] = (0..MAX_ENTRIES).map(|n| { let mut row = skill.clone(); row["id"] = format!("skill-{n}").into(); row }).collect();
        assert_eq!(parse_catalog(&long).unwrap().skills.len(), MAX_ENTRIES);

        // Nothing readable at all is a broken list, not an empty Marketplace.
        let none = serde_json::json!({"format": 1, "revision": 9, "apps": [{"id": "half"}], "skills": ["words"], "agents": []});
        assert!(parse_catalog(&none).is_err());
    }

    /// The feed's next request, answered.
    async fn serve(server: &tokio::net::TcpListener, status: &str, body: &str) {
        let (mut socket, _) = server.accept().await.unwrap();
        let mut request = Vec::new();
        while !request.ends_with(b"\r\n\r\n") {
            assert_ne!(socket.read_buf(&mut request).await.unwrap(), 0);
        }
        let response = format!("HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}", body.len());
        socket.write_all(response.as_bytes()).await.unwrap();
    }

    /// Yields to the socket and worker, without auto-advancing the paused clock, until `done`.
    async fn settle(mut done: impl FnMut() -> bool) {
        for _ in 0..10000 {
            if done() { return; }
            tokio::task::yield_now().await;
        }
        panic!("the check did not finish");
    }

    #[tokio::test(start_paused = true)]
    async fn a_page_knows_a_check_under_way_from_one_that_ended_and_one_that_failed() {
        let home = tempfile::tempdir().unwrap();
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut store = CatalogStore::new(home.path(), &home.path().join("account"));
        assert_eq!(store.page_read(), CatalogCheck::Current, "nothing is checked here");
        store.refresh_url = format!("http://{}/v1/marketplace", server.local_addr().unwrap());
        let store = std::sync::Arc::new(store);
        let good = fixture::sign(&serde_json::to_string(bundled_catalog()).unwrap());

        // Opened before the first check has answered.
        assert_eq!(store.page_read(), CatalogCheck::Checking);
        let worker = tokio::spawn({
            let store = store.clone();
            async move { store.keep_current().await }
        });
        for _ in 0..100 { tokio::task::yield_now().await; }
        assert_eq!(store.page_read(), CatalogCheck::Checking, "still waiting for the feed");
        let (feed, read) = (server, store.clone());
        let feed = tokio::spawn({
            let good = good.clone();
            async move { serve(&feed, "200 OK", &good).await; feed }
        });
        settle(|| read.page_read() != CatalogCheck::Checking).await;
        assert_eq!(store.page_read(), CatalogCheck::Current);
        let feed = feed.await.unwrap();

        // Opened again later: checked again, and this one fails.
        tokio::time::advance(Duration::from_secs(11)).await;
        assert_eq!(store.page_read(), CatalogCheck::Checking);
        let feed = tokio::spawn(async move { serve(&feed, "503 Service Unavailable", "").await; feed });
        settle(|| read.page_read() != CatalogCheck::Checking).await;
        assert_eq!(store.page_read(), CatalogCheck::Failed);
        assert_eq!(store.page_read(), CatalogCheck::Failed, "reading the result doesn't check again");
        let feed = feed.await.unwrap();

        // Asked for again: the next read has its answer, with no further check.
        tokio::time::advance(Duration::from_secs(11)).await;
        let feed = tokio::spawn(async move { serve(&feed, "200 OK", &good).await; });
        let asked = tokio::spawn({
            let store = store.clone();
            async move { store.refresh().await.is_ok() }
        });
        settle(|| asked.is_finished()).await;
        assert!(asked.await.unwrap());
        assert_eq!(store.page_read(), CatalogCheck::Current);
        feed.await.unwrap();
        worker.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn a_resident_without_a_page_open_picks_up_the_next_days_catalog() {
        let home = tempfile::tempdir().unwrap();
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut store = CatalogStore::new(home.path(), &home.path().join("account"));
        store.refresh_url = format!("http://{}/v1/marketplace", server.local_addr().unwrap());
        let store = std::sync::Arc::new(store);
        let worker = tokio::spawn({
            let store = store.clone();
            async move { store.keep_current().await }
        });
        let first = bundled_catalog().revision + 1;
        let feed = tokio::spawn(async move {
            for revision in first..=first + 1 {
                let mut snapshot = bundled_catalog().clone();
                snapshot.revision = revision;
                snapshot.skills[0].version = revision.to_string();
                serve(&server, "200 OK", &fixture::sign(&serde_json::to_string(&snapshot).unwrap())).await;
            }
        });
        for revision in first..=first + 1 {
            if revision > first {
                tokio::time::advance(Duration::from_secs(24 * 60 * 60)).await;
            }
            // Yield to the socket and worker without auto-advancing the paused clock.
            for _ in 0..10000 {
                tokio::task::yield_now().await;
                if store.catalog().revision == revision { break; }
            }
            assert_eq!(store.catalog().skills[0].version, revision.to_string());
        }
        feed.await.unwrap();
        worker.abort();
    }

    /// The bundled list with a skill changed, at `revision`.
    fn list_at(revision: u64) -> String {
        let mut list = bundled_catalog().clone();
        list.revision = revision;
        list.skills[0].version = revision.to_string();
        serde_json::to_string(&list).unwrap()
    }

    async fn answered(store: &mut CatalogStore, body: &str) -> Result<bool, SkillFailure> { answered_with(store, "200 OK", body).await }

    async fn answered_with(store: &mut CatalogStore, status: &str, body: &str) -> Result<bool, SkillFailure> {
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        store.refresh_url = format!("http://{}/v1/marketplace/signed", server.local_addr().unwrap());
        tokio::join!(store.refresh(), serve(&server, status, body)).0
    }

    #[tokio::test]
    async fn only_a_signed_list_replaces_the_one_that_was_there() {
        let home = tempfile::tempdir().unwrap();
        let mut store = CatalogStore::new(home.path(), &home.path().join("account"));
        let ours = bundled_catalog().revision;
        let list = list_at(ours + 1);
        let good = fixture::sign(&list);
        let with = |key: &str, value: Value| {
            let mut envelope: Value = serde_json::from_str(&good).unwrap();
            envelope[key] = value;
            envelope.to_string()
        };
        let other = fixture::sign_with(8, MARKETPLACE_DOMAIN, &list);
        let other: Value = serde_json::from_str(&other).unwrap();
        for (what, body) in [
            ("no signature", list.clone()),
            ("an empty one", with("signature", "".into())),
            ("one left out", with("signature", Value::Null)),
            ("changed bytes", with("list", STANDARD.encode(list_at(ours + 2)).into())),
            ("another key", other.to_string()),
            ("another key under ours' name", with("signature", other["signature"].clone())),
            ("signed as a release", fixture::sign_with(7, b"kuvo-box v1\n", &list)),
            ("not a list", "<html>".into()),
        ] {
            assert!(answered(&mut store, &body).await.is_err(), "{what}");
            assert_eq!(store.page_read(), CatalogCheck::Failed, "{what}");
            assert_eq!(store.catalog().revision, ours, "{what}");
            assert!(!store.cache_file.exists(), "{what}");
        }
        // "Nothing new" to a check that didn't say what it has.
        assert!(answered_with(&mut store, "304 Not Modified", "").await.is_err());
        assert_eq!(store.page_read(), CatalogCheck::Failed);
        assert!(answered(&mut store, &good).await.unwrap());
        assert_eq!(store.catalog().skills[0].version, (ours + 1).to_string());

        // An older signed list, or the same one again, changes nothing and is no failure.
        for revision in [ours, ours + 1] {
            assert!(!answered(&mut store, &fixture::sign(&list_at(revision))).await.unwrap());
            assert_eq!(store.catalog().revision, ours + 1);
        }

        // Kept for the next start, and checked again there.
        let next = || CatalogStore::new(home.path(), &home.path().join("account"));
        assert_eq!(next().catalog().revision, ours + 1);
        fs::write(&store.cache_file, with("list", STANDARD.encode(list_at(ours + 2)).into())).unwrap();
        assert_eq!(next().catalog().revision, ours, "a kept list that was changed");
        fs::write(&store.cache_file, list_at(ours + 2)).unwrap();
        assert_eq!(next().catalog().revision, ours, "a kept list without a signature");
    }

    #[tokio::test]
    async fn a_list_kept_by_an_older_version_is_dropped_whatever_its_revision() {
        let home = tempfile::tempdir().unwrap();
        let old = home.path().join("box/marketplace/catalog-v1.json");
        fs::create_dir_all(old.parent().unwrap()).unwrap();
        fs::write(&old, list_at(u64::MAX)).unwrap();
        let mut store = CatalogStore::new(home.path(), &home.path().join("account"));
        let ours = bundled_catalog().revision;
        assert_eq!(store.catalog().revision, ours);
        assert!(!old.exists());
        assert!(answered(&mut store, &fixture::sign(&list_at(ours + 1))).await.unwrap());
        assert_eq!(store.catalog().revision, ours + 1);
    }

    #[test]
    fn a_released_kuvo_takes_the_marketplace_and_offline_keys_and_not_the_release_key() {
        use kuvo_keeper::{manifest::{OFFLINE_UPDATE_KEY, UPDATE_KEYS}, marketplace_key::MARKETPLACE_KEY};
        let keys = marketplace_keys(None);
        assert_eq!(keys, [MARKETPLACE_KEY, OFFLINE_UPDATE_KEY]);
        assert_eq!(keys.iter().filter(|key| UPDATE_KEYS.contains(&key.as_str())).count(), 1);
    }

    #[test]
    fn a_digest_names_all_of_an_entry_and_a_bots_skills_with_it() {
        let mut list = serde_json::to_value(bundled_catalog()).unwrap();
        let (app, skill) = (list["apps"].as_array().unwrap().iter().find(|a| a["auth"] != "broker").unwrap()["id"].clone(), list["skills"][0]["id"].clone());
        list["agents"] = serde_json::json!([{ "id": "helper", "title": "Helper", "category": "Work", "summary": "Helps.", "version": "1",
            "instructions": "Help.", "apps": [app], "skills": [skill], "suggestedModel": { "id": "m", "providerID": "p" }, "routines": [] }]);
        let digests = |list: &Value| {
            let read = parse_catalog(list).unwrap();
            (read.apps[0].digest.clone(), read.agents[0].digest.clone())
        };
        let was = digests(&list);
        assert_eq!((was.0.len(), was.1.len()), (64, 64));
        assert_eq!(digests(&serde_json::from_str(&list.to_string()).unwrap()), was);
        let changed = |change: &dyn Fn(&mut Value)| { let mut next = list.clone(); change(&mut next); digests(&next) };
        let app = changed(&|l| l["apps"][0]["url"] = "https://elsewhere.invalid/mcp".into());
        assert!(app.0 != was.0 && app.1 == was.1);
        // What this version can't read is part of what was shown too.
        assert_ne!(changed(&|l| l["apps"][0]["newer"] = 1.into()).0, was.0);
        assert_ne!(changed(&|l| l["agents"][0]["instructions"] = "Something else.".into()).1, was.1);
        assert_ne!(changed(&|l| l["skills"][0]["files"][0]["content"] = "---\nname: changed\n---\n".into()).1, was.1);
        // One it can't read before it, by the same ID, names nothing: the digest is of the one that's shown.
        for (area, digest) in [("apps", 0), ("agents", 1), ("skills", 1)] {
            let with = |change: &str| changed(&|l| {
                l[area][0]["newer"] = change.into();
                let id = l[area][0]["id"].clone();
                l[area].as_array_mut().unwrap().insert(0, serde_json::json!({ "id": id, "kind": "unreadable" }));
            });
            let pick = |(app, agent): (String, String)| if digest == 0 { app } else { agent };
            assert_ne!(pick(with("one")), pick(with("another")), "{area}");
        }
    }
}
