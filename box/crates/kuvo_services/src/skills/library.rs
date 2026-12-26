//! GitHub skill collections (`kuvo/skill-library*`) and commit-pinned GitHub skill fetching.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use futures_util::StreamExt;
use http::StatusCode;
use kuvo_setup::marketplace_data::README_BYTES;
use kuvo_protocol::routes::{
    get_kuvo_skill_library, get_kuvo_skill_library_owner_name,
    get_kuvo_skill_library_owner_name_about, post_kuvo_skill_library_install,
};
use kuvo_server::{Access, Refusal, Registry, RouteReply};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::Semaphore;
use url::Url;

use crate::config::in_test_folder;

use super::{
    git_refs,
    github::{self, Asking, SignIn},
    names::{SkillAbout, decode_uri_component, is_github_folder, is_relative_file, skill_about},
    store::{SKILL_FILE_LIMIT, SKILL_MAX_FILES, SkillFailure, SkillPackage, SkillSource, SkillStore, is_commit_id, is_repo_id, named_package, pack_file, too_large, too_many_files},
    web::Web,
};

const SEG: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'_').remove(b'.').remove(b'~');
const WELL_KNOWN: &[(&str, &str, &str, &str)] = &[
    ("anthropics", "skills", "Anthropic", "The reference set: documents, spreadsheets, slides, PDFs, design and more."),
    ("openai", "skills", "OpenAI", "Codex's catalog of curated skills."),
    ("obra", "superpowers", "Superpowers", "Ways of working: test-driven development, debugging, planning, code review."),
    ("mattpocock", "skills", "Matt Pocock", "Engineering and productivity skills, TypeScript-minded."),
    ("addyosmani", "agent-skills", "Addy Osmani", "Production engineering practices: performance, accessibility, testing."),
    ("vercel-labs", "agent-skills", "Vercel", "React, Next.js and deploying to Vercel."),
    ("github", "awesome-copilot", "GitHub Awesome Copilot", "Hundreds of community skills; quality varies."),
    ("huggingface", "skills", "Hugging Face", "Models, datasets and training with Hugging Face."),
    ("cloudflare", "skills", "Cloudflare", "Workers, Pages and the rest of Cloudflare's platform."),
    ("trailofbits", "skills", "Trail of Bits", "Security auditing and code review."),
    ("K-Dense-AI", "scientific-agent-skills", "Scientific Skills", "A large library for science: biology, chemistry, data analysis."),
    ("wshobson", "agents", "wshobson/agents", "A big set of plugins with skills for many languages and tools."),
];

#[derive(Debug, Clone, Serialize)]
pub struct SkillRepository {
    pub id: String, pub owner: String, pub name: String, pub title: String, pub summary: String,
    #[serde(skip_serializing)] pub branch: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct RepositorySkill {
    pub name: String, pub path: String, pub files: Vec<String>,
    /// In file order. Never trusted as the download bound.
    #[serde(skip_serializing)] pub(super) sizes: Vec<Option<u64>>,
    #[serde(skip_serializing)] pub(super) unsupported: bool,
}

#[derive(Deserialize)]
struct GitHubTree { #[serde(default)] tree: Vec<GitHubTreeEntry>, #[serde(default)] truncated: bool }
#[derive(Deserialize)]
struct GitHubTreeEntry { #[serde(rename = "type")] kind: Option<String>, mode: Option<String>, path: String, #[serde(default)] size: Option<u64> }

/// A repository's file list at a commit, as far as skills go.
pub(super) struct Tree { pub skills: Vec<RepositorySkill>, pub readme: Option<String>, pub partial: bool }

impl SkillRepository {
    /// One at a commit, for reading its files.
    pub(super) fn pinned(owner: &str, name: &str, commit: &str) -> Self {
        let id = format!("{owner}/{name}");
        Self { title: id.clone(), id, owner: owner.into(), name: name.into(), summary: String::new(), branch: commit.into() }
    }
}

impl RepositorySkill {
    fn in_dot_folder(&self) -> bool { self.path.split('/').any(|p| p.starts_with('.')) }
}

/// A collection as it's listed: without the dot-folder copies of skills it also has outside them.
fn listed(skills: Vec<RepositorySkill>) -> Vec<RepositorySkill> {
    let shown: HashSet<String> = skills.iter().filter(|s| !s.in_dot_folder()).map(|s| s.name.clone()).collect();
    skills.into_iter().filter(|s| !(s.in_dot_folder() && shown.contains(&s.name))).collect()
}

/// Of a skill's copies, always the same one: outside dot-folders before inside, then the shortest
/// path, then alphabetical order.
fn first_copy(copies: impl Iterator<Item = RepositorySkill>) -> Option<RepositorySkill> {
    copies.min_by(|a, b| (a.in_dot_folder(), a.path.len(), &a.path).cmp(&(b.in_dot_folder(), b.path.len(), &b.path)))
}

/// The skill a repository's own link stands for: its only one outside dot-folders.
fn only_skill(skills: Vec<RepositorySkill>) -> Result<Option<RepositorySkill>, SkillFailure> {
    let shown: Vec<RepositorySkill> = skills.into_iter().filter(|s| !s.in_dot_folder()).collect();
    if shown.iter().any(|s| s.name != shown[0].name) {
        return Err(SkillFailure::new(422, "This repository has several skills. Paste the link to one skill's folder."));
    }
    Ok(first_copy(shown.into_iter()))
}

/// How many of a skill's files are downloaded at a time.
const DOWNLOADS: usize = 12;

/// Read where a link was typed, so it says what to type instead.
const NO_SKILL_HERE: &str = "There’s no SKILL.md at this link. Link to the skill’s own folder.";
const NOT_A_SOURCE: &str = "Give a GitHub repository or a link to a skill folder or SKILL.md.";

/// What people have at hand for a skill, as `github_skill` takes it: a link (also without
/// `https://`), `owner/repo`, or an `npx skills add` line, which is only read, never run.
pub(crate) fn pasted_source(text: &str) -> Result<Value, SkillFailure> {
    let mut words = text.split_whitespace().map(|w| w.trim_matches(['"', '\''])).peekable();
    if words.peek() != Some(&"npx") { return Ok(json!({ "link": github_link(text.trim()) })); }
    let bad = || SkillFailure::new(400, NOT_A_SOURCE);
    let one = || SkillFailure::new(400, "Kuvo adds one skill at a time. Give one name after --skill.");
    let mut words = words.skip(1).skip_while(|w| w.starts_with('-')).peekable();
    if !words.next().is_some_and(|w| w == "skills" || w.starts_with("skills@")) || words.next() != Some("add") { return Err(bad()); }
    let (mut source, mut skill) = (None, None);
    while let Some(word) = words.next() {
        let name = match word {
            "-s" | "--skill" => Some(words.next().unwrap_or("")),
            _ => word.strip_prefix("--skill="),
        };
        if let Some(name) = name {
            if name.is_empty() || name == "*" || name.starts_with('-') || skill.replace(name).is_some() { return Err(one()); }
        } else if matches!(word, "-a" | "--agent") {
            // Which agents to add it to, one or more: Kuvo gives a skill to all of them.
            words.next_if(|w| !w.starts_with('-'));
            while source.is_some() && words.next_if(|w| !w.starts_with('-')).is_some() {}
        } else if !word.starts_with('-') && source.replace(word).is_some() {
            return Err(if skill.is_some() { one() } else { bad() });
        }
    }
    let mut given = json!({ "link": github_link(source.ok_or_else(bad)?) });
    if let Some(skill) = skill { given["skill"] = json!(skill); }
    Ok(given)
}

fn github_link(source: &str) -> String {
    if is_repo_id(source) { format!("https://github.com/{source}") }
    else if source.starts_with("github.com/") { format!("https://{source}") }
    else { source.to_owned() }
}

struct ResolvedGitHub {
    repository: String,
    folder: String,
    known: SkillRepository,
    commit: String,
    r#ref: Option<String>,
}

pub struct SkillLibrary {
    api: String, raw: String, git: String, client: reqwest::Client, sign_in: SignIn, pub(super) web: Web,
    /// The file lists last read, by repository and commit: they can't change.
    trees: Mutex<Vec<(String, Arc<Tree>)>>,
    /// Makers' pictures, small and kept while the box runs.
    pictures: Mutex<HashMap<String, (&'static str, Vec<u8>)>>,
    looked_up: Mutex<HashMap<String, (SkillRepository, Instant)>>,
    abouts: Mutex<HashMap<String, SkillAbout>>,
    about_sem: Arc<Semaphore>,
}

impl SkillLibrary {
    pub(crate) fn for_store(store: &SkillStore) -> Self {
        let in_test = in_test_folder(&store.home, &store.account_home);
        let test = in_test.then(|| std::env::var("KUVO_TEST_GITHUB").ok().filter(|v| !v.is_empty())).flatten();
        let web = Web::new(test.as_ref().map(|b| format!("{b}/web")));
        let (api, raw, git) = test.map_or_else(|| (github::API.to_owned(), github::RAW.to_owned(), "https://github.com".to_owned()), |b| (b.clone(), b.clone(), b));
        // (A test's box never uses this computer's own sign-in.)
        let sign_in = if in_test { SignIn::Without } else { SignIn::for_endpoints(&api, &raw) };
        Self {
            api, raw, git, sign_in, web, trees: Default::default(), pictures: Default::default(), client: reqwest::Client::builder().timeout(Duration::from_secs(30)).build().unwrap_or_default(),
            looked_up: Mutex::new(HashMap::new()), abouts: Mutex::new(HashMap::new()), about_sem: Arc::new(Semaphore::new(16)),
        }
    }

    #[cfg(test)]
    pub(crate) fn with_endpoints(store: &SkillStore, api: String, raw: String) -> Self {
        Self { web: Web::new(Some(format!("{api}/web"))), git: api.clone(), api, raw, ..Self::for_store(store) }
    }

    /// Asks with this GitHub sign-in, as the computer's own is.
    #[cfg(test)]
    fn signed_in(self, token: &str) -> Self {
        Self { sign_in: SignIn::fixed(token), ..self }
    }

    pub fn repositories() -> Vec<SkillRepository> {
        WELL_KNOWN.iter().map(|&(owner, name, title, summary)| SkillRepository {
            id: format!("{owner}/{name}"), owner: owner.into(), name: name.into(), title: title.into(), summary: summary.into(), branch: "main".into(),
        }).collect()
    }

    async fn github(&self, url: &str, asking: Asking) -> Result<reqwest::Response, SkillFailure> {
        github::get(&self.client, &self.sign_in, url, asking).await
    }

    fn raw_url(&self, repo: &SkillRepository, file: &str) -> String {
        let f = file.split('/').map(|s| utf8_percent_encode(s, SEG).to_string()).collect::<Vec<_>>().join("/");
        format!("{}/{}/{}/{}/{f}", self.raw, repo.owner, repo.name, utf8_percent_encode(&repo.branch, SEG))
    }

    pub async fn repository(&self, owner: &str, name: &str) -> Result<SkillRepository, SkillFailure> {
        if let Some(known) = Self::repositories().into_iter().find(|r| r.owner.eq_ignore_ascii_case(owner) && r.name.eq_ignore_ascii_case(name)) {
            return Ok(known);
        }
        let key = format!("{owner}/{name}").to_ascii_lowercase();
        if let Some((repo, at)) = self.looked_up.lock().ok().and_then(|m| m.get(&key).cloned()) && at.elapsed() < Duration::from_secs(900) {
            return Ok(repo);
        }
        let resp = self.github(&format!("{}/repos/{}/{}", self.api, utf8_percent_encode(owner, SEG), utf8_percent_encode(name, SEG)), Asking::Api).await?;
        let info: Option<Value> = if resp.status() == StatusCode::OK { Some(github_json(resp, 512 * 1024).await?) } else { None };
        let Some(branch) = info.as_ref().and_then(|v| v.get("default_branch")?.as_str()) else {
            return Err(SkillFailure::new(404, format!("{owner}/{name} wasn’t found on GitHub.")));
        };
        let repo = SkillRepository {
            id: format!("{owner}/{name}"), owner: owner.into(), name: name.into(), title: format!("{owner}/{name}"),
            summary: info.as_ref().and_then(|v| v.get("description")?.as_str()).unwrap_or("").into(), branch: branch.into(),
        };
        if let Ok(mut map) = self.looked_up.lock() { if map.len() > 50 { map.clear(); } map.insert(key, (repo.clone(), Instant::now())); }
        Ok(repo)
    }

    /// Every skill the repository holds, copies in dot-folders included.
    pub(crate) async fn skills_in(&self, repo: &SkillRepository) -> Result<(Vec<RepositorySkill>, bool), SkillFailure> {
        let tree = self.tree(repo).await?;
        Ok((tree.skills.clone(), tree.partial))
    }

    pub(super) async fn tree(&self, repo: &SkillRepository) -> Result<Arc<Tree>, SkillFailure> {
        let key = is_commit_id(&repo.branch).then(|| format!("{}@{}", repo.id.to_ascii_lowercase(), repo.branch));
        if let Some(key) = &key && let Some((_, tree)) = self.trees.lock().ok().and_then(|t| t.iter().find(|(k, _)| k == key).cloned()) { return Ok(tree); }
        let tree = Arc::new(self.read_tree(repo).await?);
        if let Some(key) = key && let Ok(mut trees) = self.trees.lock() {
            trees.retain(|(k, _)| *k != key);
            if trees.len() >= 12 { trees.remove(0); }
            trees.push((key, tree.clone()));
        }
        Ok(tree)
    }

    async fn read_tree(&self, repo: &SkillRepository) -> Result<Tree, SkillFailure> {
        let resp = self.github(&format!("{}/repos/{}/{}/git/trees/{}?recursive=1", self.api, repo.owner, repo.name, utf8_percent_encode(&repo.branch, SEG)), Asking::Api).await?;
        if resp.status() != StatusCode::OK { return Err(SkillFailure::new(404, format!("{} wasn’t found on GitHub.", repo.id))); }
        let tree: GitHubTree = github_json(resp, 8 * 1024 * 1024).await?;
        let readme = tree.tree.iter().filter(|e| !e.path.contains('/') && e.path.to_ascii_lowercase().starts_with("readme")).map(|e| e.path.clone()).min_by_key(|p| !p.to_ascii_lowercase().ends_with(".md"));
        fn dirname(f: &str) -> &str { f.rsplit_once('/').map_or("", |(dir, _)| dir) }
        let regular = |e: &GitHubTreeEntry| e.kind.as_deref() == Some("blob") && e.mode.as_deref() != Some("120000");
        let folders: HashSet<String> = tree.tree.iter().filter(|e| regular(e) && e.path.ends_with("/SKILL.md")).map(|e| dirname(&e.path).into()).collect();
        let is_root = tree.tree.iter().any(|e| regular(e) && e.path == "SKILL.md");
        #[derive(Default)]
        struct Contents { files: Vec<String>, sizes: Vec<Option<u64>>, unsupported: bool }
        let mut by_folder = BTreeMap::<String, Contents>::new();
        for entry in tree.tree {
            if entry.kind.as_deref() == Some("tree") { continue; }
            let mut dir = dirname(&entry.path);
            while !dir.is_empty() && !folders.contains(dir) { dir = dirname(dir); }
            if dir.is_empty() && (!is_root || entry.path.starts_with('.')) { continue; }
            // A skill inside another is also part of that one. (The repository's own folder isn't
            // made of the skills in it.)
            loop {
                let Contents { files, sizes, unsupported } = by_folder.entry(dir.into()).or_default();
                if regular(&entry) { files.push(entry.path.clone()); sizes.push(entry.size); } else { *unsupported = true; }
                dir = dirname(dir);
                while !dir.is_empty() && !folders.contains(dir) { dir = dirname(dir); }
                if dir.is_empty() { break; }
            }
        }
        let mut sorted: Vec<String> = folders.into_iter().collect();
        sorted.sort();
        if is_root { sorted.insert(0, String::new()); }
        let skills: Vec<RepositorySkill> = sorted.into_iter().map(|folder| {
            let name = if folder.is_empty() { repo.name.clone() } else { folder.rsplit('/').next().unwrap_or(&folder).into() };
            let Contents { files, sizes, unsupported } = by_folder.remove(&folder).unwrap_or_default();
            RepositorySkill { name, files, sizes, unsupported, path: folder }
        }).collect();
        Ok(Tree { skills, readme, partial: tree.truncated })
    }

    pub(crate) async fn about_skill(&self, repo: &SkillRepository, folder: &str) -> SkillAbout {
        self.read_about(repo, folder).await.unwrap_or_default()
    }

    pub(super) async fn read_about(&self, repo: &SkillRepository, folder: &str) -> Result<SkillAbout, SkillFailure> {
        let key = format!("{}@{}:{folder}", repo.id.to_ascii_lowercase(), repo.branch);
        if let Some(hit) = self.abouts.lock().ok().and_then(|m| m.get(&key).cloned()) { return Ok(hit); }
        let _permit = self.about_sem.acquire().await.ok();
        if let Some(hit) = self.abouts.lock().ok().and_then(|m| m.get(&key).cloned()) { return Ok(hit); }
        let file = if folder.is_empty() { "SKILL.md".into() } else { format!("{folder}/SKILL.md") };
        let about = skill_about(&self.read_text(repo, &file).await?);
        if let Ok(mut map) = self.abouts.lock() { if map.len() > 5_000 { map.clear(); } map.insert(key, about.clone()); }
        Ok(about)
    }

    pub(super) async fn read_text(&self, repo: &SkillRepository, file: &str) -> Result<String, SkillFailure> {
        let resp = self.github(&self.raw_url(repo, file), Asking::File).await?;
        if resp.status() != StatusCode::OK { return Err(SkillFailure::new(502, format!("{file} couldn’t be read on GitHub. Try again."))); }
        Ok(String::from_utf8_lossy(&limited_bytes(resp, README_BYTES).await?).into_owned())
    }

    /// The picture someone has on GitHub. (It isn't its API, so its allowance stays.)
    pub(crate) async fn picture(&self, owner: &str) -> Result<(&'static str, Vec<u8>), SkillFailure> {
        let missing = || SkillFailure::new(404, "There’s no picture.");
        if !is_repo_id(&format!("{owner}/x")) { return Err(missing()); }
        let key = owner.to_ascii_lowercase();
        if let Some(kept) = self.pictures.lock().ok().and_then(|p| p.get(&key).cloned()) { return Ok(kept); }
        let url = Url::parse(&format!("https://github.com/{owner}.png?size=96")).map_err(|_| missing())?;
        let got = self.web.get(&url, 512 * 1024).await?;
        let kind = match got.bytes.as_slice() {
            [0x89, b'P', b'N', b'G', ..] => "image/png",
            [0xff, 0xd8, 0xff, ..] => "image/jpeg",
            [b'G', b'I', b'F', b'8', ..] => "image/gif",
            _ => return Err(missing()),
        };
        if let Ok(mut pictures) = self.pictures.lock() {
            if pictures.len() >= 200 { pictures.clear(); }
            pictures.insert(key, (kind, got.bytes.clone()));
        }
        Ok((kind, got.bytes))
    }

    /// Someone's public repositories, the ones changed last first.
    pub(super) async fn repositories_of(&self, owner: &str) -> Result<Vec<Value>, SkillFailure> {
        let resp = self.github(&format!("{}/users/{}/repos?per_page=100&sort=pushed", self.api, utf8_percent_encode(owner, SEG)), Asking::Api).await?;
        if resp.status() != StatusCode::OK { return Err(SkillFailure::new(404, format!("There’s no one called {owner} on GitHub."))); }
        github_json(resp, 8 * 1024 * 1024).await
    }

    /// A repository at the commit the start of `at` names (a branch, tag or commit; the default
    /// branch with none), that name, and the folder `at` goes on with.
    pub(super) async fn pin(&self, owner: &str, name: &str, at: &[String]) -> Result<(SkillRepository, Option<String>, Vec<String>), SkillFailure> {
        super::look::check_link(&format!("https://github.com/{owner}/{name}")).await?;
        let first = at.first().map(String::as_str);
        if let Some(commit) = first.filter(|c| is_commit_id(c)) { return Ok((SkillRepository::pinned(owner, name, commit), Some(commit.into()), at[1..].to_vec())); }
        if let Some(refs) = git_refs::read(&self.client, &self.git, &format!("{owner}/{name}"), first.filter(|f| *f != "HEAD")).await
            && let Some((commit, r#ref, taken)) = refs.starting(at)
        {
            return Ok((SkillRepository::pinned(owner, name, &commit), r#ref, at[taken..].to_vec()));
        }
        // Its API also knows short commits, and tells a repository that isn't there.
        let known = self.repository(owner, name).await?;
        let named = first.filter(|f| *f != "HEAD");
        let resp = self.github(&format!("{}/repos/{}/commits/{}", self.api, known.id, utf8_percent_encode(named.unwrap_or(&known.branch), SEG)), Asking::Api).await?;
        let commit = if resp.status().is_success() { github_json::<Value>(resp, 8 * 1024 * 1024).await?.get("sha").and_then(Value::as_str).filter(|s| is_commit_id(s)).map(str::to_owned) } else { None };
        let Some(commit) = commit else { return Err(SkillFailure::new(404, "GitHub could not resolve that version.")); };
        Ok((SkillRepository::pinned(&known.owner, &known.name, &commit), named.map(str::to_owned), at.get(1..).unwrap_or_default().to_vec()))
    }

    /// The skill called `wanted` in a folder of the repository: by its name in SKILL.md, which may
    /// differ from its folder's, or else by its folder's.
    async fn skill_called(&self, repo: &SkillRepository, skills: Vec<RepositorySkill>, folder: &str, wanted: &str) -> Result<RepositorySkill, SkillFailure> {
        let skills: Vec<_> = listed(skills).into_iter()
            .filter(|s| folder.is_empty() || s.path == folder || s.path.starts_with(&format!("{folder}/"))).collect();
        let says_so = |about: &SkillAbout| about.name.as_deref().is_some_and(|name| name.eq_ignore_ascii_case(wanted));
        let by_folder = first_copy(skills.iter().filter(|s| s.name.eq_ignore_ascii_case(wanted)).cloned());
        // Most folders are named after their skill, so the others needn't be read.
        if let Some(skill) = &by_folder && self.read_about(repo, &skill.path).await.is_ok_and(|about| says_so(&about)) { return Ok(skill.clone()); }
        let abouts = futures_util::future::join_all(skills.iter().map(|s| self.read_about(repo, &s.path))).await;
        if let Some(skill) = first_copy(skills.iter().zip(&abouts).filter(|(_, about)| about.as_ref().is_ok_and(says_so)).map(|(s, _)| s.clone())) { return Ok(skill); }
        // One that couldn't be read may be the one.
        if let Some(e) = abouts.into_iter().find_map(Result::err) { return Err(e); }
        by_folder.ok_or_else(|| SkillFailure::new(404, format!("This repository has no skill called “{wanted}”.")))
    }

    /// Resolve a skill's source to its repository, folder, ref and commit SHA, without
    /// downloading any skill files.
    async fn resolve_github(&self, given: &Value) -> Result<ResolvedGitHub, SkillFailure> {
        let mut repo = given.get("repository").and_then(Value::as_str).map(str::to_owned);
        let mut folder = given.get("path").and_then(Value::as_str).map(str::to_owned).or_else(|| given.get("path").is_none().then(String::new));
        let mut r#ref = given.get("ref").and_then(Value::as_str).map(str::to_owned);
        let bad_ref = given.get("ref").is_some_and(|v| v.as_str().is_none_or(|s| s.is_empty() || s.len() > 240));
        if let Some(link) = given.get("link").and_then(Value::as_str) {
            let bad = || SkillFailure::new(400, NOT_A_SOURCE);
            let u = Url::parse(link).map_err(|_| bad())?;
            if u.scheme() != "https" || u.host_str() != Some("github.com") || u.port().is_some() || !u.username().is_empty() || u.password().is_some() { return Err(bad()); }
            let parts: Vec<String> = u.path().trim_matches('/').split('/').map(|p| decode_uri_component(p).ok_or_else(bad)).collect::<Result<_, _>>()?;
            if parts.len() < 2 || parts[0].is_empty() || parts[1].is_empty() { return Err(bad()); }
            repo = Some(format!("{}/{}", parts[0], parts[1].strip_suffix(".git").unwrap_or(&parts[1])));
            if let Some(kind) = parts.get(2) {
                let ver = parts.get(3).filter(|v| !v.is_empty()).ok_or_else(bad)?;
                if !matches!(kind.as_str(), "tree" | "blob") { return Err(bad()); }
                r#ref = Some(ver.clone());
                let mut rest = parts[4..].to_vec();
                // A file's link stands for its folder: SKILL.md's, or one inside a skill (found below).
                if kind == "blob" && rest.pop().is_none() { return Err(bad()); }
                folder = Some(rest.join("/"));
            }
        }
        let (Some(repo_str), Some(folder_str)) = (repo, folder) else { return Err(SkillFailure::new(400, "Give a GitHub repository, a skill folder, and optionally a branch, tag or commit.")); };
        if !is_repo_id(&repo_str) || !is_github_folder(&folder_str) || bad_ref || r#ref.as_ref().is_some_and(|r| r.len() > 240) {
            return Err(SkillFailure::new(400, "Give a GitHub repository, a skill folder, and optionally a branch, tag or commit."));
        }
        let (owner, name) = repo_str.split_once('/').unwrap();
        // A link's branch can have slashes in its name, so the folder starts where the branch ends.
        let linked = given.get("link").is_some() && r#ref.is_some();
        let mut at: Vec<String> = r#ref.iter().cloned().collect();
        if linked { at.extend(folder_str.split('/').filter(|p| !p.is_empty()).map(str::to_owned)); }
        let (known, found, rest) = self.pin(owner, name, &at).await?;
        let commit = known.branch.clone();
        Ok(ResolvedGitHub { repository: repo_str, folder: if linked { rest.join("/") } else { folder_str }, known, commit, r#ref: if linked { found } else { r#ref } })
    }

    /// The commit a GitHub skill's source resolves to, without downloading its files.
    pub async fn github_commit(&self, given: &Value) -> Result<String, SkillFailure> {
        Ok(self.resolve_github(given).await?.commit)
    }

    // COMPAT(2027-03-11): Retain the older GitHub skill importer limits for callers using them. Goes when no supported peer, client or rollback release uses the earlier protocol.
    pub async fn github_skill(&self, given: &Value, legacy: bool) -> Result<SkillPackage, SkillFailure> {
        let ResolvedGitHub { repository: repo_str, folder, known, commit, r#ref } = self.resolve_github(given).await?;
        let pinned = SkillRepository { branch: commit.clone(), ..known };
        let (skills, partial) = self.skills_in(&pinned).await?;
        if partial && !legacy { return Err(SkillFailure::new(422, "GitHub returned an incomplete file list. Give a smaller repository or install from a folder.")); }
        // A path without a link is a skill's own folder, as an installed skill's source keeps it:
        // when that skill is gone, another one isn't its update. Older callers may give one inside it.
        let own_folder = given.get("link").is_none() && given.get("path").is_some();
        let found = if let Some(wanted) = given.get("skill").and_then(Value::as_str) {
            Some(self.skill_called(&pinned, skills, &folder, wanted).await?)
        } else if folder.is_empty() && !own_folder && !partial && !skills.iter().any(|s| s.path.is_empty()) {
            only_skill(skills)?
        } else {
            // The skill the folder is, or the nearest one it's inside.
            let inside = |s: &RepositorySkill| s.path == folder || (!folder.is_empty() && (legacy || !own_folder) && (s.path.is_empty() || folder.starts_with(&format!("{}/", s.path))));
            skills.into_iter().filter(inside).max_by_key(|s| s.path.len())
        };
        let Some(entry) = found else {
            return Err(SkillFailure::new(404, if own_folder { "GitHub no longer has this skill in its folder." } else { NO_SKILL_HERE }));
        };
        let folder_str = entry.path.clone();
        let listed = entry.sizes.iter().flatten().copied().fold(0u64, u64::saturating_add);
        if !legacy && entry.unsupported {
            return Err(SkillFailure::new(422, "This skill contains a link or submodule. Choose a skill with regular files only."));
        }
        if !legacy && entry.files.len() > SKILL_MAX_FILES {
            return Err(too_many_files(entry.files.len()));
        }
        if listed > SKILL_FILE_LIMIT as u64 { return Err(too_large(Some(listed))); }
        // Several at once, as a skill can have hundreds of small files, and kept in their order.
        let (this, pinned, folder) = (self, &pinned, folder_str.as_str());
        let each: Vec<_> = entry.files.iter().zip(&entry.sizes).map(|(file, expected)| async move {
            let rel = if folder.is_empty() { file.as_str() } else { &file[folder.len() + 1..] };
            if !is_relative_file(rel) || rel.contains(':') { return Err(SkillFailure::new(422, "The skill has an unsupported path.")); }
            let resp = this.github(&this.raw_url(pinned, file), Asking::File).await?;
            if resp.status() != StatusCode::OK { return Err(SkillFailure::new(404, format!("{rel} couldn’t be read at that commit."))); }
            let readme = !legacy && rel == "SKILL.md";
            let bytes = match limited_bytes(resp, if readme { README_BYTES } else { SKILL_FILE_LIMIT }).await {
                Err(e) if e.status == 422 && readme => return Err(SkillFailure::new(422, "SKILL.md is too large. Choose a skill with a SKILL.md file of 1 MiB or less.")),
                Err(e) if e.status == 422 => return Ok(None),
                bytes => bytes?,
            };
            if !legacy && expected.is_some_and(|size| size != bytes.len() as u64) {
                return Err(SkillFailure::new(502, format!("GitHub returned a different size for {rel}. Try again.")));
            }
            Ok(Some((bytes.len(), pack_file(rel, &bytes))))
        }).collect();
        let mut downloads = futures_util::stream::iter(each).buffered(DOWNLOADS);
        let (mut files, mut total) = (Vec::with_capacity(entry.files.len()), 0usize);
        while let Some(file) = downloads.next().await {
            let Some((size, file)) = file? else { return Err(too_large(None)) };
            total += size;
            if total > SKILL_FILE_LIMIT { return Err(too_large(None)); }
            files.push(file);
        }
        drop(downloads);
        let mut pkg = if legacy { SkillPackage { name: entry.name, files, source: None } } else { named_package(&entry.name, files)? };
        pkg.source = Some(SkillSource { repository: repo_str, path: folder_str, commit, r#ref });
        Ok(pkg)
    }
}

async fn github_json<T: serde::de::DeserializeOwned>(resp: reqwest::Response, limit: usize) -> Result<T, SkillFailure> {
    let bytes = limited_bytes(resp, limit).await.map_err(|e| if e.status == 422 {
        SkillFailure::new(422, "GitHub returned too much repository information. Try a smaller repository.")
    } else { e })?;
    serde_json::from_slice(&bytes).map_err(|_| SkillFailure::new(502, "GitHub returned an unreadable reply. Try again."))
}

pub(crate) async fn limited_bytes(resp: reqwest::Response, limit: usize) -> Result<Vec<u8>, SkillFailure> {
    if resp.content_length().is_some_and(|n| n as usize > limit) { return Err(SkillFailure::new(422, "Response exceeded size limit.")); }
    let (mut out, mut stream) = (Vec::new(), resp.bytes_stream());
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| SkillFailure::new(502, e.to_string()))?;
        if out.len().saturating_add(chunk.len()) > limit { return Err(SkillFailure::new(422, "Response exceeded size limit.")); }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

pub fn register(routes: &mut Registry, store: Arc<SkillStore>, library: Arc<SkillLibrary>) {
    routes.register::<get_kuvo_skill_library::Spec, _, _>(Access::Any, |_| async {
        Ok(RouteReply::json_as_kept::<200>(json!({ "repositories": SkillLibrary::repositories() })))
    });
    let (st, lib) = (store, library.clone());
    routes.register::<post_kuvo_skill_library_install::Spec, _, _>(Access::Any, move |call| {
        let (st, lib, body) = (st.clone(), lib.clone(), call.request.body.clone());
        async move {
            let skill = lib.github_skill(&serde_json::from_slice(&body).unwrap_or(json!({})), true).await.map_err(SkillFailure::into_refusal)?;
            let name = tokio::task::spawn_blocking(move || {
                st.write_skill_package(&skill, None)?;
                Ok::<_, SkillFailure>(skill.name)
            }).await.map_err(|e| Refusal::new(http::StatusCode::BAD_GATEWAY, e.to_string()))?.map_err(SkillFailure::into_refusal)?;
            Ok(RouteReply::json::<200>(post_kuvo_skill_library_install::Status200 { name }))
        }
    });
    let lib = library.clone();
    routes.register::<get_kuvo_skill_library_owner_name::Spec, _, _>(Access::Any, move |call| {
        let (lib, o, n) = (lib.clone(), call.param("owner").map(str::to_owned), call.param("name").map(str::to_owned));
        async move {
            let bad = || Refusal::new(StatusCode::BAD_REQUEST, "That isn’t a path.");
            let (owner, name) = (decode_uri_component(o.as_deref().unwrap_or("")).ok_or_else(bad)?, decode_uri_component(n.as_deref().unwrap_or("")).ok_or_else(bad)?);
            let repo = lib.repository(&owner, &name).await.map_err(SkillFailure::into_refusal)?;
            let (skills, partial) = lib.skills_in(&repo).await.map_err(SkillFailure::into_refusal)?;
            let described = futures_util::future::join_all(listed(skills).into_iter().map(|s| {
                let (lib, repo) = (lib.clone(), repo.clone());
                async move { json!({ "name": s.name, "path": s.path, "files": s.files, "about": lib.about_skill(&repo, &s.path).await }) }
            })).await;
            Ok(RouteReply::json_as_kept::<200>(json!({ "repository": repo, "skills": described, "partial": partial })))
        }
    });
    routes.register::<get_kuvo_skill_library_owner_name_about::Spec, _, _>(Access::Any, move |call| {
        let (lib, o, n, path) = (library.clone(), call.param("owner").map(str::to_owned), call.param("name").map(str::to_owned), call.request.path.clone());
        async move {
            let bad = || Refusal::new(StatusCode::BAD_REQUEST, "That isn’t a path.");
            let (owner, name) = (decode_uri_component(o.as_deref().unwrap_or("")).ok_or_else(bad)?, decode_uri_component(n.as_deref().unwrap_or("")).ok_or_else(bad)?);
            let at = match path.split_once('?').and_then(|(_, q)| q.split('&').find_map(|p| p.strip_prefix("path="))) {
                Some(raw) => decode_uri_component(raw).ok_or_else(bad)?,
                None => String::new(),
            };
            let repo = lib.repository(&owner, &name).await.map_err(SkillFailure::into_refusal)?;
            let about = lib.about_skill(&repo, &at).await;
            Ok(RouteReply::json::<200>(get_kuvo_skill_library_owner_name_about::Status200 { name: about.name, description: about.description }))
        }
    });
}

#[cfg(test)]
#[path = "library_tests.rs"]
mod tests;
