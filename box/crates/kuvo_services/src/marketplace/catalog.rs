//! Bundled and refreshed Marketplace catalog (`catalog/index.json` and `box/marketplace/catalog-v1.json`).

use std::{collections::HashSet, fs, path::{Path, PathBuf}, sync::{Mutex, OnceLock}, time::Duration};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    config::in_test_folder,
    skills::{
        library::limited_bytes,
        names::is_item_id,
        store::{SkillFailure, SkillFile},
    },
};

pub(crate) const CATALOG_URL: &str = "https://raw.githubusercontent.com/serhatandic/kuvo-catalog/main/index.json";
const MAX_CATALOG: usize = 2 * 1024 * 1024;
const BUNDLED_CATALOG: &str = include_str!("../../../../../catalog/index.json");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CatalogApp { pub id: String, pub title: String, pub category: String, pub summary: String, pub url: String, pub auth: String, #[serde(default, skip_serializing_if = "Option::is_none")] pub logo: Option<String> }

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
}

impl CatalogAgent {
    /// The compatibility New Bot route's template, with no invented defaults.
    pub fn template(&self) -> Value {
        let mut row = serde_json::json!({
            "id": self.id, "name": self.title, "job": self.summary, "instructions": self.instructions,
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

pub fn parse_catalog(raw: &Value) -> Result<Catalog, String> {
    if raw.get("format").and_then(Value::as_u64) != Some(1) { return Err("The catalog has an unsupported format.".into()); }
    let cat: Catalog = serde_json::from_value(raw.clone()).map_err(|_| "The catalog contains invalid items.".to_owned())?;
    if cat.apps.len() > 100 || cat.skills.len() > 100 || cat.agents.len() > 100 { return Err("The catalog contains invalid items.".into()); }
    let app_ids: HashSet<&str> = cat.apps.iter().map(|a| a.id.as_str()).collect();
    let skill_ids: HashSet<&str> = cat.skills.iter().map(|s| s.id.as_str()).collect();
    let ok = distinct(cat.apps.iter().map(|a| a.id.as_str())) && cat.apps.iter().all(|a| {
        valid_id_63(&a.id) && a.id.len() <= 52 && non_empty(&a.title, 100) && non_empty(&a.category, 50)
            && non_empty(&a.summary, 200) && is_endpoint(&a.url) && matches!(a.auth.as_str(), "open" | "oauth" | "token" | "broker") && valid_logo(a.logo.as_deref())
    }) && distinct(cat.skills.iter().map(|s| s.id.as_str())) && cat.skills.iter().all(|s| {
        valid_id_63(&s.id) && non_empty(&s.title, 100) && non_empty(&s.category, 50) && non_empty(&s.summary, 200) && non_empty(&s.version, 64) && valid_catalog_skill_files(&s.files)
    }) && distinct(cat.agents.iter().map(|a| a.id.as_str())) && cat.agents.iter().all(|a| {
        valid_id_63(&a.id) && non_empty(&a.title, 100) && non_empty(&a.category, 50) && non_empty(&a.summary, 200) && non_empty(&a.version, 64)
            && non_empty(&a.instructions, 8000) && non_empty(&a.suggested_model.id, 200) && non_empty(&a.suggested_model.provider_id, 80)
            && distinct(a.apps.iter().map(String::as_str)) && a.apps.iter().all(|id| is_item_id(id) && app_ids.contains(id.as_str()))
            && distinct(a.skills.iter().map(String::as_str)) && a.skills.iter().all(|id| is_item_id(id) && skill_ids.contains(id.as_str()))
            && a.look.as_ref().is_none_or(CatalogLook::valid)
            && a.personality.as_ref().is_none_or(|id| non_empty(id, 100))
            && a.routines.len() <= 10 && distinct(a.routines.iter().map(|r| r.id.as_str()))
            && a.routines.iter().all(|r| valid_id_63(&r.id) && non_empty(&r.title, 100) && non_empty(&r.note, 2000) && matches!(r.every.as_str(), "1d" | "1w"))
    });
    if !ok { return Err("The catalog contains invalid items.".into()); }
    Ok(cat)
}

pub(crate) fn bundled_catalog() -> &'static Catalog {
    static SNAPSHOT: OnceLock<Catalog> = OnceLock::new();
    SNAPSHOT.get_or_init(|| parse_catalog(&serde_json::from_str(BUNDLED_CATALOG).expect("bundled catalog/index.json")).expect("valid bundled catalog/index.json"))
}

pub struct CatalogStore { cache_file: PathBuf, refresh_url: String, cached: Mutex<(bool, Option<Catalog>)>, client: reqwest::Client }

impl CatalogStore {
    pub fn new(home: &Path, account_home: &Path) -> Self {
        let refresh_url = in_test_folder(home, account_home).then(|| std::env::var("KUVO_TEST_MARKETPLACE_CATALOG").ok()).flatten().unwrap_or_else(|| CATALOG_URL.into());
        Self {
            cache_file: home.join("box/marketplace/catalog-v1.json"), refresh_url, cached: Mutex::new((false, None)),
            client: reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).timeout(Duration::from_secs(15)).build().unwrap_or_default(),
        }
    }

    pub fn catalog(&self) -> Catalog {
        if let Ok(mut g) = self.cached.lock() {
            if !g.0 {
                g.0 = true;
                if let Ok(t) = fs::read_to_string(&self.cache_file)
                    && let Ok(v) = serde_json::from_str(&t)
                    && let Ok(p) = parse_catalog(&v)
                    && p.revision > bundled_catalog().revision
                { g.1 = Some(p); }
            }
            if let Some(cat) = &g.1 { return cat.clone(); }
        }
        bundled_catalog().clone()
    }
    pub fn offered_apps(&self) -> Vec<CatalogApp> { self.catalog().apps.into_iter().filter(|a| a.auth != "broker").collect() }
    pub fn offered_agents(&self) -> Vec<CatalogAgent> {
        self.catalog().offered_agents().cloned().collect()
    }

    pub async fn refresh(&self) -> Result<bool, SkillFailure> {
        if self.refresh_url.is_empty() { return Ok(false); }
        let resp = self.client.get(&self.refresh_url).send().await.map_err(|e| SkillFailure::new(502, e.to_string()))?;
        if !resp.status().is_success() { return Err(SkillFailure::new(502, "The catalog download failed.")); }
        let bytes = limited_bytes(resp, MAX_CATALOG).await?;
        let next = parse_catalog(&serde_json::from_slice(&bytes).map_err(|e| SkillFailure::new(422, e.to_string()))?).map_err(|e| SkillFailure::new(422, e))?;
        // Initialize the kept snapshot, then compare and publish under one lock: a late reply
        // to an earlier refresh must not put an older catalog back on disk.
        let _ = self.catalog();
        let mut g = self.cached.lock().map_err(|_| SkillFailure::new(502, "The catalog couldn’t be read."))?;
        let current = g.1.as_ref().map_or(bundled_catalog().revision, |cat| cat.revision);
        if next.revision <= current { return Ok(false); }
        kuvo_store::files::write_atomic(&self.cache_file, &bytes).map_err(|e| SkillFailure::new(502, e.to_string()))?;
        *g = (true, Some(next));
        Ok(true)
    }
}
