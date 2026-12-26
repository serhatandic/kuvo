//! The box's blocking pool, capped (`kuvo_os::threads::runtime`), under load: it is full of short
//! work all along; more agent installs than it has threads are stalled on their downloads; more
//! conversations than it has threads are being deleted while another delete holds the store's
//! lock; and the vault waits twice on the Keychain. Nothing deadlocks: a message sent meanwhile is
//! taken at once, a backup route that waits on the setup from blocking code (as adding a computer
//! over SSH does) answers, both vault waits finish, and every delete and install ends.
//!
//! Real: the box's runtime, agent installs (`RuntimePackages`, which have a test of their own for
//! their time limit), the session
//! store and its delete lock, the setup and its backup routes, the vault's own thread, the
//! engine's send route. Stand-ins: the installer (a shell that marks itself started, then waits for
//! its download until the test ends it), the Keychain wait (a wait the test ends) and the conversation's agent
//! line.
//!
//! Thread counts are printed for a report; run it alone for numbers that are this test's only.
//! (Under critical memory pressure installs wait for memory before they start, and this test
//! says that the installs never stalled.)

use std::{
    ffi::OsString,
    io::Write as _,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use http::{HeaderMap, Method, StatusCode};
use kuvo_agents::runtime_packages::{Installer, Package, RuntimePackages};
use kuvo_engine::{
    AgentCall, AgentEdit, AgentLineEdit, AgentLinePrompt, AgentSessionRead, AgentSessionSource,
    AgentTakeBack, Engine,
};
use kuvo_os::threads::BLOCKING_THREADS;
use kuvo_server::{Caller, DispatchRequest, Dispatcher, LineTiming, LocalOrigin, Registry, Transport};
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use super::routes::Resident;

pub(super) const SESSION: &str = "ses_pool";
/// Long waits of each kind running at once: more than the pool has threads.
const LONG_WAITS: usize = BLOCKING_THREADS + 16;
/// What "at once" means for an answer here, with every thread busy on a loaded test machine.
const PROMPT: Duration = Duration::from_secs(5);
/// Watch for a stall between one of many and the next. The deletes take turns on one lock and each
/// needs several trips through the full pool, and the installs start at the lowest priority, so
/// neither batch has a time budget.
const STALL: Duration = Duration::from_secs(30);

/// A conversation's line that takes every message.
#[derive(Default)]
pub(super) struct Line(Mutex<Vec<Value>>);

impl AgentSessionSource for Line {
    fn inventory(&self) -> AgentSessionRead<'_> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn session<'a>(&'a self, id: &'a str) -> AgentCall<'a, Option<Map<String, Value>>> {
        Box::pin(async move {
            Ok((id == SESSION).then(|| {
                json!({ "id": id, "model": { "providerID": "stand", "id": "one" } })
                    .as_object()
                    .cloned()
                    .unwrap()
            }))
        })
    }

    fn line<'a>(&'a self, id: &'a str) -> AgentCall<'a, Option<Vec<Value>>> {
        Box::pin(async move { Ok((id == SESSION).then(|| self.0.lock().unwrap().clone())) })
    }

    fn put_in_line<'a>(&'a self, _: &'a str, prompt: AgentLinePrompt) -> AgentCall<'a, ()> {
        Box::pin(async move {
            self.0.lock().unwrap().push(json!({ "id": prompt.id, "type": "user",
                "delivery": "queue", "payload": { "text": prompt.text, "files": prompt.files } }));
            Ok(())
        })
    }

    fn take_back<'a>(&'a self, _: &'a str, _: &'a str) -> AgentCall<'a, AgentTakeBack> {
        Box::pin(async { Ok(AgentTakeBack::Missing) })
    }

    fn edit_waiting<'a>(&'a self, _: &'a str, _: &'a str, _: AgentLineEdit) -> AgentCall<'a, AgentEdit> {
        Box::pin(async { Ok(AgentEdit::Missing) })
    }
}

pub(super) async fn post(dispatcher: &Dispatcher, path: &str, body: Value) -> (StatusCode, Value) {
    let answer = dispatcher
        .dispatch(
            DispatchRequest {
                method: Method::POST,
                path: path.into(),
                headers: HeaderMap::new(),
                body: body.to_string().into(),
                caller: Caller::Local(Transport::Http { origin: LocalOrigin::App, internal: false }),
            },
            CancellationToken::new(),
        )
        .await;
    let status = answer.status;
    let bytes = answer.checked_body("POST", path).await;
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

/// Short blocking work, twice the pool at a time, kept coming until `stop`. `running` counts the
/// jobs on a pool thread now, `most` the most at once.
struct Flood {
    stop: Arc<AtomicBool>,
    most: Arc<AtomicUsize>,
    task: tokio::task::JoinHandle<usize>,
}

fn keep_the_pool_full() -> Flood {
    let (stop, running, most) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let task = tokio::spawn({
        let (stop, most) = (stop.clone(), most.clone());
        async move {
            let mut done = 0;
            while !stop.load(Ordering::Acquire) {
                let burst = (0..BLOCKING_THREADS * 2)
                    .map(|_| {
                        let (running, most) = (running.clone(), most.clone());
                        tokio::task::spawn_blocking(move || {
                            most.fetch_max(running.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                            std::thread::sleep(Duration::from_millis(200));
                            running.fetch_sub(1, Ordering::SeqCst);
                        })
                    })
                    .collect::<Vec<_>>();
                for job in burst {
                    job.await.unwrap();
                    done += 1;
                }
            }
            done
        }
    });
    Flood { stop, most, task }
}

async fn until(what: &str, condition: impl Fn() -> bool) {
    let deadline = Instant::now() + PROMPT;
    while !condition() {
        assert!(Instant::now() < deadline, "never happened: {what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn threads() -> usize {
    kuvo_os::threads::count().expect("this system reports its thread count")
}

fn conversations(root: &Path) -> Vec<String> {
    (0..LONG_WAITS)
        .map(|n| {
            let id = format!("ses_waiting{n}");
            std::fs::create_dir_all(root.join(&id)).unwrap();
            std::fs::write(root.join(&id).join("session.json"),
                json!({ "id": id, "location": { "directory": "root" } }).to_string()).unwrap();
            id
        })
        .collect()
}

/// Installs whose download never comes: the stand-in marks itself started (beside its staging
/// folder), then waits for a line from a pipe, and fails once it has one. (A line for each, not the
/// pipe closed: a Mac doesn't wake every reader for that.)
fn stalled_installs(root: &Path) -> (RuntimePackages, std::fs::File) {
    let pipe = root.join("download");
    assert!(std::process::Command::new("mkfifo").arg(&pipe).status().unwrap().success());
    // (Read and write: opening it waits for no one.)
    let open = std::fs::File::options().read(true).write(true).open(&pipe).unwrap();
    let env = std::env::vars_os()
        .filter(|(name, _)| name == "PATH")
        .collect();
    let installs = RuntimePackages::new(
        root.join("runtime"),
        root.join("bun"),
        Installer {
            lock: b"{}",
            program: "/bin/sh".into(),
            leading: ["-c", "exec 3<../../download; touch \"$PWD.started\"; read -r _ <&3; exit 1", "stand-in-bun"]
                .map(OsString::from)
                .to_vec(),
            env,
        },
    );
    (installs, open)
}

/// Every one of them started, however long a busy machine takes to start so many: only one that
/// comes no nearer fails.
async fn all_started(root: &Path) {
    let (mut before, mut since) = (0, Instant::now());
    while before < LONG_WAITS {
        let now = started(root);
        if now > before {
            (before, since) = (now, Instant::now());
        }
        assert!(since.elapsed() < STALL, "only {before} of {LONG_WAITS} installs started");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn started(root: &Path) -> usize {
    std::fs::read_dir(root.join("runtime")).map_or(0, |entries| {
        entries
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".started"))
            .count()
    })
}

#[test]
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn a_full_blocking_pool_with_long_waits_never_deadlocks_and_a_send_is_taken_at_once() {
    let runtime = kuvo_os::threads::runtime().unwrap();
    runtime.block_on(async {
        let scratch = tempfile::tempdir().unwrap();
        let home = scratch.path().join("home");
        let sessions = home.join("agents/sessions");
        std::fs::create_dir_all(&sessions).unwrap();

        // The real pieces, in a home of their own.
        let mut routes = Registry::new();
        let engine = Engine::new(home.clone(), Default::default())
            .unwrap()
            .with_agent_sessions(Arc::new(Line::default()));
        engine.register(&mut routes);
        let routes = routes.build(LineTiming::default());
        let vault = Resident::new_fixture(&home.join("vault-home"), scratch.path().into(), scratch.path(), None);
        let store = kuvo_agents::session_store::SessionStore::new(sessions.clone());
        let ids = conversations(&sessions);
        let (installs, mut download) = stalled_installs(scratch.path());
        let idle = threads();
        let peak = Arc::new(AtomicUsize::new(idle));
        let sampler = tokio::spawn({
            let peak = peak.clone();
            async move {
                loop {
                    peak.fetch_max(threads(), Ordering::Relaxed);
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            }
        });

        // Long waits: every install stalls, and every delete waits for the store's lock, which
        // another delete holds.
        let installing = (0..LONG_WAITS)
            .map(|n| {
                let installs = installs.clone();
                tokio::spawn(async move {
                    let package = Package { name: "@stand-in/sdk".into(), version: "1.0.0".into() };
                    installs.ensure(&format!("agent{n}"), &[package], true).await
                })
            })
            .collect::<Vec<_>>();
        let held = kuvo_store::locks::OwnedLock::acquire(&sessions.join(".native-delete.lock"), Duration::ZERO).unwrap();
        let mut deletes = tokio::task::JoinSet::new();
        for id in ids {
            let store = store.clone();
            deletes.spawn(async move { (store.delete(&id).await, id) });
        }
        // The Keychain keeps the vault waiting, twice.
        let (open, keychain) = std::sync::mpsc::channel::<()>();
        let keychain = Arc::new(Mutex::new(keychain));
        let vault_waits = (0..2)
            .map(|_| {
                let (vault, keychain) = (vault.clone(), keychain.clone());
                tokio::spawn(async move {
                    vault.block(move |_| Ok(keychain.lock().unwrap().recv().is_ok())).await
                })
            })
            .collect::<Vec<_>>();
        all_started(scratch.path()).await;
        // Short work keeps every pool thread busy from here on.
        let flood = keep_the_pool_full();
        until("the pool full of short work", || flood.most.load(Ordering::SeqCst) == BLOCKING_THREADS).await;
        let busy = threads();

        // Meanwhile a message is sent: it is taken at once.
        let sent = Instant::now();
        let (status, said) = tokio::time::timeout(
            PROMPT,
            post(&routes, &format!("kuvo/sessions/{SESSION}/delivery?computer=here"),
                json!({ "id": "msg_pool", "text": "Keep going", "message": { "delivery": "queue" } })),
        )
        .await
        .expect("a send answers while the pool is full");
        assert_eq!(status, StatusCode::ACCEPTED, "{said}");
        let send_took = sent.elapsed();

        // The Keychain answers: both vault waits finish, then the vault answers again.
        open.send(()).unwrap();
        open.send(()).unwrap();
        for wait in vault_waits {
            assert!(tokio::time::timeout(PROMPT, wait).await.expect("a vault wait finishes").unwrap().unwrap());
        }
        assert!(tokio::time::timeout(PROMPT, vault.item_refusal("v_0000000000")).await.expect("the vault answers").is_some());

        // The deletes' lock frees: every one of them finishes, and every conversation is gone.
        drop(held);
        for remaining in (1..=LONG_WAITS).rev() {
            let (deleted, id) = tokio::time::timeout(STALL, deletes.join_next())
                .await
                .unwrap_or_else(|_| panic!("deletes stalled with {remaining} left"))
                .expect("one result per conversation")
                .unwrap();
            assert!(deleted.unwrap(), "{id} was not deleted");
        }
        assert!(store.headers().await.unwrap().is_empty(), "every conversation is gone");
        // None of the installs ended meanwhile, and each does once its download fails.
        assert!(installing.iter().all(|install| !install.is_finished()));
        download.write_all(&[b'\n'; LONG_WAITS]).unwrap();
        for install in installing {
            let failed = tokio::time::timeout(STALL, install).await.expect("an install ends").unwrap().unwrap_err();
            assert!(failed.to_string().starts_with("Couldn't download what the agent needs"), "{failed}");
        }

        flood.stop.store(true, Ordering::Release);
        let short = flood.task.await.unwrap();
        sampler.abort();
        let peak = peak.load(Ordering::Relaxed);
        // The pool itself never ran more than its cap at once.
        assert_eq!(flood.most.load(Ordering::SeqCst), BLOCKING_THREADS);
        eprintln!(
            "threads: {idle} idle, {busy} busy ({LONG_WAITS} stalled installs, {LONG_WAITS} deletes waiting, \
             the pool full), {peak} at most; send answered in {send_took:?}; {short} short jobs ran"
        );
    });
}
