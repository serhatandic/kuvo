//! What the search keeps, over conversations held in memory: the answers are those of reading each
//! one, whatever became of the file.

use super::*;
use crate::{AgentSessionRow, MessageVisitor, SearchFound, agent_sessions::{AgentCall, AgentSessionRead}, search::words_around};
use serde_json::{Map, json};
use std::{
    collections::BTreeMap,
    sync::{Arc, atomic::{AtomicUsize, Ordering}},
};

/// Conversations: when each was changed, and what was said in it.
#[derive(Default)]
struct Said {
    all: Mutex<BTreeMap<String, (u64, Vec<String>)>>,
    reads: AtomicUsize,
    /// How long each takes to read.
    slow: Mutex<Duration>,
    /// How often each can't be read yet.
    busy: Mutex<BTreeMap<String, u32>>,
    /// One whose read stops halfway: told once it has begun, and waits to go on.
    held: Mutex<Option<(String, Arc<Notify>, Arc<Notify>)>>,
}

impl Said {
    fn say(&self, id: &str, updated: u64, said: &str) {
        self.all.lock().unwrap().insert(id.into(), (updated, vec![said.into()]));
    }

    fn header(id: &str, updated: u64) -> Map<String, Value> {
        let Value::Object(header) = json!({ "id": id, "title": id, "time": { "updated": updated } }) else { unreachable!() };
        header
    }
}

impl AgentSessionSource for Said {
    fn inventory(&self) -> AgentSessionRead<'_> {
        let all = self.all.lock().unwrap();
        let rows = all.iter().map(|(id, (updated, _))| AgentSessionRow { header: Self::header(id, *updated), running: false }).collect();
        Box::pin(async { Ok(rows) })
    }

    fn session<'a>(&'a self, id: &'a str) -> AgentCall<'a, Option<Map<String, Value>>> {
        Box::pin(async move { Ok(self.all.lock().unwrap().get(id).map(|(updated, _)| Self::header(id, *updated))) })
    }

    fn visit_messages<'a>(&'a self, id: &'a str, _quiet: bool, mut visit: MessageVisitor) -> AgentCall<'a, Option<()>> {
        Box::pin(async move {
            self.reads.fetch_add(1, Ordering::Relaxed);
            let Some((_, said)) = self.all.lock().unwrap().get(id).cloned() else { return Ok(None) };
            let slow = *self.slow.lock().unwrap();
            tokio::time::sleep(slow).await;
            if let Some(busy) = self.busy.lock().unwrap().get_mut(id).filter(|busy| **busy > 0) {
                *busy -= 1;
                return Err(io::ErrorKind::WouldBlock.into());
            }
            for text in said {
                visit(json!({ "type": "user", "text": text }));
            }
            let held = self.held.lock().unwrap().clone().filter(|(held, ..)| held == id);
            if let Some((_, begun, go_on)) = held {
                begun.notify_one();
                go_on.notified().await;
            }
            Ok(Some(()))
        })
    }
}

fn engine(home: &Path, said: &Arc<Said>) -> Engine {
    Engine::new(home.to_owned(), Default::default()).unwrap().with_agent_sessions(said.clone())
}

async fn found(engine: &Engine, words: &str) -> Vec<(String, String)> {
    // (Asked again until it's complete, as the app does: a slow disk takes longer than one ask has.)
    let mut found = whole(engine, words).await;
    for _ in 0..30 {
        if !found.incomplete {
            break;
        }
        found = whole(engine, words).await;
    }
    assert!(!found.incomplete, "{words}");
    found.results.into_iter().map(|row| (row.session, row.snippet)).collect()
}

async fn whole(engine: &Engine, words: &str) -> SearchFound {
    engine.search_conversations(words, 50).await.unwrap_or_else(|_| panic!("{words} couldn't be searched"))
}

/// Whether any of the file and its log has `bytes`.
fn on_disk(home: &Path, bytes: &str) -> bool {
    let folder = home.join("search-index");
    std::fs::read_dir(folder).unwrap().any(|file| {
        let file = std::fs::read(file.unwrap().path()).unwrap();
        file.windows(bytes.len()).any(|some| some == bytes.as_bytes())
    })
}

async fn until(what: &str, mut done: impl FnMut() -> bool) {
    for _ in 0..2_000 {
        if done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("{what}");
}

/// Made-up talk of a few words in several scripts, the same each time.
fn talk(seed: &mut u64) -> String {
    const WORDS: &[&str] = &[
        "the", "login", "button", "Résumé", "İstanbul", "검색", "結果", "☕", "👩‍💻", "a", "é", "x_y", "\"quoted\"", "don't", "AND", "100%", "**bold**",
        "naïve", "ﬁle", "ΣΊΣΥΦΟΣ", "zero\0inside", "kuvo_store::files", "\n\n", "…",
    ];
    let mut next = || {
        *seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (*seed >> 33) as usize
    };
    (0..12).map(|_| WORDS[next() % WORDS.len()]).collect::<Vec<_>>().join(" ")
}

#[tokio::test]
async fn it_answers_as_reading_every_conversation_does() {
    let (home, said) = (tempfile::tempdir().unwrap(), Arc::new(Said::default()));
    let mut seed = 7;
    for at in 0..300 {
        said.say(&format!("ses_{at}"), 1_000 + at % 90, &talk(&mut seed));
    }
    let engine = engine(home.path(), &said);
    let mut asked: Vec<String> = ["a", "é", "e", "☕", "👩", "검", "검색", "the", "resume", "RÉSUMÉ", "istanbul", "\"quoted\"", "don't", "AND", "and", "100%",
        "*", "zero\0in", "\0", "0", "inside", "file", "σίσυφος", "store::", "login button", "the login button", "nothing like it", "x_y a", "結果 ☕"]
        .map(str::to_owned).into();
    // (And sentences there are, across its lines, and others that nearly are.)
    for _ in 0..60 {
        let text = talk(&mut seed);
        asked.push(text.chars().skip(3).take(9).collect());
    }
    let all: Vec<_> = said.all.lock().unwrap().values().cloned().map(|(_, said)| said[0].clone()).collect();
    asked.extend(all.iter().step_by(9).map(|text| text.chars().skip(5).take(25).collect::<String>()));
    let mut hits = 0;
    for words in asked.iter().filter(|words| !words.trim().is_empty()) {
        // The one changed last first, and by ID where that's the same.
        let mut expected: Vec<_> = said.all.lock().unwrap().iter()
            .filter_map(|(id, (updated, said))| Some((*updated, id.clone(), words_around(said[0].trim(), words)?)))
            .collect();
        expected.sort_by_key(|(updated, ..)| std::cmp::Reverse(*updated));
        expected.truncate(50);
        let expected: Vec<_> = expected.into_iter().map(|(_, id, snippet)| (id, snippet)).collect();
        hits += expected.len();
        assert_eq!(found(&engine, words).await, expected, "{words:?}");
    }
    assert!(hits > 1_000);
    assert_eq!(said.reads.load(Ordering::Relaxed), 300, "each was read once");
    // A changed one is read again, and only that.
    said.say("ses_5", 5_000, "Only the zebra now.");
    assert_eq!(found(&engine, "zebra").await, [("ses_5".to_owned(), "Only the zebra now.".to_owned())]);
    assert!(found(&engine, "zebra crossing").await.is_empty());
    assert_eq!(said.reads.load(Ordering::Relaxed), 301);
}

#[tokio::test]
async fn a_file_thats_damaged_missing_or_another_versions_is_made_again() {
    let (home, said) = (tempfile::tempdir().unwrap(), Arc::new(Said::default()));
    let mut seed = 3;
    for at in 0..40 {
        said.say(&format!("ses_{at}"), at, &format!("{} pelican{at}", talk(&mut seed)));
    }
    let file = home.path().join("search-index/conversations.sqlite");
    let harms: [(&str, &dyn Fn()); 5] = [
        ("missing", &|| std::fs::remove_dir_all(file.parent().unwrap()).unwrap()),
        ("cut short", &|| std::fs::OpenOptions::new().write(true).open(&file).unwrap().set_len(5_000).unwrap()),
        ("not a database", &|| std::fs::write(&file, "nothing of the kind".repeat(500)).unwrap()),
        ("emptied", &|| std::fs::write(&file, "").unwrap()),
        ("a newer version's", &|| Connection::open(&file).unwrap().pragma_update(None, "user_version", VERSION + 1).unwrap()),
    ];
    let first = engine(home.path(), &said);
    assert_eq!(found(&first, "pelican").await.len(), 40);
    drop(first);
    for (at, (harm, done)) in harms.iter().enumerate() {
        done();
        let engine = self::engine(home.path(), &said);
        assert_eq!(found(&engine, "pelican7").await.len(), 1, "{harm}");
        assert_eq!(found(&engine, "pelican").await.len(), 40, "{harm}");
        assert_eq!(said.reads.load(Ordering::Relaxed), 40 * (at + 2), "{harm}");
    }
    #[cfg(unix)]
    for private in [file.parent().unwrap(), &file] {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(private).unwrap().permissions().mode() & 0o077, 0, "{}", private.display());
    }
    // Begun anew under a search on its way: another conversation has a number it knows by now.
    let engine = self::engine(home.path(), &said);
    assert_eq!(found(&engine, "pelican3").await[0].0, "ses_39");
    let words = &engine.search_words;
    let (session, n) = words.with(|db| Ok(all(db)?.into_iter().next().map(|(session, kept)| (session, kept.n)).unwrap())).unwrap();
    *words.held.lock().unwrap() = None;
    sqlite::remove_derived(&file).unwrap();
    words.with(|db| (0..=n).try_for_each(|at| save(db, &format!("ses_other{at}"), 1, "somebody else's").map(|_| ()))).unwrap();
    assert_eq!(words.with(|db| text(db, &session, n)).unwrap(), None);
    drop(engine);
    // Damaged under a box that runs: its pages, which the next search reads.
    let engine = self::engine(home.path(), &said);
    assert_eq!(found(&engine, "pelican").await.len(), 40);
    engine.search_words.with(|db| sqlite::empty_log(db)).unwrap();
    engine.search_words.with(|db| db.execute_batch("PRAGMA cache_size=0; PRAGMA shrink_memory")).unwrap();
    let size = std::fs::metadata(&file).unwrap().len() as usize;
    let mut bytes = std::fs::read(&file).unwrap();
    bytes[4096..size].fill(0xa5);
    std::fs::write(&file, bytes).unwrap();
    assert_eq!(found(&engine, "pelican").await.len(), 40);
}

#[tokio::test]
async fn a_deleted_conversations_words_are_gone_from_the_file_even_while_its_read() {
    let (home, said) = (tempfile::tempdir().unwrap(), Arc::new(Said::default()));
    let mut seed = 11;
    for at in 0..50 {
        said.say(&format!("ses_{at}"), at, &talk(&mut seed));
    }
    // (Letters nothing else has, so its trigrams are known too.)
    said.say("ses_secret", 100, "Tell nobody of the zanzibarquux ꙮꙮꙮꙮ here.");
    let engine = engine(home.path(), &said);
    assert_eq!(found(&engine, "ꙮꙮꙮ").await.len(), 1);
    assert!(on_disk(home.path(), "zanzibarquux") && on_disk(home.path(), "ꙮ"));
    let old = home.path().join("search");
    std::fs::create_dir(&old).unwrap();
    std::fs::write(old.join("agents.ses_secret.json"), "zanzibarquux").unwrap();
    said.all.lock().unwrap().remove("ses_secret");
    engine.forget_words("ses_secret");
    until("its words stayed", || !on_disk(home.path(), "zanzibarquux") && !on_disk(home.path(), "ꙮ")).await;
    assert!(!old.join("agents.ses_secret.json").exists());
    assert!(found(&engine, "zanzibarquux").await.is_empty());

    // Deleted after its read began: what was read is let go of.
    let (begun, go_on) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    *said.held.lock().unwrap() = Some(("ses_secret".into(), begun.clone(), go_on.clone()));
    said.say("ses_secret", 200, "Tell nobody of the zanzibarquux ꙮꙮꙮꙮ here.");
    let reading = tokio::spawn({
        let engine = engine.clone();
        async move { whole(&engine, "the").await }
    });
    begun.notified().await;
    said.all.lock().unwrap().remove("ses_secret");
    engine.forget_words("ses_secret");
    until("nothing took it out", || engine.search_words.reads().leaving.is_empty()).await;
    go_on.notify_one();
    reading.await.unwrap();
    *said.held.lock().unwrap() = None;
    assert!(!on_disk(home.path(), "zanzibarquux") && !on_disk(home.path(), "ꙮ"));
    // Nor does it come back where whoever searched left before what was read was kept.
    said.say("ses_secret", 250, "Tell nobody of the zanzibarquux ꙮꙮꙮꙮ here.");
    let reading = engine.search_words.read_begins();
    let (engine_here, (kept, waits)) = (engine.clone(), std::sync::mpsc::channel::<()>());
    let (holds, held) = tokio::sync::oneshot::channel();
    let holding = std::thread::spawn(move || {
        let mut holds = Some(holds);
        engine_here.search_words.with(|_| {
            let _ = holds.take().map(|holds| holds.send(()));
            waits.recv().unwrap();
            Ok(())
        })
    });
    held.await.unwrap();
    let mut keeping = Box::pin(engine.keep_words("ses_secret", 250, "zanzibarquux ꙮꙮꙮꙮ".into(), reading, false));
    assert!(futures_util::poll!(&mut keeping).is_pending());
    drop(keeping);
    said.all.lock().unwrap().remove("ses_secret");
    engine.forget_words("ses_secret");
    kept.send(()).unwrap();
    holding.join().unwrap().unwrap();
    until("a read went on", || engine.search_words.reads().open == 0 && engine.search_words.reads().leaving.is_empty()).await;
    until("its words came back", || !on_disk(home.path(), "zanzibarquux") && !on_disk(home.path(), "ꙮ")).await;

    // Back from another computer under the same ID, it's found again.
    said.say("ses_secret", 300, "Tell nobody of the zanzibarquux ꙮꙮꙮꙮ here.");
    assert_eq!(found(&engine, "zanzibarquux").await.len(), 1);
}

#[tokio::test]
async fn the_background_reads_the_rest_goes_on_after_a_restart_and_forgets_what_went_meanwhile() {
    let (home, said) = (tempfile::tempdir().unwrap(), Arc::new(Said::default()));
    let mut seed = 5;
    for at in 0..30 {
        said.say(&format!("ses_{at}"), at, &format!("{} heron{at}", talk(&mut seed)));
    }
    let old = home.path().join("search");
    std::fs::create_dir(&old).unwrap();
    std::fs::write(old.join("engine.ses_1.json"), "{}").unwrap();
    *said.slow.lock().unwrap() = Duration::from_millis(120);
    let first = engine(home.path(), &said);
    // A search answers with what it could read in its moment, the latest first, and says so.
    let some = whole(&first, "heron").await;
    assert!(some.incomplete && !some.results.is_empty() && some.results.len() < 30, "{}", some.results.len());
    assert_eq!(some.results[0].session, "ses_29");
    *said.slow.lock().unwrap() = Duration::from_millis(5);
    let round = tokio::spawn({
        let engine = first.clone();
        async move { engine.keep_search_words().await }
    });
    until("it read nothing on its own", || said.reads.load(Ordering::Relaxed) >= 20).await;
    round.abort();
    let _ = round.await;
    assert!(old.exists(), "before all is read");
    drop(first);
    until("its last read stayed open", || said.reads.load(Ordering::Relaxed) < 30).await;

    let before = said.reads.load(Ordering::Relaxed);
    said.all.lock().unwrap().remove("ses_29");
    let second = engine(home.path(), &said);
    second.search_words.wake();
    let round = tokio::spawn({
        let engine = second.clone();
        async move { engine.keep_search_words().await }
    });
    until("it never got to the end", || !old.exists()).await;
    let after = said.reads.load(Ordering::Relaxed);
    assert!(after - before <= 30 - before + 1, "{before} read before, {} after", after - before);
    assert!(!on_disk(home.path(), "heron29"), "deleted while the box didn't run");
    assert_eq!(found(&second, "heron").await.len(), 29);
    assert_eq!(said.reads.load(Ordering::Relaxed), after, "nothing was left to read");
    round.abort();
}

#[tokio::test]
async fn one_thats_busy_or_takes_long_is_said_to_be_missing_until_its_read() {
    let (home, said) = (tempfile::tempdir().unwrap(), Arc::new(Said::default()));
    for at in 0..5 {
        said.say(&format!("ses_{at}"), at, "A quiet cormorant.");
    }
    said.busy.lock().unwrap().insert("ses_3".into(), 1);
    let engine = engine(home.path(), &said);
    let some = whole(&engine, "cormorant").await;
    assert!(some.incomplete);
    assert_eq!(some.results.len(), 4);
    assert_eq!(found(&engine, "cormorant").await.len(), 5);
    // One that never can be read isn't waited for for ever.
    said.say("ses_3", 10, "A quiet cormorant.");
    said.busy.lock().unwrap().insert("ses_3".into(), 100);
    for again in 1..=TRIES {
        assert_eq!(whole(&engine, "cormorant").await.incomplete, again < TRIES, "{again}");
    }
    // One that takes longer than a search has: what's kept of it answers, and it goes on being read.
    said.busy.lock().unwrap().clear();
    said.say("ses_3", 20, "A loud heron.");
    *said.slow.lock().unwrap() = Duration::from_millis(1_500);
    let began = Instant::now();
    let some = whole(&engine, "heron").await;
    assert!(some.incomplete && some.results.is_empty() && began.elapsed() < Duration::from_millis(1_400), "{:?}", began.elapsed());
    let reads = said.reads.load(Ordering::Relaxed);
    tokio::time::sleep(Duration::from_millis(900)).await;
    assert_eq!(found(&engine, "heron").await.len(), 1);
    assert_eq!(said.reads.load(Ordering::Relaxed), reads);
}

#[tokio::test]
async fn the_background_leaves_one_at_work_to_the_search_until_its_quiet() {
    let (home, said) = (tempfile::tempdir().unwrap(), Arc::new(Said::default()));
    let now = kuvo_store::now_ms_u64();
    said.say("ses_done", now - 11 * 60_000, "A quiet cormorant.");
    said.say("ses_busy", now - 2 * 60_000, "A loud cormorant.");
    let engine = engine(home.path(), &said);
    let round = || async { engine.words_round(said.as_ref()).await.unwrap() };
    let Round::Done { again: Some(again) } = round().await else { panic!("it doesn't come back to it") };
    assert!((7 * 60..=8 * 60).contains(&again.as_secs()), "{again:?}");
    assert_eq!(said.reads.load(Ordering::Relaxed), 1);
    assert_eq!(found(&engine, "cormorant").await.len(), 2);
    assert_eq!(said.reads.load(Ordering::Relaxed), 2);
    said.say("ses_busy", now - 11 * 60_000, "A loud heron.");
    assert!(matches!(round().await, Round::Done { again: None }));
    assert_eq!(said.reads.load(Ordering::Relaxed), 3);
}

#[tokio::test]
async fn several_long_ones_at_work_dont_leave_a_search_incomplete_for_ever() {
    let (home, said) = (tempfile::tempdir().unwrap(), Arc::new(Said::default()));
    let go_on = |ask: u64| (0..6).for_each(|at| said.say(&format!("ses_{at}"), kuvo_store::now_ms_u64() + at, &format!("A loud cormorant, {ask}.")));
    let engine = engine(home.path(), &said);
    (0..6).for_each(|at| said.say(&format!("ses_{at}"), 1, "A quiet heron."));
    assert_eq!(found(&engine, "heron").await.len(), 6);
    let round = tokio::spawn({
        let engine = engine.clone();
        async move { engine.keep_search_words().await }
    });
    // Together they take longer to read than a search has, and all change before the next.
    *said.slow.lock().unwrap() = Duration::from_millis(400);
    go_on(0);
    assert!(whole(&engine, "cormorant").await.incomplete);
    let mut asks = 1;
    loop {
        tokio::time::sleep(Duration::from_millis(500)).await;
        go_on(asks);
        let some = whole(&engine, "cormorant").await;
        if !some.incomplete {
            assert_eq!(some.results.len(), 6, "all of them had it before it was asked for");
            break;
        }
        asks += 1;
        assert!(asks < 20, "still incomplete");
    }
    round.abort();
}

#[tokio::test]
async fn where_nothing_can_be_kept_every_conversation_is_still_read() {
    let (home, said) = (tempfile::tempdir().unwrap(), Arc::new(Said::default()));
    for at in 0..12 {
        said.say(&format!("ses_{at}"), at, "A quiet cormorant.");
    }
    *said.slow.lock().unwrap() = Duration::from_millis(110);
    // (A file where its folder should be.)
    std::fs::write(home.path().join("search-index"), "").unwrap();
    let engine = engine(home.path(), &said);
    assert_eq!(found(&engine, "cormorant").await.len(), 12);
}

#[tokio::test]
async fn what_older_releases_kept_of_deleted_ones_goes_as_the_background_begins() {
    let (home, said) = (tempfile::tempdir().unwrap(), Arc::new(Said::default()));
    for at in 0..20 {
        said.say(&format!("ses_{at}"), at, "A quiet cormorant.");
    }
    *said.slow.lock().unwrap() = Duration::from_millis(200);
    let old = home.path().join("search");
    std::fs::create_dir(&old).unwrap();
    for file in ["agents.ses_1", "agents.ses_child", "engine.ses_1"] {
        std::fs::write(old.join(format!("{file}.json")), "{}").unwrap();
    }
    let engine = engine(home.path(), &said);
    engine.search_words.wake();
    let round = tokio::spawn({
        let engine = engine.clone();
        async move { engine.keep_search_words().await }
    });
    until("they stayed", || !old.join("agents.ses_child.json").exists() && !old.join("engine.ses_1.json").exists()).await;
    assert!(old.join("agents.ses_1.json").exists() && said.reads.load(Ordering::Relaxed) < 20, "long before all are read");
    round.abort();
}

#[tokio::test]
async fn a_rental_offers_only_settled_rows_and_keeps_the_previous_text_for_an_edit() {
    let (home, said) = (tempfile::tempdir().unwrap(), Arc::new(Said::default()));
    let engine = engine(home.path(), &said);
    let _subscribed = engine.indexed_rounds();
    let changed = kuvo_store::now_ms_u64();
    said.say("ses_done", 1, "A settled fixture.");
    said.say("ses_work", changed, "A current fixture.");
    // An explicit search reads the busy one too. Only the settled one may travel.
    assert_eq!(found(&engine, "fixture").await.len(), 2);
    let catalog = engine.search_catalog().await.unwrap();
    assert_eq!(catalog.headers.len(), 2);
    assert_eq!(catalog.ready, [("ses_done".to_owned(), 1)].into());
    let first = engine.indexed_text("ses_done", 1, None).unwrap().unwrap().0;
    assert!(matches!(engine.words_round(said.as_ref()).await.unwrap(), Round::Done { again: Some(_) }));
    said.say("ses_done", 2, "An edited fixture.");
    engine.words_round(said.as_ref()).await.unwrap();
    assert!(engine.indexed_text("ses_done", 1, None).unwrap().is_none());
    let (next, was) = engine.indexed_text("ses_done", 2, Some(1)).unwrap().unwrap();
    assert_ne!(next, first);
    assert_eq!(was.as_ref(), Some(&first));
    assert_eq!(engine.indexed_text("ses_done", 2, Some(1)).unwrap().unwrap().1, None);
    said.all.lock().unwrap().remove("ses_done");
    engine.words_round(said.as_ref()).await.unwrap();
    assert!(engine.search_catalog().await.unwrap().ready.is_empty());
}
