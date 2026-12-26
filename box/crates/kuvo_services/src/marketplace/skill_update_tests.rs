//! The once-a-day skill check and what skill details carry when a newer version is known.

use std::{path::Path, sync::Arc, time::Duration};

use http::{HeaderMap, Method};
use kuvo_server::{Caller, DispatchRequest, Dispatcher, LineTiming, LocalOrigin, Registry, Transport};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::*;
use crate::{
    config::ConfigPaths,
    marketplace::{
        catalog::CatalogStore,
        connections::Connections,
        installations::InstallationsStore,
        routes::{MarketplaceService, StandalonePeers},
    },
    skills::{library::SkillLibrary, store::SkillStore},
    vault::Resident as VaultResident,
};

const COMMIT_1: &str = "1111111111111111111111111111111111111111";
const COMMIT_2: &str = "2222222222222222222222222222222222222222";

struct GitHub {
    origin: String,
    state: Arc<std::sync::Mutex<GitHubState>>,
    server: tokio::task::JoinHandle<()>,
}

struct GitHubState {
    commit: String,
    skill: String,
    second: Option<String>,
    /// The first skill's copy in `.agent/skills`.
    dot_copy: Option<String>,
    extra: Option<String>,
    fail: bool,
    /// Its limit is reached, and ends then (seconds).
    limited_until: Option<i64>,
    asked: Vec<String>,
}

impl GitHub {
    async fn with(skill: &str) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let state = Arc::new(std::sync::Mutex::new(GitHubState {
            commit: COMMIT_1.into(),
            skill: skill.into(),
            second: None,
            dot_copy: None,
            extra: None,
            fail: false,
            limited_until: None,
            asked: Vec::new(),
        }));
        let seen = state.clone();
        let server = tokio::spawn(async move {
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                // (Asked for its branches it gets a body too, which it needn't read to answer.)
                while !request.windows(4).any(|end| end == b"\r\n\r\n") {
                    if socket.read_buf(&mut request).await.unwrap() == 0 {
                        break;
                    }
                }
                let request = String::from_utf8_lossy(&request);
                let path = request.split(' ').nth(1).unwrap_or_default().to_owned();
                seen.lock().unwrap().asked.push(path.clone());
                let limited = seen.lock().unwrap().limited_until;
                let (status, body) = if limited.is_some() { ("403 Forbidden", Vec::new()) } else { answer(&seen, &path) };
                let limit = limited.map(|at| format!("x-ratelimit-remaining: 0\r\nx-ratelimit-reset: {at}\r\n")).unwrap_or_default();
                let head = format!("HTTP/1.1 {status}\r\nConnection: close\r\n{limit}Content-Length: {}\r\n\r\n", body.len());
                let _ = socket.write_all(head.as_bytes()).await;
                let _ = socket.write_all(&body).await;
            }
        });
        Self { origin, state, server }
    }

    fn advance(&self, commit: &str, skill: &str, extra: Option<&str>) {
        let mut state = self.state.lock().unwrap();
        state.commit = commit.into();
        state.skill = skill.into();
        state.extra = extra.map(str::to_owned);
        state.fail = false;
    }

    fn second(&self, skill: &str) {
        self.state.lock().unwrap().second = Some(skill.into());
    }

    fn fail(&self, fail: bool) {
        self.state.lock().unwrap().fail = fail;
    }

    fn asked(&self) -> Vec<String> {
        self.state.lock().unwrap().asked.clone()
    }

    fn clear_asked(&self) {
        self.state.lock().unwrap().asked.clear();
    }
}

impl Drop for GitHub {
    fn drop(&mut self) {
        self.server.abort();
    }
}

fn answer(state: &Arc<std::sync::Mutex<GitHubState>>, path: &str) -> (&'static str, Vec<u8>) {
    let state = state.lock().unwrap();
    if state.fail {
        return ("500 Internal Server Error", Vec::new());
    }
    let path = path.split('?').next().unwrap_or(path);
    if path == "/repos/acme/agent-skills" {
        return ("200 OK", json!({ "default_branch": "main" }).to_string().into_bytes());
    }
    if path == "/repos/acme/agent-skills/commits/main" {
        return ("200 OK", json!({ "sha": state.commit }).to_string().into_bytes());
    }
    let commit = state.commit.clone();
    if path == format!("/repos/acme/agent-skills/git/trees/{commit}") {
        let mut tree = vec![json!({
            "type": "blob", "mode": "100644", "path": "pr-checklist/SKILL.md", "size": state.skill.len(),
        })];
        if let Some(second) = &state.second {
            tree.push(json!({
                "type": "blob", "mode": "100644", "path": "second-skill/SKILL.md", "size": second.len(),
            }));
        }
        if let Some(copy) = &state.dot_copy {
            tree.push(json!({
                "type": "blob", "mode": "100644", "path": ".agent/skills/pr-checklist/SKILL.md", "size": copy.len(),
            }));
        }
        if let Some(extra) = &state.extra {
            tree.push(json!({
                "type": "blob", "mode": "100644", "path": "pr-checklist/extra.md", "size": extra.len(),
            }));
        }
        return ("200 OK", json!({ "tree": tree, "truncated": false }).to_string().into_bytes());
    }
    if path == format!("/acme/agent-skills/{commit}/pr-checklist/SKILL.md") {
        return ("200 OK", state.skill.clone().into_bytes());
    }
    if path == format!("/acme/agent-skills/{commit}/second-skill/SKILL.md")
        && let Some(second) = &state.second
    {
        return ("200 OK", second.clone().into_bytes());
    }
    if path == format!("/acme/agent-skills/{commit}/.agent/skills/pr-checklist/SKILL.md")
        && let Some(copy) = &state.dot_copy
    {
        return ("200 OK", copy.clone().into_bytes());
    }
    if path == format!("/acme/agent-skills/{commit}/pr-checklist/extra.md")
        && let Some(extra) = &state.extra
    {
        return ("200 OK", extra.clone().into_bytes());
    }
    ("404 Not Found", Vec::new())
}

struct Boxes {
    home: std::path::PathBuf,
    account: std::path::PathBuf,
    service: Arc<MarketplaceService>,
    dispatcher: Dispatcher,
    _tmp: Option<tempfile::TempDir>,
}

async fn boxes(github: Option<&GitHub>) -> Boxes {
    boxes_in(None, github).await
}

async fn boxes_in(existing: Option<(&Path, &Path)>, github: Option<&GitHub>) -> Boxes {
    let mut tmp = None;
    let (home, account) = match existing {
        Some((home, account)) => (home.to_path_buf(), account.to_path_buf()),
        None => {
            let folder = tempfile::tempdir().unwrap();
            let paths = (folder.path().join("box"), folder.path().join("account"));
            tmp = Some(folder);
            paths
        }
    };
    std::fs::create_dir_all(home.join("box")).unwrap();
    std::fs::create_dir_all(&account).unwrap();
    if !home.join("box/opencode.json").exists() {
        std::fs::write(home.join("box/opencode.json"), "{}").unwrap();
    }
    let config = ConfigPaths::for_home(&home, false);
    let skills = Arc::new(SkillStore::for_home(&home, &account));
    let library = match github {
        Some(github) => SkillLibrary::with_endpoints(&skills, github.origin.clone(), github.origin.clone()),
        None => SkillLibrary::for_store(&skills),
    };
    let vault = VaultResident::new_fixture(&home, account.clone(), &account, Some("TestBox".into()));
    let installs = Arc::new(InstallationsStore::new(&home, &account, None, skills.clone(), config.clone()));
    let connections = Arc::new(Connections::new(installs.clone(), vault, config.clone(), "TestBox".into()));
    let service = Arc::new(MarketplaceService::new(
        &home,
        &account,
        false,
        "TestBox".into(),
        Arc::new(CatalogStore::new(&home, &account)),
        installs,
        connections,
        skills,
        Arc::new(library),
        config,
        Arc::new(StandalonePeers),
    ));
    let mut routes = Registry::new();
    register(&mut routes, service.clone());
    let dispatcher = routes.build(LineTiming::default());
    Boxes { home, account, service, dispatcher, _tmp: tmp }
}

async fn call(dispatcher: &Dispatcher, method: Method, path: &str, body: Option<Value>) -> (u16, Value) {
    let bytes = body.map(|v| serde_json::to_vec(&v).unwrap()).unwrap_or_default();
    let reply = dispatcher
        .dispatch(
            DispatchRequest {
                method: method.clone(),
                path: path.into(),
                headers: HeaderMap::new(),
                body: bytes.into(),
                caller: Caller::Local(Transport::Http { origin: LocalOrigin::App, internal: false }),
            },
            tokio_util::sync::CancellationToken::new(),
        )
        .await;
    let status = reply.status.as_u16();
    let raw = reply.checked_body(method.as_str(), path).await;
    (status, serde_json::from_slice(&raw).unwrap_or(Value::Null))
}

async fn install_github(dispatcher: &Dispatcher) {
    install_github_folder(dispatcher, "pr-checklist").await;
}

async fn install_github_folder(dispatcher: &Dispatcher, folder: &str) {
    let (status, preview) = call(
        dispatcher,
        Method::POST,
        "kuvo/marketplace/skills/preview",
        Some(json!({ "from": format!("https://github.com/acme/agent-skills/tree/main/{folder}") })),
    )
    .await;
    assert_eq!(status, 200, "{preview}");
    let (status, installed) = call(
        dispatcher,
        Method::POST,
        "kuvo/marketplace/skills/install",
        Some(json!({ "preview": preview["preview"] })),
    )
    .await;
    assert_eq!(status, 200, "{installed}");
}

fn skill_md(text: &str) -> String {
    skill_md_named("pr-checklist", text)
}

fn skill_md_named(name: &str, text: &str) -> String {
    format!("---\nname: {name}\ndescription: Walk a pull request.\n---\n{text}\n")
}

fn row_update(page: &Value, id: &str) -> bool {
    page["areas"].as_array().into_iter().flatten()
        .filter(|area| area["id"] == "skills")
        .flat_map(|area| area["items"].as_array().into_iter().flatten())
        .find(|item| item["id"] == id)
        .and_then(|item| item["actions"].as_array())
        .is_some_and(|actions| actions.iter().any(|action| action["id"] == "update"))
}

#[tokio::test]
async fn a_newer_github_skill_is_marked_with_what_changed_and_installs_its_preview() {
    let github = GitHub::with(&skill_md("First version.")).await;
    let b = boxes(Some(&github)).await;
    install_github(&b.dispatcher).await;
    let (_, before) = call(&b.dispatcher, Method::GET, "kuvo/marketplace/skills/pr-checklist", None).await;
    assert!(before.get("available").is_none(), "an installed unchanged skill has nothing newer: {before}");

    github.advance(COMMIT_2, &skill_md("Second version."), Some("A new supporting file.\n"));
    b.service.check_skill_updates().await;

    let (_, details) = call(&b.dispatcher, Method::GET, "kuvo/marketplace/skills/pr-checklist", None).await;
    let available = &details["available"];
    assert_eq!(available["version"], json!(COMMIT_2), "{details}");
    assert_ne!(available["revision"], before["revision"], "a newer package revision");
    let files = available["files"].as_array().unwrap();
    assert_eq!(files.len(), 2);
    let skill_file = files.iter().find(|file| file["path"] == "SKILL.md").unwrap();
    let text = String::from_utf8(base64::engine::general_purpose::STANDARD.decode(skill_file["data"].as_str().unwrap()).unwrap()).unwrap();
    assert!(text.contains("Second version."));
    let changes = available["changes"].as_array().unwrap();
    assert_eq!(changes[0]["path"], json!("SKILL.md"));
    assert_eq!(changes[0]["status"], json!("modified"));
    assert!(changes[0]["patch"].as_str().unwrap().contains("+Second version."));
    assert!(changes.iter().any(|change| change["path"] == "extra.md" && change["status"] == "added"));
    let preview = available["preview"].as_str().expect("a staged preview of the checked version");

    let (_, page) = call(&b.dispatcher, Method::GET, "kuvo/marketplace", None).await;
    assert!(row_update(&page, "pr-checklist"), "{page}");

    let (status, installed) = call(
        &b.dispatcher,
        Method::POST,
        "kuvo/marketplace/skills/install",
        Some(json!({ "preview": preview, "was": details["revision"] })),
    )
    .await;
    assert_eq!(status, 200, "{installed}");
    let (_, details) = call(&b.dispatcher, Method::GET, "kuvo/marketplace/skills/pr-checklist", None).await;
    assert!(details.get("available").is_none(), "once installed, nothing newer is known: {details}");
    let (_, page) = call(&b.dispatcher, Method::GET, "kuvo/marketplace", None).await;
    assert!(!row_update(&page, "pr-checklist"), "{page}");
}

#[tokio::test]
async fn a_skill_from_a_dot_folder_is_updated_from_that_same_copy() {
    let folder = ".agent/skills/pr-checklist";
    let github = GitHub::with(&skill_md("The other copy.")).await;
    github.state.lock().unwrap().dot_copy = Some(skill_md("First version."));
    let b = boxes(Some(&github)).await;
    install_github_folder(&b.dispatcher, folder).await;

    github.advance(COMMIT_2, &skill_md("The other copy, changed."), None);
    github.state.lock().unwrap().dot_copy = Some(skill_md("Second version."));
    b.service.check_skill_updates().await;
    let (_, details) = call(&b.dispatcher, Method::GET, "kuvo/marketplace/skills/pr-checklist", None).await;
    assert_eq!(details["available"]["version"], json!(COMMIT_2), "{details}");
    assert!(details["available"]["changes"][0]["patch"].as_str().unwrap().contains("+Second version."), "{details}");

    let (status, preview) =
        call(&b.dispatcher, Method::POST, "kuvo/marketplace/skills/pr-checklist/update-preview", Some(json!({}))).await;
    assert_eq!(status, 200, "{preview}");
    assert_eq!(preview["skill"]["source"]["path"], json!(folder));
    assert_eq!(preview["skill"]["source"]["commit"], json!(COMMIT_2));
}

#[tokio::test]
async fn a_pasted_repository_is_previewed_unless_it_names_a_folder_here() {
    let github = GitHub::with(&skill_md("From GitHub.")).await;
    let b = boxes(Some(&github)).await;
    let preview = async |from: &str| {
        let (status, body) =
            call(&b.dispatcher, Method::POST, "kuvo/marketplace/skills/preview", Some(json!({ "from": from }))).await;
        assert_eq!(status, 200, "{from}: {body}");
        body["skill"]["origin"].as_str().unwrap().to_owned()
    };
    for from in ["acme/agent-skills", "github.com/acme/agent-skills", "npx skills add acme/agent-skills --skill pr-checklist"] {
        assert_eq!(preview(from).await, "github", "{from}");
    }
    let folder = b.account.join("acme/agent-skills");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("SKILL.md"), skill_md("From here.")).unwrap();
    for from in ["acme/agent-skills", "~/acme/agent-skills", folder.to_str().unwrap()] {
        assert_eq!(preview(from).await, "folder", "{from}");
    }
}

#[tokio::test]
async fn an_unchanged_sha_isnt_marked_and_downloads_no_files() {
    let github = GitHub::with(&skill_md("Same version.")).await;
    let b = boxes(Some(&github)).await;
    install_github(&b.dispatcher).await;
    github.clear_asked();
    b.service.check_skill_updates().await;
    let asked = github.asked();
    assert!(asked.iter().any(|path| path.ends_with("/commits/main")), "it compares the commit SHA first: {asked:?}");
    assert!(
        asked.iter().all(|path| !path.contains("/git/trees/") && !path.contains("/pr-checklist/")),
        "an unchanged commit downloads no files: {asked:?}"
    );
    let (_, details) = call(&b.dispatcher, Method::GET, "kuvo/marketplace/skills/pr-checklist", None).await;
    assert!(details.get("available").is_none(), "{details}");
    let (_, page) = call(&b.dispatcher, Method::GET, "kuvo/marketplace", None).await;
    assert!(!row_update(&page, "pr-checklist"), "{page}");
}

/// Where a skill is from isn't part of a larger one's revision, so a commit that leaves it alone is
/// no update of it. The commit is remembered: the next check doesn't fetch 200 files again.
#[tokio::test]
async fn a_commit_that_leaves_a_larger_skill_alone_is_fetched_once() {
    let github = GitHub::with(&skill_md("Same version.")).await;
    let large = "x".repeat(4 * 1024 * 1024);
    github.advance(&"1".repeat(40), &skill_md("Same version."), Some(&large));
    let b = boxes(Some(&github)).await;
    install_github(&b.dispatcher).await;
    github.advance(&"2".repeat(40), &skill_md("Same version."), Some(&large));
    b.service.check_skill_updates().await;
    github.clear_asked();
    b.service.check_skill_updates().await;
    let asked = github.asked();
    assert!(asked.iter().any(|path| path.ends_with("/commits/main")), "{asked:?}");
    assert!(asked.iter().all(|path| !path.contains("/pr-checklist/")), "{asked:?}");
    // The next one that changes it is an update.
    github.advance(&"3".repeat(40), &skill_md("Newer."), Some(&large));
    b.service.check_skill_updates().await;
    let (_, page) = call(&b.dispatcher, Method::GET, "kuvo/marketplace", None).await;
    assert!(row_update(&page, "pr-checklist"));
}

#[test]
fn a_missing_check_time_waits_a_short_while_and_a_recent_one_waits_a_day() {
    let now = 1_800_000_000;
    assert_eq!(crate::marketplace::skill_check_wait(None, now, now), Duration::from_secs(600));
    assert_eq!(crate::marketplace::skill_check_wait(Some(now - 400), now, now), Duration::from_secs(24 * 60 * 60 - 400));
    assert_eq!(crate::marketplace::skill_check_wait(Some(now - 2 * 24 * 60 * 60), now, now), Duration::ZERO);
    assert_eq!(crate::marketplace::skill_check_wait(Some(now), now, now + 24 * 60 * 60), Duration::ZERO);
}

async fn wait_until(mut done: impl FnMut() -> bool, what: &str) {
    for _ in 0..300 {
        if done() { return; }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("timed out waiting until {what}");
}

#[tokio::test]
async fn a_recent_last_check_waits_instead_of_fetching_on_start() {
    let github = GitHub::with(&skill_md("First version.")).await;
    let b = boxes(Some(&github)).await;
    install_github(&b.dispatcher).await;
    b.service.record_skill_check(kuvo_store::now_secs());
    github.advance(COMMIT_2, &skill_md("Second version."), None);
    github.clear_asked();
    let (_owner, receiver) = tokio::sync::watch::channel(true);
    let task = tokio::spawn(crate::marketplace::skill_update_loop(b.service.clone(), receiver));
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(github.asked().is_empty(), "a recent check time waits instead of fetching on start: {:?}", github.asked());
    assert!(b.service.skill_updates.lock().unwrap().is_empty());
    task.abort();
    let _ = task.await;
}

#[tokio::test]
async fn becoming_the_owner_starts_a_check() {
    let github = GitHub::with(&skill_md("First version.")).await;
    let b = boxes(Some(&github)).await;
    install_github(&b.dispatcher).await;
    b.service.record_skill_check(kuvo_store::now_secs() - 2 * 24 * 60 * 60);
    github.advance(COMMIT_2, &skill_md("Second version."), None);
    github.clear_asked();
    let (owner, receiver) = tokio::sync::watch::channel(false);
    let task = tokio::spawn(crate::marketplace::skill_update_loop(b.service.clone(), receiver));
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert!(github.asked().is_empty(), "a computer that doesn't own the list doesn't check: {:?}", github.asked());
    owner.send(true).unwrap();
    let service = b.service.clone();
    wait_until(|| !service.skill_updates.lock().unwrap().is_empty(), "the new owner checks").await;
    let (_, details) = call(&b.dispatcher, Method::GET, "kuvo/marketplace/skills/pr-checklist", None).await;
    assert_eq!(details["available"]["version"], json!(COMMIT_2), "{details}");
    task.abort();
    let _ = task.await;
}

#[tokio::test]
async fn losing_ownership_clears_what_was_found() {
    let github = GitHub::with(&skill_md("First version.")).await;
    let b = boxes(Some(&github)).await;
    install_github(&b.dispatcher).await;
    github.advance(COMMIT_2, &skill_md("Second version."), None);
    b.service.check_skill_updates().await;
    assert!(b.service.skill_updates.lock().unwrap().contains_key("pr-checklist"));
    b.service.record_skill_check(kuvo_store::now_secs());
    let (owner, receiver) = tokio::sync::watch::channel(true);
    let task = tokio::spawn(crate::marketplace::skill_update_loop(b.service.clone(), receiver));
    owner.send(false).unwrap();
    let service = b.service.clone();
    wait_until(|| service.skill_updates.lock().unwrap().is_empty(), "losing ownership clears updates").await;
    task.abort();
    let _ = task.await;
}

#[tokio::test]
async fn a_failed_fetch_leaves_what_was_known() {
    let github = GitHub::with(&skill_md("First version.")).await;
    let b = boxes(Some(&github)).await;
    install_github(&b.dispatcher).await;
    github.advance(COMMIT_2, &skill_md("Second version."), None);
    b.service.check_skill_updates().await;
    let (_, known) = call(&b.dispatcher, Method::GET, "kuvo/marketplace/skills/pr-checklist", None).await;
    assert_eq!(known["available"]["version"], json!(COMMIT_2));

    github.fail(true);
    b.service.check_skill_updates().await;
    let (_, after) = call(&b.dispatcher, Method::GET, "kuvo/marketplace/skills/pr-checklist", None).await;
    assert_eq!(after["available"]["version"], known["available"]["version"]);
    assert_eq!(after["available"]["revision"], known["available"]["revision"]);
    assert_eq!(after["available"]["changes"], known["available"]["changes"]);
    let (_, page) = call(&b.dispatcher, Method::GET, "kuvo/marketplace", None).await;
    assert!(row_update(&page, "pr-checklist"), "{page}");
}

#[tokio::test]
async fn a_daily_check_tells_once_for_new_skill_updates_and_stays_quiet_for_the_same_versions() {
    let github = GitHub::with(&skill_md("First version.")).await;
    github.second(&skill_md_named("second-skill", "First version."));
    let b = boxes(Some(&github)).await;
    install_github(&b.dispatcher).await;
    install_github_folder(&b.dispatcher, "second-skill").await;
    let told = Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = told.clone();
    b.service.give_skill_updates_teller(Arc::new(move |notice| {
        sink.lock().unwrap().push(notice);
        true
    }));

    // Both skills have a newer version: one notice with both names, not one notice per skill.
    github.advance(COMMIT_2, &skill_md("Second version."), None);
    github.second(&skill_md_named("second-skill", "Second version."));
    b.service.check_skill_updates().await;
    let first = told.lock().unwrap().clone();
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].names, ["pr-checklist", "second-skill"]);
    assert!(first[0].title.contains("2 skills"), "{:?}", first[0]);
    assert_eq!(first[0].body, "PR checklist and Second skill");

    // The same versions the next day stay quiet, in this box and after a restart.
    b.service.check_skill_updates().await;
    assert_eq!(told.lock().unwrap().len(), 1);
    let (home, account) = (b.home.clone(), b.account.clone());
    let restarted = boxes_in(Some((&home, &account)), Some(&github)).await;
    let again = Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = again.clone();
    restarted.service.give_skill_updates_teller(Arc::new(move |notice| {
        sink.lock().unwrap().push(notice);
        true
    }));
    restarted.service.check_skill_updates().await;
    assert!(again.lock().unwrap().is_empty(), "the same versions told again after a restart");

    // A newer version than the one told is news again.
    github.advance("3333333333333333333333333333333333333333", &skill_md("Third version."), None);
    restarted.service.check_skill_updates().await;
    let third = again.lock().unwrap().clone();
    assert_eq!(third.len(), 1);
    assert_eq!(third[0].names, ["pr-checklist", "second-skill"]);
}

#[tokio::test]
async fn a_newer_catalog_version_is_marked_and_installs_with_its_checked_revision() {
    let b = boxes(None).await;
    let (_, listed) = call(&b.dispatcher, Method::GET, "kuvo/marketplace/skills/bugfix", None).await;
    let (status, added) = call(
        &b.dispatcher,
        Method::POST,
        "kuvo/marketplace/skills/bugfix/add",
        Some(json!({ "version": listed["available"]["version"], "revision": listed["available"]["revision"] })),
    )
    .await;
    assert_eq!(status, 200, "{added}");
    let (_, details) = call(&b.dispatcher, Method::GET, "kuvo/marketplace/skills/bugfix", None).await;
    assert!(details.get("available").is_none(), "installed at the catalog's version: {details}");
    let (_, page) = call(&b.dispatcher, Method::GET, "kuvo/marketplace", None).await;
    assert!(!row_update(&page, "bugfix"), "{page}");
    let (home, account) = (b.home.clone(), b.account.clone());

    // The catalog refreshes with a newer version of bugfix.
    let mut catalog: Value = serde_json::from_str(include_str!("../../../../../catalog/index.json")).unwrap();
    catalog["revision"] = json!(catalog["revision"].as_u64().unwrap_or(0) + 1);
    let newer = kuvo_setup::marketplace_data::pack_file("SKILL.md", b"---\nname: bugfix\ndescription: Fix a bug.\n---\nA newer checklist.\n");
    if let Some(skill) = catalog["skills"].as_array_mut().unwrap().iter_mut().find(|skill| skill["id"] == "bugfix") {
        skill["version"] = json!("1.1.0");
        skill["files"] = json!([newer]);
    }
    std::fs::create_dir_all(home.join("box/marketplace")).unwrap();
    std::fs::write(home.join("box/marketplace/catalog-signed-v1.json"), crate::marketplace::catalog::fixture::sign(&catalog.to_string())).unwrap();
    let next = boxes_in(Some((&home, &account)), None).await;
    let (_, page) = call(&next.dispatcher, Method::GET, "kuvo/marketplace", None).await;
    assert!(row_update(&page, "bugfix"), "{page}");
    let (_, details) = call(&next.dispatcher, Method::GET, "kuvo/marketplace/skills/bugfix", None).await;
    let available = &details["available"];
    assert_eq!(available["version"], json!("1.1.0"), "{details}");
    assert_eq!(available["changes"][0]["path"], json!("SKILL.md"));
    assert!(available["changes"][0]["patch"].as_str().unwrap().contains("+A newer checklist."));
    let (status, updated) = call(
        &next.dispatcher,
        Method::POST,
        "kuvo/marketplace/skills/bugfix/add",
        Some(json!({ "version": available["version"], "revision": available["revision"], "was": details["revision"] })),
    )
    .await;
    assert_eq!(status, 200, "{updated}");
    let (_, details) = call(&next.dispatcher, Method::GET, "kuvo/marketplace/skills/bugfix", None).await;
    assert!(details.get("available").is_none(), "{details}");
    let (_, page) = call(&next.dispatcher, Method::GET, "kuvo/marketplace", None).await;
    assert!(!row_update(&page, "bugfix"), "{page}");
}

fn rows<'a>(page: &'a Value, id: &str) -> Vec<&'a Value> {
    page["areas"].as_array().into_iter().flatten()
        .filter(|area| area["id"] == "skills")
        .flat_map(|area| area["items"].as_array().into_iter().flatten())
        .filter(|item| item["id"] == id)
        .collect()
}

/// The page's own rows for a skill: how many in Yours, and in Browse.
fn halves(page: &Value, id: &str) -> (usize, usize) {
    let count = |half: &str| page["page"][half].as_array().into_iter().flatten()
        .flat_map(|section| section["rows"].as_array().into_iter().flatten())
        .filter(|row| row["id"] == id).count();
    (count("yours"), count("browse"))
}

#[tokio::test]
async fn a_skill_of_your_own_named_like_one_of_kuvos_is_listed_once_and_stays_yours() {
    let b = boxes(None).await;
    let (create, page, skill) = ("kuvo/marketplace/skills/create", "kuvo/marketplace", "kuvo/marketplace/skills/bugfix");
    let (_, offer) = call(&b.dispatcher, Method::GET, skill, None).await;
    let (_, before) = call(&b.dispatcher, Method::GET, page, None).await;
    assert_eq!((rows(&before, "bugfix").len(), halves(&before, "bugfix")), (1, (0, 1)));
    let (status, made) = call(&b.dispatcher, Method::POST, create, Some(json!({ "name": "bugfix", "description": "How we fix bugs here.", "instructions": "Ask Sam first." }))).await;
    assert_eq!(status, 200, "{made}");

    let (_, shown) = call(&b.dispatcher, Method::GET, page, None).await;
    let row = rows(&shown, "bugfix");
    assert_eq!((row.len(), halves(&shown, "bugfix")), (1, (1, 0)), "{row:?}");
    assert_eq!((&row[0]["origin"], &row[0]["installed"], &row[0]["summary"]), (&json!("created"), &json!(true), &json!("How we fix bugs here.")));
    assert!(!row_update(&shown, "bugfix"), "{row:?}");
    let (_, details) = call(&b.dispatcher, Method::GET, skill, None).await;
    assert_eq!((&details["origin"], &details["summary"]), (&json!("created"), &json!("How we fix bugs here.")), "{details}");
    assert!(details.get("available").is_none(), "{details}");
    assert!(details["actions"].as_array().unwrap().iter().any(|a| a["id"] == "edit"), "{details}");

    // A page from before still offers Update: it doesn't replace the person's text.
    let add = json!({ "version": offer["available"]["version"], "revision": offer["available"]["revision"], "was": details["revision"] });
    let (status, refused) = call(&b.dispatcher, Method::POST, &format!("{skill}/add"), Some(add)).await;
    assert_eq!(status, 409, "{refused}");
    let (_, after) = call(&b.dispatcher, Method::GET, skill, None).await;
    assert_eq!(after["revision"], details["revision"]);
}

#[tokio::test]
async fn a_skill_of_your_own_that_says_the_same_as_kuvos_counts_as_kuvos() {
    let catalog: Value = serde_json::from_str(include_str!("../../../../../catalog/index.json")).unwrap();
    let ours = catalog["skills"].as_array().unwrap().iter().find(|s| s["id"] == "bugfix").unwrap();
    let files: Vec<SkillFile> = serde_json::from_value(ours["files"].clone()).unwrap();
    let text = skill_file_text(files.iter().find(|f| f.path == "SKILL.md").unwrap()).unwrap();
    // As it's saved from a form: its name and description in quotes.
    let quoted: String = text.lines().enumerate().map(|(n, line)| match line.split_once(": ") {
        Some((key @ ("name" | "description"), value)) if n < 5 && !value.starts_with('"') => format!("{key}: {}\n", json!(value)),
        _ => format!("{line}\n"),
    }).collect();
    assert_ne!(quoted, text);
    let mut own = files.clone();
    for file in &mut own { if file.path == "SKILL.md" { *file = kuvo_setup::marketplace_data::pack_file("SKILL.md", quoted.as_bytes()); } }

    let folder = tempfile::tempdir().unwrap();
    let (home, account) = (folder.path().join("box"), folder.path().join("account"));
    let b = boxes_in(Some((&home, &account)), None).await;
    let skill = InstalledSkill { name: "bugfix".into(), files: own, source: None, origin: "folder".into(), version: None };
    let (status, saved) = b.service.save("save-skill", json!({ "skill": skill }), &[]).await;
    assert_eq!(status, 200, "{saved}");
    let (_, shown) = call(&b.dispatcher, Method::GET, "kuvo/marketplace", None).await;
    assert_eq!((rows(&shown, "bugfix").len(), halves(&shown, "bugfix")), (1, (1, 0)));
    assert_eq!(rows(&shown, "bugfix")[0]["origin"], "catalog");
    assert!(!row_update(&shown, "bugfix"), "quotes alone are no update");
    let (_, details) = call(&b.dispatcher, Method::GET, "kuvo/marketplace/skills/bugfix", None).await;
    assert!(details.get("available").is_none(), "{details}");
}

#[test]
fn a_skills_text_is_compared_by_what_it_says() {
    let plain = "---\nname: tidy\ndescription: Tidy up.\nlicense: MIT\n---\n\nTidy.\n";
    assert_eq!(said(plain), said("---\r\ndescription: \"Tidy up.\"\r\nname: 'tidy'\r\nlicense: MIT\r\n---\r\nTidy."));
    for other in [plain.replace("Tidy up", "Clean up"), plain.replace("MIT", "GPL"), plain.replace("\nTidy.", "\nTidy twice.")] {
        assert_ne!(said(plain), said(&other), "{other}");
    }
}

#[tokio::test]
async fn an_update_check_github_is_too_busy_for_says_when_to_check_again() {
    let github = GitHub::with("---\nname: pr-checklist\ndescription: Checks\n---\nOne\n").await;
    let boxes = boxes(Some(&github)).await;
    install_github(&boxes.dispatcher).await;
    let ends = kuvo_store::now_secs() + 1_440;
    github.state.lock().unwrap().limited_until = Some(ends);
    let path = "kuvo/marketplace/skills/pr-checklist/update-preview";
    let (status, refused) = call(&boxes.dispatcher, Method::POST, path, Some(json!({}))).await;
    assert_eq!((status, &refused["reason"], &refused["until"]), (503, &json!("githubLimit"), &json!(ends * 1000)), "{refused}");
    // Once it's over, the same press answers.
    github.state.lock().unwrap().limited_until = None;
    let (status, preview) = call(&boxes.dispatcher, Method::POST, path, Some(json!({}))).await;
    assert_eq!(status, 200, "{preview}");
}

#[tokio::test]
async fn checking_for_an_update_says_when_nothing_is_newer() {
    let skill = "---\nname: pr-checklist\ndescription: Checks\n---\nOne\n";
    let github = GitHub::with(skill).await;
    let boxes = boxes(Some(&github)).await;
    install_github(&boxes.dispatcher).await;
    let check = || call(&boxes.dispatcher, Method::POST, "kuvo/marketplace/skills/pr-checklist/update-preview", Some(json!({})));
    let (status, same) = check().await;
    assert_eq!((status, &same["current"]), (200, &json!(true)), "{same}");
    // Its repository moved on, the skill didn't: still nothing newer.
    github.advance(COMMIT_2, skill, None);
    assert_eq!(check().await.1["current"], json!(true));
    // It did: a preview to install, and no word of being current.
    github.advance(COMMIT_2, &skill.replace("One", "Two"), None);
    let (status, newer) = check().await;
    assert_eq!((status, newer.get("current")), (200, None), "{newer}");
}
