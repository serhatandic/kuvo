//! The files of a worktree that's put away, through the routes a client asks: looking at one reads
//! what was kept, needing them brings it back.

use super::{room_tests::{Here, git_in, work, write}, *};
use http::{HeaderMap, Method};
use kuvo_server::{Caller, DispatchRequest, Dispatcher, LineTiming, LocalOrigin, Transport};
use std::os::unix::fs::PermissionsExt;
use tokio_util::sync::CancellationToken;

fn routes(here: &Here) -> Dispatcher {
    let mut registry = Registry::new();
    let places = crate::files::Places {
        home: here.home.path().to_owned(),
        box_home: here.home.path().to_owned(),
        platform: kuvo_os::platform::Platform::Linux,
        worktrees: Some(here.owner.clone()),
    };
    crate::files::register_files(&mut registry, &places);
    super::super::routes::register(&mut registry, here.home.path().to_owned(), false, here.owner.engine.folders());
    registry.build(LineTiming::default())
}

async fn ask(routes: &Dispatcher, method: Method, path: &str, body: Value) -> kuvo_server::Reply {
    let request = DispatchRequest {
        method,
        path: path.to_owned(),
        headers: HeaderMap::new(),
        body: if body.is_null() { Default::default() } else { body.to_string().into() },
        caller: Caller::Local(Transport::Http { origin: LocalOrigin::Direct, internal: false }),
    };
    routes.dispatch(request, CancellationToken::new()).await
}

async fn get(routes: &Dispatcher, route: &str, file: &Path, more: &str) -> (StatusCode, Vec<u8>) {
    let uri: String = form_urlencoded::byte_serialize(url::Url::from_file_path(file).unwrap().as_str().as_bytes()).collect();
    let path = format!("{route}?uri={uri}{more}");
    let reply = ask(routes, Method::GET, &path, Value::Null).await;
    let status = reply.status;
    (status, reply.checked_body("GET", &path).await.to_vec())
}

/// An old session's pictures and files show as they were, whoever keeps them (Git, or Kuvo what
/// Git ignores), and its worktree stays put away.
#[tokio::test(flavor = "multi_thread")]
async fn looking_at_a_file_reads_what_was_kept_and_brings_nothing_back() {
    let here = Here::new().await;
    work(&here.root);
    write(&here.root.join("shots/page.png"), "picture\n");
    write(&here.root.join("tool"), "#!/bin/sh\n");
    std::fs::set_permissions(here.root.join("tool"), std::fs::Permissions::from_mode(0o755)).unwrap();
    here.away().await.unwrap();
    let routes = routes(&here);

    for (file, holds) in [("code.txt", "one\nstaged\nand not\n"), ("web/new page é.txt", "untracked\n"), ("shots/page.png", "picture\n"), (".env", "KEY=1\n"), ("notes/today.txt", "mine\n")] {
        let file = here.root.join(file);
        let (status, bytes) = get(&routes, "kuvo/file", &file, "").await;
        assert_eq!((status, String::from_utf8_lossy(&bytes).as_ref()), (StatusCode::OK, holds), "{}", file.display());
        let (_, info) = get(&routes, "kuvo/file/info", &file, "").await;
        let info: Value = serde_json::from_slice(&info).unwrap();
        assert_eq!((&info["exists"], &info["size"], &info["name"]), (&json!(true), &json!(holds.len()), &json!(file.file_name().unwrap().to_str().unwrap())));
        assert_eq!(get(&routes, "kuvo/file/info", &file, "&preview=1").await.0, StatusCode::OK);
    }
    assert_eq!(get(&routes, "kuvo/file/preview", &here.root.join("shots/page.png"), "").await.1, b"picture\n");
    // Opened on another computer, it says whether it could run something.
    let uri: String = form_urlencoded::byte_serialize(url::Url::from_file_path(here.root.join("tool")).unwrap().as_str().as_bytes()).collect();
    let reply = ask(&routes, Method::GET, &format!("kuvo/file?uri={uri}&withMode=1"), Value::Null).await;
    assert_eq!(reply.headers[http::header::CONTENT_TYPE], "application/vnd.kuvo.file; executable=1");
    // What wasn't there, or wasn't kept, isn't made up.
    for gone in ["web/page.txt", "node_modules/left/index.js", "never.txt", "web"] {
        assert_eq!(get(&routes, "kuvo/file", &here.root.join(gone), "").await.0, StatusCode::NOT_FOUND, "{gone}");
    }
    assert!(!here.root.exists() && here.records().restorable.len() == 1, "still put away");

    here.go_on(&here.root).await.unwrap();
    here.assert_settled();
}

/// A viewer's text, a file about to be opened by its path, and Changes each bring it back.
#[tokio::test(flavor = "multi_thread")]
async fn what_needs_the_files_brings_the_worktree_back() {
    let here = Here::new().await;
    work(&here.root);
    let routes = routes(&here);
    let file = here.root.join("code.txt");

    here.away().await.unwrap();
    let (status, text) = get(&routes, "kuvo/file/text", &file, "").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(serde_json::from_slice::<Value>(&text).unwrap()["content"], "one\nstaged\nand not\n");
    assert!(file.exists());

    here.away().await.unwrap();
    let (_, info) = get(&routes, "kuvo/file/info", &file, "&open=1").await;
    assert_eq!(serde_json::from_slice::<Value>(&info).unwrap()["exists"], true);
    assert!(file.exists());

    here.away().await.unwrap();
    let path = format!("kuvo/git/files?directory={}", here.root.display());
    let changes = ask(&routes, Method::GET, &path, Value::Null).await;
    assert_eq!(changes.status, StatusCode::OK);
    let changes: Value = serde_json::from_slice(&changes.checked_body("GET", &path).await).unwrap();
    assert!(changes.to_string().contains("code.txt"), "{changes}");

    here.away().await.unwrap();
    let stage = ask(&routes, Method::POST, "kuvo/git/stage", json!({"root":here.root,"path":"code.txt"})).await;
    assert_eq!(stage.status, StatusCode::OK);
    assert!(git_in(&here.root, &["status", "--porcelain"]).contains("M  code.txt"));
    here.assert_settled();
}

/// While its changes are on screen it's in use, whatever else is.
#[tokio::test(flavor = "multi_thread")]
async fn a_worktree_whose_changes_are_followed_stays() {
    use http_body_util::BodyExt;
    let here = Here::new().await;
    let routes = routes(&here);
    let path = format!("kuvo/git/files/events?directory={}", here.root.display());
    let followed = ask(&routes, Method::GET, &path, Value::Null).await;
    assert_eq!(followed.status, StatusCode::OK);
    let mut lines = followed.body;
    lines.frame().await.unwrap().unwrap();
    assert!(here.away().await.is_err());
    drop(lines);
    here.away().await.unwrap();
}

/// One that can't come back says why, instead of showing no changes.
#[tokio::test(flavor = "multi_thread")]
async fn changes_of_one_that_cant_come_back_say_why() {
    let here = Here::new().await;
    here.away().await.unwrap();
    write(&here.root.join("someone.txt"), "else's\n");
    let routes = routes(&here);
    let reply = ask(&routes, Method::GET, &format!("kuvo/git/files?directory={}", here.root.display()), Value::Null).await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
    assert_eq!(std::fs::read_to_string(here.root.join("someone.txt")).unwrap(), "else's\n");
}

/// Removing Kuvo, or a project's folder, names what goes with it: the changes of a worktree
/// that's put away are counted, and one that had none isn't named.
#[tokio::test(flavor = "multi_thread")]
async fn a_removal_counts_the_changes_kept_for_a_worktree_put_away() {
    let here = Here::new().await;
    here.away().await.unwrap();
    assert_eq!(look::unsaved(here.home.path(), |_| true).await.ok().unwrap(), []);

    let here = Here::new().await;
    write(&here.root.join("code.txt"), "changed\n");
    write(&here.root.join("new.txt"), "new\n");
    write(&here.root.join(".env"), "KEY=1\n");
    here.away().await.unwrap();
    let found = look::unsaved(here.home.path(), |_| true).await.ok().unwrap();
    assert_eq!(found.iter().map(|tree| (&tree.root, tree.files)).collect::<Vec<_>>(), [(&here.root, 3)]);
    assert_eq!(look::unsaved(here.home.path(), |_| false).await.ok().unwrap(), []);
}
