//! What usage was for, from the real session list of a scratch home with a real repository and a
//! worktree of it. A stand-in for the coding agents' store holds the conversations' headers; the
//! index, its folding and the pages other computers are sent are the real ones.
use super::*;
use kuvo_engine::{AgentSessionRead, AgentSessionRow, AgentSessionSource, Engine};
use std::process::Command;

const HOUR: i64 = 3_600_000;

#[derive(Default)]
struct Store(Mutex<BTreeMap<String, serde_json::Map<String, Value>>>);

impl AgentSessionSource for Store {
    fn inventory(&self) -> AgentSessionRead<'_> {
        Box::pin(async {
            let headers = self.0.lock().unwrap();
            Ok(headers.values().map(|header| AgentSessionRow { header: header.clone(), running: false }).collect())
        })
    }
}

struct Computer {
    _temp: tempfile::TempDir,
    home: PathBuf,
    store: Arc<Store>,
    service: Service,
    now: i64,
}

fn git(folder: &Path, args: &[&str]) -> String {
    let ran = Command::new("git")
        .args(["-c", "user.name=Test", "-c", "user.email=test@localhost", "-C"])
        .arg(folder)
        .args(args)
        .output()
        .unwrap();
    assert!(ran.status.success(), "{}", String::from_utf8_lossy(&ran.stderr));
    String::from_utf8(ran.stdout).unwrap().trim().to_owned()
}

impl Computer {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().canonicalize().unwrap();
        for folder in ["app", "loose", "chats", "box", "bots/bot_demo/workspace", "agents/sessions"] {
            std::fs::create_dir_all(home.join(folder)).unwrap();
        }
        git(&home.join("app"), &["init", "-q"]);
        git(&home.join("app"), &["commit", "-q", "--allow-empty", "-m", "First"]);
        git(&home.join("app"), &["worktree", "add", "-q", &home.join("tree").to_string_lossy()]);
        let store = Arc::new(Store::default());
        std::fs::write(
            home.join("box/projects.json"),
            json!({"projects":[{"directory":home.join("app"),"name":"App"}]}).to_string(),
        )
        .unwrap();
        let service = Service::new(home.clone(), "Studio".into(), "first".into(), "fixture");
        for flag in [&service.caught_up, &service.native_ready, &service.engine_ready] {
            flag.store(true, std::sync::atomic::Ordering::Release);
        }
        Self { _temp: temp, home, store, service, now: kuvo_store::now_ms() }
    }

    /// The session list, started on the conversations there are.
    fn sessions(&self) -> LocalSessions {
        let engine = Engine::new(self.home.clone(), Default::default()).unwrap();
        engine.with_agent_sessions(self.store.clone()).register(&mut Registry::new())
    }

    fn folder(&self, name: &str) -> String {
        self.home.join(name).to_string_lossy().into_owned()
    }

    fn session(&self, id: &str, folder: &str, more: Value) {
        let mut header = json!({"id":id,"title":id,"location":{"directory":self.folder(folder)},
            "time":{"created":self.now-HOUR,"activity":self.now}});
        for (key, value) in more.as_object().unwrap() {
            header[key] = value.clone();
        }
        self.store.0.lock().unwrap().insert(id.into(), header.as_object().unwrap().clone());
    }

    fn used(&self, key: &str, session: &str, at: i64) {
        let db = self.service.open().unwrap();
        let mut seq = get(&db, "sequence").unwrap().and_then(|n| n.as_u64()).unwrap_or(0);
        let body = json!({"key":hash(&json!(key)),"at":at,"session":session,"call":key,"computer":"first","provider":"claude",
            "model":"claude-opus-4-6","skills":[],
            "tokens":{"input":1,"output":1,"cacheRead":0,"cacheWrite5m":0,"cacheWrite1h":0}});
        save_event(&db, &mut seq, at, body, None, Some(2), Some(2), Some(1), Some(0), Some(0), Some(1)).unwrap();
        set(&db, "sequence", &json!(seq)).unwrap();
    }

    /// What `session` was for at `at`, as the module says to read it: kind, folder, project, repository.
    fn at(&self, session: &str, at: i64) -> Option<[String; 4]> {
        self.service
            .open()
            .unwrap()
            .query_row(
                "SELECT kind,folder,COALESCE(project,''),COALESCE(repository,'') FROM insight_project
                 WHERE session=? AND since<=? ORDER BY since DESC LIMIT 1",
                params![session, at],
                |r| Ok([r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?]),
            )
            .optional()
            .unwrap()
    }

    async fn until(&self, what: &str, holds: impl Fn() -> bool) {
        let waited = tokio::time::timeout(std::time::Duration::from_secs(30), async {
            while !holds() {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        });
        assert!(waited.await.is_ok(), "never: {what}");
    }

    fn rows(&self) -> Vec<(String, i64, i64)> {
        let db = self.service.open().unwrap();
        let mut query = db.prepare("SELECT session,since,noted FROM insight_project").unwrap();
        query.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap().map(|row| row.unwrap()).collect()
    }

    fn keep(&self, now: i64) {
        let mut pass = keep::Pass::default();
        while self.service.keep_step(now, &mut pass, keep::Bounds::default()).unwrap() != keep::Step::Done {}
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn each_call_keeps_the_project_it_was_for() {
    let computer = Computer::new();
    let (now, old) = (computer.now, computer.now - 60 * DAY);
    let kuvo = |notes: Value| json!({"metadata":{"kuvo":notes}});
    computer.session("ses_app", "app", json!({}));
    computer.session("ses_tree", "tree", json!({}));
    computer.session("ses_sub", "tree", json!({"parentID":"ses_tree"}));
    computer.session("ses_side", "app", kuvo(json!({"sideOf":"ses_app"})));
    computer.session("ses_chat", "chats", json!({}));
    computer.session("ses_loose", "loose", json!({}));
    computer.session("ses_bot", "bots/bot_demo/workspace", json!({}));
    computer.session("ses_own", "app", kuvo(json!({"reviewPart":true})));
    computer.used("old", "ses_tree", old);
    computer.used("new", "ses_tree", now);
    computer.used("gone", "ses_gone", now);
    let sessions = computer.sessions();
    let following = computer.service.follow_projects(sessions.clone());
    computer.until("every conversation kept", || computer.rows().len() == 8).await;

    let (app, tree) = (computer.folder("app"), computer.folder("tree"));
    let root = git(&computer.home.join("app"), &["rev-list", "--max-parents=0", "HEAD"]);
    let place = |kind: &str, folder: &str, project: &str, repository: &str| {
        Some([kind, folder, project, repository].map(str::to_owned))
    };
    // The project's own folder, for a worktree and what was started from it too, now and before.
    assert_eq!(computer.at("ses_app", now), place("project", &app, &app, &root));
    for session in ["ses_tree", "ses_sub"] {
        assert_eq!(computer.at(session, now), place("project", &tree, &app, &root));
        assert_eq!(computer.at(session, old), place("project", &tree, &app, &root));
    }
    assert_eq!(computer.at("ses_side", now), place("project", &app, &app, &root));
    // For no project, it says so.
    assert_eq!(computer.at("ses_chat", now), place("chat", &computer.folder("chats"), "", ""));
    assert_eq!(computer.at("ses_loose", now), place("none", &computer.folder("loose"), "", ""));
    assert_eq!(computer.at("ses_bot", now), place("bot", &computer.folder("bots/bot_demo/workspace"), "", ""));
    assert_eq!(computer.at("ses_own", now), place("other", &app, "", ""));
    assert_eq!(computer.at("ses_gone", now), None);

    // One that moves is for the other project from then on, its earlier calls still for the first.
    let before = now - HOUR;
    computer.session("ses_loose", "app", json!({}));
    // And one that's deleted keeps what it was for.
    computer.store.0.lock().unwrap().remove("ses_tree");
    sessions.request_read_refresh();
    computer.until("the move", || computer.at("ses_loose", kuvo_store::now_ms()) == place("project", &app, &app, &root)).await;
    assert_eq!(computer.at("ses_loose", before), place("none", &computer.folder("loose"), "", ""));
    assert_eq!(computer.at("ses_tree", old), place("project", &tree, &app, &root));

    // Folded, a call's quarter hour is still for its project; other computers never get a folder.
    computer.keep(now);
    let (session, at): (String, i64) = computer
        .service
        .open()
        .unwrap()
        .query_row("SELECT session,at FROM insight_rollup", [], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap();
    assert_eq!(computer.at(&session, at), place("project", &tree, &app, &root));
    let scope = crate::usage::insight_mail::Scope {
        setup: Some("setup".into()),
        own: Some("first".into()),
        peers: [("second".to_owned(), "Second".to_owned())].into(),
        ..Default::default()
    };
    computer.service.peer_roster(scope).unwrap();
    let page = computer.service.peer_page("second", Default::default(), false).unwrap().unwrap();
    let page = page.into_wire(false).unwrap().to_string();
    assert!(page.contains("ses_tree") && !page.contains(&*computer.home.to_string_lossy()), "{page}");
    following.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_fill_cut_short_goes_on_with_the_rest() {
    let computer = Computer::new();
    for n in 0..BATCH + 20 {
        computer.session(&format!("ses_{n}"), "app", json!({}));
    }
    let every = BATCH + 20;
    let sessions = computer.sessions();
    let following = computer.service.follow_projects(sessions.clone());
    // Stopped after its first batch: that one is there, whole.
    computer.until("the first batch", || !computer.rows().is_empty()).await;
    following.abort();
    let _ = following.await;
    let first = computer.rows();
    assert!(first.len() == BATCH || first.len() == every, "{}", first.len());
    let following = computer.service.follow_projects(sessions);
    computer.until("the rest", || computer.rows().len() == every).await;
    let after = computer.rows();
    assert!(first.iter().all(|row| after.contains(row)), "what was kept isn't written again");
    following.abort();
}

#[test]
fn a_change_counts_for_its_whole_quarter_hour_and_goes_with_the_usage() {
    let temp = tempfile::tempdir().unwrap();
    let service = Service::new(temp.path().into(), "Studio".into(), "first".into(), "fixture");
    let mut db = service.open().unwrap();
    let start = 1_000 * rollup::BUCKET;
    let on = |folder: &str| {
        let place = Place { kind: "project", folder: folder.into(), project: Some(folder.into()) };
        vec![("ses_one".to_owned(), place, None)]
    };
    let rows = |db: &Connection| {
        let mut query = db.prepare("SELECT since,folder FROM insight_project ORDER BY since").unwrap();
        let rows = query.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))).unwrap();
        rows.map(|row| row.unwrap()).collect::<Vec<_>>()
    };
    let row = |since: i64, folder: &str| (since, folder.to_owned());
    note(&mut db, &on("/a"), start + 5).unwrap();
    note(&mut db, &on("/a"), start + 6).unwrap();
    assert_eq!(rows(&db), [row(0, "/a")]);
    note(&mut db, &on("/b"), start + 60_000).unwrap();
    assert_eq!(rows(&db), [row(0, "/a"), row(start, "/b")]);
    note(&mut db, &on("/c"), start + 120_000).unwrap();
    assert_eq!(rows(&db), [row(0, "/a"), row(start, "/c")]);
    // Back where it was within the quarter hour, or by a clock that went back: nothing changed.
    note(&mut db, &on("/a"), start - 60_000).unwrap();
    assert_eq!(rows(&db), [row(0, "/a")]);
    let later = start + 2 * rollup::BUCKET;
    note(&mut db, &on("/b"), later).unwrap();
    assert_eq!(rows(&db), [row(0, "/a"), row(later, "/b")]);
    // It stays as long as there's usage, and a year after it was kept.
    let usage = "INSERT INTO insight_rollup(at,last,session,computer,provider,human,skills,n,unpriced,partial) VALUES(0,0,'ses_one','first','claude',0,'[]',1,0,0)";
    db.execute(usage, []).unwrap();
    assert!(!let_go(&db, later + 1, 10).unwrap());
    db.execute("DELETE FROM insight_rollup", []).unwrap();
    assert!(!let_go(&db, start, 10).unwrap());
    assert!(let_go(&db, later + 1, 10).unwrap());
    assert_eq!(rows(&db), []);
}
