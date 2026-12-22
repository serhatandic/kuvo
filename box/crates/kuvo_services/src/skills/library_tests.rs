//! A skill previewed from a link into a repository of realistic size, through the Marketplace
//! route, with a local server answering in GitHub's place.

use super::*;
use crate::{
    config::ConfigPaths,
    marketplace::{
        self,
        catalog::CatalogStore,
        connections::Connections,
        installations::InstallationsStore,
        routes::{MarketplaceService, StandalonePeers},
    },
    vault::Resident as VaultResident,
};
use http::{HeaderMap, Method};
use kuvo_server::{Caller, DispatchRequest, LineTiming, LocalOrigin, Transport};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const COMMIT: &str = "c82f95bc9d46711013adb11f692bcd915f559ce0";
const LINK: &str =
    "https://github.com/anthropics/skills/blob/main/skills/claude-api/shared/harness-audit.md";

/// A file of the fixture repository: its path, what GitHub's list says of its size, its real size.
type Blob = (String, Option<usize>, usize);

/// How GitHub turns a request down: its status, its headers (each ended), its body.
type Refused = (&'static str, String, &'static str);

struct GitHub {
    origin: String,
    asked: Arc<Mutex<Vec<String>>>,
    /// The sign-in each request carried.
    signed: Arc<Mutex<Vec<Option<String>>>>,
    server: tokio::task::JoinHandle<()>,
}

impl GitHub {
    async fn with(blobs: Vec<Blob>) -> Self {
        Self::refusing(blobs, |_, _| None).await
    }

    /// The same, turning down what `refuses` gives a status line, headers and body for: it's
    /// asked with the path and the sign-in sent.
    async fn refusing(blobs: Vec<Blob>, refuses: impl Fn(&str, Option<&str>) -> Option<Refused> + Send + 'static) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let asked = Arc::new(Mutex::new(Vec::new()));
        let seen = asked.clone();
        let signed = Arc::new(Mutex::new(Vec::new()));
        let signs = signed.clone();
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
                let request = String::from_utf8(request).unwrap();
                let Some(path) = request.split(' ').nth(1) else {
                    continue;
                };
                seen.lock().unwrap().push(path.to_owned());
                let sign_in = request.lines().find_map(|line| line.split_once(": ").filter(|(name, _)| name.eq_ignore_ascii_case("authorization"))).map(|(_, value)| value.to_owned());
                signs.lock().unwrap().push(sign_in.clone());
                if let Some((status, headers, body)) = refuses(path, sign_in.as_deref()) {
                    let head = format!("HTTP/1.1 {status}\r\nConnection: close\r\n{headers}Content-Length: {}\r\n\r\n{body}", body.len());
                    let _ = socket.write_all(head.as_bytes()).await;
                    continue;
                }
                let body = answer(path, &blobs);
                let status = if body.is_some() {
                    "200 OK"
                } else {
                    "404 Not Found"
                };
                let body = body.unwrap_or_default();
                let head = format!(
                    "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
                    body.len()
                );
                // A refused body is hung up on, so a failed write is the bound at work.
                let _ = socket.write_all(head.as_bytes()).await;
                let _ = socket.write_all(&body).await;
            }
        });
        Self {
            origin,
            asked,
            signed,
            server,
        }
    }

    /// The repository's files that were downloaded.
    fn downloaded(&self) -> Vec<String> {
        let raw = format!("/anthropics/skills/{COMMIT}/");
        self.asked
            .lock()
            .unwrap()
            .iter()
            .filter_map(|p| p.strip_prefix(&raw).map(str::to_owned))
            .collect()
    }
}

fn answer(path: &str, blobs: &[Blob]) -> Option<Vec<u8>> {
    if path == "/repos/anthropics/skills/commits/main" {
        return Some(json!({ "sha": COMMIT }).to_string().into_bytes());
    }
    if [COMMIT, "main"].iter().any(|at| path == format!("/repos/anthropics/skills/git/trees/{at}?recursive=1")) {
        let tree: Vec<Value> = blobs
            .iter()
            .map(|(path, listed, _)| {
                let mut entry = json!({ "type": "blob", "mode": "100644", "path": path });
                if path.ends_with("link.txt") {
                    entry["mode"] = json!("120000");
                }
                if let Some(size) = listed {
                    entry["size"] = json!(size);
                }
                entry
            })
            .collect();
        return Some(
            json!({ "tree": tree, "truncated": false })
                .to_string()
                .into_bytes(),
        );
    }
    let file = path.strip_prefix(&format!("/anthropics/skills/{COMMIT}/"))?;
    let (_, _, size) = blobs.iter().find(|(path, _, _)| path == file)?;
    let mut body = if file.ends_with("SKILL.md") {
        let name = match file.rsplit('/').nth(1).unwrap_or("skills") {
            "taste-skill" => "design-taste-frontend",
            folder => folder,
        };
        format!("---\nname: {name}\ndescription: A fixture\n---\n").into_bytes()
    } else {
        Vec::new()
    };
    body.resize(*size, b'a');
    Some(body)
}

/// Forty other skills of half a megabyte each around claude-api, whose files are given.
fn repository(claude_api: &[(&str, Option<usize>, usize)]) -> Vec<Blob> {
    let mut blobs: Vec<Blob> = (0..40)
        .flat_map(|n| {
            [
                (
                    format!("skills/other-{n}/SKILL.md"),
                    Some(12 * 1024),
                    12 * 1024,
                ),
                (
                    format!("skills/other-{n}/reference.md"),
                    Some(500 * 1024),
                    500 * 1024,
                ),
            ]
        })
        .collect();
    blobs.extend(
        claude_api
            .iter()
            .map(|(path, listed, size)| (format!("skills/claude-api/{path}"), *listed, *size)),
    );
    blobs
}

/// Preview and install only on success. Use
/// only the service and its routes. The resident's workers would look at the runner's own agents.
async fn preview(github: &GitHub) -> (u16, Value, bool) {
    preview_signed_in(github, None).await
}

/// The same on a computer signed in to GitHub with `token`.
async fn preview_signed_in(github: &GitHub, token: Option<&str>) -> (u16, Value, bool) {
    let tmp = tempfile::tempdir().unwrap();
    let (home, account) = (tmp.path().join("box"), tmp.path().join("home"));
    std::fs::create_dir_all(home.join("box")).unwrap();
    std::fs::create_dir_all(&account).unwrap();
    std::fs::write(home.join("box/opencode.json"), "{}").unwrap();
    let config = ConfigPaths::for_home(&home, false);
    let skills = Arc::new(SkillStore::for_home(&home, &account));
    let library = SkillLibrary::with_endpoints(&skills, github.origin.clone(), github.origin.clone());
    let library = match token {
        Some(token) => library.signed_in(token),
        None => library,
    };
    let vault =
        VaultResident::new_fixture(&home, account.clone(), &account, Some("TestBox".into()));
    let installs = Arc::new(InstallationsStore::new(
        &home,
        &account,
        None,
        skills.clone(),
        config.clone(),
    ));
    let connections = Arc::new(Connections::new(
        installs.clone(),
        vault,
        config.clone(),
        "TestBox".into(),
    ));
    let service = MarketplaceService::new(
        &home,
        &account,
        false,
        "TestBox".into(),
        Arc::new(CatalogStore::new(&home, &account)),
        installs,
        connections,
        skills.clone(),
        Arc::new(library),
        config,
        Arc::new(StandalonePeers),
    );
    let mut routes = Registry::new();
    marketplace::routes::register(&mut routes, Arc::new(service));
    let path = "kuvo/marketplace/skills/preview";
    let dispatcher = routes.build(LineTiming::default());
    let reply = dispatcher
        .dispatch(
            DispatchRequest {
                method: Method::POST,
                path: path.into(),
                headers: HeaderMap::new(),
                body: json!({ "from": LINK }).to_string().into(),
                caller: Caller::Local(Transport::Http {
                    origin: LocalOrigin::App,
                    internal: false,
                }),
            },
            tokio_util::sync::CancellationToken::new(),
        )
        .await;
    let status = reply.status.as_u16();
    let body: Value = serde_json::from_slice(&reply.checked_body("POST", path).await).unwrap();
    if status == 200 {
        assert!(!skills.skills_dir.join("claude-api").exists());
        let path = "kuvo/marketplace/skills/install";
        let reply = dispatcher
            .dispatch(
                DispatchRequest {
                    method: Method::POST,
                    path: path.into(),
                    headers: HeaderMap::new(),
                    body: json!({"preview":body["preview"]}).to_string().into(),
                    caller: Caller::Local(Transport::Http {
                        origin: LocalOrigin::App,
                        internal: false,
                    }),
                },
                tokio_util::sync::CancellationToken::new(),
            )
            .await;
        let code = reply.status;
        let result = reply.checked_body("POST", path).await;
        assert_eq!(code, 200, "{}", String::from_utf8_lossy(&result));
        let card = &body["skill"];
        assert_eq!(card["source"]["path"], "skills/claude-api");
        assert_eq!(card["source"]["commit"], COMMIT);
        for file in body["files"].as_array().unwrap() {
            let rel = file["path"].as_str().unwrap();
            let bytes = std::fs::read(skills.skills_dir.join("claude-api").join(rel)).unwrap();
            assert_eq!(json!(pack_file(rel, &bytes)), *file);
        }
    }
    github.server.abort();
    (status, body, skills.skills_dir.join("claude-api").exists())
}

#[tokio::test]
async fn a_large_repository_previews_the_linked_skill_and_reads_no_other() {
    // Reproduce both the raw tree size and the base64 padding of the pinned tree.
    let mut blobs = repository(&[
        ("SKILL.md", Some(114980), 114980),
        ("shared/harness-audit.md", Some(76484), 76484),
    ]);
    for i in 0..115 {
        let size = if i < 105 {
            21869
        } else if i < 114 {
            21870
        } else {
            2515059 - 105 * 21869 - 9 * 21870
        };
        blobs.push((
            format!("skills/claude-api/shared/ref-{i}.md"),
            Some(size),
            size,
        ));
    }
    let sizes: Vec<_> = blobs
        .iter()
        .filter(|b| b.0.starts_with("skills/claude-api/"))
        .map(|b| b.2)
        .collect();
    assert_eq!(sizes.iter().sum::<usize>(), 2706523);
    assert_eq!(
        sizes.iter().map(|s| s.div_ceil(3) * 4).sum::<usize>(),
        3608840
    );
    let github = GitHub::with(blobs).await;
    let (status, body, installed) = preview(&github).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["skill"]["name"], "claude-api");
    assert_eq!(body["installed"], false);
    assert_eq!(body["files"].as_array().unwrap().len(), 117);
    assert_eq!(github.downloaded().len(), 117);
    assert!(installed);
}

#[tokio::test]
async fn a_skill_over_the_limit_is_named_before_any_download() {
    let github = GitHub::with(repository(&[
        ("SKILL.md", Some(40 * 1024), 40 * 1024),
        ("shared/harness-audit.md", Some(20 * 1024), 20 * 1024),
        ("shared/models.md", Some(117 * 1024 * 1024), 1024),
    ]))
    .await;
    let (status, body, installed) = preview(&github).await;
    assert_eq!(status, 422);
    assert_eq!(
        body["message"],
        "This skill is 117 MB. Kuvo takes one of up to 20 MB."
    );
    assert_eq!(github.downloaded(), Vec::<String>::new());
    assert!(!installed);
}

#[tokio::test]
async fn the_downloaded_bytes_are_held_to_the_limit_whatever_the_list_says() {
    for listed in [None, Some(1)] {
        let github = GitHub::with(repository(&[
            ("SKILL.md", Some(40 * 1024), 40 * 1024),
            (
                "shared/harness-audit.md",
                listed,
                20 * 1024 * 1024 - 40 * 1024 + 1,
            ),
            ("shared/models.md", listed, 1024),
        ]))
        .await;
        let (status, body, installed) = preview(&github).await;
        assert_eq!(status, if listed.is_some() { 502 } else { 422 });
        assert_eq!(
            body["message"],
            if listed.is_some() { "GitHub returned a different size for shared/harness-audit.md. Try again." }
            else { "This skill is larger than 20 MB, the most Kuvo takes." }
        );
        assert!(!installed);
    }
}

#[tokio::test]
async fn an_incomplete_or_unsafe_skill_never_stages_a_preview() {
    for (path, size, status) in [
        ("shared/harness-audit.md", 200, 502),
        ("shared/link.txt", 20, 422),
        ("shared/../escape", 20, 422),
    ] {
        let github = GitHub::with(repository(&[
            ("SKILL.md", None, 100),
            (path, Some(size), 20),
        ]))
        .await;
        let (code, body, installed) = preview(&github).await;
        assert_eq!(code, status, "{body}");
        assert!(body.get("preview").is_none());
        assert!(!installed);
    }
    let mut blobs = repository(&[("SKILL.md", None, 100)]);
    blobs.extend((0..2000).map(|i| (format!("skills/claude-api/shared/file-{i}"), None, 0)));
    let github = GitHub::with(blobs).await;
    let (code, body, installed) = preview(&github).await;
    assert_eq!(code, 422);
    assert!(body["message"].as_str().unwrap().contains("2001 files"), "{body}");
    assert!(github.downloaded().is_empty());
    assert!(!installed);
}

/// One skill with a copy for each agent in dot-folders and more outside them, and test fixtures in
/// dot-folders, one of another skill.
const COPIES: &[&str] = &[
    ".agent/skills/impeccable",
    ".claude/skills/impeccable",
    "cursor-plugin/skills/impeccable",
    "plugin/skills/impeccable",
    "tests/oracle/workspaces/ctx-pin/.claude/skills/audit",
    "tests/oracle/workspaces/ctx-pin/.claude/skills/impeccable",
    "workspace/custom-skills/impeccable",
];

/// A repository with a skill in each folder ("": its root), each with one more file.
async fn holding(folders: &[&str]) -> (GitHub, Arc<SkillStore>, Arc<SkillLibrary>, tempfile::TempDir) {
    let blobs = folders
        .iter()
        .flat_map(|folder| {
            let at = if folder.is_empty() { String::new() } else { format!("{folder}/") };
            [(format!("{at}SKILL.md"), Some(100), 100), (format!("{at}reference/color.md"), Some(20), 20)]
        })
        .collect();
    let github = GitHub::with(blobs).await;
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(SkillStore::for_home(&tmp.path().join("box"), &tmp.path().join("home")));
    let library = Arc::new(SkillLibrary::with_endpoints(&store, github.origin.clone(), github.origin.clone()));
    (github, store, library, tmp)
}

/// The folder a request finds its skill in, or the refusal.
async fn found(library: &SkillLibrary, given: Value, legacy: bool) -> Result<String, (u16, String)> {
    match library.github_skill(&given, legacy).await {
        Ok(skill) => {
            let mut files: Vec<_> = skill.files.iter().map(|f| f.path.as_str()).collect();
            files.sort();
            // (With those of a skill inside it, which is part of it.)
            files.retain(|f| !f.starts_with("subskills/print/"));
            assert_eq!(files, ["SKILL.md", "reference/color.md"]);
            Ok(skill.source.unwrap().path)
        }
        Err(e) => Err((e.status, e.message)),
    }
}

fn link(rest: &str) -> Value {
    json!({ "link": format!("https://github.com/anthropics/skills{rest}") })
}

#[tokio::test]
async fn a_link_into_a_dot_folder_finds_exactly_that_copy() {
    // Also below a skill at the root, which the link must not fall through to.
    for folders in [COPIES.to_vec(), [&[""], COPIES].concat()] {
        let (_github, _store, library, _tmp) = holding(&folders).await;
        for legacy in [false, true] {
            for folder in COPIES {
                for given in [
                    link(&format!("/tree/main/{folder}")),
                    link(&format!("/blob/main/{folder}/SKILL.md")),
                    link(&format!("/blob/main/{folder}/reference/color.md")),
                    json!({ "repository": "anthropics/skills", "path": folder }),
                ] {
                    assert_eq!(found(&library, given.clone(), legacy).await.as_deref(), Ok(*folder), "{given}");
                }
            }
        }
    }
}

#[tokio::test]
async fn a_repository_link_finds_its_only_skill_and_always_the_same_copy() {
    let mut folders = COPIES.to_vec();
    for _ in 0..2 {
        let (_github, _store, library, _tmp) = holding(&folders).await;
        for given in [link(""), link("/tree/main"), json!({ "repository": "anthropics/skills" })] {
            assert_eq!(found(&library, given, false).await.as_deref(), Ok("plugin/skills/impeccable"));
        }
        folders.reverse();
    }
    let (_github, _store, library, _tmp) = holding(&["b/notes", "a/notes", "a/longer/notes"]).await;
    assert_eq!(found(&library, link(""), false).await.as_deref(), Ok("a/notes"));
    let (_github, _store, library, _tmp) = holding(&["skills/make-interfaces-feel-better"]).await;
    assert_eq!(found(&library, link(""), false).await.as_deref(), Ok("skills/make-interfaces-feel-better"));
    let (_github, _store, library, _tmp) = holding(&["", "skills/one", "skills/two"]).await;
    assert_eq!(found(&library, link(""), false).await.as_deref(), Ok(""), "a skill at the root is the link's own");
}

#[tokio::test]
async fn a_repository_link_to_several_skills_or_none_is_refused_before_any_download() {
    let (github, _store, library, _tmp) = holding(&["skills/one", "skills/two", ".claude/skills/one"]).await;
    let several = found(&library, link(""), false).await.unwrap_err();
    assert_eq!(several.0, 422);
    // Only a README and its like, no SKILL.md at all.
    let bare = GitHub::with(vec![("README.md".into(), Some(20), 20), ("command.md".into(), Some(20), 20)]).await;
    let (_other, store, _library, _tmp) = holding(&[]).await;
    let library = SkillLibrary::with_endpoints(&store, bare.origin.clone(), bare.origin.clone());
    let none = found(&library, link(""), false).await.unwrap_err();
    assert_eq!(none.0, 404);
    assert_ne!(several.1, none.1);
    assert!(github.downloaded().is_empty() && bare.downloaded().is_empty());
}

#[tokio::test]
async fn an_installed_skill_that_is_gone_is_not_updated_to_another_one() {
    let (github, _store, library, _tmp) = holding(&["", "skills/impeccable"]).await;
    let saved = json!({ "repository": "anthropics/skills", "path": ".agent/skills/impeccable", "ref": "main" });
    assert_eq!(found(&library, saved, false).await.unwrap_err().0, 404);
    let (moved, _store, library, _tmp) = holding(&["skills/impeccable"]).await;
    let saved = json!({ "repository": "anthropics/skills", "path": "" });
    assert_eq!(found(&library, saved, false).await.unwrap_err().0, 404);
    assert!(github.downloaded().is_empty() && moved.downloaded().is_empty());
}

#[tokio::test]
async fn a_collection_lists_no_dot_folder_copies_of_what_it_shows() {
    let (_github, store, library, _tmp) = holding(COPIES).await;
    let mut routes = Registry::new();
    register(&mut routes, store, library);
    let path = "kuvo/skill-library/anthropics/skills";
    let reply = routes
        .build(LineTiming::default())
        .dispatch(
            DispatchRequest {
                method: Method::GET,
                path: path.into(),
                headers: HeaderMap::new(),
                body: Default::default(),
                caller: Caller::Local(Transport::Http { origin: LocalOrigin::App, internal: false }),
            },
            tokio_util::sync::CancellationToken::new(),
        )
        .await;
    assert_eq!(reply.status, 200);
    let body: Value = serde_json::from_slice(&reply.checked_body("GET", path).await).unwrap();
    let paths: Vec<_> = body["skills"].as_array().unwrap().iter().map(|s| s["path"].as_str().unwrap()).collect();
    assert_eq!(
        paths,
        [
            "cursor-plugin/skills/impeccable",
            "plugin/skills/impeccable",
            "tests/oracle/workspaces/ctx-pin/.claude/skills/audit",
            "workspace/custom-skills/impeccable",
        ]
    );
}

#[test]
fn what_people_paste_is_read_as_a_link_and_a_name() {
    let repo = "https://github.com/acme/skills";
    for (pasted, link, skill) in [
        ("acme/skills", repo, None),
        (" github.com/acme/skills ", repo, None),
        ("github.com/acme/skills/tree/main/a", "https://github.com/acme/skills/tree/main/a", None),
        ("https://github.com/acme/skills", repo, None),
        ("npx skills add acme/skills", repo, None),
        ("npx skills add https://github.com/acme/skills --skill notes", repo, Some("notes")),
        ("npx -y skills@latest add github.com/acme/skills -g -s \"notes\" -y", repo, Some("notes")),
        ("npx skills add acme/skills -a claude-code codex --skill=notes", repo, Some("notes")),
        ("npx skills add --agent codex -s notes acme/skills", repo, Some("notes")),
    ] {
        let given = pasted_source(pasted).unwrap_or_else(|e| panic!("{pasted}: {}", e.message));
        assert_eq!((given["link"].as_str(), given["skill"].as_str()), (Some(link), skill), "{pasted}");
    }
    for pasted in [
        "npx",
        "npx skills add",
        "npx skills remove acme/skills",
        "npx other add acme/skills",
        "npx skills add acme/skills --skill",
        "npx skills add acme/skills --skill '*'",
        "npx skills add acme/skills --skill one two",
        "npx skills add acme/skills -s one -s two",
        "npx skills add acme/skills && echo done",
    ] {
        assert_eq!(pasted_source(pasted).map_err(|e| e.status), Err(400), "{pasted}");
    }
}

#[tokio::test]
async fn a_named_skill_is_found_by_its_own_name_then_by_its_folders() {
    let folders = ["skills/taste-copywriting", "skills/taste-skill", "skills/taste-skill/subskills/print", ".claude/skills/audit"];
    let (_github, _store, library, _tmp) = holding(&folders).await;
    for (name, path) in [
        ("design-taste-frontend", "skills/taste-skill"),
        ("taste-skill", "skills/taste-skill"),
        ("taste-copywriting", "skills/taste-copywriting"),
        ("audit", ".claude/skills/audit"),
    ] {
        let mut given = link("");
        given["skill"] = json!(name);
        assert_eq!(found(&library, given, false).await.as_deref(), Ok(path), "{name}");
    }
    let mut elsewhere = link("/tree/main/skills/taste-copywriting");
    elsewhere["skill"] = json!("print");
    assert_eq!(found(&library, elsewhere, false).await.unwrap_err().0, 404);
}

const TOKEN: &str = "gho_a-made-up-sign-in";

fn small() -> Vec<Blob> {
    repository(&[("SKILL.md", Some(2 * 1024), 2 * 1024)])
}

fn is_limit(answer: &Value) -> bool {
    answer["reason"] == "githubLimit"
}

#[tokio::test]
async fn a_reached_limit_says_when_github_takes_requests_again() {
    let now = kuvo_store::now_ms();
    let reset = now / 1000 + 1_440;
    // Its hourly limit gives the time; one for asking too fast, how long to wait.
    let hourly = GitHub::refusing(small(), move |_, _| Some(("403 Forbidden", format!("x-ratelimit-remaining: 0\r\nx-ratelimit-reset: {reset}\r\n"), "{}"))).await;
    let (status, answer, _) = preview(&hourly).await;
    assert_eq!((status, is_limit(&answer), &answer["until"]), (503, true, &json!(reset * 1000)), "{answer}");
    let fast = GitHub::refusing(small(), |_, _| Some(("429 Too Many Requests", "retry-after: 90\r\n".into(), ""))).await;
    let (_, answer, _) = preview(&fast).await;
    let until = answer["until"].as_i64().unwrap();
    assert!(is_limit(&answer) && until >= now + 90_000 && until <= kuvo_store::now_ms() + 90_000, "{answer}");
    // One it gives no time for, or one gone by (a wrong clock), still has a wait ahead.
    for headers in ["", "x-ratelimit-remaining: 0\r\nx-ratelimit-reset: 1000\r\n"] {
        let github = GitHub::refusing(small(), move |_, _| Some(("403 Forbidden", headers.into(), r#"{"message":"You have exceeded a secondary rate limit."}"#))).await;
        let (_, answer, _) = preview(&github).await;
        assert!(is_limit(&answer) && answer["until"].as_i64().unwrap() > now + 30_000, "{answer}");
    }
}

#[tokio::test]
async fn a_repository_github_keeps_from_kuvo_is_no_limit() {
    let github = GitHub::refusing(small(), |_, _| Some(("403 Forbidden", "x-ratelimit-remaining: 41\r\nx-ratelimit-reset: 4102444800\r\n".into(), r#"{"message":"Repository access blocked"}"#))).await;
    let (status, answer, _) = preview(&github).await;
    assert_eq!((status, answer.get("reason"), answer.get("until")), (422, None, None), "{answer}");
}

#[tokio::test]
async fn github_not_answering_is_told_apart_from_a_wrong_link() {
    let github = GitHub::with(small()).await;
    github.server.abort();
    while tokio::net::TcpStream::connect(github.origin.trim_start_matches("http://")).await.is_ok() {
        tokio::task::yield_now().await;
    }
    let (status, answer, _) = preview(&github).await;
    assert_eq!((status, &answer["reason"]), (502, &json!("githubUnreached")), "{answer}");
    // (Nor does it name the address asked.)
    assert!(!answer.to_string().contains("127.0.0.1"), "{answer}");
}

#[tokio::test]
async fn the_computers_github_sign_in_goes_along_to_github() {
    // Without it the limit is reached; with it there's room.
    let github = GitHub::refusing(small(), |_, sign_in| sign_in.is_none().then(|| ("403 Forbidden", "retry-after: 60\r\n".into(), ""))).await;
    let (status, answer, installed) = preview_signed_in(&github, Some(TOKEN)).await;
    assert_eq!((status, installed), (200, true), "{answer}");
    let sent = Some(format!("Bearer {TOKEN}"));
    // (Its branches are asked for as git does, without one: that has no limit to run into.)
    let asked = github.asked.lock().unwrap().clone();
    let signed: Vec<_> = github.signed.lock().unwrap().iter().zip(&asked).filter(|(_, path)| !path.ends_with("/git-upload-pack")).map(|(sign_in, _)| sign_in.clone()).collect();
    assert!(!signed.is_empty() && signed.iter().all(|sign_in| *sign_in == sent), "{asked:?}");
    assert!(!answer.to_string().contains(TOKEN));
}

#[tokio::test]
async fn a_sign_in_github_turns_down_is_left_out() {
    // One it no longer knows is sent once and never again.
    let expired = GitHub::refusing(small(), |_, sign_in| sign_in.map(|_| ("401 Unauthorized", String::new(), r#"{"message":"Bad credentials"}"#))).await;
    let (status, answer, installed) = preview_signed_in(&expired, Some(TOKEN)).await;
    assert_eq!((status, installed), (200, true), "{answer}");
    assert_eq!(expired.signed.lock().unwrap().iter().flatten().count(), 1);
    // One that isn't let at this repository, and a file it isn't shown, are asked for without it.
    let kept_out = GitHub::refusing(small(), |path, sign_in| {
        sign_in.map(|_| if path.starts_with("/repos/") { ("403 Forbidden", String::new(), "{}") } else { ("404 Not Found", String::new(), "") })
    }).await;
    let (status, answer, installed) = preview_signed_in(&kept_out, Some(TOKEN)).await;
    assert_eq!((status, installed), (200, true), "{answer}");
}

#[tokio::test]
async fn no_refusal_ever_says_the_sign_in() {
    let refusals: [Refused; 4] = [
        ("401 Unauthorized", String::new(), "{}"),
        ("403 Forbidden", String::new(), "{}"),
        ("429 Too Many Requests", "retry-after: 5\r\n".into(), ""),
        ("500 Internal Server Error", String::new(), ""),
    ];
    for refused in refusals {
        let github = GitHub::refusing(small(), move |_, _| Some(refused.clone())).await;
        let (status, answer, _) = preview_signed_in(&github, Some(TOKEN)).await;
        assert!(status >= 400 && !answer.to_string().contains(TOKEN), "{answer}");
    }
}

#[test]
fn the_computers_sign_in_is_only_for_github_itself() {
    use super::github::{API, RAW, SignIn};
    assert!(matches!(SignIn::for_endpoints(API, RAW), SignIn::Computer(_)));
    for (api, raw) in [("http://127.0.0.1:1", RAW), (API, "https://example.com"), ("http://api.github.com", RAW)] {
        assert!(matches!(SignIn::for_endpoints(api, raw), SignIn::Without));
    }
    // (A test's box is never signed in, whatever it asks.)
    let tmp = tempfile::tempdir().unwrap();
    let store = SkillStore::for_home(&tmp.path().join("box"), &tmp.path().join("home"));
    assert!(matches!(SkillLibrary::for_store(&store).sign_in, SignIn::Without));
}
