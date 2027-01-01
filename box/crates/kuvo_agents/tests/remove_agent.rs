#![cfg(unix)]
//! Removing a coding agent from a computer (#993), through the real resident, its account index,
//! Accounts' rows and Kuvo's own folders, with fake agent programs in a scratch home: it's
//! taken out of Kuvo only. Kuvo's own copies of it go; what works without Kuvo
//! stays (#5626): its program on PATH, even one Kuvo's Install put there, and its own
//! sign-in, never signed out. Accounts you added wait, hidden, and its conversations stay to read;
//! it's added back from Add a Coding Agent.
//!
//! Every agent is removed alike; Codex, Claude Code and Grok Build stand for three cases (a program
//! Kuvo's Install put on PATH, one installed with Homebrew, and one with none on PATH).

#[path = "../../../test/program.rs"]
mod test_program;

use kuvo_agents::{
    account_check::{AccountStatus, CheckFailure},
    account_rows::AccountRows,
    accounts::{Account, AgentKind, Provider},
    catalog::Models,
    feed::Feed,
    hold::{Controller, Record, TurnNote},
    program_updates::Definition,
    removed::shown,
    resident::ResidentAgents,
    roster::{Agent, Factory},
    runtime::{AdapterCall, Adoption, Runtime},
    session_store::SessionStore,
};
use serde_json::json;
use std::os::unix::fs::PermissionsExt;
use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

/// How one agent stands, shared by each account of it.
#[derive(Default)]
struct Stands {
    signed_in: AtomicBool,
    sign_outs: AtomicUsize,
}

#[derive(Clone)]
struct Fake {
    name: &'static str,
    program: Option<PathBuf>,
    stands: Arc<Stands>,
}

impl Factory for Fake {
    fn create(&self, _: &Account, _: Option<PathBuf>) -> std::io::Result<Arc<dyn Agent>> {
        Ok(Arc::new(self.clone()))
    }
}

impl Adoption for Fake {
    fn accepts(&self, _: &Record, _: &BTreeMap<String, TurnNote>) -> bool {
        false
    }
    fn attach<'a>(&'a self, _: &'a Account, _: Record, _: BTreeMap<String, TurnNote>, _: Controller) -> AdapterCall<'a, ()> {
        Box::pin(async { unreachable!() })
    }
}

impl Agent for Fake {
    fn probe_account(&self) -> futures_util::future::BoxFuture<'_, Result<AccountStatus, CheckFailure>> {
        Box::pin(async {
            Ok(AccountStatus {
                installed: true,
                signed_in: self.stands.signed_in.load(Ordering::SeqCst),
                label: Some("sam@example.com".into()),
                identity: None,
                sign_in_ends_at: None,
                label_describes_method: false,
                message: None,
                ended: false,
                unchecked: false,
            })
        })
    }
    fn models(&self, _: bool) -> AdapterCall<'_, Models> {
        Box::pin(async { Ok(Models::default()) })
    }
    fn sign_out(&self) -> AdapterCall<'_, ()> {
        Box::pin(async {
            self.stands.signed_in.store(false, Ordering::SeqCst);
            self.stands.sign_outs.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
    }
    fn shutdown(&self) -> AdapterCall<'_, ()> {
        Box::pin(async { Ok(()) })
    }
    fn program(&self) -> Option<Definition> {
        let executable = self.program.clone().filter(|program| program.exists())?;
        Some(Definition { name: self.name.into(), executable, npm_package: None, native: None, early: None })
    }
}

fn script(path: &Path, body: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    test_program::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
}

fn provider(id: &str) -> Provider {
    Provider::parse(id).unwrap()
}

#[tokio::test]
async fn an_agent_removed_keeps_its_program_and_sign_in_loses_only_kuvos_copies_and_comes_back() {
    let temp = tempfile::tempdir().unwrap();
    let prefix = temp.path().canonicalize().unwrap();
    let home = kuvo_store::home::Home::new(prefix.join("box")).unwrap();
    // Codex's program, put on PATH by Kuvo's Install, and its own sign-in, which the terminal
    // shares; Claude Code's program, installed with Homebrew.
    let ours = prefix.join("local/bin/codex");
    let theirs = prefix.join("homebrew/bin/claude");
    script(&ours, "echo 1.0.0");
    script(&theirs, "echo 2.0.0");
    let sign_in = prefix.join(".codex/auth.json");
    std::fs::create_dir_all(sign_in.parent().unwrap()).unwrap();
    std::fs::write(&sign_in, "{}").unwrap();
    let stands: HashMap<AgentKind, Arc<Stands>> = [AgentKind::Codex, AgentKind::Claude, AgentKind::Cursor]
        .into_iter()
        .map(|kind| (kind, Arc::new(Stands { signed_in: AtomicBool::new(kind != AgentKind::Cursor), ..Stands::default() })))
        .collect();
    let fake = |kind: AgentKind, name: &'static str, program: Option<&Path>| -> Arc<dyn Factory> {
        Arc::new(Fake { name, program: program.map(Path::to_owned), stands: stands[&kind].clone() })
    };
    let (agents, _) = ResidentAgents::start(
        Runtime::for_home(&home),
        HashMap::from([
            (AgentKind::Codex, fake(AgentKind::Codex, "Codex", Some(&ours))),
            (AgentKind::Claude, fake(AgentKind::Claude, "Claude Code", Some(&theirs))),
            (AgentKind::Cursor, fake(AgentKind::Cursor, "Grok Build", None)),
        ]),
    )
    .await
    .unwrap();
    let agents = agents.with_feed(Feed::default());
    // Kuvo's own copies of Codex: its staged program and an SDK of its.
    let staged = home.root().join("run/agents/programs/codex");
    std::fs::create_dir_all(staged.join("v_1")).unwrap();
    std::fs::write(staged.join("v_1/codex"), "").unwrap();
    std::fs::write(staged.join("current"), "v_1").unwrap();
    let sdk = home.root().join("agents/runtime/codex-1.0");
    std::fs::create_dir_all(&sdk).unwrap();
    // Another Codex account, beside its own, and a conversation on Codex.
    let added = agents.add(AgentKind::Codex, Some("Work".into())).await.unwrap().provider();
    assert!(agents.roster().find(&added).is_some());
    let store = SessionStore::new(home.root().join("agents/sessions"));
    store
        .create(json!({ "id": "ses_codex", "location": { "directory": prefix }, "model": { "providerID": "codex-cli", "id": "gpt-5" }, "time": { "created": 1, "updated": 1 } }).as_object().unwrap().clone())
        .await
        .unwrap();
    store.write_messages("ses_codex", vec![json!({ "type": "user", "id": "msg_1", "text": "Tidy the branches", "time": { "created": 1 } })]).await.unwrap();

    let rows = AccountRows::new(home.root().to_owned(), agents.clone());
    let listed = |rows: Vec<serde_json::Value>| rows.iter().map(|row| row["id"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
    // Before: Codex's own row names where its program is, by its path.
    let codex = rows.one(&provider("codex-cli")).await.unwrap();
    assert_eq!(codex["metadata"]["program"], json!({ "path": shown(&ours) }));
    assert_eq!(codex["metadata"]["removable"], true);
    assert!(listed(rows.list(false).await).contains(&added.to_string()));

    agents.remove(provider("codex-cli"), false).await.unwrap();
    // Never signed out, its program and its own sign-in where they were (#5626).
    assert_eq!(stands[&AgentKind::Codex].sign_outs.load(Ordering::SeqCst), 0);
    assert!(ours.exists() && sign_in.exists());
    assert!(!home.root().join("agents/installs.json").exists(), "nothing notes what Install put where");
    // Kuvo's copies gone; it's removed here, its own row the one to add back.
    assert!(!staged.join("v_1").exists() && !sdk.exists());
    assert!(agents.removed().has(AgentKind::Codex));
    let codex = rows.one(&provider("codex-cli")).await.unwrap();
    assert_eq!(codex["metadata"]["removed"], true);
    assert_eq!(codex["metadata"]["program"], json!({ "path": shown(&ours) }), "still installed, said where");
    // The account you added waits, hidden with it.
    assert!(agents.roster().find(&added).is_some());
    let now = listed(rows.list(false).await);
    assert!(now.contains(&"codex-cli".to_owned()) && !now.contains(&added.to_string()), "{now:?}");
    // Its conversation stays, to read.
    assert!(store.read("ses_codex").await.unwrap().is_some());
    let kept = store.retention_transcript("ses_codex").await.unwrap().unwrap();
    assert!(kept.iter().any(|row| row["text"] == "Tidy the branches"), "{kept:?}");

    // Installed with Homebrew: the same, its program stays and it isn't signed out.
    agents.remove(provider("claude-code"), false).await.unwrap();
    assert_eq!(stands[&AgentKind::Claude].sign_outs.load(Ordering::SeqCst), 0);
    assert!(theirs.exists());
    assert!(agents.removed().has(AgentKind::Claude));
    assert_eq!(rows.one(&provider("claude-code")).await.unwrap()["metadata"]["program"], json!({ "path": shown(&theirs) }));

    // None on PATH: removed alike. Added back from Add a Coding Agent (its program comes with
    // Kuvo: nothing to install), on Accounts again.
    agents.remove(provider("cursor"), false).await.unwrap();
    assert!(agents.removed().has(AgentKind::Cursor));
    let back = rows.install(&provider("cursor")).await.unwrap_or_else(|refused| panic!("{}", refused.message));
    assert!(back.installed);
    assert!(!agents.removed().has(AgentKind::Cursor));
    assert!(rows.one(&provider("cursor")).await.unwrap()["metadata"].get("removed").is_none());
    // The others stay removed; Codex added back brings the account you added with it.
    assert!(agents.removed().has(AgentKind::Codex) && agents.removed().has(AgentKind::Claude));
    agents.add_back(AgentKind::Codex).unwrap();
    assert!(listed(rows.list(false).await).contains(&added.to_string()));
    assert!(ours.exists() && sign_in.exists());
}
