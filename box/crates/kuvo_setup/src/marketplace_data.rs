//! The validated setup-wide Marketplace library. Kept here so joining computers and the
//! Marketplace routes use the same record format and limits.

use base64::{Engine as _, engine::general_purpose::STANDARD};
use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashSet};

pub mod blobs;

// Inline catalog and compatibility copies keep their original limits.
pub const SKILL_FILE_LIMIT: usize = 64 * 1024;
pub const SKILL_MAX_FILES: usize = 100;
/// What versions before 0.8.0 take for a skill marked as one from GitHub. They refuse a whole list
/// that has a larger one, so a larger one is written another way (see `InstalledSkill`).
pub const GITHUB_BYTES: usize = 3 * 1024 * 1024;
pub const GITHUB_FILES: usize = 160;
// Stored folder discovery and Recently Deleted read instructions up to this size.
pub const README_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillFile {
    pub path: String,
    pub sha256: String,
    pub data: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillSource {
    pub repository: String,
    pub path: String,
    pub commit: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub r#ref: Option<String>,
}

pub fn is_skill_folder(name: &str) -> bool {
    let len = name.encode_utf16().count();
    (1..=128).contains(&len)
        && !name.starts_with('.')
        && !name.chars().any(|c| matches!(c, '/' | '\\' | '\0'))
}

pub fn is_item_id(id: &str) -> bool {
    let b = id.as_bytes();
    let alnum = |c: u8| c.is_ascii_lowercase() || c.is_ascii_digit();
    (1..=64).contains(&b.len())
        && alnum(b[0])
        && alnum(b[b.len() - 1])
        && b.iter().all(|&c| alnum(c) || c == b'-')
}

pub fn is_relative_file(file: &str) -> bool {
    if file.is_empty()
        || file.len() > 240
        || file.starts_with('/')
        || file.ends_with('/')
        || file.contains('\\')
        || file.contains('\0')
    {
        return false;
    }
    let parts: Vec<&str> = file.split('/').collect();
    (1..=16).contains(&parts.len())
        && parts.iter().all(|p| {
            !p.is_empty()
                && *p != "."
                && *p != ".."
                && !p.starts_with('.')
                && !p.chars().any(char::is_control)
        })
}

pub fn is_github_folder(folder: &str) -> bool {
    if folder.is_empty() {
        return true;
    }
    let normalized = folder
        .split('/')
        .map(|p| match p.strip_prefix('.') {
            Some(r) if !r.is_empty() && !r.starts_with('.') => format!("_{r}"),
            _ => p.to_owned(),
        })
        .collect::<Vec<_>>()
        .join("/");
    is_relative_file(&normalized)
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}
pub fn pack_file(rel: &str, bytes: &[u8]) -> SkillFile {
    SkillFile {
        path: rel.into(),
        data: STANDARD.encode(bytes),
        sha256: sha256_hex(bytes),
    }
}
pub fn is_commit_id(s: &str) -> bool {
    s.len() == 40 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}
pub fn is_repo_id(s: &str) -> bool {
    s.split_once('/').is_some_and(|(o, r)| {
        (1..=39).contains(&o.len())
            && (1..=100).contains(&r.len())
            && !r.contains('/')
            && o.as_bytes()[0].is_ascii_alphanumeric()
            && o.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
            && r.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
    })
}
pub fn valid_skill_source(s: &SkillSource) -> bool {
    is_repo_id(&s.repository)
        && is_github_folder(&s.path)
        && is_commit_id(&s.commit)
        && s.r#ref.as_ref().is_none_or(|r| r.len() <= 240)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuiltinSkill {
    pub id: String,
    pub title: String,
    pub summary: String,
}

pub fn is_endpoint(value: &str) -> bool {
    value.len() <= 1024
        && !value
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, '{' | '}'))
        && Url::parse(value).is_ok_and(|u| {
            u.scheme() == "https"
                && u.username().is_empty()
                && u.password().is_none()
                && u.query().is_none()
                && u.fragment().is_none()
        })
}

pub fn valid_catalog_skill_files(files: &[SkillFile]) -> bool {
    valid_files(files, SKILL_MAX_FILES, SKILL_FILE_LIMIT)
}

pub fn valid_files(files: &[SkillFile], count: usize, limit: usize) -> bool {
    check_files(files, count, limit, |f| {
        if f.data.len() > limit.div_ceil(3) * 4 { return None; }
        let bytes = STANDARD.decode(&f.data).ok()?;
        (STANDARD.encode(&bytes) == f.data && sha256_hex(&bytes) == f.sha256).then_some(bytes.len())
    })
}

fn check_files(files: &[SkillFile], count: usize, limit: usize, size: impl Fn(&SkillFile) -> Option<usize>) -> bool {
    if files.is_empty() || files.len() > count {
        return false;
    }
    let (mut total, mut paths) = (0usize, HashSet::new());
    for f in files {
        if !is_relative_file(&f.path) || f.path.contains(':') { return false; }
        let Some(len) = size(f) else { return false; };
        total = total.saturating_add(len);
        if total > limit
            || (f.path == "SKILL.md" && len > README_BYTES)
            || !paths.insert(f.path.as_str())
        {
            return false;
        }
    }
    paths.contains("SKILL.md")
        && paths.iter().all(|f| {
            let p: Vec<&str> = f.split('/').collect();
            (1..p.len()).all(|n| !paths.contains(p[..n].join("/").as_str()))
        })
}

/// Compact v1 JSON, including base64 file data, integrations and removal records.
pub const MAX_BYTES: usize = kuvo_wire::documents::MARKETPLACE_BYTES;
/// A peer that reports a revision may still only understand 2 MiB and small
/// packages. Check even tiny libraries (101 empty files also require an update).
pub fn needs_large_skills(value: &Value) -> bool {
    blobs::has_refs(value) || value["skills"].as_array().is_some_and(|skills| {
        skills.iter().any(|skill| needs_large_files(&skill["files"]))
    }) || serde_json::to_vec(value).map_or(true, |json| json.len() > kuvo_wire::documents::PREVIOUS_MARKETPLACE_BYTES)
}

/// Read only lengths from an already packed package, without decoding it on every lease.
pub fn needs_large_files(files: &Value) -> bool {
    exceeds_inline_limits(files, false)
}

fn inline_limits(large_github: bool) -> (usize, usize) {
    if large_github {
        (GITHUB_FILES, GITHUB_BYTES)
    } else {
        (SKILL_MAX_FILES, SKILL_FILE_LIMIT)
    }
}

fn exceeds_inline_limits(files: &Value, large_github: bool) -> bool {
    let (count, limit) = inline_limits(large_github);
    files.as_array().is_some_and(|files| {
        files.len() > count
            || files
                .iter()
                .map(|file| {
                    blobs::size(file).unwrap_or_else(|| {
                        decoded_size(file["data"].as_str().unwrap_or_default())
                    })
                })
                .sum::<usize>()
                > limit
    })
}

/// Names the skills left out of a copy made for computers that can't read them. Released
/// versions ignore the field and drop it when they save, so a list they change is theirs.
const LEFT_OUT: &str = "skillsLeftOut";
// A bounded copy made by a file-aware writer names every omitted skill, even
// when none fit. Old writers drop this field when they save their own list.
const INLINE_COPY: &str = "inlineSkillFiles";

/// Whether this copy lacks skills the setup has. It never replaces a whole one.
pub fn lacks_skills(value: &Value) -> bool {
    value.get(LEFT_OUT).is_some() || value.get("fileSkillsLeftOut").is_some()
}

fn left_out(value: &Value) -> BTreeSet<String> {
    let names = value.get(LEFT_OUT).or_else(|| value.get("fileSkillsLeftOut")).and_then(Value::as_array);
    names.into_iter().flatten().filter_map(|name| name.as_str().map(str::to_owned)).collect()
}

/// The library without the skills an older computer can't read, saying which. Everything else
/// stays: such a computer takes a missing integration as removed, and deletes its sign-in.
/// None where each skill is one it can read.
pub fn for_older_computers(value: &Value) -> Option<Value> {
    let (large, kept): (Vec<&Value>, Vec<&Value>) = value["skills"]
        .as_array()?
        .iter()
        .partition(|skill| needs_large_files(&skill["files"]));
    if large.is_empty() {
        return None;
    }
    let mut names = left_out(value);
    names.extend(large.iter().filter_map(|skill| skill["name"].as_str().map(str::to_owned)));
    let mut copy: Map<String, Value> = value
        .as_object()?
        .iter()
        .filter(|(field, _)| !matches!(field.as_str(), "skills" | LEFT_OUT))
        .map(|(field, value)| (field.clone(), value.clone()))
        .collect();
    copy.insert("skills".into(), json!(kept));
    copy.insert(LEFT_OUT.into(), json!(names));
    Some(Value::Object(copy))
}

/// Retain skills the writer couldn't have had. An editor rename removes the old
/// name without a removal record, so absence alone must never trigger adoption.
pub(crate) fn keep_unknown_skills(previous: &Value, next: &mut Value, kept: &[String]) -> Result<Vec<String>, crate::Error> {
    let missing = left_out(next);
    let known = |next: &Value, name: &str| {
        let named = |field: &str| next[field].as_array().into_iter().flatten()
            .filter(|row| row["name"] == name).collect::<Vec<_>>();
        !named("skills").is_empty()
            || named("removedSkills").iter().any(|row| row["restored"] != true)
    };
    let size = |value: &Value| serde_json::to_vec(value).map_or(MAX_BYTES, |json| json.len());
    let mut room = MAX_BYTES.saturating_sub(size(next));
    let older = next["skillFiles"] != 1 && next[INLINE_COPY] != true;
    // Unmarked lists also come from before larger GitHub packages. Only a
    // list carrying one proves that writer could read the higher limits.
    let large_github = older && next["skills"].as_array().is_some_and(|skills| {
        skills.iter().any(|s| s["origin"] == "github" && needs_large_files(&s["files"]))
    });
    let mut added = Vec::new();
    for skill in previous["skills"].as_array().into_iter().flatten() {
        let Some(name) = skill["name"].as_str() else { continue };
        let unknown = missing.contains(name)
            || previous["joiningFiles"] == true
            || kept.iter().any(|id| id == name)
            || (older && exceeds_inline_limits(&skill["files"], large_github && skill["origin"] == "github"));
        // (With the comma between two skills.)
        let needs = size(skill) + 1;
        if !unknown || known(next, name) { continue; }
        if needs > room { return Err(crate::Error::Capacity); }
        let Some(skills) = next["skills"].as_array_mut() else { break };
        skills.push(skill.clone());
        room -= needs;
        added.push(name.to_owned());
    }
    Ok(added)
}

pub const CORRUPT: &str = "The saved Marketplace data could not be read.";
pub const FULL: &str =
    "Your setup’s Marketplace storage is full. Remove a skill before adding another.";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultHeader {
    pub item: String,
    pub header: String,
    pub bearer: bool,
}

impl VaultHeader {
    pub const DEFAULT_HEADER: &'static str = "Authorization";
    pub const FALLBACK_HEADER: &'static str = "X-API-Key";

    pub fn allowed(name: &str) -> bool {
        http::HeaderName::from_bytes(name.as_bytes()).is_ok()
            && !matches!(name.to_ascii_lowercase().as_str(),
                "host" | "connection" | "proxy-authorization" | "proxy-connection" | "transfer-encoding" |
                "content-length" | "upgrade" | "te" | "trailer" | "cookie" | "accept" | "content-type" |
                "mcp-session-id" | "mcp-protocol-version" | "last-event-id" | "expect" | "accept-encoding")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledApp {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault_header: Option<VaultHeader>,
    pub id: String,
    pub title: String,
    pub category: String,
    pub summary: String,
    pub url: String,
    pub auth: String,
    pub origin: String,
    /// A server-advertised raster icon on its own origin, or a bounded PNG data URI.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logo: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codemode: Option<bool>,
    /// A new installation of the same endpoint must not inherit a removed one's sign-in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installation: Option<String>,
}

pub fn valid_headers(headers: &BTreeMap<String, String>) -> bool {
    headers.len() <= 32
        && headers.iter().all(|(key, value)| {
            http::HeaderName::from_bytes(key.as_bytes()).is_ok()
                && value.len() <= 8192
                && http::HeaderValue::from_str(value).is_ok()
        })
        && headers
            .keys()
            .map(|k| k.to_ascii_lowercase())
            .collect::<HashSet<_>>()
            .len()
            == headers.len()
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(from = "WrittenSkill")]
pub struct InstalledSkill {
    pub name: String,
    pub files: Vec<SkillFile>,
    pub origin: String,
    pub source: Option<SkillSource>,
    pub version: Option<String>,
}

/// A skill as it's kept and sent. One from GitHub that is larger than earlier versions take from
/// there is written as one from a folder, which they take at this size, with its source in a field
/// they skip: they keep and use the skill, and only its updates need a newer version.
#[derive(Deserialize)]
struct WrittenSkill {
    name: String,
    files: Vec<SkillFile>,
    origin: String,
    #[serde(default)]
    source: Option<SkillSource>,
    #[serde(default)]
    version: Option<String>,
    #[serde(default, rename = "githubSource")]
    github_source: Option<SkillSource>,
}

impl From<WrittenSkill> for InstalledSkill {
    fn from(w: WrittenSkill) -> Self {
        let (origin, source) = match w.github_source {
            Some(source) if w.origin == "folder" && w.source.is_none() => ("github".into(), Some(source)),
            _ => (w.origin, w.source),
        };
        Self { name: w.name, files: w.files, origin, source, version: w.version }
    }
}

impl InstalledSkill {
    fn larger_than_older_versions_take(&self) -> bool {
        let size = |f: &SkillFile| match f.data.strip_prefix('@') {
            Some(size) => size.parse().unwrap_or(usize::MAX),
            None => decoded_size(&f.data),
        };
        self.origin == "github"
            && (self.files.len() > GITHUB_FILES
                || self.files.iter().map(size).fold(0, usize::saturating_add) > GITHUB_BYTES)
    }

    fn write<S: serde::Serializer>(&self, to: S, with_source: bool) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let apart = self.larger_than_older_versions_take();
        let mut out = to.serialize_struct("InstalledSkill", 5)?;
        out.serialize_field("name", &self.name)?;
        out.serialize_field("files", &self.files)?;
        out.serialize_field("origin", if apart { "folder" } else { &self.origin })?;
        if let Some(source) = self.source.as_ref().filter(|_| !apart) {
            out.serialize_field("source", source)?;
        }
        if let Some(version) = &self.version {
            out.serialize_field("version", version)?;
        }
        if let Some(source) = self.source.as_ref().filter(|_| apart && with_source) {
            out.serialize_field("githubSource", source)?;
        }
        out.end()
    }
}

impl Serialize for InstalledSkill {
    fn serialize<S: serde::Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        self.write(to, true)
    }
}

fn decoded_size(data: &str) -> usize {
    let padding = data.len() - data.trim_end_matches('=').len();
    (data.len() / 4 * 3).saturating_sub(padding)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemovedManaged {
    pub origin: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<SkillSource>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemovedSkill {
    pub name: String,
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restored: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub builtin: Option<BuiltinSkill>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub managed: Option<RemovedManaged>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Installations {
    pub format: u32,
    pub apps: Vec<InstalledApp>,
    pub skills: Vec<InstalledSkill>,
    /// Removed names stay reserved for a *new* installation identity, not for duplicate checks.
    #[serde(rename = "removedApps", default, skip_serializing_if = "BTreeSet::is_empty")]
    pub removed_apps: BTreeSet<String>,
    #[serde(
        rename = "removedSkills",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub removed_skills: Option<Vec<RemovedSkill>>,
}

impl Default for Installations {
    fn default() -> Self {
        Self {
            format: 1,
            apps: Vec::new(),
            skills: Vec::new(),
            removed_apps: BTreeSet::new(),
            removed_skills: None,
        }
    }
}

pub fn removal_for<'a>(state: &'a Installations, name: &str) -> Option<&'a RemovedSkill> {
    state
        .removed_skills
        .as_deref()?
        .iter()
        .find(|r| r.name == name && r.restored != Some(true))
}
/// The same on every version: an earlier one never sees `githubSource`.
pub fn skill_revision(skill: &InstalledSkill) -> String {
    let mut text = Vec::new();
    let _ = skill.write(&mut serde_json::Serializer::new(&mut text), false);
    sha256_hex(&text)
}
fn non_empty(s: &str, max: usize) -> bool {
    !s.trim().is_empty() && s.len() <= max
}

pub fn valid_logo_png(bytes: &[u8]) -> bool {
    bytes.len() >= 24 && bytes.len() <= 128 * 1024 && &bytes[..8] == b"\x89PNG\r\n\x1a\n"
        && (1..=1024).contains(&u32::from_be_bytes(bytes[16..20].try_into().unwrap()))
        && (1..=1024).contains(&u32::from_be_bytes(bytes[20..24].try_into().unwrap()))
}

pub fn valid_custom_logo(endpoint: &str, logo: &str) -> bool {
    if let Some(data) = logo.strip_prefix("data:image/png;base64,") {
        return data.len() <= 16 * 1024 && STANDARD.decode(data).is_ok_and(|bytes|
            valid_logo_png(&bytes) && STANDARD.encode(bytes) == data);
    }
    is_endpoint(logo) && Url::parse(logo).ok().zip(Url::parse(endpoint).ok())
        .is_some_and(|(logo, endpoint)| logo.origin() == endpoint.origin())
}

pub fn valid_installed_app(a: &InstalledApp) -> bool {
    is_item_id(&a.id)
        && a.id.len() <= 52
        && non_empty(&a.title, 100)
        && non_empty(&a.category, 50)
        && non_empty(&a.summary, 200)
        && is_endpoint(&a.url)
        && a.logo.as_ref().is_none_or(|logo| a.origin == "custom" && valid_custom_logo(&a.url, logo))
        && valid_headers(&a.headers)
        && a.installation.as_ref().is_none_or(|id| id.len() == 36
            && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f' | b'-')))
        && match &a.vault_header {
            None => matches!(a.auth.as_str(), "open" | "token" | "oauth"),
            Some(key) => a.auth == "vault" && a.origin == "custom" && a.installation.is_some()
                && key.item.starts_with("v_") && VaultHeader::allowed(&key.header)
                && a.headers.keys().all(|name| VaultHeader::allowed(name)
                    && !name.eq_ignore_ascii_case("authorization") && !name.eq_ignore_ascii_case(&key.header)),
        }
        && matches!(a.origin.as_str(), "catalog" | "custom")
}

pub fn valid_installed_skill(s: &InstalledSkill) -> bool {
    let valid = match s.origin.as_str() {
        "catalog" => valid_catalog_skill_files(&s.files),
        _ => valid_files(&s.files, kuvo_store::skills::SKILL_FILES, kuvo_store::skills::SKILL_BYTES),
    };
    valid && valid_metadata(s)
}

fn valid_metadata(s: &InstalledSkill) -> bool {
    is_item_id(&s.name)
        && match s.origin.as_str() {
            "github" => s.source.as_ref().is_some_and(valid_skill_source),
            "catalog" => {
                s.source.is_none() && s.version.as_deref().is_some_and(|v| non_empty(v, 64))
            }
            "folder" | "created" => s.source.is_none(),
            _ => false,
        }
}

fn valid_removed_skill(r: &RemovedSkill) -> bool {
    is_skill_folder(&r.name)
        && r.key.len() == 36
        && r.key
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f' | b'-'))
        && r.restored.is_none_or(|b| b)
        && r.builtin
            .as_ref()
            .is_none_or(|b| b.id == r.name && non_empty(&b.title, 1024) && b.summary.len() <= 4096)
        && r.managed.as_ref().is_none_or(|m| match m.origin.as_str() {
            "github" => m.source.as_ref().is_some_and(valid_skill_source),
            "catalog" => m.version.as_deref().is_some_and(|v| non_empty(v, 64)),
            "folder" | "created" => true,
            _ => false,
        })
}

pub fn parse_installations(val: Option<&Value>) -> Result<Installations, String> {
    let Some(val) = val else {
        return Ok(Installations::default());
    };
    if val.get("format").and_then(Value::as_u64) != Some(1) {
        return Err(CORRUPT.into());
    }
    if serde_json::to_vec(val).map_or(usize::MAX, |v| v.len()) > MAX_BYTES {
        return Err(FULL.into());
    }
    let parsed: Installations =
        serde_json::from_value(val.clone()).map_err(|_| CORRUPT.to_owned())?;
    if parsed.removed_apps.iter().all(|id| is_item_id(id))
        && parsed.apps.iter().all(valid_installed_app)
        && parsed.skills.iter().all(|s| valid_installed_skill(s) || blobs::valid_manifest(s))
        && parsed
            .removed_skills
            .as_deref()
            .is_none_or(|l| l.iter().all(valid_removed_skill))
    {
        Ok(parsed)
    } else {
        Err(CORRUPT.into())
    }
}

#[cfg(test)]
#[path = "marketplace_data/older_versions_tests.rs"]
mod older_versions_tests;
