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

struct GitHub {
    origin: String,
    asked: Arc<Mutex<Vec<String>>>,
    server: tokio::task::JoinHandle<()>,
}

impl GitHub {
    async fn with(blobs: Vec<Blob>) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let asked = Arc::new(Mutex::new(Vec::new()));
        let seen = asked.clone();
        let server = tokio::spawn(async move {
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    if socket.read_buf(&mut request).await.unwrap() == 0 {
                        break;
                    }
                }
                let request = String::from_utf8(request).unwrap();
                let Some(path) = request.split(' ').nth(1) else {
                    continue;
                };
                seen.lock().unwrap().push(path.to_owned());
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
    if path == format!("/repos/anthropics/skills/git/trees/{COMMIT}?recursive=1") {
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
        let name = file.rsplit('/').nth(1)?;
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
    let tmp = tempfile::tempdir().unwrap();
    let (home, account) = (tmp.path().join("box"), tmp.path().join("home"));
    std::fs::create_dir_all(home.join("box")).unwrap();
    std::fs::create_dir_all(&account).unwrap();
    std::fs::write(home.join("box/opencode.json"), "{}").unwrap();
    let config = ConfigPaths::for_home(&home, false);
    let skills = Arc::new(SkillStore::for_home(&home, &account));
    let library = SkillLibrary {
        api: github.origin.clone(),
        raw: github.origin.clone(),
        ..SkillLibrary::for_store(&skills)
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
        ("shared/models.md", Some(3 * 1024 * 1024), 3 * 1024 * 1024),
    ]))
    .await;
    let (status, body, installed) = preview(&github).await;
    assert_eq!(status, 422);
    assert_eq!(
        body["message"],
        "“claude-api” is too large to add. Choose a skill of 3 MiB or less."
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
                3 * 1024 * 1024 - 40 * 1024 + 1,
            ),
            ("shared/models.md", listed, 1024),
        ]))
        .await;
        let (status, body, installed) = preview(&github).await;
        assert_eq!(status, 422);
        assert_eq!(
            body["message"],
            "“claude-api” is too large to add. Choose a skill of 3 MiB or less."
        );
        assert_eq!(
            github.downloaded().len(),
            2,
            "nothing is asked for past the limit"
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
    blobs.extend((0..160).map(|i| (format!("skills/claude-api/shared/file-{i}"), None, 0)));
    let github = GitHub::with(blobs).await;
    let (code, body, installed) = preview(&github).await;
    assert_eq!(code, 422);
    assert!(body["message"].as_str().unwrap().contains("160 files"));
    assert!(github.downloaded().is_empty());
    assert!(!installed);
}
