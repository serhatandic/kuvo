// The real store and its deletion, with stand-in files under a managed account's home in a
// disposable folder. Never the default accounts: their homes are the user's own.
use super::*;
use std::{
    fs,
    path::{Path, PathBuf},
};

const ID: &str = "ses_kuvo";
const OTHER: &str = "ses_other";
const FIRST: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const SECOND: &str = "22222222-2222-4222-8222-222222222222";
const THIRD: &str = "33333333-3333-4333-8333-333333333333";
const WORK: &str = "codex-cli@work";
const HOME: &str = "codex-cli@home";

fn put(path: &Path, data: impl AsRef<[u8]>) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, data).unwrap();
}

fn box_home() -> (tempfile::TempDir, SessionStore) {
    let home = tempfile::tempdir().unwrap();
    accounts(home.path(), &["work", "home"]);
    let store = SessionStore::new(home.path().join("agents/sessions"));
    (home, store)
}

fn accounts(home: &Path, ids: &[&str]) {
    let listed: Vec<_> = ids
        .iter()
        .map(|id| json!({"kind":"codex","id":id,"folder":format!("codex/accounts/{id}")}))
        .collect();
    put(&home.join("agents/accounts.json"), json!(listed).to_string());
}

/// Codex's own file of its thread `native`, in that account's home.
fn rollout(home: &Path, account: &str, native: &str) -> PathBuf {
    let file = home.join(format!(
        "agents/codex/accounts/{account}/sessions/2026/12/02/rollout-2026-12-02T13-00-00-{native}.jsonl"
    ));
    put(&file, "native");
    file
}

async fn create(store: &SessionStore, id: &str) {
    let header = json!({"id":id,"location":{"directory":"/work"},
        "model":{"providerID":WORK,"id":"test"},"time":{"created":1,"updated":1}});
    store.create(header.as_object().unwrap().clone()).await.unwrap();
    store
        .write_messages(id, vec![json!({"type":"user","id":format!("msg_{id}"),"text":"A request"})])
        .await
        .unwrap();
}

fn codex(native: &str) -> Map<String, Value> {
    json!({"codexThread":native}).as_object().unwrap().clone()
}

async fn fresh(store: &SessionStore, id: &str, provider: &str, native: &str) {
    assert!(store.save_fresh_state(id, provider, codex(native)).await.unwrap());
}

fn record(home: &Path, id: &str) -> PathBuf {
    home.join("agents/sessions").join(id).join("agent.json")
}

fn saved(home: &Path, id: &str) -> Value {
    serde_json::from_slice(&fs::read(record(home, id)).unwrap()).unwrap()
}

#[tokio::test]
async fn deleting_a_conversation_takes_the_threads_it_had_before_starting_fresh() {
    let (home, store) = box_home();
    create(&store, ID).await;
    let ours = [FIRST, SECOND, THIRD].map(|native| {
        (native, rollout(home.path(), "work", native))
    });
    let terminal = rollout(home.path(), "work", "44444444-4444-4444-8444-444444444444");
    for (native, _) in &ours {
        fresh(&store, ID, WORK, native).await;
    }
    // Saving the same thread again isn't a fresh start.
    assert!(store.save_state(ID, WORK, codex(THIRD)).await.unwrap());
    assert_eq!(
        saved(home.path(), ID)[KEY],
        json!([{"provider":WORK,"id":FIRST},{"provider":WORK,"id":SECOND}])
    );
    // Starting fresh itself removes nothing, and the conversation's own messages stay.
    assert!(ours.iter().all(|(_, file)| file.exists()));
    let page = store
        .message_page(ID, None, 10, crate::session_store::MessageOrder::OldestFirst)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(page.messages[0]["text"], "A request");
    assert!(store.delete(ID).await.unwrap());
    for (_, file) in &ours {
        assert!(!file.exists(), "left {}", file.display());
    }
    assert!(terminal.exists(), "a thread no conversation here had stays");
}

#[tokio::test]
async fn a_deleted_conversations_saved_outputs_go_with_it() {
    let (home, store) = box_home();
    let outputs = crate::saved_outputs::root(home.path());
    let [own, other] = [ID, OTHER].map(|id| crate::saved_outputs::save(&outputs, Some(id), "output", b"printed", true).unwrap());
    create(&store, ID).await;
    assert!(store.delete(ID).await.unwrap());
    assert!(!own.exists() && other.exists());
}

#[tokio::test]
async fn a_thread_another_conversation_names_stays_until_the_last_of_them_goes() {
    for other_has_it_now in [true, false] {
        let (home, store) = box_home();
        create(&store, ID).await;
        create(&store, OTHER).await;
        let shared = rollout(home.path(), "work", FIRST);
        fresh(&store, ID, WORK, FIRST).await;
        fresh(&store, ID, WORK, SECOND).await;
        fresh(&store, OTHER, WORK, &FIRST.to_ascii_uppercase()).await;
        if !other_has_it_now {
            fresh(&store, OTHER, WORK, THIRD).await;
        }
        assert!(store.native_id_is_shared(OTHER, AgentKind::Codex, FIRST).await.unwrap());
        assert!(store.delete(ID).await.unwrap());
        assert!(shared.exists(), "the other conversation names it");
        // (Saved as the first one had it: file names keep the maker's own case.)
        fresh(&store, OTHER, WORK, FIRST).await;
        assert!(store.delete(OTHER).await.unwrap());
        assert!(!shared.exists());
    }
}

#[tokio::test]
async fn a_thread_taken_up_again_is_the_current_one_not_an_earlier_one() {
    let (home, store) = box_home();
    create(&store, ID).await;
    for native in [FIRST, SECOND, FIRST] {
        fresh(&store, ID, WORK, native).await;
    }
    assert_eq!(
        saved(home.path(), ID)[KEY],
        json!([{"provider":WORK,"id":SECOND}])
    );
    let files = [FIRST, SECOND].map(|native| rollout(home.path(), "work", native));
    assert!(store.delete(ID).await.unwrap());
    assert!(files.iter().all(|file| !file.exists()));
}

#[tokio::test]
async fn an_earlier_thread_is_looked_for_only_in_the_account_that_held_it() {
    let (home, store) = box_home();
    create(&store, ID).await;
    let held = rollout(home.path(), "work", FIRST);
    let same_id_elsewhere = rollout(home.path(), "home", FIRST);
    fresh(&store, ID, WORK, FIRST).await;
    fresh(&store, ID, WORK, SECOND).await;
    fresh(&store, ID, HOME, THIRD).await;
    assert!(store.delete(ID).await.unwrap());
    assert!(!held.exists());
    assert!(same_id_elsewhere.exists());

    // An account that's no longer here says nothing about whose files are left.
    create(&store, OTHER).await;
    let removed = rollout(home.path(), "work", FIRST);
    fresh(&store, OTHER, WORK, FIRST).await;
    fresh(&store, OTHER, WORK, SECOND).await;
    accounts(home.path(), &["home"]);
    assert!(store.delete(OTHER).await.unwrap());
    assert!(removed.exists());
    assert!(same_id_elsewhere.exists());
}

#[tokio::test]
async fn an_undo_that_drops_the_slot_keeps_its_thread_and_a_rollback_takes_it_up_again() {
    let (home, store) = box_home();
    create(&store, ID).await;
    fresh(&store, ID, WORK, FIRST).await;
    let folder = home.path().join("agents/sessions").join(ID);
    let before = saved(home.path(), ID);
    let header = super::super::read_header(&folder, ID).unwrap().unwrap();
    let mut agent = before.as_object().unwrap().clone();
    let cut = super::super::CutRows {
        removed: vec![json!({"id":"msg_ses_kuvo","type":"user"})],
        kept_last: None,
        legacy_provider: None,
    };
    super::super::cut_threads(&folder, &header, &mut agent, &cut, None, &Default::default()).unwrap();
    assert_eq!(agent["threads"], json!({}));
    assert_eq!(agent[KEY], json!([{"provider":WORK,"id":FIRST}]));
    fs::write(record(home.path(), ID), serde_json::to_vec(&agent).unwrap()).unwrap();

    // An edit that didn't settle puts the record back as it was.
    let journal = json!({"directory":"/work","paths":[],"agent":before,"rows":[]});
    put(&folder.join("edit-resend-v1.json"), journal.to_string());
    store.recover_edit(&store.rewinding(ID).await).await.unwrap();
    assert_eq!(saved(home.path(), ID), before);

    // The cut stands this time, and a new thread follows it.
    fs::write(record(home.path(), ID), serde_json::to_vec(&agent).unwrap()).unwrap();
    fresh(&store, ID, WORK, SECOND).await;
    let files = [FIRST, SECOND].map(|native| rollout(home.path(), "work", native));
    assert!(store.delete(ID).await.unwrap());
    assert!(files.iter().all(|file| !file.exists()));
}

#[tokio::test]
async fn a_moved_conversation_leaves_its_earlier_threads_alone() {
    let (home, store) = box_home();
    create(&store, ID).await;
    let files = [FIRST, SECOND].map(|native| rollout(home.path(), "work", native));
    fresh(&store, ID, WORK, FIRST).await;
    fresh(&store, ID, WORK, SECOND).await;
    assert!(store.retire_moved(ID).await.unwrap());
    assert!(files.iter().all(|file| file.exists()));
}

#[tokio::test]
async fn an_unreadable_list_of_earlier_threads_removes_none_of_them() {
    let (home, store) = box_home();
    let files = [FIRST, SECOND].map(|native| rollout(home.path(), "work", native));
    for (id, native) in [(ID, FIRST), (OTHER, SECOND)] {
        create(&store, id).await;
        fresh(&store, id, WORK, native).await;
    }
    let mut unreadable = saved(home.path(), OTHER);
    unreadable[KEY] = json!([{"provider":WORK}]);
    put(&record(home.path(), OTHER), unreadable.to_string());
    // It may name any thread here, so nobody's goes while it's there.
    assert!(store.delete(ID).await.unwrap());
    assert!(files[0].exists());
    // Its own conversation still goes, with the thread its slot names.
    assert!(store.delete(OTHER).await.unwrap());
    assert!(!files[1].exists());
    assert!(files[0].exists());
}

#[tokio::test]
async fn a_thread_named_under_an_unknown_account_or_agent_stays_and_one_nobody_names_goes() {
    for provider in ["codex-cli@", "agent-of-a-newer-release"] {
        for (named, stays) in [(FIRST.to_ascii_uppercase(), true), (THIRD.to_owned(), false)] {
            let (home, store) = box_home();
            let file = rollout(home.path(), "work", FIRST);
            for (id, native) in [(ID, FIRST), (OTHER, SECOND)] {
                create(&store, id).await;
                fresh(&store, id, WORK, native).await;
            }
            let mut other = saved(home.path(), OTHER);
            other[KEY] = json!([{"provider":provider,"id":named}]);
            put(&record(home.path(), OTHER), other.to_string());
            assert!(store.delete(ID).await.unwrap());
            assert_eq!(file.exists(), stays, "{provider} names {named}");
        }
    }
}

#[tokio::test]
async fn saved_files_of_a_deleted_thread_go_after_the_account_is_readable_again() {
    let (home, store) = box_home();
    create(&store, ID).await;
    fresh(&store, ID, WORK, FIRST).await;
    let file = rollout(home.path(), "work", FIRST);
    let other = rollout(home.path(), "home", FIRST);
    let settings = home.path().join("agents/accounts.json");
    fs::rename(&settings, settings.with_extension("aside")).unwrap();
    assert!(store.delete(ID).await.unwrap());
    assert!(!record(home.path(), ID).exists() && file.exists());
    fs::rename(settings.with_extension("aside"), &settings).unwrap();
    let restarted = SessionStore::new(home.path().join("agents/sessions"));
    restarted.look_after_snapshots().await.unwrap();
    assert!(!file.exists() && other.exists());
}

#[tokio::test]
async fn saved_files_are_checked_again_for_owners_on_retry() {
    let (home, store) = box_home();
    create(&store, ID).await;
    create(&store, OTHER).await;
    fresh(&store, ID, WORK, FIRST).await;
    fresh(&store, ID, WORK, SECOND).await;
    let kept = rollout(home.path(), "work", FIRST);
    let gone = rollout(home.path(), "work", SECOND);
    let path = record(home.path(), OTHER);
    put(&path, "{");
    assert!(store.delete(ID).await.unwrap());
    assert!(kept.exists() && gone.exists());
    put(&path, "{}");
    fresh(&store, OTHER, WORK, FIRST).await;
    store.retry_native_removals().await.unwrap();
    assert!(kept.exists() && !gone.exists());
    assert!(store.delete(OTHER).await.unwrap());
    assert!(!kept.exists());
}

#[tokio::test]
async fn saved_files_are_safe_on_either_side_of_retiring_the_session() {
    for committed in [false, true] {
        let (home, store) = box_home();
        create(&store, ID).await;
        fresh(&store, ID, WORK, FIRST).await;
        let file = rollout(home.path(), "work", FIRST);
        let folder = store.folder(ID).unwrap();
        let pending = super::super::native_delete::prepare(&store.root, &folder, ID).unwrap();
        assert_eq!(pending.len(), 1);
        let receipt = pending[0].0.clone();
        let retired = home
            .path()
            .join("agents/native-removals/retiring")
            .join(ID)
            .join("session");
        if committed {
            fs::create_dir_all(retired.parent().unwrap()).unwrap();
            kuvo_store::sqlite::detach_agent_session(&folder, &retired).unwrap();
        }
        let restarted = SessionStore::new(home.path().join("agents/sessions"));
        restarted.retry_native_removals().await.unwrap();
        assert_eq!(file.exists(), !committed);
        assert_eq!(folder.exists(), !committed);
        assert!(!receipt.exists() && !retired.exists());
    }
}

#[tokio::test]
async fn saved_files_prepared_before_a_move_stay_with_the_moved_session() {
    let (home, store) = box_home();
    create(&store, ID).await;
    fresh(&store, ID, WORK, FIRST).await;
    let file = rollout(home.path(), "work", FIRST);
    let folder = store.folder(ID).unwrap();
    super::super::native_delete::prepare(&store.root, &folder, ID).unwrap();
    let restarted = SessionStore::new(home.path().join("agents/sessions"));
    assert!(restarted.retire_moved(ID).await.unwrap());
    restarted.retry_native_removals().await.unwrap();
    assert!(file.exists());
}

#[tokio::test]
async fn saved_files_wait_for_a_managed_home_to_be_a_directory_again() {
    let (home, store) = box_home();
    create(&store, ID).await;
    fresh(&store, ID, WORK, FIRST).await;
    let file = rollout(home.path(), "work", FIRST);
    let account = home.path().join("agents/codex/accounts/work");
    fs::rename(&account, account.with_extension("aside")).unwrap();
    put(&account, "unavailable");
    assert!(store.delete(ID).await.unwrap());
    fs::remove_file(&account).unwrap();
    fs::rename(account.with_extension("aside"), &account).unwrap();
    store.retry_native_removals().await.unwrap();
    assert!(!file.exists());
}

#[tokio::test]
async fn saved_files_of_a_newer_session_survive_an_older_box_trying_to_delete_it() {
    let (home, store) = box_home();
    create(&store, ID).await;
    fresh(&store, ID, WORK, FIRST).await;
    let file = rollout(home.path(), "work", FIRST);
    let header = store.folder(ID).unwrap().join("session.json");
    let future = json!({"formatVersion":2, "id":ID}).to_string();
    put(&header, &future);
    assert!(store.delete_with_native(ID, async { panic!("unsupported session") }).await.is_err());
    store.retry_native_removals().await.unwrap();
    assert_eq!(fs::read_to_string(header).unwrap(), future);
    assert!(record(home.path(), ID).exists() && file.exists());
}

#[tokio::test]
async fn saved_files_with_an_unreadable_identity_stay_but_the_conversation_can_go() {
    for bad in ["session.json", "agent.json"] {
        let (home, store) = box_home();
        create(&store, ID).await;
        fresh(&store, ID, WORK, FIRST).await;
        let file = rollout(home.path(), "work", FIRST);
        let folder = store.folder(ID).unwrap();
        put(&folder.join(bad), "{");
        assert!(store.delete_with_native(ID, async { panic!("unknown native owner") }).await.unwrap());
        store.retry_native_removals().await.unwrap();
        assert!(file.exists() && !folder.exists());
        assert!(!store.delete(ID).await.unwrap());
    }
}

#[tokio::test]
async fn saved_files_are_safe_from_a_stale_receipt_after_an_account_or_session_is_reused() {
    for stop in ["account", "session", "expired"] {
        let (home, store) = box_home();
        create(&store, ID).await;
        fresh(&store, ID, WORK, FIRST).await;
        let file = rollout(home.path(), "work", FIRST);
        fs::remove_file(home.path().join("agents/accounts.json")).unwrap();
        assert!(store.delete(ID).await.unwrap());
        let receipt = fs::read_dir(home.path().join("agents/native-removals")).unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| path.extension().is_some_and(|ext| ext == "json")).unwrap();
        match stop {
            "account" => accounts(home.path(), &["home"]),
            "session" => create(&store, ID).await,
            _ => fs::File::options().write(true).open(&receipt).unwrap()
                .set_modified(std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1)).unwrap(),
        }
        store.retry_native_removals().await.unwrap();
        assert!(!receipt.exists(), "{stop}");
        accounts(home.path(), &["work", "home"]);
        store.retry_native_removals().await.unwrap();
        assert!(file.exists(), "{stop}");
    }
}

#[cfg(unix)]
#[tokio::test]
async fn saved_files_skip_linked_directories_without_stopping_other_removals() {
    let (home, store) = box_home();
    create(&store, ID).await;
    fresh(&store, ID, WORK, FIRST).await;
    let file = rollout(home.path(), "work", FIRST);
    let sessions = home.path().join("agents/codex/accounts/work/sessions");
    let outside = home.path().join("outside");
    let kept = outside.join("12/02").join(file.file_name().unwrap());
    put(&kept, "other");
    std::os::unix::fs::symlink(&outside, sessions.join("2025")).unwrap();
    assert!(store.delete(ID).await.unwrap());
    assert!(!file.exists() && kept.exists());
}

#[cfg(unix)]
#[tokio::test]
async fn saved_files_never_take_deletion_instructions_from_a_linked_record() {
    let (home, store) = box_home();
    create(&store, ID).await;
    fresh(&store, ID, WORK, FIRST).await;
    let file = rollout(home.path(), "work", FIRST);
    let target = home.path().join("outside.json");
    let agent = record(home.path(), ID);
    fs::rename(&agent, &target).unwrap();
    std::os::unix::fs::symlink(&target, &agent).unwrap();
    assert!(store.delete(ID).await.unwrap());
    assert!(target.exists() && file.exists());
}
