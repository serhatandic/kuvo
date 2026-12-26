// A call from another computer is claimed on disk before it's done, so it's never done twice: not
// as it comes again, not after a restart on either side, and not where a restart cut it short.
use kuvo_peers::{calls::*, outbox::Id};
use kuvo_store::messages::{FILE, FOLDER, Messages, done, set_state};
use kuvo_wire::mail::Envelope;
use serde_json::{Value, json};
use std::{
    path::Path,
    sync::atomic::{AtomicUsize, Ordering::Relaxed},
    time::Duration,
};

const LEAD: [u8; 32] = [1; 32];
const NOW: i64 = 1_800_000_000_000;

/// Does what it's asked, and never says so while it's `stuck`.
#[derive(Default)]
struct Agent {
    done: AtomicUsize,
    stuck: bool,
    not_yet: bool,
}
impl RemoteWork for Agent {
    fn inspect<'a>(&'a self, _: [u8; 32], _: &'a MailedCall) -> WorkFuture<'a, Admission> {
        Box::pin(async { Ok(Admission::Ready) })
    }
    fn apply<'a>(&'a self, _: [u8; 32], _: &'a MailedCall) -> WorkFuture<'a, Answer> {
        Box::pin(async {
            if self.not_yet {
                return Err(std::io::Error::other("Kuvo is still starting."));
            }
            self.done.fetch_add(1, Relaxed);
            if self.stuck {
                std::future::pending::<()>().await;
            }
            Ok(Answer { text: "Done it.".into(), refused: false, started_session: None, answered_session: None })
        })
    }
    fn deliver<'a>(&'a self, _: &'a Id, _: &'a str, _: &'a Answer) -> WorkFuture<'a, ()> {
        unreachable!()
    }
}

fn call(id: &str, tool: &str) -> Value {
    json!({ "id": id, "from": "ses_lead", "made": NOW, "at": NOW, "tool": tool, "args": { "session": "ses_child", "do": "change" },
        "as": { "name": "Lead", "free": true, "rules": [] } })
}

/// The call reaches a Kuvo just started in `home`: what goes back. None: it stopped in the middle.
async fn reaches(home: &Path, call: Value, agent: &Agent) -> Option<Vec<Envelope>> {
    let mut calls = Calls::open(&home.join("run"));
    let lives = |_: &str| Home::Peer(LEAD);
    match calls.take(LEAD, call, NOW, "Studio", lives).await {
        Received::Answered(replies) => Some(replies),
        Received::Do(taken) => {
            let came = tokio::time::timeout(Duration::from_secs(if agent.stuck { 1 } else { 60 }), taken.run(agent)).await.ok()?;
            Some(calls.done(taken, came, NOW, "Studio", lives).await.unwrap())
        }
    }
}

fn words(replies: &[Envelope]) -> (&str, bool) {
    let letter = &replies[0].0["letter"];
    (letter["note"]["words"].as_str().or(letter["text"].as_str()).unwrap(), letter["refused"] == true)
}

fn close(home: &Path) {
    let log = home.join(FOLDER).join(format!("{FILE}-wal"));
    for _ in 0..500 {
        if !log.exists() { return; }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("It's still open.");
}

#[tokio::test]
async fn one_that_comes_again_after_a_restart_gets_the_same_answer() {
    let home = tempfile::tempdir().unwrap();
    let agent = Agent::default();
    let ask = call("cal_changeTheBot0001", "bots");
    let first = reaches(home.path(), ask.clone(), &agent).await.unwrap();
    assert_eq!(first.last().unwrap().0["delivered"]["ok"], true);
    for _ in 0..3 {
        close(home.path());
        assert_eq!(reaches(home.path(), ask.clone(), &agent).await.unwrap(), first);
    }
    assert_eq!(agent.done.load(Relaxed), 1);
    let mut other = ask;
    other["from"] = "ses_someoneElse".into();
    let refused = reaches(home.path(), other, &agent).await.unwrap();
    assert_eq!(refused[0].0["delivered"]["why"], "This call id already belongs to another conversation.");
}

#[tokio::test]
async fn one_asked_for_more_than_a_month_ago_is_refused_and_says_so() {
    let home = tempfile::tempdir().unwrap();
    let agent = Agent::default();
    let mut ask = call("cal_monthAgo00000001", "answer_ask");
    ask["made"] = (NOW - 30 * 86_400_000 - 1).into();
    let refused = reaches(home.path(), ask.clone(), &agent).await.unwrap();
    assert_eq!(refused[0].0["delivered"]["why"], kuvo_store::age::TOO_OLD);
    assert_eq!(agent.done.load(Relaxed), 0);
    ask["made"] = (NOW - 30 * 86_400_000).into();
    assert_eq!(words(&reaches(home.path(), ask, &agent).await.unwrap()), ("Done it.", false));
}

#[tokio::test]
async fn one_cut_short_is_not_done_again_unless_that_changes_nothing() {
    for (tool, times) in [("answer_ask", 1), ("bots", 1), ("settings", 1), ("switch_model", 1), ("compact_session", 1), ("stop_session", 2), ("list_projects", 2)] {
        let home = tempfile::tempdir().unwrap();
        let ask = call("cal_cutShort00000001", tool);
        let stops = Agent { stuck: true, ..Agent::default() };
        assert!(reaches(home.path(), ask.clone(), &stops).await.is_none());
        close(home.path());
        let after = Agent::default();
        let replies = reaches(home.path(), ask.clone(), &after).await.unwrap();
        assert_eq!(stops.done.load(Relaxed) + after.done.load(Relaxed), times, "{tool}");
        let (said, refused) = words(&replies);
        assert_eq!(refused, times == 1, "{tool}: {said}");
        assert_eq!(said.contains("can't tell there whether this was already done"), times == 1, "{tool}: {said}");
        close(home.path());
        assert_eq!(reaches(home.path(), ask, &after).await.unwrap(), replies, "{tool}");
        assert_eq!(stops.done.load(Relaxed) + after.done.load(Relaxed), times, "{tool}");
    }
}

#[tokio::test]
async fn one_that_did_not_begin_can_come_again() {
    let home = tempfile::tempdir().unwrap();
    let ask = call("cal_notYetReady00001", "bots");
    let replies = reaches(home.path(), ask.clone(), &Agent { not_yet: true, ..Agent::default() }).await.unwrap();
    assert_eq!((&replies[0].0["delivered"]["ok"], &replies[0].0["delivered"]["retry"]), (&json!(false), &json!(true)));
    let agent = Agent::default();
    assert_eq!(words(&reaches(home.path(), ask, &agent).await.unwrap()), ("Done it.", false));
    assert_eq!(agent.done.load(Relaxed), 1);
}

#[tokio::test]
async fn nothing_is_done_that_cannot_be_claimed_first() {
    let home = tempfile::tempdir().unwrap();
    let messages = Messages::of(home.path());
    // Room for nothing more.
    messages.change(|db| {
        db.execute_batch("CREATE TRIGGER full BEFORE INSERT ON done BEGIN SELECT RAISE(ABORT, 'no room'); END")?;
        Ok(())
    }).await.unwrap();
    let agent = Agent::default();
    let ask = call("cal_noRoomForIt00001", "bots");
    let refused = reaches(home.path(), ask.clone(), &agent).await.unwrap();
    assert_eq!(agent.done.load(Relaxed), 0);
    let told = &refused[0].0["delivered"];
    assert!(told["why"].as_str().unwrap().starts_with("Nothing was done there: "), "{told}");
    assert_eq!((&told["ok"], &told["retry"]), (&json!(false), &Value::Null), "who asked hears of it now");
    messages.change(|db| Ok(db.execute_batch("DROP TRIGGER full")?)).await.unwrap();
    assert_eq!(words(&reaches(home.path(), ask, &agent).await.unwrap()), ("Done it.", false));
}

#[tokio::test]
async fn one_from_before_a_damaged_record_is_not_taken_for_new() {
    let home = tempfile::tempdir().unwrap();
    let messages = Messages::of(home.path());
    messages.change(|db| set_state(db, "damaged", &(NOW + 1).to_string())).await.unwrap();
    let agent = Agent::default();
    let replies = reaches(home.path(), call("cal_beforeTheDamage1", "bots"), &agent).await.unwrap();
    assert!(words(&replies).1);
    assert_eq!(agent.done.load(Relaxed), 0);
    let mut later = call("cal_afterTheDamage01", "bots");
    later["made"] = json!(NOW + 2);
    assert!(!words(&reaches(home.path(), later, &agent).await.unwrap()).1);
    assert_eq!(agent.done.load(Relaxed), 1);
    let kept = messages.read(|db| done::find(db, done::CALL, "cal_beforeTheDamage1")).await.unwrap().unwrap();
    assert_eq!(kept.at, Some(NOW));
}

/// Its row may be lost in a repair, or be forgotten by a clock that ran ahead (`done::end`).
#[tokio::test]
async fn one_whose_record_may_be_lost_is_not_done_again_whatever_the_other_clock_says() {
    const HOUR: i64 = 3_600_000;
    for lost in ["damaged", "forgotten"] {
        let home = tempfile::tempdir().unwrap();
        let messages = Messages::of(home.path());
        messages.change(move |db| set_state(db, lost, &(NOW - 10_000).to_string())).await.unwrap();
        let agent = Agent::default();
        for (name, made, at, new) in [
            ("cal_rightClock000001", NOW - 60_000, NOW, false),
            ("cal_rightClock000002", NOW - 5_000, NOW, true),
            ("cal_hourFast00000001", NOW + HOUR - 60_000, NOW + HOUR, false),
            ("cal_hourFast00000002", NOW + HOUR - 5_000, NOW + HOUR, true),
            // Long on its way, or from a clock that's behind: which can't be told.
            ("cal_slowLetter000001", NOW - HOUR - 5_000, NOW - HOUR, false),
        ] {
            let mut ask = call(name, "bots");
            (ask["made"], ask["at"]) = (made.into(), at.into());
            let before = agent.done.load(Relaxed);
            assert_eq!(!words(&reaches(home.path(), ask, &agent).await.unwrap()).1, new, "{lost} {name}");
            assert_eq!(agent.done.load(Relaxed) - before, usize::from(new), "{lost} {name}");
        }
    }
}
