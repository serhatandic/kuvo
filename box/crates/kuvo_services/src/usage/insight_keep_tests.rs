//! Insights kept bounded (#5499), on a real index in a scratch home: every view and route answers
//! the same once usage older than a year is let go, including a turn that began before the cutoff,
//! and once calls older than the usage history reads are let go, settling their turns (#5574);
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
        // (As one moved to its new path whole, #5574.)
        Connection::open(folder.join(INDEX))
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
    // The calls older than the usage history's 35 days (and a little more) go, Kuvo's own with
    // the copy of one outside it, and so do the steps of the turns begun before them: those turns
    // are settled. The records read from those calls stay.
    assert_eq!(
        fixture.count("SELECT COUNT(*) FROM native_call WHERE source='own'"),
        3
    );
    assert_eq!(
        fixture.count(&format!("SELECT COUNT(*) FROM native_call WHERE at<{}", fixture.now - KEEP_CALLS)),
        0
    );
    assert_eq!(fixture.count("SELECT COUNT(*) FROM native_step"), 0);
    assert_eq!(
        native_index::settled(&fixture.db()).unwrap(),
        Some(fixture.now - KEEP_CALLS)
    );
    assert_eq!(
        fixture.count("SELECT COUNT(*) FROM event WHERE supersedes IN ('step-open','step-early')"),
        2
    );
    // When those turns' conversations change, they aren't read again from calls no longer
    // there: they still count the same.
    fixture
        .service
        .reconcile_native(
            BTreeSet::from(["ses_native_open".into(), "ses_native_early".into()]),
            fixture.now,
        )
        .unwrap();
    assert_eq!(fixture.views(), before);
    // A settled turn still takes what the turn itself says now: renamed, its call's record is too,
    // and counts the same.
    let (portable, created) = {
        let db = fixture.db();
        db.query_row(
            &format!("SELECT {} FROM event WHERE key='step-open'", body_columns("event")),
            [],
            |r| body_of(r, 0),
        )
        .map(|body| (body, fixture.cutoff() - 2 * HOUR))
        .unwrap()
    };
    let numbers = || -> (String, i64, Option<f64>, i64, Option<String>) {
        fixture
            .db()
            .query_row(
                "SELECT key,at,cost,tokens,title FROM event WHERE supersedes='step-open'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .unwrap()
    };
    let read = numbers();
    {
        let mut db = fixture.db();
        let tx = db.transaction().unwrap();
        let mut renamed: Value = serde_json::from_str(&portable).unwrap();
        renamed["title"] = json!("Renamed");
        let mut seq = get(&tx, "sequence").unwrap().and_then(|v| v.as_u64()).unwrap();
        let pricing = fixture.service.pricing().unwrap();
        reconcile_native_step(&tx, &mut seq, fixture.now, &pricing, &renamed, "claude-code", Some("thread-open"), created).unwrap();
        tx.commit().unwrap();
    }
    assert_eq!(fixture.count("SELECT COUNT(*) FROM event WHERE supersedes='step-open'"), 1);
    assert_eq!(numbers(), (read.0, read.1, read.2, read.3, Some("Renamed".into())));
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
    // (Seven records, seven calls older than the usage history reads, one a batch, and the
    // settled turns' steps.)
    assert_eq!(stops, 15);
    assert_eq!(fixture.count("SELECT COUNT(*) FROM native_call WHERE source='own'"), 3);
    // A batch cut off before it commits (the box killed mid-way) leaves nothing half done.
    let mut db = fixture.db();
    let records = fixture.count("SELECT COUNT(*) FROM event");
    usage(&db, &mut 0, fixture.cutoff() - DAY, "late", "ses_old", "first", json!({}));
    {
        let tx = db.transaction().unwrap();
        assert!(let_go(&tx, fixture.now, 10, &mut Default::default(), false).unwrap());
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
    let mut kuvo_log = None;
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
        if managed {
            kuvo_log = Some((root.clone(), log.clone()));
        }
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
    // Once the calls older than the usage history reads have gone (#5574), Kuvo's own log is read
    // back no further either: read whole again, it doesn't bring them back.
    let mut pass = Pass::default();
    while service.keep_step(now.as_millisecond(), &mut pass, Bounds::default()).unwrap() == Step::Worked {}
    let (root, log) = kuvo_log.unwrap();
    let text = std::fs::read_to_string(&log).unwrap();
    std::fs::write(&log, "").unwrap();
    service.fold_native_files(&root, vec![log.clone()], &limits, now.as_millisecond() + 3).unwrap();
    std::fs::write(&log, text).unwrap();
    service.fold_native_files(&root, vec![log], &limits, now.as_millisecond() + 4).unwrap();
    let db = service.open().unwrap();
    let mut query = db.prepare("SELECT message FROM native_call ORDER BY at,provider").unwrap();
    let left = query
        .query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    // (Only Kuvo's log is followed now: the roster above has only it.)
    assert_eq!(left, ["b", "c"]);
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
    let path = index_path(&fixture.service.home);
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

/// Every record's body as it was written, by key, written back whole (as before #5574), with the
/// slimming not yet begun.
fn make_whole(fixture: &Fixture) -> BTreeMap<String, String> {
    let db = fixture.db();
    let rows = {
        let mut query = db
            .prepare(&format!("SELECT rowid,key,{} FROM event", body_columns("event")))
            .unwrap();
        query
            .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, body_of(r, 2)?)))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap()
    };
    for (rowid, _, body) in &rows {
        db.execute("UPDATE event SET body=? WHERE rowid=?", params![body, rowid]).unwrap();
    }
    db.execute("DELETE FROM state WHERE key IN (?,?)", [SLIMMED, SLIM_REBUILT]).unwrap();
    rows.into_iter().map(|(_, key, body)| (key, body)).collect()
}

/// Every record's body, rebuilt (as the views, peers and reconciling read it), by key.
fn bodies(fixture: &Fixture) -> BTreeMap<String, String> {
    let db = fixture.db();
    let mut query = db
        .prepare(&format!("SELECT key,{} FROM event", body_columns("event")))
        .unwrap();
    query
        .query_map([], |r| Ok((r.get::<_, String>(0)?, body_of(r, 1)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

#[test]
fn bodies_written_before_they_were_slimmed_are_slimmed_in_batches_and_read_the_same() {
    let fixture = fixture();
    // A month of usage at a real size, kept.
    old_usage(&fixture, 1500, 30);
    // Written since #5574, a body is kept without what its columns hold.
    let stored: i64 = fixture.count("SELECT SUM(length(body)) FROM event");
    let whole = make_whole(&fixture);
    let written: i64 = fixture.count("SELECT SUM(length(body)) FROM event");
    assert!(stored * 3 < written, "{stored} of {written}");
    let before = fixture.views();
    let (size, _) = file(&fixture);
    // Slimmed a batch at a time, the box stopping after each (a new pass carries on), and every
    // view reads the same all along.
    let bounds = Bounds {
        batch: 100,
        floor: 1 << 20,
        ..Bounds::default()
    };
    let mut steps = 0;
    loop {
        let mut pass = Pass {
            may_rebuild: true,
            ..Pass::default()
        };
        if fixture.service.keep_step(fixture.now, &mut pass, bounds).unwrap() == Step::Done {
            break;
        }
        steps += 1;
        if steps % 5 == 0 {
            assert_eq!(fixture.views(), before, "after {steps} steps");
        }
        assert!(steps < 1000, "never finished");
    }
    assert_eq!(fixture.views(), before);
    // Every body reads as it was written, and is kept slim.
    let kept = bodies(&fixture);
    assert_eq!(whole.len() - kept.len(), 7, "only the records older than a year went");
    for (key, body) in &kept {
        assert_eq!(&whole[key], body, "{key}");
    }
    assert_eq!(fixture.count("SELECT SUM(length(body)) FROM event") * 3 < written, true);
    // The file was rebuilt once, to give the space back.
    let (slimmed, pages) = file(&fixture);
    assert!(slimmed < size * 2 / 3, "{size} → {slimmed}");
    assert!(pages.incremental && pages.free == 0, "{pages:?}");
    assert_eq!(fixture.count(&format!("SELECT COUNT(*) FROM state WHERE key='{SLIM_REBUILT}'")), 1);
    assert_eq!(fixture.views(), before);
}

#[test]
fn the_older_index_is_moved_to_its_new_path_once_and_kept_for_going_back_until_the_release_is_confirmed() {
    let fixture = fixture();
    old_usage(&fixture, 1500, 30);
    let whole = make_whole(&fixture);
    // An index from before #5574, its bodies whole, where an older box reads it.
    let folder = fixture.service.home.join("agents/usage");
    std::fs::rename(folder.join(INDEX), folder.join(OLDER_INDEX)).unwrap();
    for suffix in ["-wal", "-shm"] {
        let _ = std::fs::remove_file(folder.join(format!("{INDEX}{suffix}")));
    }
    assert_eq!(index_path(&fixture.service.home), folder.join(OLDER_INDEX));
    let before = fixture.views();
    // Written to while it's the one in use, it keeps whole bodies.
    usage(
        &fixture.db(),
        &mut 0,
        fixture.now - HOUR,
        "on-the-older",
        "ses_today",
        "first",
        json!({}),
    );
    let mut written = whole.clone();
    written.extend(bodies(&fixture));
    assert_eq!(fixture.count("SELECT COUNT(*) FROM event WHERE body LIKE '%\"key\":0%'"), 0);
    let before_written = fixture.views();
    // A release that can still be gone back from: it moves at a long quiet, and leaves the older
    // index as it was.
    let previous = fixture.service.home.join("run/previous");
    std::fs::create_dir_all(previous.parent().unwrap()).unwrap();
    std::fs::write(&previous, "release").unwrap();
    let older = |db: &Connection| -> String {
        let mut digest = Sha256::new();
        let mut query = db.prepare("SELECT key,body FROM event ORDER BY key").unwrap();
        let mut rows = query.query([]).unwrap();
        while let Some(row) = rows.next().unwrap() {
            digest.update(row.get::<_, String>(0).unwrap());
            digest.update(row.get::<_, String>(1).unwrap());
        }
        hex::encode(digest.finalize())
    };
    // (Kept bounded as before first, the year let go there; then the move waits for its quiet.)
    let mut pass = Pass::default();
    while fixture.service.keep_step(fixture.now, &mut pass, Bounds::default()).unwrap() == Step::Worked {}
    assert_eq!(index_path(&fixture.service.home), folder.join(OLDER_INDEX));
    assert_eq!(fixture.count("SELECT COUNT(*) FROM event WHERE body LIKE '%\"key\":0%'"), 0);
    let older_before = older(&Connection::open(folder.join(OLDER_INDEX)).unwrap());
    fixture.keep(Bounds { floor: 1 << 20, ..Bounds::default() });
    assert_eq!(index_path(&fixture.service.home), folder.join(INDEX));
    assert_eq!(fixture.views(), before_written);
    assert!(before != before_written);
    for (key, body) in bodies(&fixture) {
        assert_eq!(written[&key], body, "{key}");
    }
    assert!(fixture.count("SELECT COUNT(*) FROM event WHERE body LIKE '%\"key\":0%'") > 1000);
    // Going back a version finds the older index as it was, and reads it.
    let older_db = kuvo_store::sqlite::open_wal(
        &folder.join(OLDER_INDEX),
        kuvo_store::sqlite::INSIGHTS_BUSY,
        "Insights database",
        &[|db| db.execute_batch(SQL)],
    )
    .unwrap();
    assert_eq!(older(&older_db), older_before);
    drop(older_db);
    // Once the release is confirmed, the older index goes.
    std::fs::remove_file(&previous).unwrap();
    fixture.keep(Bounds::default());
    assert!(!folder.join(OLDER_INDEX).exists());
    assert_eq!(fixture.views(), before_written);
}

/// The Mini's own index, copied (never the original), as #5574 slims it: every view and route,
/// across periods, zones, filters and its busiest conversations, answers the same before and
/// after, and every record's body reads as it was written. `INSIGHTS_SLIM_TEST_COPY` names a
/// scratch home holding the copy at `agents/usage/insights.sqlite`, the index from before #5574:
/// it's moved to its new path, and slimmed there.
#[test]
#[ignore = "needs a copy of a real index"]
fn a_real_index_reads_the_same_once_slimmed() {
    let home = std::path::PathBuf::from(std::env::var("INSIGHTS_SLIM_TEST_COPY").unwrap());
    let path = home.join("agents/usage").join(OLDER_INDEX);
    let (own, others, sessions, filters) = {
        let db = Connection::open(&path).unwrap();
        let list = |sql: &str| -> Vec<String> {
            let mut query = db.prepare(sql).unwrap();
            query.query_map([], |r| r.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap()
        };
        let own = list("SELECT computer FROM event WHERE sender IS NULL GROUP BY computer ORDER BY COUNT(*) DESC LIMIT 1").remove(0);
        let others = list("SELECT DISTINCT computer FROM event");
        let sessions = list("SELECT session FROM event GROUP BY session ORDER BY COUNT(*) DESC LIMIT 6");
        let mut filters = vec![];
        for column in ["bot", "provider", "account"] {
            for value in list(&format!("SELECT {column} FROM event WHERE {column} IS NOT NULL GROUP BY 1 ORDER BY COUNT(*) DESC LIMIT 2")) {
                filters.push((column, value));
            }
        }
        (own, others, sessions, filters)
    };
    let service = Service::new(home.clone(), "Mini".into(), own.clone(), "fixture");
    for flag in [&service.caught_up, &service.native_ready, &service.engine_ready] {
        flag.store(true, Ordering::Release);
    }
    service.scope.lock().unwrap().peers = others
        .into_iter()
        .filter(|key| *key != own)
        .map(|key| (key.clone(), key))
        .collect();
    let views = || {
        let ask = |pairs: &[(&str, &str)]| {
            pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<BTreeMap<_, _>>()
        };
        let mut views = json!({});
        for zone in ["Europe/Istanbul", "Asia/Kathmandu"] {
            for period in ["7", "30", "90", "365"] {
                let base = [("period", period), ("zone", zone)];
                views[format!("overview {zone} {period}")] = service.view(ask(&base), View::Overview).unwrap();
                for offset in ["0", "50"] {
                    let mut page = ask(&base);
                    page.insert("offset".into(), offset.into());
                    views[format!("sessions {zone} {period} {offset}")] = service.view(page, View::Sessions).unwrap();
                }
                for session in sessions.iter().filter(|_| zone == "Asia/Kathmandu") {
                    for offset in ["0", "100"] {
                        let mut detail = ask(&base);
                        detail.insert("session".into(), session.clone());
                        detail.insert("offset".into(), offset.into());
                        views[format!("detail {zone} {period} {session} {offset}")] =
                            service.view(detail, View::Detail).unwrap();
                    }
                }
                for (filter, value) in filters.iter().filter(|_| zone == "Asia/Kathmandu") {
                    let mut narrowed = ask(&base);
                    narrowed.insert(filter.to_string(), value.clone());
                    views[format!("overview {zone} {period} {filter} {value}")] =
                        service.view(narrowed, View::Overview).unwrap();
                }
                if period != "365" {
                    let mut summary = service.summary(ask(&base)).unwrap();
                    summary["data"].as_object_mut().unwrap().remove("asOf");
                    views[format!("summary {zone} {period}")] = summary;
                }
            }
        }
        let db = service.open().unwrap();
        let now = Timestamp::now().as_millisecond();
        views["history"] = json!(format!("{:?}", crate::usage::history::own(&db, now, &BTreeMap::new()).unwrap()));
        views
    };
    let every_body = || {
        let db = service.open().unwrap();
        let mut query = db.prepare(&format!("SELECT key,{} FROM event ORDER BY key", body_columns("event"))).unwrap();
        let mut digest = Sha256::new();
        let mut rows = query.query([]).unwrap();
        while let Some(row) = rows.next().unwrap() {
            digest.update(row.get::<_, String>(0).unwrap());
            digest.update(body_of(row, 1).unwrap());
        }
        hex::encode(digest.finalize())
    };
    let measure = |label: &str| {
        let db = service.open().unwrap();
        db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(())).unwrap();
        let count = |sql: &str| db.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
        eprintln!(
            "{label}: file {} MB; {} records ({} B of bodies each), {} calls, {} steps",
            std::fs::metadata(index_path(&home)).unwrap().len() >> 20,
            count("SELECT COUNT(*) FROM event"),
            count("SELECT CAST(COALESCE(AVG(length(body)),0) AS INTEGER) FROM event"),
            count("SELECT COUNT(*) FROM native_call"),
            count("SELECT COUNT(*) FROM native_step"),
        );
    };
    let before = views();
    let written = every_body();
    measure("before");
    if let Ok(out) = std::env::var("INSIGHTS_SLIM_TEST_VIEWS") {
        std::fs::write(format!("{out}/before.json"), serde_json::to_vec_pretty(&before).unwrap()).unwrap();
    }
    let started = std::time::Instant::now();
    let (mut steps, mut longest) = (0, Duration::ZERO);
    let mut pass = Pass::default();
    loop {
        let at = std::time::Instant::now();
        let step = service.keep_step(Timestamp::now().as_millisecond(), &mut pass, Bounds::default()).unwrap();
        longest = longest.max(at.elapsed());
        steps += 1;
        match step {
            Step::Done => break,
            Step::Rebuild => pass.may_rebuild = true,
            Step::Worked => {}
        }
    }
    eprintln!("{steps} steps in {:?}; longest step {longest:?}", started.elapsed());
    measure("after");
    let after = views();
    if let Ok(out) = std::env::var("INSIGHTS_SLIM_TEST_VIEWS") {
        std::fs::write(format!("{out}/after.json"), serde_json::to_vec_pretty(&after).unwrap()).unwrap();
    }
    assert_eq!(every_body(), written);
    assert!(after == before, "a view reads differently");
    eprintln!("{} views and routes read the same", before.as_object().unwrap().len());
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
    let path = index_path(&home);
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
