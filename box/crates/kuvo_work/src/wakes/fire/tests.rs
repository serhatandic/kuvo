use std::{collections::BTreeMap, path::PathBuf, sync::Mutex};

use serde_json::json;

use super::*;

/// What the stand-in was sent: the conversation, the note, its summary, and how it went.
type Sent = (String, String, Option<String>, WakeDelivered);

/// A stand-in engine: its sessions, what's stopped, what waits in its inbox, what it was sent,
/// and whether it takes anything now.
#[derive(Default)]
struct Stand {
    sessions: BTreeMap<String, Value>,
    stopped: Vec<String>,
    inbox: Vec<(String, String)>,
    sent: Mutex<Vec<Sent>>,
    down: bool,
}

impl Reach for Stand {
    async fn session(&self, id: &str) -> Result<Option<Value>, Unreachable> {
        if self.down {
            return Err(Unreachable("down".into()));
        }
        Ok(self.sessions.get(id).cloned())
    }
    async fn stopped(&self, session: &str) -> bool {
        self.stopped.iter().any(|each| each == session)
    }
    async fn waits_occurrence(&self, session: &str, occurrence: &str) -> Result<bool, Unreachable> {
        Ok(self.inbox.iter().any(|(id, key)| id == session && key == occurrence))
    }
    async fn deliver(
        &self,
        session: &str,
        _occurrence: &str,
        note: &str,
        summary: Option<&str>,
    ) -> Result<WakeDelivered, Unreachable> {
        if self.down {
            return Err(Unreachable("down".into()));
        }
        let how = if self.stopped.iter().any(|each| each == session) {
            WakeDelivered::Held
        } else {
            WakeDelivered::Sent
        };
        self.sent.lock().unwrap().push((
            session.to_owned(),
            note.to_owned(),
            summary.map(str::to_owned),
            how,
        ));
        Ok(how)
    }
}

struct Home {
    _root: tempfile::TempDir,
    roots: Roots,
}

fn home() -> Home {
    let root = tempfile::tempdir().unwrap();
    let roots = Roots::of(root.path());
    fs::create_dir_all(&roots.run).unwrap();
    Home { _root: root, roots }
}

fn session_folder(roots: &Roots, session: &str) -> PathBuf {
    let folder = roots.sessions.join(session);
    fs::create_dir_all(folder.join("wakes")).unwrap();
    fs::write(folder.join("session"), session).unwrap();
    fs::write(folder.join("directory"), "/work").unwrap();
    folder
}

fn bot_folder(roots: &Roots, id: &str, session: &str) -> PathBuf {
    let folder = roots.bots.join(id);
    fs::create_dir_all(folder.join("wakes")).unwrap();
    fs::write(folder.join("session"), session).unwrap();
    fs::write(folder.join("bot.json"), json!({"kuvo": 1, "id": id, "name": id}).to_string()).unwrap();
    folder
}

fn engine_with(sessions: &[(&str, Value)]) -> Stand {
    Stand {
        sessions: sessions
            .iter()
            .map(|(id, value)| ((*id).to_owned(), value.clone()))
            .collect(),
        ..Stand::default()
    }
}

const NOW: i64 = 1_893_456_000;

#[test]
fn lateness_keeps_milliseconds_after_the_due_second() {
    assert_eq!(late_ms(NOW as f64, NOW as i64 * 1000 + 250), Some(250));
    assert_eq!(late_ms(1_700_000_000.5, 1_700_000_001_250), Some(750));
    assert_eq!(late_ms(NOW as f64, (NOW - 1) as i64 * 1000), Some(0));
}

#[tokio::test]
async fn an_unreadable_bot_waits_while_its_sibling_runs() {
    let home = home();
    let roots = &home.roots;
    let bot = bot_folder(roots, "bot_ada", "ses_ada");
    let separate = session_folder(roots, "ses_ada");
    let live = bot_folder(roots, "bot_ben", "ses_ben");
    let description = bot.join("bot.json");
    let original = fs::read(&description).unwrap();
    fs::write(&description, "{").unwrap();
    let due = format!("wakes/{}-Ab1", NOW - 5);
    for folder in [&bot, &separate, &live] {
        fs::write(folder.join(&due), "Due").unwrap();
        let watch = folder.join("watches/Wt1");
        fs::create_dir_all(&watch).unwrap();
        fs::write(watch.join("every"), "5m").unwrap();
        fs::write(watch.join("note"), "Tell me").unwrap();
        fs::write(watch.join("check"), "echo 1").unwrap();
    }
    let engine = engine_with(&[("ses_ada", json!({"id": "ses_ada"}))]);
    let round = Round { roots, reach: &engine, now: NOW };
    round.wakes().await;
    round.watches(&Fence::Off, &check::environment()).await;
    assert!(live.join(".occurrences/Ab1").exists());
    assert!(live.join("watches/Wt1/last").exists());
    for folder in [&bot, &separate] {
        assert!(folder.join(&due).exists());
        assert!(!folder.join("watches/Wt1/last").exists());
    }
    assert!(engine.sent.lock().unwrap().iter().all(|row| row.0 == "ses_ben"));

    // A failed read is temporary. Without a deletion, recovery releases the work.
    fs::write(&description, original).unwrap();
    round.wakes().await;
    assert!(bot.join(".occurrences/Ab1").exists());
    assert!(separate.join(".occurrences/Ab1").exists());
}

/// A bot is being deleted (or another change saved) as the round begins: what's due for the others
/// goes in that same round. Where it takes longer than a round waits, the round says so.
#[tokio::test(start_paused = true)]
async fn a_round_waits_for_a_change_being_saved_and_says_when_it_could_not_look() {
    let home = home();
    let live = bot_folder(&home.roots, "bot_ben", "ses_ben");
    fs::write(live.join(format!("wakes/{}-Ab1", NOW - 5)), "Due").unwrap();
    let engine = engine_with(&[]);
    let round = Round { roots: &home.roots, reach: &engine, now: NOW };
    let deleting = || lock(&live, ".firing", Duration::ZERO);

    let long = deleting().await.unwrap();
    assert!(!round.wakes().await, "a round that looked at nobody passed for a whole one");
    assert!(engine.sent.lock().unwrap().is_empty());
    drop(long);

    let short = deleting().await.unwrap();
    let saved = async { tokio::time::sleep(Duration::from_millis(500)).await; drop(short); };
    let (whole, ()) = tokio::join!(round.wakes(), saved);
    assert!(whole && live.join(".occurrences/Ab1").exists());
}

#[tokio::test]
async fn a_committed_bot_delete_stops_wakes_and_watches_before_trash_on_restart() {
    let home = home();
    let folder = bot_folder(&home.roots, "bot_ada", "ses_ada");
    let other = bot_folder(&home.roots, "bot_ben", "ses_ben");
    let separate = session_folder(&home.roots, "ses_ada");
    for bot in [&folder, &other, &separate] {
        fs::write(bot.join("wakes").join(format!("{}-Ab1-1d", NOW - 5)), "Due").unwrap();
    }
    let watch = folder.join("watches/Wt1");
    fs::create_dir_all(&watch).unwrap();
    fs::write(watch.join("every"), "5m").unwrap();
    fs::write(watch.join("note"), "Tell me").unwrap();
    fs::write(watch.join("check"), "echo 1").unwrap();
    let deleting = home.roots.run.join("bots-deleting");
    fs::create_dir_all(&deleting).unwrap();
    fs::write(deleting.join("bot_ada.json"), json!({
        "id":"bot_ada","session":"ses_ada","trash":"20261203-010000-123",
        "retired":false,"groups":true,"conversation":true
    }).to_string()).unwrap();

    let engine = engine_with(&[("ses_ada", json!({"id": "ses_ada"}))]);
    let roots = Roots::of(home._root.path());
    let round = Round { roots: &roots, reach: &engine, now: NOW };
    round.wakes().await;
    round.watches(&Fence::Off, &check::environment()).await;
    let sent = engine.sent.lock().unwrap();
    assert_eq!(sent.iter().map(|row| row.0.as_str()).collect::<Vec<_>>(), ["ses_ben"]);
    assert!(!watch.join("next").exists());
    assert!(!watch.join("last").exists());
    assert_eq!(roots.folder_of("ses_ada"), None);
    assert!(!wanted_by(&roots, NOW));
    assert!(next_wake(&roots).unwrap() > NOW as f64);
}

#[tokio::test]
async fn a_due_wake_up_goes_and_a_repeating_one_comes_back_on_your_clock() {
    let home = home();
    let folder = bot_folder(&home.roots, "bot_ada", "ses_ada");
    fs::write(folder.join("timezone"), "Asia/Tokyo").unwrap();
    fs::write(
        folder.join("wakes").join(format!("{}-Ab1-1d", NOW - 5)),
        "Morning digest\n",
    )
    .unwrap();
    fs::write(
        folder.join("wakes").join(format!("{}-Cd2", NOW - 5)),
        "Once",
    )
    .unwrap();
    fs::write(
        folder.join("wakes").join(format!("{}-Ef3", NOW + 600)),
        "Later",
    )
    .unwrap();
    fs::create_dir_all(folder.join("summaries")).unwrap();
    fs::write(folder.join("summaries/Ab1"), "Digest").unwrap();
    let engine = engine_with(&[]);
    Round {
        roots: &home.roots,
        reach: &engine,
        now: NOW,
    }
    .wakes()
    .await;
    let sent = engine.sent.lock().unwrap().clone();
    assert_eq!(sent.len(), 2);
    assert_eq!(
        sent[0],
        (
            "ses_ada".into(),
            "Morning digest".into(),
            Some("Digest".into()),
            WakeDelivered::Sent
        )
    );
    assert_eq!(sent[1].1, "Once");
    // 09:00 in Tokyo the next day, its letters and time of day kept.
    let left = names(&folder.join("wakes"));
    assert_eq!(
        left,
        [
            format!("{}-Ef3", NOW + 600),
            format!("{}-Ab1-1d@0859", NOW - 60 + 86_400)
        ]
    );
    assert!(
        folder.join("summaries/Ab1").exists(),
        "a repeating one keeps its summary"
    );
    assert!(!folder.join(".retry").exists());
}

#[tokio::test]
async fn one_that_cant_go_waits_longer_each_time() {
    let home = home();
    let folder = bot_folder(&home.roots, "bot_ada", "ses_ada");
    fs::write(folder.join("wakes").join(format!("{}-Ab1", NOW - 5)), "Hi").unwrap();
    let engine = Stand {
        down: true,
        ..Stand::default()
    };
    Round {
        roots: &home.roots,
        reach: &engine,
        now: NOW,
    }
    .wakes()
    .await;
    assert_eq!(text(&folder.join(".retry")), format!("{} 60\n", NOW + 60));
    // Not tried again before then.
    Round {
        roots: &home.roots,
        reach: &engine,
        now: NOW + 30,
    }
    .wakes()
    .await;
    assert_eq!(text(&folder.join(".retry")), format!("{} 60\n", NOW + 60));
    Round {
        roots: &home.roots,
        reach: &engine,
        now: NOW + 61,
    }
    .wakes()
    .await;
    assert_eq!(
        text(&folder.join(".retry")),
        format!("{} 120\n", NOW + 61 + 120)
    );
    assert_eq!(next_wake(&home.roots), Some((NOW + 61 + 120) as f64));
}

#[tokio::test]
async fn a_repeating_one_still_waiting_from_last_time_isnt_sent_again() {
    let home = home();
    let folder = bot_folder(&home.roots, "bot_ada", "ses_ada");
    fs::write(
        folder.join("wakes").join(format!("{}-Ab1-30m", NOW - 5)),
        "Check",
    )
    .unwrap();
    let previous = format!("{}-Ab1-30m", NOW - 5 - 1800);
    // The previous occurrence of this very series was accepted and remains queued.
    files::write_atomic_through(&folder.join(".occurrences/Ab1"), &serde_json::to_vec(&Completion {
        name: previous.clone(), next: Some(format!("{}-Ab1-30m", NOW - 5)), delivery: None, delivery_session: None, made: None,
    }).unwrap(), &folder).unwrap();
    let engine = Stand {
        inbox: vec![("ses_ada".into(), previous)],
        ..Stand::default()
    };
    Round {
        roots: &home.roots,
        reach: &engine,
        now: NOW,
    }
    .wakes()
    .await;
    assert!(engine.sent.lock().unwrap().is_empty());
    assert_eq!(
        names(&folder.join("wakes")),
        [format!("{}-Ab1-30m", NOW - 5 + 1_800)]
    );
}

#[tokio::test]
async fn a_stopped_conversations_wake_up_waits_on_the_box() {
    let home = home();
    let folder = session_folder(&home.roots, "ses_plan");
    fs::write(folder.join("wakes").join(format!("{}-Ab1", NOW - 5)), "Hi").unwrap();
    let mut engine = engine_with(&[("ses_plan", json!({"id": "ses_plan"}))]);
    engine.stopped.push("ses_plan".into());
    Round {
        roots: &home.roots,
        reach: &engine,
        now: NOW,
    }
    .wakes()
    .await;
    assert_eq!(engine.sent.lock().unwrap()[0].3, WakeDelivered::Held);
    assert!(names(&folder.join("wakes")).is_empty());
}

#[tokio::test]
async fn gone_archived_and_subagents_folders_settle() {
    let home = home();
    let gone = session_folder(&home.roots, "ses_gone");
    fs::write(gone.join("wakes").join(format!("{}-Ab1", NOW - 5)), "Hi").unwrap();
    let archived = session_folder(&home.roots, "ses_away");
    fs::write(
        archived.join("wakes").join(format!("{}-Ab2", NOW - 5)),
        "Hi",
    )
    .unwrap();
    let child = session_folder(&home.roots, "ses_child");
    fs::write(
        child.join("wakes").join(format!("{}-Ab3", NOW + 900)),
        "Later",
    )
    .unwrap();
    bot_folder(&home.roots, "bot_ada", "ses_ada");
    let engine = engine_with(&[
        (
            "ses_away",
            json!({"id": "ses_away", "metadata": {"kuvo.archived": true}}),
        ),
        (
            "ses_child",
            json!({"id": "ses_child", "parentID": "ses_ada", "location": {"directory": "/moved"}}),
        ),
    ]);
    Round {
        roots: &home.roots,
        reach: &engine,
        now: NOW,
    }
    .wakes()
    .await;
    assert!(engine.sent.lock().unwrap().is_empty());
    assert!(!gone.exists());
    assert!(
        home.roots
            .trash
            .join(format!("wakes-ses_gone-{NOW}"))
            .is_dir()
    );
    assert_eq!(text(&archived.join("paused")), "archived");
    assert!(!child.exists());
    assert_eq!(
        names(&home.roots.bots.join("bot_ada/wakes")),
        [format!("{}-Ab3", NOW + 900)],
        "a subagent's go to its bot"
    );
    // Brought back: let go of, and sent.
    let engine = engine_with(&[("ses_away", json!({"id": "ses_away"}))]);
    Round {
        roots: &home.roots,
        reach: &engine,
        now: NOW + 1,
    }
    .wakes()
    .await;
    assert!(!archived.join("paused").exists());
    assert_eq!(engine.sent.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn held_moving_and_restoring_folders_wait() {
    let home = home();
    let folder = bot_folder(&home.roots, "bot_ada", "ses_ada");
    fs::write(folder.join("wakes").join(format!("{}-Ab1", NOW - 5)), "Hi").unwrap();
    fs::write(folder.join("paused"), "moving:mov_abc").unwrap();
    let engine = engine_with(&[]);
    Round {
        roots: &home.roots,
        reach: &engine,
        now: NOW,
    }
    .wakes()
    .await;
    assert!(engine.sent.lock().unwrap().is_empty());
    assert!(!wanted_by(&home.roots, NOW));
    fs::remove_file(folder.join("paused")).unwrap();
    assert!(wanted_by(&home.roots, NOW));
    fs::create_dir_all(home.roots.run.parent().unwrap().join("backup")).unwrap();
    fs::write(
        home.roots.run.parent().unwrap().join("backup/restoring"),
        "",
    )
    .unwrap();
    Round {
        roots: &home.roots,
        reach: &engine,
        now: NOW,
    }
    .wakes()
    .await;
    assert!(engine.sent.lock().unwrap().is_empty());
}

#[cfg(unix)]
#[tokio::test]
async fn a_watch_wakes_its_conversation_once_a_change_is_seen_twice() {
    let home = home();
    let folder = bot_folder(&home.roots, "bot_ada", "ses_ada");
    let watch = folder.join("watches/Wt1");
    fs::create_dir_all(&watch).unwrap();
    fs::write(watch.join("every"), "5m").unwrap();
    fs::write(watch.join("note"), "Tell me").unwrap();
    fs::write(watch.join("check"), "cat value").unwrap();
    fs::write(folder.join("directory"), "/nowhere").unwrap();
    fs::write(folder.join("value"), "one").unwrap();
    let engine = engine_with(&[]);
    let env = check::environment();
    let round = |now| Round {
        roots: &home.roots,
        reach: &engine,
        now,
    };
    // The first reading is what it heard.
    round(NOW).watches(&Fence::Off, &env).await;
    assert_eq!(text(&watch.join("last")), check::sum("one"));
    fs::write(folder.join("value"), "two").unwrap();
    // A change seen once is looked at again two minutes later.
    round(NOW + 300).watches(&Fence::Off, &env).await;
    assert_eq!(text(&watch.join("next")), (NOW + 420).to_string());
    assert!(engine.sent.lock().unwrap().is_empty());
    round(NOW + 420).watches(&Fence::Off, &env).await;
    let sent = engine.sent.lock().unwrap().clone();
    assert_eq!(
        sent[0].1,
        "Tell me\n\nYour watch (Wt1, every 5m) saw a change. Its check, cat value, now prints:\ntwo"
    );
    assert_eq!(text(&watch.join("last")), check::sum("two"));
    assert!(!watch.join("message").exists());
    assert_eq!(text(&watch.join("next")), (NOW + 600).to_string());
}

#[cfg(unix)]
#[tokio::test]
async fn a_watch_whose_check_prints_something_new_every_run_is_paused_and_its_conversation_told_why() {
    let home = home();
    let folder = bot_folder(&home.roots, "bot_ada", "ses_ada");
    let watch = folder.join("watches/Wt1");
    fs::create_dir_all(&watch).unwrap();
    fs::write(watch.join("every"), "5m").unwrap();
    fs::write(watch.join("note"), "Tell me when the deploy is done").unwrap();
    fs::write(watch.join("check"), "cat value").unwrap();
    fs::write(folder.join("directory"), "/nowhere").unwrap();
    let engine = engine_with(&[]);
    let env = check::environment();
    let round = |now| Round { roots: &home.roots, reach: &engine, now };
    // Like a page with a clock on it: each run prints something it didn't before.
    for (now, value) in [(NOW, "10:00"), (NOW + 300, "10:05"), (NOW + 420, "10:07")] {
        fs::write(folder.join("value"), value).unwrap();
        round(now).watches(&Fence::Off, &env).await;
        assert!(engine.sent.lock().unwrap().is_empty(), "a change that doesn't hold isn't one ({value})");
    }
    fs::write(folder.join("value"), "10:09").unwrap();
    round(NOW + 540).watches(&Fence::Off, &env).await;
    let sent = engine.sent.lock().unwrap().clone();
    assert_eq!(sent.len(), 1);
    assert_eq!(
        sent[0].1,
        "Your watch (Wt1, every 5m) is paused: its check, cat value, printed something different on each of its last 3 runs, so a real change can't be told apart. Make the check print only what you watch, then cancel Wt1 and set it again. It was for: Tell me when the deploy is done\nIt now prints:\n10:09"
    );
    // Paused, it isn't run again.
    fs::write(folder.join("value"), "10:20").unwrap();
    round(NOW + 1200).watches(&Fence::Off, &env).await;
    assert_eq!(engine.sent.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_saved_watch_alert_is_replayed_before_its_future_check() {
    let home = home();
    let folder = bot_folder(&home.roots, "bot_ada", "ses_ada");
    let watch = folder.join("watches/Wt1");
    fs::create_dir_all(&watch).unwrap();
    for (key, value) in [("every", "5m"), ("check", "echo unchanged"), ("note", "Watch")] {
        fs::write(watch.join(key), value).unwrap();
    }
    let pending = WatchPending {
        id: "restored".into(), sum: check::sum("changed"), message: "A kept alert".into(), next: NOW + 300, observation: None, delivery_session: None,
    };
    fs::write(watch.join("next"), pending.next.to_string()).unwrap();
    fs::write(watch.join("pending-v1.json"), serde_json::to_vec(&pending).unwrap()).unwrap();
    let engine = engine_with(&[]);
    let env = check::environment();
    Round { roots: &home.roots, reach: &engine, now: NOW }.watches(&Fence::Off, &env).await;
    assert_eq!(engine.sent.lock().unwrap()[0].1, pending.message);
    assert_eq!(text(&watch.join("last")), pending.sum);
    assert!(!watch.join("pending-v1.json").exists());
    assert_eq!(text(&watch.join("next")), pending.next.to_string());
}

#[cfg(unix)]
#[tokio::test]
async fn an_edit_without_a_changed_watch_result_does_not_wake_the_conversation() {
    let home = home();
    let folder = bot_folder(&home.roots, "bot_ada", "ses_ada");
    let watch = folder.join("watches/Wt1");
    fs::create_dir_all(&watch).unwrap();
    for (key, value) in [("every", "5m"), ("check", "head -n 1 value"), ("note", "Watch result")] {
        fs::write(watch.join(key), value).unwrap();
    }
    fs::write(folder.join("value"), "same result\nold file contents").unwrap();
    let engine = engine_with(&[]);
    let env = check::environment();
    let round = |now| Round { roots: &home.roots, reach: &engine, now };
    round(NOW).watches(&Fence::Off, &env).await;
    fs::write(folder.join("value"), "same result\nnew file contents").unwrap();
    round(NOW + 300).watches(&Fence::Off, &env).await;
    assert!(engine.sent.lock().unwrap().is_empty());
    fs::write(folder.join("value"), "new result\nnew file contents").unwrap();
    round(NOW + 600).watches(&Fence::Off, &env).await;
    round(NOW + 720).watches(&Fence::Off, &env).await;
    assert_eq!(engine.sent.lock().unwrap().len(), 1);
    assert!(engine.sent.lock().unwrap()[0].1.contains("new result"));
}
