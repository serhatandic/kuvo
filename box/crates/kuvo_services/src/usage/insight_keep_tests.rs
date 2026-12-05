//! Insights kept bounded (#5499), on a real index in a scratch home: every view and route answers
//! the same once usage older than a year is let go, including a turn that began before the cutoff;
//! a pass stopped after any batch leaves the index whole and a later one finishes it; a pass waits
//! while a turn runs; and the file is compacted only when enough of a big enough file is free.
//! The clock is the test's; nothing of ours is a stand-in.
use super::*;
use std::sync::atomic::Ordering;

const HOUR: i64 = 3_600_000;

struct Fixture {
    _home: tempfile::TempDir,
    service: Service,
    now: i64,
}

impl Fixture {
    fn cutoff(&self) -> i64 {
        self.now - KEEP
    }

    fn db(&self) -> Connection {
        self.service.open().unwrap()
    }

    fn count(&self, sql: &str) -> i64 {
        self.db().query_row(sql, [], |r| r.get(0)).unwrap()
    }

    /// What every Insights view and route answers, and the usage history the Usage page draws.
    fn views(&self) -> Value {
        let ask = |pairs: &[(&str, &str)]| {
            pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect::<BTreeMap<_, _>>()
        };
        let mut views = json!({});
        for period in ["7", "30", "90", "365"] {
            let base = [("period", period), ("zone", "Pacific/Kiritimati")];
            views[format!("overview {period}")] =
                self.service.view(ask(&base), View::Overview).unwrap();
            views[format!("sessions {period}")] =
                self.service.view(ask(&base), View::Sessions).unwrap();
            for session in ["ses_year", "ses_native_open", "ses_native_early"] {
                let mut detail = ask(&base);
                detail.insert("session".into(), session.into());
                views[format!("detail {period} {session}")] =
                    self.service.view(detail, View::Detail).unwrap();
            }
            for (filter, value) in [("bot", "bot_demo"), ("provider", "claude")] {
                let mut narrowed = ask(&base);
                narrowed.insert(filter.into(), value.into());
                views[format!("overview {period} {filter}")] =
                    self.service.view(narrowed, View::Overview).unwrap();
            }
            if period != "365" {
                for zone in ["UTC", "Pacific/Kiritimati", "Pacific/Pago_Pago"] {
                    let mut summary = self
                        .service
                        .summary(ask(&[("period", period), ("zone", zone)]))
                        .unwrap();
                    summary["data"]
                        .as_object_mut()
                        .unwrap()
                        .remove("asOf");
                    views[format!("summary {period} {zone}")] = summary;
                }
            }
        }
        let history = crate::usage::history::own(&self.db(), self.now, &BTreeMap::new()).unwrap();
        views["history"] = json!(format!("{history:?}"));
        views
    }

    /// Lets go of everything it can, a step at a time, as a pass does.
    fn keep(&self, bounds: Bounds) -> usize {
        let mut pass = Pass::default();
        let mut steps = 0;
        loop {
            match self.service.keep_step(self.now, &mut pass, bounds).unwrap() {
                Step::Done => return steps,
                Step::Worked => steps += 1,
                // (As after a long quiet.)
                Step::Rebuild => pass.may_rebuild = true,
            }
            assert!(steps < 10_000, "a pass never finished");
        }
    }

    /// Every row retention can let go, by kind.
    fn rows(&self) -> [i64; 4] {
        ["event", "native_step", "native_call", "native_price"]
            .map(|table| self.count(&format!("SELECT COUNT(*) FROM {table}")))
    }

    /// Nothing left half-gone: every price has its call and every step its record.
    fn whole(&self) {
        assert_eq!(
            self.count(
                "SELECT COUNT(*) FROM native_price p WHERE NOT EXISTS (SELECT 1 FROM native_call c
                 WHERE c.source=p.source AND c.position=p.position AND c.ordinal=p.ordinal)"
            ),
            0,
            "a price outlived its call"
        );
        assert_eq!(
            self.count(
                "SELECT COUNT(*) FROM native_call c WHERE NOT EXISTS (SELECT 1 FROM native_price p
                 WHERE c.source=p.source AND c.position=p.position AND c.ordinal=p.ordinal)"
            ),
            0,
            "a call lost its price"
        );
        assert_eq!(
            self.count(
                "SELECT COUNT(*) FROM native_step s WHERE NOT EXISTS (SELECT 1 FROM event e WHERE e.key=s.key)"
            ),
            0,
            "a step outlived its record"
        );
    }
}

/// The views read the clock: a test doesn't start in the minutes before a day turns over in any
/// zone it reads, so its "before" and "after" are the same days.
fn away_from_midnight() {
    for zone in ["UTC", "Pacific/Kiritimati", "Pacific/Pago_Pago"] {
        let now = Timestamp::now().to_zoned(TimeZone::get(zone).unwrap());
        let left = 86_400 - (now.hour() as i64 * 3600 + now.minute() as i64 * 60 + now.second() as i64);
        if left < 5 * 60 {
            std::thread::sleep(std::time::Duration::from_secs(left as u64 + 5));
        }
    }
}

fn usage(
    db: &Connection,
    seq: &mut u64,
    at: i64,
    key: &str,
    session: &str,
    computer: &str,
    extra: Value,
) {
    let mut body = json!({"key":key,"at":at,"session":session,"computer":computer,"provider":"claude",
        "account":format!("{computer}/claude-code"),"model":"claude-opus-4-6","title":format!("About {session}"),
        "agent":"build","skills":["review"],
        "tokens":{"input":100,"output":50,"cacheRead":400,"cacheWrite5m":10,"cacheWrite1h":0}});
    for (name, value) in extra.as_object().unwrap() {
        body[name] = value.clone();
    }
    let human = body["human"] == true;
    let n = |v: u64| (!human).then_some(v);
    save_event(
        db,
        seq,
        at,
        body,
        n(1).map(|_| 0.25),
        n(160),
        n(560),
        n(100),
        n(400),
        n(10),
        n(50),
    )
    .unwrap();
}

/// A coding agent's own call, as its log reader keeps it, with its price.
#[allow(clippy::too_many_arguments)]
fn call(db: &Connection, source: &str, position: i64, managed: bool, thread: &str, at: i64, tokens: u64) {
    let body = json!({"at":at,"session":thread,"model":"claude-opus-4-6","pricing_model":null,
        "counts":{"input":tokens,"output":tokens/2,"cacheRead":tokens*3,"cacheWrite5m":0,"cacheWrite1h":0,"reasoning":0,"total":null,"fast":false,"ultrafast":false},
        "billed":null,"call":null,"message":format!("msg_{source}_{position}"),"request":format!("req_{source}_{position}"),"sidechain":false,"has_speed":false});
    db.execute(
        "INSERT INTO native_call VALUES(?1,?2,0,'claude-code','claude',?3,?4,?5,0,?6,0,?7,?8,?9,1)",
        params![source, position, managed, format!("dedup_{source}_{position}"), format!("msg_{source}_{position}"), tokens * 9 / 2, thread, at, body.to_string()],
    )
    .unwrap();
    db.execute(
        "INSERT INTO native_price VALUES(?,?,0,'claude-opus-4-6',?,?,0,NULL)",
        params![source, position, tokens * 9 / 2, tokens as f64 / 1000.],
    )
    .unwrap();
}

/// A year and more of usage on this computer and another: plain records, people's messages, and
/// turns read from the coding agent's own log (one long gone, one that began before the cutoff and
/// ended inside the year, one whose every call came before the cutoff but which ended inside it).
fn fixture() -> Fixture {
    fixture_made(false)
}

/// As `fixture`, in an index made before #5499 if `older` (one that can't yet hand pages back in
/// steps).
fn fixture_made(older: bool) -> Fixture {
    away_from_midnight();
    let home = tempfile::tempdir().unwrap();
    if older {
        let folder = home.path().join("agents/usage");
        std::fs::create_dir_all(&folder).unwrap();
        Connection::open(folder.join("insights.sqlite"))
            .unwrap()
            .execute_batch("PRAGMA journal_mode=WAL;")
            .unwrap();
    }
    let service = Service::new(home.path().into(), "Studio".into(), "first".into(), "fixture");
    for flag in [&service.caught_up, &service.native_ready, &service.engine_ready] {
        flag.store(true, std::sync::atomic::Ordering::Release);
    }
    let now = Timestamp::now().as_millisecond();
    let cutoff = now - KEEP;
    let ago = |days: i64| now - days * DAY;
    let db = service.open().unwrap();
    let mut seq = 0;
    let bot = json!({"bot":"bot_demo","botName":"Demo"});
    usage(&db, &mut seq, ago(400), "ancient", "ses_old", "first", json!({}));
    usage(&db, &mut seq, ago(400), "ancient-bot", "ses_old", "first", bot.clone());
    usage(&db, &mut seq, ago(400) + 1, "ancient-said", "ses_old", "first", json!({"human":true}));
    usage(&db, &mut seq, cutoff - HOUR, "just-gone", "ses_year", "first", json!({}));
    usage(&db, &mut seq, ago(300), "year", "ses_year", "first", json!({}));
    usage(&db, &mut seq, ago(100), "recent-bot", "ses_recent", "first", bot.clone());
    usage(&db, &mut seq, ago(60), "recent", "ses_recent", "first", json!({"provider":"codex","model":"gpt-6"}));
    usage(&db, &mut seq, ago(3), "today", "ses_today", "first", json!({}));
    usage(&db, &mut seq, ago(2), "today-said", "ses_today", "first", json!({"human":true}));
    usage(&db, &mut seq, ago(400), "peer-ancient", "ses_peer", "second", json!({"attributed":true}));
    usage(&db, &mut seq, ago(5), "peer-recent", "ses_peer", "second", json!({"attributed":true}));
    // Turns whose calls come from the agent's own log: the record of each step is hidden by the
    // records of its calls (`supersedes`), and is read again from those calls when its
    // conversation changes.
    let turns = [
        ("step-old", "ses_native_old", "thread-old", ago(400), ago(400) + HOUR, vec![ago(400) + HOUR / 2]),
        ("step-open", "ses_native_open", "thread-open", cutoff - 2 * HOUR, ago(363), vec![cutoff - HOUR, ago(363) - HOUR]),
        ("step-early", "ses_native_early", "thread-early", cutoff - 3 * HOUR, ago(363) + 2 * HOUR, vec![cutoff - 5 * HOUR / 2]),
    ];
    let mut position = 0;
    for (key, session, thread, created, ended, calls) in &turns {
        usage(&db, &mut seq, *ended, key, session, "first", json!({"title":"A long turn"}));
        db.execute(
            "INSERT INTO native_step VALUES(?,?,'claude-code',?,?)",
            params![key, session, thread, created],
        )
        .unwrap();
        for at in calls {
            position += 1;
            call(&db, "managed", position, true, thread, *at, 1000);
        }
    }
    // The person's own Claude Code, outside Kuvo: only the usage history reads these.
    for (position, days) in [(1, 400), (2, 10), (3, 34), (4, 38), (5, 60)] {
        call(&db, "own", position, false, "mine", ago(days), 1000 * position as u64);
    }
    // A conversation carried out of Kuvo: the outside copy of a Kuvo call is the one that counts
    // (it comes first), so the Kuvo turn doesn't count that call.
    let copied = ago(363) - HOUR;
    db.execute(
        "INSERT INTO native_call SELECT 'copy',position,ordinal,provider,kind,0,dedup,message,sidechain,processed,speed,native_session,at,body,revision FROM native_call WHERE source='managed' AND at=?;
         ",
        [copied],
    )
    .unwrap();
    db.execute(
        "INSERT INTO native_price SELECT 'copy',p.position,p.ordinal,p.model,p.tokens,p.cost,p.unknown,p.fallback FROM native_price p JOIN native_call c ON c.source=p.source AND c.position=p.position AND c.ordinal=p.ordinal WHERE c.source='managed' AND c.at=?",
        [copied],
    )
    .unwrap();
    for source in ["managed", "own", "copy"] {
        db.execute(
            "INSERT INTO native_file VALUES(?,'root','claude-code','claude',?,NULL,'{}',?,'')",
            params![source, source == "managed", now],
        )
        .unwrap();
    }
    set(&db, "sequence", &json!(seq)).unwrap();
    set(&db, "rust-local-scan", &json!(now)).unwrap();
    drop(db);
    service
        .reconcile_native(
            turns.iter().map(|turn| turn.1.to_owned()).collect(),
            now,
        )
        .unwrap();
    let fixture = Fixture {
        _home: home,
        service,
        now,
    };
    // (Each turn's calls were read into records of their own, but for the copied one.)
    assert_eq!(
        fixture.count("SELECT COUNT(*) FROM event WHERE supersedes IS NOT NULL"),
        3
    );
    fixture
}

#[test]
fn every_view_reads_the_same_once_usage_older_than_a_year_is_let_go() {
    let fixture = fixture();
    let before = fixture.views();
    let records = fixture.count("SELECT COUNT(*) FROM event");
    fixture.keep(Bounds::default());
    assert_eq!(fixture.views(), before);
    fixture.whole();
    // What went: the records, steps and calls older than a year (four records from long ago,
    // the one just past the cutoff, the old turn's step and the record of its call).
    assert_eq!(fixture.count("SELECT COUNT(*) FROM event"), records - 7);
    assert_eq!(
        fixture.count(&format!(
            "SELECT COUNT(*) FROM event WHERE at<{} AND (supersedes IS NULL OR supersedes NOT IN ('step-open','step-early'))",
            fixture.cutoff()
        )),
        0
    );
    assert_eq!(fixture.count("SELECT COUNT(*) FROM native_step WHERE key='step-old'"), 0);
    // The calls of the turns that ended inside the year stay, even those made before the cutoff,
    // and so do the records of those calls; the long-gone ones don't.
    assert_eq!(
        fixture.count(&format!("SELECT COUNT(*) FROM native_call WHERE at<{}", fixture.cutoff())),
        2
    );
    // Outside Kuvo, the usage history's 35 days are kept (and a little more), and the copy whose
    // Kuvo twin is kept stays with it.
    assert_eq!(
        fixture.count("SELECT COUNT(*) FROM native_call WHERE source='own'"),
        3
    );
    assert_eq!(fixture.count("SELECT COUNT(*) FROM native_call WHERE source='copy'"), 1);
    // When those turns' conversations change, their steps are read again from the calls kept,
    // and still count the same.
    fixture
        .service
        .reconcile_native(
            BTreeSet::from(["ses_native_open".into(), "ses_native_early".into()]),
            fixture.now,
        )
        .unwrap();
    assert_eq!(fixture.views(), before);
    // A second pass finds nothing more to do.
    let rows = fixture.rows();
    fixture.keep(Bounds::default());
    assert_eq!(fixture.rows(), rows);
}

#[test]
fn a_pass_stopped_after_any_batch_leaves_every_view_the_same_and_a_later_pass_finishes() {
    let fixture = fixture();
    let before = fixture.views();
    let small = Bounds {
        batch: 1,
        ..Bounds::default()
    };
    // The box stops after each batch that let something go: a new pass, as after a restart,
    // carries on.
    let mut stops = 0;
    'pass: loop {
        let mut pass = Pass::default();
        let rows = fixture.rows();
        loop {
            if fixture.service.keep_step(fixture.now, &mut pass, small).unwrap() == Step::Done {
                break 'pass;
            }
            if fixture.rows() != rows {
                break;
            }
        }
        assert_eq!(fixture.views(), before, "after {stops} stops");
        fixture.whole();
        stops += 1;
    }
    // (Seven records, two calls from over a year ago, and one from outside Kuvo: one a batch.)
    assert_eq!(stops, 10);
    assert_eq!(fixture.count("SELECT COUNT(*) FROM native_call WHERE source='own'"), 3);
    // A batch cut off before it commits (the box killed mid-way) leaves nothing half done.
    let mut db = fixture.db();
    let records = fixture.count("SELECT COUNT(*) FROM event");
    usage(&db, &mut 0, fixture.cutoff() - DAY, "late", "ses_old", "first", json!({}));
    {
        let tx = db.transaction().unwrap();
        assert!(let_go(&tx, fixture.now, 10, &mut Default::default()).unwrap());
    }
    assert_eq!(fixture.count("SELECT COUNT(*) FROM event"), records + 1);
    assert_eq!(fixture.views(), before);
}

#[tokio::test]
async fn an_outside_agents_log_is_read_back_only_as_far_as_the_usage_history_looks() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().to_owned();
    let setup = kuvo_setup::SetupRuntime::prepare(&home, "Fixture".into(), false, None)
        .await
        .unwrap()
        .start(None)
        .unwrap();
    let limits = crate::usage::limits::Service::new(
        home.clone(),
        crate::usage::settings::Service::new(home.clone(), setup.handle()),
        Default::default(),
        "Fixture".into(),
        "fixture".into(),
    );
    let service = Service::new(home.clone(), "Fixture".into(), "fixture".into(), "fixture");
    let now = Timestamp::now();
    let line = |days: i64, id: &str| {
        let at = now.checked_sub(Span::new().hours(24 * days)).unwrap();
        json!({"timestamp":at.to_string(),"sessionId":"thread","message":{"id":id,"model":"claude-opus-4-6","usage":{"input_tokens":10,"output_tokens":5}}})
    };
    let mut kept = vec![];
    for managed in [false, true] {
        let logs = home.join(if managed { "agents/managed" } else { "outside" });
        std::fs::create_dir_all(&logs).unwrap();
        let mut root = native_index::Root::fixture(
            logs.clone(),
            crate::usage::native_logs::Kind::Claude,
            if managed { "claude-code@kuvo" } else { "claude-code" },
        );
        root.managed = managed;
        let log = logs.join("thread.jsonl");
        std::fs::write(&log, format!("{}\n{}\n{}\n", line(100, "a"), line(39, "b"), line(5, "c"))).unwrap();
        service
            .fold_native(native_index::Change::Roster(vec![root.clone()]), &limits)
            .unwrap();
        service
            .fold_native_files(&root, vec![log.clone()], &limits, now.as_millisecond())
            .unwrap();
        if !managed {
            // A call stored before it aged past the horizon (as one kept for its twin in a Kuvo
            // log is) isn't lost when the log is rewritten.
            let db = service.open().unwrap();
            let source: String = db
                .query_row("SELECT source FROM native_file WHERE provider='claude-code'", [], |r| r.get(0))
                .unwrap();
            let at = now.as_millisecond() - 100 * DAY;
            db.execute(
                "INSERT INTO native_call VALUES(?1,999,0,'claude-code','claude',0,'stored','stored',0,1,0,'thread',?2,'{}',1)",
                params![source, at],
            )
            .unwrap();
        }
        // Read whole again (rewritten), it reads and keeps the same.
        let text = std::fs::read_to_string(&log).unwrap();
        std::fs::write(&log, "").unwrap();
        service
            .fold_native_files(&root, vec![log.clone()], &limits, now.as_millisecond() + 1)
            .unwrap();
        std::fs::write(&log, text).unwrap();
        service
            .fold_native_files(&root, vec![log], &limits, now.as_millisecond() + 2)
            .unwrap();
        let db = service.open().unwrap();
        let mut query = db
            .prepare("SELECT message FROM native_call WHERE provider=? ORDER BY at")
            .unwrap();
        kept.push(
            query
                .query_map([&root.provider], |r| r.get::<_, String>(0))
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap(),
        );
    }
    assert_eq!(kept, [vec!["stored", "b", "c"], vec!["a", "b", "c"]]);
}

/// Old usage at a real size: enough rows for the file to be worth compacting.
fn old_usage(fixture: &Fixture, rows: usize, days: i64) {
    let mut db = fixture.db();
    let tx = db.transaction().unwrap();
    let mut seq = 0;
    let padding = "x".repeat(800);
    for n in 0..rows {
        usage(
            &tx,
            &mut seq,
            fixture.now - days * DAY + n as i64,
            &format!("bulk-{days}-{n}"),
            &format!("ses_bulk_{}", n % 50),
            "first",
            json!({"title":format!("{padding}{n}")}),
        );
    }
    tx.commit().unwrap();
}

fn file(fixture: &Fixture) -> (u64, Pages) {
    let path = fixture.service.home.join("agents/usage/insights.sqlite");
    let db = fixture.db();
    db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(())).unwrap();
    (std::fs::metadata(path).unwrap().len(), Pages::read(&db).unwrap())
}

#[test]
fn the_file_is_compacted_only_when_enough_of_a_big_enough_file_is_free() {
    // An index made before #5499.
    let fixture = fixture_made(true);
    let floor = Bounds {
        floor: 1 << 20,
        ..Bounds::default()
    };
    // A little old usage among a lot of kept: what's freed is reused, the file left as it is.
    old_usage(&fixture, 1000, 200);
    let before = fixture.views();
    old_usage(&fixture, 250, 400);
    let (size, pages) = file(&fixture);
    assert!(size > floor.floor as u64 && !pages.incremental, "{size} {pages:?}");
    fixture.keep(floor);
    let (kept, pages) = file(&fixture);
    assert!(kept >= size, "{size} → {kept}");
    assert!(pages.free > 0 && !pages.incremental, "{pages:?}");
    assert_eq!(fixture.views(), before);
    // Most of a big file freed: it's rebuilt once, to hand pages back from then on.
    old_usage(&fixture, 3000, 400);
    let (size, _) = file(&fixture);
    fixture.keep(floor);
    let (compacted, pages) = file(&fixture);
    assert!(pages.incremental && pages.free == 0, "{pages:?}");
    assert!(compacted < size * 2 / 3, "{size} → {compacted}");
    assert_eq!(fixture.views(), before);
    // Freed again later: handed back a few pages at a time, with no rebuild.
    old_usage(&fixture, 2000, 390);
    let small = Bounds {
        floor: 1 << 20,
        batch: 500,
        pages: 64,
    };
    let (size, pages) = file(&fixture);
    // (Retention first, under a floor too high to compact, to count the pages it frees.)
    fixture.keep(Bounds {
        floor: i64::MAX,
        ..small
    });
    let (_, freed) = file(&fixture);
    assert!(freed.free > 3 * small.pages, "{freed:?}");
    let steps = fixture.keep(small) as i64;
    let (compacted, after) = file(&fixture);
    assert!(after.free == 0 && compacted < size * 2 / 3, "{size} → {compacted}");
    // (A look through steps, then one step per few pages handed back, and a retried last look.)
    let handed_back = (freed.free + small.pages - 1) / small.pages;
    assert!(
        steps >= 2 && steps <= 1 + handed_back + 2,
        "{steps} steps for {} free pages ({pages:?} → {after:?})",
        freed.free
    );
    assert_eq!(fixture.views(), before);
    // An older index is rebuilt at most once: one whose rebuild was cut short isn't tried again.
    let again = fixture_made(true);
    old_usage(&again, 3000, 400);
    set(&again.db(), REBUILT, &json!(again.now)).unwrap();
    again.keep(floor);
    let (_, pages) = file(&again);
    assert!(!pages.incremental && pages.free * 10 > pages.count * 3, "{pages:?}");
    // A new index hands pages back in steps from the start: it never needs the rebuild.
    let (_, pages) = file(&fixture_with_old(0));
    assert!(pages.incremental, "{pages:?}");
    // A small file isn't worth it, however much of it is free.
    let small_file = fixture_with_old(500);
    let (size, _) = file(&small_file);
    small_file.keep(Bounds::default());
    let (kept, pages) = file(&small_file);
    assert!(kept >= size, "{size} → {kept}");
    assert!(pages.free * 10 > pages.count * 3, "{pages:?}");
}

fn fixture_with_old(rows: usize) -> Fixture {
    let fixture = fixture();
    old_usage(&fixture, rows, 400);
    fixture
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pass_waits_while_a_turn_runs_and_stops_when_usage_comes_in() {
    let fixture = std::sync::Arc::new(fixture());
    let before = fixture.views();
    let old = || fixture.count(&format!("SELECT COUNT(*) FROM event WHERE at<{}", fixture.cutoff() - 3 * HOUR));
    assert_eq!(old(), 6);
    // What the computer is doing, each time the pass asks: a turn running, then no turn but
    // usage still coming in (a new record each time it looks), then quiet.
    const TURN: u8 = 0;
    const USAGE: u8 = 1;
    const QUIET: u8 = 2;
    let state = std::sync::Arc::new(std::sync::atomic::AtomicU8::new(TURN));
    let asked = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let pass = {
        let (fixture, state, asked) = (fixture.clone(), state.clone(), asked.clone());
        tokio::spawn(async move {
            let service = fixture.service.clone();
            fixture
                .service
                .keep_pass(
                    &move || {
                        asked.fetch_add(1, Ordering::SeqCst);
                        match state.load(Ordering::SeqCst) {
                            TURN => true,
                            USAGE => {
                                service.changed_index();
                                false
                            }
                            _ => false,
                        }
                    },
                    Duration::from_millis(1),
                    Duration::from_millis(1),
                    Duration::from_secs(600),
                    Bounds::default(),
                )
                .await
        })
    };
    let asked_at_least = |n: usize| {
        let asked = asked.clone();
        async move {
            while asked.load(Ordering::SeqCst) < n {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        }
    };
    for phase in [TURN, USAGE] {
        let from = asked.load(Ordering::SeqCst);
        state.store(phase, Ordering::SeqCst);
        // (Asked enough times that it has looked at this state more than once.)
        tokio::time::timeout(Duration::from_secs(60), asked_at_least(from + 20))
            .await
            .expect("the pass stopped asking whether it may run");
        assert_eq!(old(), 6, "let go while {phase}");
        assert!(!pass.is_finished());
    }
    state.store(QUIET, Ordering::SeqCst);
    tokio::time::timeout(Duration::from_secs(120), pass)
        .await
        .expect("the pass never finished once quiet")
        .unwrap()
        .unwrap();
    assert_eq!(old(), 0);
    assert_eq!(fixture.views(), before);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_older_index_is_rebuilt_only_once_insights_is_left_alone() {
    let fixture = std::sync::Arc::new(fixture_made(true));
    old_usage(&fixture, 3000, 400);
    let before = fixture.views();
    let asking = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let asked = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    // Insights is asked for something (a view, say) every millisecond, until it isn't.
    {
        let (service, asking) = (fixture.service.clone(), asking.clone());
        tokio::spawn(async move {
            while asking.load(Ordering::SeqCst) {
                service.touch();
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        });
    }
    let pass = {
        let (fixture, asked) = (fixture.clone(), asked.clone());
        tokio::spawn(async move {
            fixture
                .service
                .keep_pass(
                    // No turn runs.
                    &move || {
                        asked.fetch_add(1, Ordering::SeqCst);
                        false
                    },
                    Duration::from_millis(5),
                    Duration::from_millis(1),
                    Duration::from_secs(600),
                    Bounds {
                        floor: 1 << 20,
                        ..Bounds::default()
                    },
                )
                .await
        })
    };
    // (Not the two records just past the cutoff that hide kept ones.)
    let old = || fixture.count(&format!("SELECT COUNT(*) FROM event WHERE at<{}", fixture.cutoff() - 3 * HOUR));
    // The old usage goes all the same...
    tokio::time::timeout(Duration::from_secs(120), async {
        while old() > 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the old usage never went");
    // ...but the rebuild waits.
    let from = asked.load(Ordering::SeqCst);
    tokio::time::timeout(Duration::from_secs(60), async {
        while asked.load(Ordering::SeqCst) < from + 20 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("the pass stopped asking whether it may run");
    let (_, pages) = file(&fixture);
    assert!(!pages.incremental && pages.free > 0, "{pages:?}");
    assert!(!pass.is_finished());
    // Left alone, it's rebuilt, and hands pages back in steps from then on.
    asking.store(false, Ordering::SeqCst);
    tokio::time::timeout(Duration::from_secs(120), pass)
        .await
        .expect("the pass never finished once left alone")
        .unwrap()
        .unwrap();
    let (_, pages) = file(&fixture);
    assert!(pages.incremental && pages.free == 0, "{pages:?}");
    assert_eq!(fixture.views(), before);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rebuild_that_never_gets_its_quiet_waits_for_another_day() {
    let fixture = std::sync::Arc::new(fixture_made(true));
    old_usage(&fixture, 3000, 400);
    // Insights is asked for something every millisecond, all day.
    let asking = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    {
        let (service, asking) = (fixture.service.clone(), asking.clone());
        tokio::spawn(async move {
            while asking.load(Ordering::SeqCst) {
                service.touch();
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        });
    }
    let pass = fixture.service.keep_pass(
        &|| false,
        Duration::from_millis(5),
        Duration::from_millis(1),
        Duration::from_millis(300),
        Bounds {
            floor: 1 << 20,
            ..Bounds::default()
        },
    );
    // The pass ends (the next day's can run), with the old usage gone and no rebuild.
    tokio::time::timeout(Duration::from_secs(120), pass)
        .await
        .expect("the pass waited for its quiet forever")
        .unwrap();
    asking.store(false, Ordering::SeqCst);
    let old = fixture.count(&format!("SELECT COUNT(*) FROM event WHERE at<{}", fixture.cutoff() - 3 * HOUR));
    assert_eq!(old, 0);
    let (_, pages) = file(&fixture);
    assert!(!pages.incremental && pages.free > 0, "{pages:?}");
    assert_eq!(fixture.count(&format!("SELECT COUNT(*) FROM state WHERE key='{REBUILT}'")), 0);
}

/// The Mini's own index, copied (never the original): before and after sizes and the time a
/// pass takes. `INSIGHTS_KEEP_TEST_COPY` names a scratch home holding the copy at
/// `agents/usage/insights.sqlite`; `INSIGHTS_KEEP_TEST_NOW` is the day to pretend it is.
#[test]
#[ignore = "needs a copy of a real index"]
fn a_real_index_shrinks_in_small_steps() {
    let home = std::path::PathBuf::from(std::env::var("INSIGHTS_KEEP_TEST_COPY").unwrap());
    let now: i64 = std::env::var("INSIGHTS_KEEP_TEST_NOW").unwrap().parse().unwrap();
    let service = Service::new(home.clone(), "Mini".into(), "first".into(), "fixture");
    let path = home.join("agents/usage/insights.sqlite");
    let measure = |label: &str| {
        let db = service.open().unwrap();
        let pages = Pages::read(&db).unwrap();
        let count = |sql: &str| db.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
        eprintln!(
            "{label}: file {} MB, {} pages ({} free), {} records, {} calls, {} steps",
            std::fs::metadata(&path).unwrap().len() >> 20,
            pages.count,
            pages.free,
            count("SELECT COUNT(*) FROM event"),
            count("SELECT COUNT(*) FROM native_call"),
            count("SELECT COUNT(*) FROM native_step"),
        );
    };
    measure("before");
    let started = std::time::Instant::now();
    let mut pass = Pass::default();
    let (mut steps, mut longest) = (0, Duration::ZERO);
    let mut compacting_from = None;
    loop {
        let at = std::time::Instant::now();
        let step = service.keep_step(now, &mut pass, Bounds::default()).unwrap();
        let took = at.elapsed();
        if pass.compacting && compacting_from.is_none() {
            compacting_from = Some((steps, started.elapsed()));
        }
        if took > longest {
            longest = took;
            eprintln!("step {steps} (compacting {}) took {took:?}", pass.compacting);
        }
        steps += 1;
        match step {
            Step::Done => break,
            // (As after a long quiet.)
            Step::Rebuild => pass.may_rebuild = true,
            Step::Worked => {}
        }
    }
    eprintln!(
        "{steps} steps in {:?} (compaction from {compacting_from:?}); longest step {longest:?}",
        started.elapsed()
    );
    measure("after");
}
