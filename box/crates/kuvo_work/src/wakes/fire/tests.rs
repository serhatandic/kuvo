use std::{collections::BTreeMap, path::PathBuf, sync::Mutex, time::Duration};

use serde_json::json;

use super::*;

/// What the stand-in was sent: the conversation, the note, its summary, and how it went.
type Told = (String, String, Option<String>, WakeDelivered);

/// A stand-in engine: its sessions, what's stopped, what waits in its inbox, what it was sent,
/// and whether it takes anything now.
#[derive(Default)]
struct Stand {
    sessions: BTreeMap<String, Value>,
    stopped: Vec<String>,
    inbox: Vec<(String, String)>,
    sent: Mutex<Vec<Told>>,
    down: bool,
    /// Those whose agent is still to be asked about them.
    asking: Mutex<Vec<String>>,
    /// Done as it's first asked something.
    meanwhile: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl Stand {
    fn asked(&self) {
        if let Some(meanwhile) = self.meanwhile.lock().unwrap().take() {
            meanwhile();
        }
    }
}

impl Reach for Stand {
    async fn session(&self, id: &str) -> Result<Option<Value>, Unreachable> {
        self.asked();
        if self.down {
            return Err(Unreachable("down".into()));
        }
        Ok(self.sessions.get(id).cloned())
    }
    async fn stopped(&self, session: &str) -> bool {
        self.stopped.iter().any(|each| each == session)
    }
    async fn takes_next_round(&self, session: &str, occurrence: &str) -> Result<Option<bool>, Unreachable> {
        self.asked();
        if self.asking.lock().unwrap().iter().any(|key| key == occurrence) {
            return Ok(None);
        }
        Ok(Some(self.inbox.iter().any(|(id, key)| id == session && key == occurrence)))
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
    root: tempfile::TempDir,
    places: Places,
    turn: tokio::sync::Mutex<()>,
}

fn home() -> Home {
    let root = tempfile::tempdir().unwrap();
    let places = Places::of(root.path());
    fs::create_dir_all(&places.run).unwrap();
    let _taken = from_files::take_in(root.path(), 0).unwrap();
    full_access(root.path(), true);
    Home { root, places, turn: Default::default() }
}

fn full_access(home: &Path, on: bool) {
    kuvo_store::new_sessions::change_approvals(home, |kept| kept.insert("fullAccess".into(), json!(on))).unwrap();
}

/// A conversation set to `approval`, as it's kept.
fn in_mode(id: &str, approval: &str) -> Value {
    let of = kuvo_store::session_rules::Approval::of(&json!(approval)).unwrap();
    json!({"id": id, "permissions": kuvo_store::session_rules::rules(of, &[], &[], Some(&[])), "metadata": {"kuvo": {"approval": approval, "applied": approval}}})
}

/// A stand-in with `session` in Full Access.
fn engine_for(session: &str) -> Stand {
    engine_with(&[(session, in_mode(session, "fullAccess"))])
}

fn wake(name: &str, note: &str) -> Wake {
    let mut parts = name.splitn(3, '-');
    let due = parts.next().unwrap().parse().ok();
    let letters = parts.next().unwrap().to_owned();
    Wake { name: name.to_owned(), letters, due, repeat: parts.next().map(Into::into), note: note.to_owned(), summary: None, made: 1, sending: None }
}

fn watch(check: &str) -> Watch {
    Watch {
        letters: "Wt1".into(), every: "5m".into(), check: check.into(), note: "Tell me".into(), summary: None, next: NOW, reading: Default::default(),
    }
}

impl Home {
    /// What the person's yes to `check` is kept as, for the watch of `place` in `session`.
    async fn yes(&self, place: &str, session: &Value, check: &str) -> Option<String> {
        let place = self.places.database.read(|tables| tables.place(place)).unwrap().unwrap();
        weigh(self.root.path(), session, self.places.watch_directory(&place), check).await.unwrap().consent
    }

    fn chat(&self, session: &str, wakes: &[Wake]) {
        self.keep(Place { id: session.into(), session: Some(session.into()), directory: "/work".into(), ..Place::default() }, wakes);
    }

    fn bot(&self, id: &str, session: &str, wakes: &[Wake]) -> PathBuf {
        let folder = self.places.bots.join(id);
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("session"), session).unwrap();
        fs::write(folder.join("bot.json"), json!({"kuvo": 1, "id": id, "name": id}).to_string()).unwrap();
        self.keep(Place { id: id.into(), ..Place::default() }, wakes);
        folder
    }

    fn keep(&self, place: Place, wakes: &[Wake]) {
        self.places.database.write(|tables| {
            tables.put_place(&place)?;
            wakes.iter().try_for_each(|wake| tables.put_wake(&place.id, wake))
        }).unwrap();
    }

    /// `change` to what's kept, while a round asks the engine something.
    fn meanwhile(&self, reach: &Stand, change: impl FnOnce(&kept::Tables<'_>) -> Kept<()> + Send + 'static) {
        let database = self.places.database.clone();
        *reach.meanwhile.lock().unwrap() = Some(Box::new(move || database.write(change).unwrap()));
    }

    fn hold(&self, id: &str, hold: Option<&str>) {
        self.places.database.write(|tables| tables.put_place(&Place { hold: hold.map(Into::into), ..tables.place(id)?.unwrap() })).unwrap();
    }

    fn place(&self, id: &str) -> Option<Place> {
        self.places.database.read(|tables| tables.place(id)).unwrap()
    }

    /// The names of `id`'s wake-ups, the soonest first.
    fn left(&self, id: &str) -> Vec<String> {
        self.places.database.read(|tables| tables.wakes(id)).unwrap().into_iter().map(|wake| wake.name).collect()
    }

    fn put_watch(&self, id: &str, watch: &Watch) {
        self.places.database.write(|tables| tables.put_watch(id, watch)).unwrap();
    }

    fn watch(&self, id: &str) -> Watch {
        self.places.database.read(|tables| tables.watch(id, "Wt1")).unwrap().unwrap()
    }

    fn round<'a>(&'a self, reach: &'a Stand, now: i64) -> Round<'a, Stand> {
        Round { places: &self.places, turn: &self.turn, reach, now, jobs: Jobs::All, held: BTreeSet::new() }
    }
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

#[tokio::test]
async fn a_bots_conversation_waits_with_its_bot_during_the_check() {
    let home = home();
    let due = format!("{}-Ab1", NOW - 5);
    home.bot("bot_ada", "ses_ada", &[wake(&due, "Bot")]);
    home.chat("ses_ada", &[wake(&due, "Chat")]);
    home.chat("ses_ben", &[wake(&due, "Other")]);
    let engine = engine_with(&[("ses_ada", in_mode("ses_ada", "fullAccess")), ("ses_ben", in_mode("ses_ben", "fullAccess"))]);
    let mut round = home.round(&engine, NOW);
    round.jobs = Jobs::Conversations;
    assert!(round.wakes().await);
    assert!(home.left("ses_ben").is_empty());
    for id in ["bot_ada", "ses_ada"] {
        assert_eq!(home.left(id), [due.clone()]);
    }
    round.jobs = Jobs::Bots;
    round.held.insert("bot_ada".into());
    assert!(round.wakes().await);
    assert_eq!(home.left("ses_ada"), [due]);
    // A move can reserve both places while the edit check is in flight.
    let moving = Some("moving:mov_abc");
    for id in ["bot_ada", "ses_ada"] {
        home.hold(id, moving);
    }
    round.held.clear();
    assert!(round.wakes().await);
    assert_eq!(engine.sent.lock().unwrap().len(), 1, "only Ben's wake-up can run during the move");
    for id in ["bot_ada", "ses_ada"] {
        assert_eq!(home.place(id).unwrap().hold.as_deref(), moving);
        assert_eq!(home.left(id).len(), 1);
        home.hold(id, None);
    }
    assert!(round.wakes().await);
    assert!(home.left("bot_ada").is_empty() && home.left("ses_ada").is_empty());
}

#[tokio::test]
async fn an_unreadable_bot_waits_while_its_sibling_runs() {
    let home = home();
    let due = format!("{}-Ab1", NOW - 5);
    let bot = home.bot("bot_ada", "ses_ada", &[wake(&due, "Due")]);
    home.chat("ses_ada", &[wake(&due, "Due")]);
    home.bot("bot_ben", "ses_ben", &[wake(&due, "Due")]);
    for id in ["bot_ada", "ses_ada", "bot_ben"] {
        home.put_watch(id, &watch("echo 1"));
    }
    let description = bot.join("bot.json");
    let original = fs::read(&description).unwrap();
    fs::write(&description, "{").unwrap();
    let engine = engine_with(&[("ses_ada", json!({"id": "ses_ada"})), ("ses_ben", in_mode("ses_ben", "fullAccess"))]);
    assert!(home.round(&engine, NOW).wakes().await);
    home.round(&engine, NOW).watches(&check::environment()).await;
    assert!(home.left("bot_ben").is_empty());
    assert!(home.watch("bot_ben").reading.last.is_some());
    for id in ["bot_ada", "ses_ada"] {
        assert_eq!(home.left(id), [due.clone()]);
        assert!(home.watch(id).reading.last.is_none());
    }
    assert!(engine.sent.lock().unwrap().iter().all(|row| row.0 == "ses_ben"));

    // A failed read is temporary. Without a deletion, recovery releases the work.
    fs::write(&description, original).unwrap();
    home.round(&engine, NOW).wakes().await;
    assert!(home.left("bot_ada").is_empty() && home.left("ses_ada").is_empty());
}

/// A bot is being deleted (or another change saved) as the round begins: what's due for the others
/// goes in that same round, however long that takes, and one cancelled meanwhile isn't sent.
#[tokio::test(start_paused = true)]
async fn a_round_waits_for_a_change_being_made_and_sends_what_is_kept_by_then() {
    let home = home();
    home.bot("bot_ben", "ses_ben", &[wake(&format!("{}-Ab1", NOW - 5), "Due"), wake(&format!("{}-Cd2", NOW - 4), "Cancelled")]);
    let engine = engine_with(&[]);
    let turn = home.turn.lock().await;
    let changed = async {
        tokio::time::sleep(Duration::from_secs(20)).await;
        assert!(engine.sent.lock().unwrap().is_empty());
        home.places.database.write(|tables| tables.remove_wake("bot_ben", "Cd2")).unwrap();
        drop(turn);
    };
    let round = home.round(&engine, NOW);
    let (whole, ()) = tokio::join!(round.wakes(), changed);
    assert!(whole);
    assert_eq!(engine.sent.lock().unwrap().iter().map(|row| row.1.as_str()).collect::<Vec<_>>(), ["Due"]);
}

/// Its database can't be read or written: the round says so, and what's due stays due.
#[tokio::test]
async fn a_round_says_when_it_could_not_look() {
    let home = tempfile::tempdir().unwrap();
    fs::create_dir_all(home.path().join(kept::FILE)).unwrap();
    let (places, turn, engine) = (Places::of(home.path()), Default::default(), engine_with(&[]));
    assert!(!Round { places: &places, turn: &turn, reach: &engine, now: NOW, jobs: Jobs::All, held: BTreeSet::new() }.wakes().await);
}

#[tokio::test]
async fn a_committed_bot_delete_stops_wakes_and_watches_before_trash_on_restart() {
    let home = home();
    let due = wake(&format!("{}-Ab1-1d", NOW - 5), "Due");
    home.bot("bot_ada", "ses_ada", std::slice::from_ref(&due));
    home.bot("bot_ben", "ses_ben", std::slice::from_ref(&due));
    home.chat("ses_ada", std::slice::from_ref(&due));
    home.put_watch("bot_ada", &watch("echo 1"));
    let deleting = home.places.run.join("bots-deleting");
    fs::create_dir_all(&deleting).unwrap();
    fs::write(deleting.join("bot_ada.json"), json!({
        "id":"bot_ada","session":"ses_ada","trash":"20261203-010000-123",
        "retired":false,"groups":true,"conversation":true
    }).to_string()).unwrap();

    let engine = engine_with(&[("ses_ada", json!({"id": "ses_ada"}))]);
    home.round(&engine, NOW).wakes().await;
    home.round(&engine, NOW).watches(&check::environment()).await;
    let sent = engine.sent.lock().unwrap();
    assert_eq!(sent.iter().map(|row| row.0.as_str()).collect::<Vec<_>>(), ["ses_ben"]);
    assert_eq!(home.watch("bot_ada"), watch("echo 1"));
    assert_eq!(home.places.place_of("ses_ada").unwrap(), None);
    assert!(home.places.next_due().unwrap().unwrap() > NOW);
}

#[tokio::test]
async fn a_due_wake_up_goes_and_a_repeating_one_comes_back_on_your_clock() {
    let home = home();
    let folder = home.bot("bot_ada", "ses_ada", &[
        Wake { summary: Some("Digest".into()), ..wake(&format!("{}-Ab1-1d", NOW - 5), "Morning digest") },
        wake(&format!("{}-Cd2", NOW - 5), "Once"),
        wake(&format!("{}-Ef3", NOW + 600), "Later"),
    ]);
    fs::write(folder.join("timezone"), "Asia/Tokyo").unwrap();
    let engine = engine_with(&[]);
    home.round(&engine, NOW).wakes().await;
    let sent = engine.sent.lock().unwrap().clone();
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0], ("ses_ada".into(), "Morning digest".into(), Some("Digest".into()), WakeDelivered::Sent));
    assert_eq!(sent[1].1, "Once");
    // 09:00 in Tokyo the next day, its letters and time of day kept.
    assert_eq!(home.left("bot_ada"), [format!("{}-Ef3", NOW + 600), format!("{}-Ab1-1d@0859", NOW - 60 + 86_400)]);
    let next = home.places.database.read(|tables| tables.wake("bot_ada", "Ab1")).unwrap().unwrap();
    assert_eq!((next.summary.as_deref(), next.sending), (Some("Digest"), None));
    assert_eq!(home.place("bot_ada").unwrap().retry, None);
}

#[tokio::test]
async fn one_that_cant_go_waits_longer_each_time() {
    let home = home();
    home.bot("bot_ada", "ses_ada", &[wake(&format!("{}-Ab1", NOW - 5), "Hi")]);
    let engine = Stand { down: true, ..Stand::default() };
    let retry = || home.place("bot_ada").unwrap().retry;
    home.round(&engine, NOW).wakes().await;
    assert_eq!(retry(), Some((NOW + 5, 5)), "soon at first");
    // Not tried again before then.
    home.round(&engine, NOW + 4).wakes().await;
    assert_eq!(retry(), Some((NOW + 5, 5)));
    home.round(&engine, NOW + 6).wakes().await;
    assert_eq!(retry(), Some((NOW + 6 + 10, 10)));
    assert_eq!(home.places.next_due().unwrap(), Some(NOW + 6 + 10));
}

/// Kuvo stopped between sending one and saving that: it goes again by the same name, which its
/// conversation takes once, to the conversation it was sent to.
#[tokio::test]
async fn one_cut_off_goes_again_to_the_conversation_it_was_sent_to() {
    let home = home();
    let due = Wake { sending: Some("ses_before".into()), ..wake(&format!("{}-Ab1", NOW - 5), "Hi") };
    home.bot("bot_ada", "ses_ada", &[due]);
    let engine = engine_with(&[]);
    home.round(&engine, NOW).wakes().await;
    assert_eq!(engine.sent.lock().unwrap()[0].0, "ses_before");
    assert!(home.left("bot_ada").is_empty());
}

#[tokio::test]
async fn a_repeating_one_still_waiting_from_last_time_isnt_sent_again() {
    let home = home();
    home.bot("bot_ada", "ses_ada", &[wake(&format!("{}-Ab1-30m", NOW - 5), "Check")]);
    let previous = format!("{}-Ab1-30m", NOW - 5 - 1800);
    // The previous occurrence of this very series was accepted and remains queued.
    home.places.database.write(|tables| tables.put_sent("bot_ada", &Sent {
        letters: "Ab1".into(), name: previous.clone(), delivery: previous.clone(), session: "ses_ada".into(), made: 1, at: 2,
    })).unwrap();
    let engine = Stand { inbox: vec![("ses_ada".into(), previous)], ..Stand::default() };
    home.round(&engine, NOW).wakes().await;
    assert!(engine.sent.lock().unwrap().is_empty());
    assert_eq!(home.left("bot_ada"), [format!("{}-Ab1-30m", NOW - 5 + 1_800)]);
}

/// The last of a repeating one was cut off, and its agent is still to be asked about it: the next round
/// waits for that, and nothing else of the same bot does.
#[tokio::test]
async fn one_whose_last_is_still_asked_about_holds_up_no_other() {
    let home = home();
    let (often, last) = (format!("{}-Ab1-30m", NOW - 5), format!("{}-Ab1-30m", NOW - 5 - 1800));
    home.bot("bot_ada", "ses_ada", &[wake(&often, "Check"), wake(&format!("{}-Cd2", NOW - 4), "Once")]);
    home.places.database.write(|tables| tables.put_sent("bot_ada", &Sent {
        letters: "Ab1".into(), name: last.clone(), delivery: last.clone(), session: "ses_ada".into(), made: 1, at: 2,
    })).unwrap();
    let engine = Stand { asking: Mutex::new(vec![last]), ..Stand::default() };
    let said = || engine.sent.lock().unwrap().iter().map(|told| told.1.clone()).collect::<Vec<_>>();
    assert!(!home.round(&engine, NOW).wakes().await, "the answer comes at any moment");
    assert_eq!((said(), home.left("bot_ada")), (vec!["Once".to_owned()], vec![often]));
    assert!(home.round(&engine, NOW + 60).wakes().await, "an agent that doesn't answer isn't looked at every few seconds");
    assert_eq!(home.place("bot_ada").unwrap().retry, None);
    engine.asking.lock().unwrap().clear();
    home.round(&engine, NOW + 60).wakes().await;
    assert_eq!(said(), ["Once", "Check"]);
}

/// Stop ends a conversation's wake-ups without waiting: one just being looked at doesn't come back.
#[tokio::test]
async fn one_cancelled_as_its_last_is_looked_for_is_neither_sent_nor_kept() {
    let home = home();
    home.chat("ses_a", &[wake(&format!("{}-Ab1-30m", NOW - 5), "Check")]);
    let last = format!("{}-Ab1-30m", NOW - 1_805);
    home.places.database.write(|tables| tables.put_sent("ses_a", &Sent {
        letters: "Ab1".into(), name: last.clone(), delivery: last, session: "ses_a".into(), made: 1, at: 2,
    })).unwrap();
    let engine = engine_with(&[("ses_a", json!({"id": "ses_a"}))]);
    let round = home.round(&engine, NOW);
    let place = home.place("ses_a").unwrap();
    let due = home.places.database.read(|tables| tables.wake("ses_a", "Ab1")).unwrap().unwrap();
    home.meanwhile(&engine, |tables| tables.cancel_all("ses_a"));
    assert!(matches!(round.send(&place, "ses_a", &due).await.unwrap(), Went::Settled));
    assert!(engine.sent.lock().unwrap().is_empty() && home.left("ses_a").is_empty());
}

/// A move or the person holds a place as its conversation is looked up: that hold stays.
#[tokio::test]
async fn a_hold_set_as_its_conversation_is_looked_up_stays() {
    for (was, now, archived) in [(Some("archived"), "moving:mov_abc", false), (Some("archived"), "paused", false), (None, "moving:mov_abc", true)] {
        let home = home();
        home.chat("ses_a", &[wake(&format!("{}-Ab1", NOW - 5), "Hi")]);
        home.hold("ses_a", was);
        let engine = engine_with(&[("ses_a", json!({"id": "ses_a", "metadata": {"kuvo.archived": archived}}))]);
        home.meanwhile(&engine, move |tables| tables.put_place(&Place { hold: Some(now.into()), ..tables.place("ses_a")?.unwrap() }));
        home.round(&engine, NOW).wakes().await;
        assert_eq!(home.place("ses_a").unwrap().hold.as_deref(), Some(now));
        assert!(engine.sent.lock().unwrap().is_empty() && home.left("ses_a").len() == 1);
    }
}

/// A bot that just came back with its own keeps them beside those of its subagent.
#[tokio::test]
async fn a_bots_own_are_taken_in_before_its_subagents() {
    for trial in [false, true] {
        let home = home();
        if !trial {
            from_files::settle(home.root.path(), 0, &from_files::take_in(home.root.path(), 0).unwrap()).unwrap();
        }
        home.chat("ses_child", &[wake(&format!("{}-Ab3", NOW + 900), "Later")]);
        let folder = home.bot("bot_ada", "ses_ada", &[]);
        home.places.database.write(|tables| tables.remove_place("bot_ada")).unwrap();
        kept::Contents { wakes: vec![wake(&format!("{}-Own", NOW + 600), "Mine")], ..Default::default() }.save(&folder).unwrap();
        home.round(&engine_with(&[("ses_child", json!({"id": "ses_child", "parentID": "ses_ada"}))]), NOW).wakes().await;
        assert_eq!(home.left("bot_ada"), [format!("{}-Own", NOW + 600), format!("{}-Ab3", NOW + 900)], "on trial: {trial}");
    }
}

/// A subagent's wait where they are while the conversation that started it moves away.
#[tokio::test]
async fn a_subagents_are_not_given_to_one_that_moves() {
    let home = home();
    home.chat("ses_child", &[wake(&format!("{}-Ab3", NOW + 900), "Later")]);
    home.chat("ses_parent", &[]);
    home.hold("ses_parent", Some("moving:mov_abc"));
    let engine = engine_with(&[("ses_child", json!({"id": "ses_child", "parentID": "ses_parent"})), ("ses_parent", json!({"id": "ses_parent"}))]);
    home.round(&engine, NOW).wakes().await;
    assert_eq!((home.left("ses_child").len(), home.left("ses_parent").len()), (1, 0));
    home.hold("ses_parent", None);
    home.round(&engine, NOW).wakes().await;
    assert_eq!((home.place("ses_child"), home.left("ses_parent").len()), (None, 1));
}

#[tokio::test]
async fn a_stopped_conversations_wake_up_waits_on_the_box() {
    let home = home();
    home.chat("ses_plan", &[wake(&format!("{}-Ab1", NOW - 5), "Hi")]);
    let mut engine = engine_with(&[("ses_plan", json!({"id": "ses_plan"}))]);
    engine.stopped.push("ses_plan".into());
    home.round(&engine, NOW).wakes().await;
    assert_eq!(engine.sent.lock().unwrap()[0].3, WakeDelivered::Held);
    assert!(home.left("ses_plan").is_empty());
}

#[tokio::test]
async fn gone_archived_and_subagents_places_settle() {
    let home = home();
    home.chat("ses_gone", &[wake(&format!("{}-Ab1", NOW - 5), "Hi")]);
    home.chat("ses_away", &[wake(&format!("{}-Ab2", NOW - 5), "Hi")]);
    home.chat("ses_child", &[wake(&format!("{}-Ab3", NOW + 900), "Later")]);
    home.bot("bot_ada", "ses_ada", &[]);
    let engine = engine_with(&[
        ("ses_away", json!({"id": "ses_away", "metadata": {"kuvo.archived": true}})),
        ("ses_child", json!({"id": "ses_child", "parentID": "ses_ada", "location": {"directory": "/moved"}})),
    ]);
    assert!(!home.round(&engine, NOW).wakes().await, "what the bot was given is looked at soon");
    assert!(engine.sent.lock().unwrap().is_empty());
    assert_eq!(home.place("ses_gone"), None);
    let trashed = kept::Contents::carried(&home.root.path().join(format!("trash/wakes-ses_gone-{NOW}")), "ses_gone").unwrap().unwrap();
    assert_eq!(trashed.wakes[0].note, "Hi");
    assert_eq!(home.place("ses_away").unwrap().hold.as_deref(), Some("archived"));
    assert_eq!(home.place("ses_child"), None);
    assert_eq!(home.left("bot_ada"), [format!("{}-Ab3", NOW + 900)], "a subagent's go to its bot");
    // Brought back: let go of, and sent.
    let engine = engine_with(&[("ses_away", json!({"id": "ses_away"}))]);
    home.round(&engine, NOW + 1).wakes().await;
    assert_eq!(home.place("ses_away").unwrap().hold, None);
    assert_eq!(engine.sent.lock().unwrap().len(), 1);
}

/// A subagent's go to the conversation that started it only once what that one has is known: a place
/// made for it before would pass for all of it.
#[tokio::test]
async fn a_subagents_wait_while_its_parents_cant_be_read() {
    for parent in ["ses_lead", "ses_ada"] {
        let home = home();
        fs::create_dir_all(home.places.bots.join("bot_ada")).unwrap();
        fs::write(home.places.bots.join("bot_ada/session"), "ses_ada").unwrap();
        fs::write(home.places.bots.join("bot_ada/bot.json"), json!({"kuvo": 1, "id": "bot_ada", "name": "Ada"}).to_string()).unwrap();
        home.chat("ses_child", &[wake(&format!("{}-Ab3", NOW - 5), "Now")]);
        let unread = |ids: &str| home.places.database.write(|tables| tables.put_state("unread", ids)).unwrap();
        unread(r#"["bot_ada","ses_lead"]"#);
        let engine = engine_with(&[("ses_child", json!({"id": "ses_child", "parentID": parent})), ("ses_lead", json!({"id": "ses_lead"}))]);
        assert!(home.round(&engine, NOW).wakes().await, "not looked at again at once");
        assert_eq!((home.place("ses_lead"), home.place("bot_ada"), home.left("ses_child").len()), (None, None, 1));
        unread("[]");
        home.round(&engine, NOW).wakes().await;
        home.round(&engine, NOW).wakes().await;
        assert_eq!(engine.sent.lock().unwrap()[0].0, parent);
    }
}

#[tokio::test]
async fn held_moving_and_restoring_places_wait() {
    let home = home();
    home.bot("bot_ada", "ses_ada", &[wake(&format!("{}-Ab1", NOW - 5), "Hi")]);
    home.hold("bot_ada", Some("moving:mov_abc"));
    let engine = engine_with(&[]);
    home.round(&engine, NOW).wakes().await;
    assert!(engine.sent.lock().unwrap().is_empty());
    assert_eq!(home.places.next_due().unwrap(), None);
    home.hold("bot_ada", None);
    assert_eq!(home.places.next_due().unwrap(), Some(NOW - 5));
    fs::create_dir_all(home.root.path().join("backup")).unwrap();
    fs::write(home.root.path().join("backup/restoring"), "").unwrap();
    home.round(&engine, NOW).wakes().await;
    assert!(engine.sent.lock().unwrap().is_empty());
}

#[cfg(unix)]
#[tokio::test]
async fn a_watch_wakes_its_conversation_once_a_change_is_seen_twice() {
    let home = home();
    let folder = home.bot("bot_ada", "ses_ada", &[]);
    home.put_watch("bot_ada", &watch("cat value"));
    fs::write(folder.join("directory"), "/nowhere").unwrap();
    fs::write(folder.join("value"), "one").unwrap();
    let engine = engine_for("ses_ada");
    let env = check::environment();
    // The first reading is what it heard.
    home.round(&engine, NOW).watches(&env).await;
    assert_eq!(home.watch("bot_ada").reading.last, Some(check::sum("one")));
    fs::write(folder.join("value"), "two").unwrap();
    // A change seen once is looked at again two minutes later.
    home.round(&engine, NOW + 300).watches(&env).await;
    assert_eq!(home.watch("bot_ada").next, NOW + 420);
    assert!(engine.sent.lock().unwrap().is_empty());
    home.round(&engine, NOW + 420).watches(&env).await;
    let sent = engine.sent.lock().unwrap().clone();
    assert_eq!(
        sent[0].1,
        "Tell me\n\nYour watch (Wt1, every 5m) saw a change. Its check, cat value, now prints:\ntwo"
    );
    let told = home.watch("bot_ada");
    assert_eq!((told.reading.last, told.reading.alert, told.next), (Some(check::sum("two")), None, NOW + 600));
}

/// A watch cancelled while its check ran stays cancelled.
#[cfg(unix)]
#[tokio::test]
async fn a_watch_cancelled_during_its_check_is_not_brought_back() {
    let home = home();
    let folder = home.bot("bot_ada", "ses_ada", &[]);
    home.put_watch("bot_ada", &watch("touch started; while [ ! -e go ]; do sleep 0.05; done; echo done"));
    let engine = engine_for("ses_ada");
    let env = check::environment();
    let cancelled = async {
        while !folder.join("started").exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        home.places.database.write(|tables| tables.remove_watch("bot_ada", "Wt1")).unwrap();
        fs::write(folder.join("go"), "").unwrap();
    };
    let round = home.round(&engine, NOW);
    tokio::join!(round.watches(&env), cancelled);
    assert!(home.places.database.read(|tables| tables.watches("bot_ada")).unwrap().is_empty());
}

#[cfg(unix)]
#[tokio::test]
async fn a_watch_whose_check_prints_something_new_every_run_is_paused_and_its_conversation_told_why() {
    let home = home();
    let folder = home.bot("bot_ada", "ses_ada", &[]);
    home.put_watch("bot_ada", &Watch { note: "Tell me when the deploy is done".into(), ..watch("cat value") });
    let engine = engine_for("ses_ada");
    let env = check::environment();
    // Like a page with a clock on it: each run prints something it didn't before.
    for (now, value) in [(NOW, "10:00"), (NOW + 300, "10:05"), (NOW + 420, "10:07")] {
        fs::write(folder.join("value"), value).unwrap();
        home.round(&engine, now).watches(&env).await;
        assert!(engine.sent.lock().unwrap().is_empty(), "a change that doesn't hold isn't one ({value})");
    }
    fs::write(folder.join("value"), "10:09").unwrap();
    home.round(&engine, NOW + 540).watches(&env).await;
    let sent = engine.sent.lock().unwrap().clone();
    assert_eq!(sent.len(), 1);
    assert_eq!(
        sent[0].1,
        "Your watch (Wt1, every 5m) is paused: its check, cat value, printed something different on each of its last 3 runs, so a real change can't be told apart. Make the check print only what you watch, then cancel Wt1 and set it again. It was for: Tell me when the deploy is done\nIt now prints:\n10:09"
    );
    // Paused, it isn't run again.
    fs::write(folder.join("value"), "10:20").unwrap();
    home.round(&engine, NOW + 1200).watches(&env).await;
    assert_eq!(engine.sent.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_saved_watch_alert_is_replayed_before_its_future_check() {
    let home = home();
    home.bot("bot_ada", "ses_ada", &[]);
    let alert = Alert { id: "restored".into(), sum: check::sum("changed"), message: "A kept alert".into(), observation: None, sending: None };
    let reading = kept::Reading { alert: Some(alert.clone()), ..Default::default() };
    home.put_watch("bot_ada", &Watch { next: NOW + 300, reading, ..watch("echo unchanged") });
    let engine = engine_for("ses_ada");
    home.round(&engine, NOW).watches(&check::environment()).await;
    assert_eq!(engine.sent.lock().unwrap()[0].1, alert.message);
    let told = home.watch("bot_ada");
    assert_eq!((told.reading.last, told.reading.alert, told.next), (Some(alert.sum), None, NOW + 300));
}

#[cfg(unix)]
#[tokio::test]
async fn an_edit_without_a_changed_watch_result_does_not_wake_the_conversation() {
    let home = home();
    let folder = home.bot("bot_ada", "ses_ada", &[]);
    home.put_watch("bot_ada", &watch("head -n 1 value"));
    fs::write(folder.join("value"), "same result\nold file contents").unwrap();
    let engine = engine_for("ses_ada");
    let env = check::environment();
    home.round(&engine, NOW).watches(&env).await;
    fs::write(folder.join("value"), "same result\nnew file contents").unwrap();
    home.round(&engine, NOW + 300).watches(&env).await;
    assert!(engine.sent.lock().unwrap().is_empty());
    fs::write(folder.join("value"), "new result\nnew file contents").unwrap();
    home.round(&engine, NOW + 600).watches(&env).await;
    home.round(&engine, NOW + 720).watches(&env).await;
    assert_eq!(engine.sent.lock().unwrap().len(), 1);
    assert!(engine.sent.lock().unwrap()[0].1.contains("new result"));
}

/// Each time a watch fires it goes by what its conversation may do on its own here then: on a computer
/// that doesn't allow its Full Access (it moved there, or it was turned off), or once it asks first,
/// its check waits, its conversation hears once why, and it goes on by itself.
#[cfg(unix)]
#[tokio::test]
async fn a_watch_runs_only_while_its_conversation_may_run_its_check_on_its_own() {
    let env = check::environment();
    for (bot, first) in [(false, "asks"), (true, "asks"), (false, "off"), (true, "refused")] {
        let home = home();
        let folder = home.root.path().join("work");
        fs::create_dir_all(&folder).unwrap();
        let id = if bot { "bot_ada" } else { "ses_ada" };
        if bot {
            fs::write(home.bot(id, "ses_ada", &[]).join("directory"), folder.to_str().unwrap()).unwrap();
        } else {
            home.keep(Place { id: id.into(), session: Some(id.into()), directory: folder.to_str().unwrap().into(), ..Place::default() }, &[]);
        }
        home.put_watch(id, &watch("echo ran >> ran; echo same"));
        let runs = || fs::read_to_string(folder.join("ran")).unwrap_or_default().lines().count();
        let rules = |rules: Value| kuvo_store::settings::save(home.root.path(), json!({"permissions": rules}).as_object().unwrap()).unwrap();
        rules(json!([]));
        let mut engine = engine_for("ses_ada");
        match first {
            "asks" => { engine.sessions.insert("ses_ada".into(), in_mode("ses_ada", "askFirst")); }
            "off" => full_access(home.root.path(), false),
            _ => rules(json!([{"action": "shell", "resource": "echo *", "effect": "deny"}])),
        }
        for now in [NOW, NOW + 60, NOW + 300, NOW + 600] {
            home.round(&engine, now).watches(&env).await;
        }
        assert_eq!(runs(), 0, "{id} {first}");
        let sent = engine.sent.lock().unwrap().clone();
        assert_eq!(sent.len(), 1, "told once: {id} {first}");
        assert!(sent[0].1.starts_with("Your watch (Wt1, every 5m) is paused: ") && sent[0].1.contains("goes on by itself") && sent[0].1.contains("Tell me"), "{}", sent[0].1);
        assert_eq!(home.watch(id).reading.last.as_deref().unwrap_or_default(), "", "nothing was read");

        engine.sessions.insert("ses_ada".into(), in_mode("ses_ada", "fullAccess"));
        full_access(home.root.path(), true);
        rules(json!([]));
        home.round(&engine, NOW + 900).watches(&env).await;
        assert_eq!((runs(), home.watch(id).reading.waits, home.watch(id).reading.last), (1, None, Some(check::sum("same"))), "{id} {first}");
        // It's told again should it have to wait again.
        full_access(home.root.path(), false);
        home.round(&engine, NOW + 1200).watches(&env).await;
        assert_eq!((runs(), engine.sent.lock().unwrap().len()), (1, 2), "{id} {first}");
    }
}

/// One the person was asked about runs in Ask First too, on this computer; a rule that refuses its
/// check still does, and taken along to another computer, nobody was asked there.
#[cfg(unix)]
#[tokio::test]
async fn a_watch_the_person_was_asked_about_runs_where_they_were() {
    let env = check::environment();
    let home = home();
    home.chat("ses_ada", &[]);
    let engine = engine_with(&[("ses_ada", in_mode("ses_ada", "askFirst"))]);
    let yes = home.yes("ses_ada", &engine.sessions["ses_ada"], "echo same").await;
    assert!(yes.is_some());
    home.put_watch("ses_ada", &Watch { reading: kept::Reading { consent: yes.clone(), ..Default::default() }, ..watch("echo same") });
    home.round(&engine, NOW).watches(&env).await;
    assert_eq!((home.watch("ses_ada").reading.last, home.watch("ses_ada").reading.consent), (Some(check::sum("same")), yes));
    kuvo_store::settings::save(home.root.path(), json!({"permissions": [{"action": "shell", "resource": "echo *", "effect": "deny"}]}).as_object().unwrap()).unwrap();
    home.round(&engine, NOW + 300).watches(&env).await;
    assert_eq!(home.watch("ses_ada").reading.waits, Some(Waits::Refused));

    let (carried, all) = (tempfile::tempdir().unwrap(), home.places.database.read(|tables| tables.all("ses_ada")).unwrap().unwrap());
    all.for_another_computer().save(carried.path()).unwrap();
    let there = kept::Contents::carried(carried.path(), "ses_ada").unwrap().unwrap();
    assert_eq!((there.watches[0].check.as_str(), there.watches[0].reading.consent.clone(), there.watches[0].reading.waits), ("echo same", None, None));
}

/// What the person allows stays, also while a round is at the watches: as another's check runs, as
/// its own is looked at, and as its own runs.
#[cfg(unix)]
#[tokio::test]
async fn what_is_allowed_during_a_round_stays() {
    let env = check::environment();
    let home = home();
    let folder = home.bot("bot_ada", "ses_ada", &[]);
    let mut session = in_mode("ses_ada", "askFirst");
    session["directory"] = json!(folder);
    let engine = engine_with(&[("ses_ada", session.clone())]);
    let slow = "touch started; while [ ! -e go ]; do sleep 0.05; done; echo done";
    let with = |letters: &str, check: &str, consent: Option<String>, waits: Option<Waits>| Watch {
        letters: letters.into(), reading: kept::Reading { consent, waits, ..Default::default() }, ..watch(check)
    };
    // (As `Wakes::allow_watch` keeps it.)
    let allow = |letters: &'static str, yes: Option<String>| move |tables: &kept::Tables<'_>| {
        let mut watch = tables.watch("bot_ada", letters)?.unwrap();
        watch.reading.consent = yes;
        if watch.reading.waits.take().is_some() { (watch.reading.alert, watch.next) = (None, NOW); }
        tables.put_watch("bot_ada", &watch)
    };
    let kept = |letters: &str| home.places.database.read(|tables| tables.watch("bot_ada", letters)).unwrap().unwrap();
    let (first, second) = (home.yes("bot_ada", &session, slow).await, home.yes("bot_ada", &session, "echo two").await);
    home.put_watch("bot_ada", &with("Wt1", slow, first, None));
    home.put_watch("bot_ada", &with("Wt2", "echo two", None, Some(Waits::Asks)));
    let meanwhile = async {
        while !folder.join("started").exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        home.places.database.write(allow("Wt2", second.clone())).unwrap();
        home.places.database.write(allow("Wt1", Some("a later yes".into()))).unwrap();
        fs::write(folder.join("go"), "").unwrap();
    };
    let round = home.round(&engine, NOW);
    tokio::join!(round.watches(&env), meanwhile);
    let (one, two) = (kept("Wt1").reading, kept("Wt2").reading);
    assert_eq!((two.last, two.consent, two.waits), (Some(check::sum("two")), second.clone(), None));
    assert_eq!((one.last, one.consent.as_deref()), (Some(check::sum("done")), Some("a later yes")));
    assert!(engine.sent.lock().unwrap().is_empty(), "nothing waits");

    home.places.database.write(|tables| tables.remove_watch("bot_ada", "Wt1")).unwrap();
    home.put_watch("bot_ada", &with("Wt2", "echo two", None, Some(Waits::Asks)));
    home.meanwhile(&engine, allow("Wt2", second.clone()));
    home.round(&engine, NOW).watches(&env).await;
    assert_eq!((kept("Wt2").reading.consent, kept("Wt2").reading.waits, kept("Wt2").next), (second, None, NOW));
    home.round(&engine, NOW).watches(&env).await;
    assert_eq!(kept("Wt2").reading.last, Some(check::sum("two")));
}

/// A conversation that can't be read just now says nothing of its mode: its watch waits a round.
#[cfg(unix)]
#[tokio::test]
async fn a_watch_waits_while_its_conversation_cant_be_read() {
    let home = home();
    home.bot("bot_ada", "ses_ada", &[]);
    home.put_watch("bot_ada", &watch("echo same"));
    let mut engine = engine_for("ses_ada");
    engine.down = true;
    home.round(&engine, NOW).watches(&check::environment()).await;
    assert_eq!(home.watch("bot_ada"), watch("echo same"));
    engine.down = false;
    home.round(&engine, NOW).watches(&check::environment()).await;
    assert!(home.watch("bot_ada").reading.last.is_some());
}

/// Their yes was to one command in one folder, for the rules that asked: a rule about it that's new
/// asks again, and what it last heard stays meanwhile.
#[cfg(unix)]
#[tokio::test]
async fn a_new_rule_about_an_allowed_check_asks_again() {
    let env = check::environment();
    for (approval, effect) in [("fullAccess", "deny"), ("fullAccess", "ask"), ("askFirst", "deny"), ("askFirst", "ask")] {
        let home = home();
        let folder = home.bot("bot_ada", "ses_ada", &[]);
        let mut session = in_mode("ses_ada", approval);
        session["directory"] = json!(folder);
        let engine = engine_with(&[("ses_ada", session.clone())]);
        let settings = |permissions: Value| kuvo_store::settings::save(home.root.path(), json!({"permissions": permissions}).as_object().unwrap()).unwrap();
        settings(json!([]));
        let consent = home.yes("bot_ada", &session, "echo ran >> ran").await;
        assert_eq!(consent.is_some(), approval == "askFirst");
        home.put_watch("bot_ada", &Watch { reading: kept::Reading { consent, ..Default::default() }, ..watch("echo ran >> ran") });
        let runs = || fs::read_to_string(folder.join("ran")).unwrap_or_default().lines().count();
        home.round(&engine, NOW).watches(&env).await;
        let last = home.watch("bot_ada").reading.last;
        assert_eq!((runs(), last.is_some()), (1, true));
        settings(json!([{"action": "shell", "resource": "echo ran*", "effect": effect}]));
        for time in [NOW + 300, NOW + 600] {
            home.round(&engine, time).watches(&env).await;
            let kept = home.watch("bot_ada").reading;
            assert_eq!((runs(), &kept.last, engine.sent.lock().unwrap().len()), (1, &last, 1), "{approval} {effect}");
            assert_eq!(kept.waits, Some(if effect == "deny" { Waits::Refused } else { Waits::Ruled }));
        }
        settings(json!([]));
        home.round(&engine, NOW + 900).watches(&env).await;
        assert_eq!((runs(), home.watch("bot_ada").reading.waits, engine.sent.lock().unwrap().len()), (2, None, 1));
    }
}
