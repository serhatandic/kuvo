//! Insights kept bounded (#5499), on a real index in a scratch home: every view and route answers
//! the same once usage older than a year is let go, including a turn that began before the cutoff,
//! and once calls older than the usage history reads are let go, settling their turns (#5574);
//! a pass stopped at any point leaves the index whole and a later one finishes it; a pass finishes
//! on a computer that's never quiet, with nothing lost; and the file is compacted only when enough of
//! a big enough file is free.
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

    fn db(&self) -> index::Index {
        self.service.open().unwrap()
    }

    fn count(&self, sql: &str) -> i64 {
        self.db().query_row(sql, [], |r| r.get(0)).unwrap()
    }

    /// What every Insights view and route answers, and the usage history the Usage page draws:
    /// a conversation's list of calls only as far back as it lists them (`rollup::FOLD_AFTER`).
    fn views(&self) -> Value {
        let mut views = self.every_view();
        for (name, view) in views.as_object_mut().unwrap() {
            if name.starts_with("detail ") {
                let data = view["data"].as_object_mut().unwrap();
                data.remove("older");
                let listed = self.now - rollup::FOLD_AFTER;
                data["calls"]
                    .as_array_mut()
                    .unwrap()
                    .retain(|call| call["at"].as_i64().unwrap() >= listed);
            }
        }
        views
    }

    /// What every Insights view and route answers, and the usage history the Usage page draws.
    fn every_view(&self) -> Value {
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
                // (As once it's read through.)
                Step::Rebuild => pass.may_rebuild = true,
            }
            assert!(steps < 10_000, "a pass never finished");
        }
    }

    /// Every row retention can let go, or fold, by kind.
    fn rows(&self) -> [i64; 6] {
        ["event", "native_step", "native_call", "native_price", "insight_rollup", "insight_folded"]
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
    // (While this release can be gone back from, records aren't folded into rollups: the release
    // before it reads only records, #5599.)
    let trial = fixture.service.home.join("run/previous");
    std::fs::create_dir_all(trial.parent().unwrap()).unwrap();
    std::fs::write(&trial, "release").unwrap();
    fixture.keep(Bounds::default());
    assert_eq!(fixture.views(), before);
    fixture.whole();
    assert_eq!(fixture.count("SELECT COUNT(*) FROM insight_rollup"), 0);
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
    // A settled turn still takes what the turn itself says now: said to be another agent's, its
    // call's record is too, and counts the same.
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
                "SELECT key,at,cost,tokens,agent FROM event WHERE supersedes='step-open'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .unwrap()
    };
    let read = numbers();
    {
        let mut db = fixture.db();
        let tx = db.transaction().unwrap();
        let mut settled: Value = serde_json::from_str(&portable).unwrap();
        settled["agent"] = json!("plan");
        let mut seq = get(&tx, "sequence").unwrap().and_then(|v| v.as_u64()).unwrap();
        let pricing = fixture.service.pricing().unwrap();
        reconcile_native_step(&tx, &mut seq, fixture.now, &pricing, &settled, "claude-code", Some("thread-open"), created).unwrap();
        tx.commit().unwrap();
    }
    assert_eq!(fixture.count("SELECT COUNT(*) FROM event WHERE supersedes='step-open'"), 1);
    assert_eq!(numbers(), (read.0, read.1, read.2, read.3, Some("plan".into())));
    // A second pass finds nothing more to do.
    let rows = fixture.rows();
    fixture.keep(Bounds::default());
    assert_eq!(fixture.rows(), rows);
    // Confirmed, the records older than 40 days are folded into rollups, and every view reads the
    // same: all but the three from the last 40 days. The settled turns' own records are hidden by
    // their calls' records, which count in their place (and, older than a year, go with their
    // rollups: no view reads that far, and the turns' records stay hidden, their keys kept).
    let settled = fixture.views();
    std::fs::remove_file(&trial).unwrap();
    fixture.keep(Bounds::default());
    assert_eq!(fixture.views(), settled);
    fixture.whole();
    assert_eq!(fixture.count("SELECT COUNT(*) FROM event"), 3);
    assert_eq!(
        fixture.count(&format!("SELECT COUNT(*) FROM event WHERE at<{}", fixture.now - rollup::FOLD_AFTER)),
        0
    );
    assert_eq!(fixture.count("SELECT SUM(n) FROM insight_rollup"), 3);
    assert_eq!(fixture.count("SELECT COUNT(*) FROM insight_folded WHERE superseded=0"), 5);
    assert_eq!(fixture.count("SELECT COUNT(*) FROM insight_folded WHERE superseded=1"), 2);
    // A conversation's list of calls says where its older ones were.
    let detail = |session: &str, period: &str| {
        let ask = [("period", period), ("zone", "UTC"), ("session", session)]
            .map(|(k, v)| (k.to_string(), v.to_string()));
        fixture.service.view(ask.into_iter().collect(), View::Detail).unwrap()["data"].clone()
    };
    let old = detail("ses_year", "365");
    assert_eq!(old["calls"], json!([]));
    assert_eq!(old["older"], json!("Calls older than 40 days are kept as totals only."));
    let recent = detail("ses_today", "365");
    assert_eq!(recent["calls"].as_array().unwrap().len(), 1);
    assert_eq!(recent["older"], Value::Null);
    // (Nor where the period reaches back no further than its calls are listed.)
    assert_eq!(detail("ses_year", "30")["older"], Value::Null);
    // Read again (a peer's page, a transcript), a folded record isn't taken in again, and a
    // conversation renamed since has its new title from its rollups, as from its records.
    {
        let db = fixture.db();
        let mut seq = 100;
        usage(&db, &mut seq, fixture.now - 300 * DAY, "year", "ses_year", "first", json!({"title":"A new title"}));
        newest::rename(&db, &mut seq, "ses_year", "A new title").unwrap();
        usage(&db, &mut seq, fixture.now - 300 * DAY, "step-open", "ses_native_open", "first", json!({}));
        usage(&db, &mut seq, fixture.now - 300 * DAY, "late-call", "ses_native_open", "first", json!({"supersedes":"step-open"}));
    }
    assert_eq!(fixture.count("SELECT COUNT(*) FROM event"), 4, "only the late call of a turn whose calls count");
    let titles = newest::titles(&fixture.db(), ["ses_year"].into_iter(), &["first".into()], true).unwrap();
    assert_eq!(titles.get("ses_year").map(String::as_str), Some("A new title"));
    // A second pass folds the late call, and then finds nothing more to do.
    fixture.keep(Bounds::default());
    assert_eq!(fixture.count("SELECT SUM(n) FROM insight_rollup"), 4);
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
    // settled turns' steps; then five records older than 40 days folded, one a batch, two of
    // them taking the records of their turns with them, and those two's rollups, older than a
    // year, let go.)
    assert_eq!(stops, 22);
    assert_eq!(fixture.count("SELECT COUNT(*) FROM native_call WHERE source='own'"), 3);
    // A batch cut off before it commits (the box killed mid-way) leaves nothing half done.
    let mut db = fixture.db();
    let records = fixture.count("SELECT COUNT(*) FROM event");
    usage(&db, &mut 0, fixture.cutoff() - DAY, "late", "ses_old", "first", json!({}));
    {
        let tx = db.transaction().unwrap();
        assert!(let_go(&tx, fixture.now, 10, &mut Default::default(), true).unwrap());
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
    old_usage(&fixture, 1000, 20);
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
    // One whose rebuild was cut short every time isn't tried for ever.
    let again = fixture_made(true);
    old_usage(&again, 3000, 400);
    set(&again.db(), REBUILD_TRIES, &json!(MOST_TRIES)).unwrap();
    again.keep(floor);
    let (_, pages) = file(&again);
    assert!(!pages.incremental && pages.free * 10 > pages.count * 3, "{pages:?}");
    // One already in steps, whose rebuild after its slimming was cut short every time, goes on
    // handing its space back.
    let stuck = fixture_with_old(3000);
    let db = stuck.db();
    set(&db, SLIMMED, &Value::Null).unwrap();
    db.execute("DELETE FROM state WHERE key=?", [SLIM_REBUILT]).unwrap();
    set(&db, SLIM_REBUILD_TRIES, &json!(MOST_TRIES)).unwrap();
    drop(db);
    let (size, _) = file(&stuck);
    stuck.keep(floor);
    let (kept, pages) = file(&stuck);
    assert!(pages.incremental && pages.free == 0 && kept < size * 2 / 3, "{size} → {kept} {pages:?}");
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

/// Another computer of the person's, in touch with this one.
fn with_a_peer(service: &Service) {
    use crate::usage::insight_mail::Scope;
    service
        .peer_roster(Scope {
            setup: Some("fixture-setup".into()),
            own: Some("first".into()),
            peers: BTreeMap::from([("second".into(), "Lab".into())]),
            connected: BTreeSet::from(["second".into()]),
            ..Default::default()
        })
        .unwrap();
}

/// The `n`th thing a busy computer does: a call of its own counted, and a page of another
/// computer's usage taken.
fn at_work(service: &Service, now: i64, n: u64) {
    use crate::usage::insight_mail::{Mail, Record};
    let used = OneOff { input: 100 + n, output: 10, cache_read: 7, cache_write: 3 };
    service
        .count_one_off("ses_busy", &format!("call-{n}"), "claude-code", "claude-opus-4-6", used, now - 5 * HOUR + n as i64)
        .unwrap();
    let record: Record = serde_json::from_value(json!({
        "key":hash(&json!(["ses_peer_busy",format!("call-{n}")])),"at":now - 4 * HOUR + n as i64,"session":"ses_peer_busy","call":format!("call-{n}"),
        "computer":"second","provider":"claude-code","model":"claude-opus-4-6","title":"On the Lab","attributed":true,
        "tokens":{"input":100 + n,"output":50,"cacheRead":500,"cacheWrite5m":2,"cacheWrite1h":0}}))
    .unwrap();
    let page = Mail::Page {
        after: n, next: n + 1, more: false, epoch: "fixture-epoch".into(), reset: false,
        scanned: Some(now), issues: vec![], records: vec![record],
    };
    service.take_page("second", page).unwrap().expect("the page is taken where the last one ended");
}

/// The box killed (a real process, aborted) in the middle of the rebuild once its bodies are slimmed:
/// every view reads the same, usage counted then is kept, and the next start finishes it.
#[test]
fn a_rebuild_killed_at_any_point_loses_nothing_and_is_finished_by_the_next_start() {
    for point in ["rebuilding", "rebuilt"] {
        let fixture = fixture();
        old_usage(&fixture, 1500, 30);
        make_whole(&fixture);
        let (size, _) = file(&fixture);
        let before = fixture.views();
        killed_at(point, &fixture);
        assert_eq!(fixture.views(), before, "killed at {point}");
        // Usage goes on until the next pass.
        with_a_peer(&fixture.service);
        at_work(&fixture.service, fixture.now, 0);
        let before = fixture.views();
        fixture.keep(Bounds { floor: 1 << 20, ..Bounds::default() });
        assert_eq!(fixture.views(), before, "finished after a kill at {point}");
        fixture.whole();
        let (kept, pages) = file(&fixture);
        assert!(kept < size * 2 / 3 && pages.incremental, "{size} → {kept} after a kill at {point}");
    }
}

/// A file read while the database is being gone through for longer than SQLite waits: it's
/// counted once that's done.
#[tokio::test]
async fn a_log_that_grew_while_the_database_is_rebuilt_is_counted_after_it() {
    let fixture = std::sync::Arc::new(fixture());
    let logs = fixture.service.home.join("logs");
    std::fs::create_dir_all(&logs).unwrap();
    let root = native_index::Root::fixture(logs, crate::usage::native_logs::Kind::Claude, "claude-code");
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
    let gate = fixture.service.hold();
    let db = fixture.db();
    db.execute_batch("BEGIN IMMEDIATE").unwrap();
    let counted = {
        let fixture = fixture.clone();
        std::thread::spawn(move || fixture.service.fold_native_files(&root, vec![], &limits, fixture.now).map(|_| ()).map_err(|e| e.to_string()))
    };
    std::thread::sleep(kuvo_store::sqlite::INSIGHTS_BUSY + Duration::from_secs(1));
    db.execute_batch("COMMIT").unwrap();
    drop(gate);
    assert_eq!(counted.join().unwrap(), Ok(()));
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
    assert_eq!(
        whole.len() - kept.len(),
        14,
        "only the records older than a year went, and those older than 40 days were folded"
    );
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

/// An older beta's index that was never moved is left as it is, on trial and after.
#[test]
fn an_index_an_earlier_beta_kept_is_never_touched() {
    let fixture = fixture();
    let older = fixture.service.home.join("agents/usage/insights.sqlite");
    std::fs::write(&older, "kept").unwrap();
    old_usage(&fixture, 10, 30);
    fixture.keep(Bounds::default());
    assert_eq!(std::fs::read(&older).unwrap(), b"kept");
    assert_eq!(fixture.count("SELECT COUNT(*) FROM event WHERE key LIKE '%bulk%'"), 10);
}

/// Whether a view reads the same once its records older than 40 days are folded: a sum of costs
/// may differ in its last decimal (it's added up in another order), and a conversation's list of
/// calls stops there and says so (`OLDER_CALLS`).
fn reads_the_same(before: &Value, after: &Value) -> bool {
    match (before, after) {
        (Value::Object(b), Value::Object(a)) if a.get("older").is_some_and(|older| older == rollup::OLDER_CALLS) => {
            b.iter().all(|(key, value)| ["calls", "older"].contains(&key.as_str()) || a.get(key).is_some_and(|after| reads_the_same(value, after)))
        }
        (Value::Object(b), Value::Object(a)) => {
            b.len() == a.len() && b.iter().all(|(key, value)| a.get(key).is_some_and(|after| reads_the_same(value, after)))
        }
        (Value::Array(b), Value::Array(a)) => b.len() == a.len() && b.iter().zip(a).all(|(b, a)| reads_the_same(b, a)),
        (Value::Number(b), Value::Number(a)) if b.is_f64() || a.is_f64() => {
            (b.as_f64().unwrap() - a.as_f64().unwrap()).abs() < 2e-6
        }
        _ => before == after,
    }
}

/// The Mini's own index, copied (never the original), as #5574 slims it: every view and route,
/// across periods, zones, filters and its busiest conversations, answers the same before and
/// after, and every record's body reads as it was written. `INSIGHTS_SLIM_TEST_COPY` names a
/// scratch home holding the copy at `agents/usage/insights-2.sqlite`.
#[test]
#[ignore = "needs a copy of a real index"]
fn a_real_index_reads_the_same_once_slimmed() {
    let home = std::path::PathBuf::from(std::env::var("INSIGHTS_SLIM_TEST_COPY").unwrap());
    let path = index_path(&home);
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
    // Each record's body, and when it was: what a pass folds is no record any more.
    let every_body = || {
        let db = service.open().unwrap();
        let mut query = db.prepare(&format!("SELECT key,at,{} FROM event", body_columns("event"))).unwrap();
        let rows = query.query_map([], |row| Ok((row.get::<_, String>(0)?, (row.get::<_, i64>(1)?, Sha256::digest(body_of(row, 2).unwrap()).to_vec())))).unwrap();
        rows.collect::<rusqlite::Result<BTreeMap<_, _>>>().unwrap()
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
            Step::Rebuild => {
                let at = std::time::Instant::now();
                read_through(&index_path(&home));
                eprintln!("read through in {:?}", at.elapsed());
                pass.may_rebuild = true;
            }
            Step::Worked => {}
        }
    }
    eprintln!("{steps} steps in {:?}; longest step {longest:?}", started.elapsed());
    measure("after");
    let after = views();
    if let Ok(out) = std::env::var("INSIGHTS_SLIM_TEST_VIEWS") {
        std::fs::write(format!("{out}/after.json"), serde_json::to_vec_pretty(&after).unwrap()).unwrap();
    }
    let left = every_body();
    assert!(left.iter().all(|(key, body)| written.get(key) == Some(body)), "a record reads differently");
    let recent = Timestamp::now().as_millisecond() - 40 * DAY;
    assert!(written.iter().all(|(key, (at, _))| *at < recent || left.contains_key(key)), "a recent record is gone");
    drop((left, written));
    let differ: Vec<_> = before.as_object().unwrap().iter().filter(|(name, view)| !reads_the_same(view, &after[name.as_str()])).map(|(name, _)| name).collect();
    assert!(differ.is_empty(), "{} views read differently: {differ:?}", differ.len());
    eprintln!("{} views and routes read the same", before.as_object().unwrap().len());
}

/// The Mini's own index, copied (never the original): before and after sizes and the time a
/// pass takes. `INSIGHTS_KEEP_TEST_COPY` names a scratch home holding the copy at
/// `agents/usage/insights-2.sqlite`; `INSIGHTS_KEEP_TEST_NOW` is the day to pretend it is.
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
            // (As once it's read through.)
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

/// Where `fold` can be killed: having read a batch, having let its records go and kept their keys,
/// having added the first of its rollups, having added them all, and once a batch is committed.
const KILL_POINTS: [&str; 5] = ["read", "kept", "rollup", "folded", "committed"];

/// A box's pass over the fixture's home, killed at `point`.
fn killed_at(point: &str, fixture: &Fixture) {
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "usage::insights::keep::tests::keep_until_killed", "--ignored", "--test-threads=1"])
        .env("INSIGHTS_TEST_KILL_AT", point)
        .env("INSIGHTS_TEST_KILL_HOME", fixture.service.home.as_os_str())
        .env("INSIGHTS_TEST_KILL_NOW", fixture.now.to_string())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap();
    assert!(!status.success(), "never killed at {point}");
}

/// The box killed (a real process, aborted) at each point a fold can be at: every view reads the
/// same, no record is both kept and folded, and a later pass finishes the fold (#5599).
#[test]
fn fold_killed_at_any_point_counts_each_record_once() {
    for point in KILL_POINTS {
        let fixture = fixture();
        // (A month and more of usage, enough for several batches.)
        old_usage(&fixture, 600, 45);
        let before = fixture.views();
        // (All but the fold done first, on trial, so the kill lands in a fold.)
        let trial = fixture.service.home.join("run/previous");
        std::fs::create_dir_all(trial.parent().unwrap()).unwrap();
        std::fs::write(&trial, "release").unwrap();
        fixture.keep(Bounds::default());
        std::fs::remove_file(&trial).unwrap();
        let old = |fixture: &Fixture| {
            fixture.count(&format!("SELECT COUNT(*) FROM event WHERE at<{}", fixture.now - rollup::FOLD_AFTER))
        };
        let unfolded = old(&fixture);
        assert!(unfolded > 600);
        killed_at(point, &fixture);
        let folded = fixture.count("SELECT COUNT(*) FROM insight_folded");
        if point == "committed" {
            // (One batch of the child's 50.)
            assert_eq!(unfolded - old(&fixture), 50, "one batch committed");
            assert!(folded > 0);
        } else {
            assert_eq!(folded, 0, "half a fold kept, killed at {point}");
        }
        assert_eq!(fixture.views(), before, "killed at {point}");
        fixture.whole();
        let db = fixture.db();
        kuvo_store::insight_rollup::register_key_hash(&db).unwrap();
        let both: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM event WHERE insight_key_hash(key) IN (SELECT h FROM insight_folded)",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(both, 0, "a record both kept and folded, killed at {point}");
        // A later pass, as after the restart, finishes it.
        fixture.keep(Bounds::default());
        assert_eq!(fixture.views(), before, "finished after a kill at {point}");
        assert_eq!(old(&fixture), 0);
    }
}

/// The box `killed_at` kills: a pass over its home, until it's killed where it's told to be.
#[test]
#[ignore = "run by killed_at"]
fn keep_until_killed() {
    let home = std::path::PathBuf::from(std::env::var("INSIGHTS_TEST_KILL_HOME").unwrap());
    let now: i64 = std::env::var("INSIGHTS_TEST_KILL_NOW").unwrap().parse().unwrap();
    let service = Service::new(home, "Studio".into(), "first".into(), "fixture");
    let mut pass = Pass::default();
    // (Small batches, so the kill lands with more to do.)
    let bounds = Bounds { batch: 50, floor: 1 << 20, ..Bounds::default() };
    loop {
        match service.keep_step(now, &mut pass, bounds).unwrap() {
            Step::Done => break,
            Step::Rebuild => pass.may_rebuild = true,
            Step::Worked => {}
        }
    }
}

/// A peer's page sending again what this computer has folded (a reset, say) counts nothing twice;
/// one sending an old record this computer never had is taken in, and folded in turn (#5599).
#[test]
fn a_peer_sending_folded_records_again_counts_them_once() {
    use crate::usage::insight_mail::{Mail, Record, Scope};
    let temp = tempfile::tempdir().unwrap();
    let service = Service::new(temp.path().into(), "Studio".into(), "first".into(), "fixture");
    for flag in [&service.caught_up, &service.native_ready, &service.engine_ready] {
        flag.store(true, Ordering::Release);
    }
    let now = Timestamp::now().as_millisecond();
    service
        .peer_roster(Scope {
            setup: Some("fixture-setup".into()),
            own: Some("first".into()),
            peers: BTreeMap::from([("second".into(), "Lab".into())]),
            connected: BTreeSet::from(["second".into()]),
            ..Default::default()
        })
        .unwrap();
    let record = |call: &str, days: i64| -> Record {
        serde_json::from_value(json!({"key":hash(&json!(["peer-session",call])),"at":now - days * DAY,
            "session":"peer-session","call":call,"computer":"second","provider":"claude-code","model":"claude-opus-4-6",
            "title":"On the Lab","attributed":true,"tokens":{"input":100,"output":50,"cacheRead":500,"cacheWrite5m":2,"cacheWrite1h":0}}))
        .unwrap()
    };
    let page = |after: u64, next: u64, reset: bool, records: Vec<Record>| Mail::Page {
        after,
        next,
        more: false,
        epoch: if reset { "later-epoch" } else { "fixture-epoch" }.into(),
        reset,
        scanned: Some(now),
        issues: vec![],
        records,
    };
    let tokens = || {
        let ask = [("period", "90"), ("zone", "UTC")].map(|(k, v)| (k.to_string(), v.to_string()));
        service.summary(ask.into_iter().collect()).unwrap()["data"]["totals"]["tokens"].clone()
    };
    service
        .take_page("second", page(0, 2, false, vec![record("a", 50), record("b", 60)]))
        .unwrap();
    let both = tokens();
    let fold = || {
        let mut pass = Pass::default();
        loop {
            match service.keep_step(now, &mut pass, Bounds::default()).unwrap() {
                Step::Done => break,
                Step::Rebuild => pass.may_rebuild = true,
                Step::Worked => {}
            }
        }
    };
    fold();
    let count = |sql: &str| service.open().unwrap().query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
    assert_eq!(count("SELECT COUNT(*) FROM event"), 0);
    assert_eq!(tokens(), both);
    // The Lab starts over: everything again, and one this computer never had.
    service
        .take_page("second", page(2, 3, true, vec![record("a", 50), record("b", 60), record("c", 55)]))
        .unwrap()
        .expect("the page taken");
    assert_eq!(count("SELECT COUNT(*) FROM event"), 1);
    let all = tokens();
    assert_eq!(all.as_u64().unwrap(), both.as_u64().unwrap() / 2 * 3);
    fold();
    assert_eq!(count("SELECT COUNT(*) FROM event"), 0);
    assert_eq!(tokens(), all);
}

/// A busy computer's year, generated (#5599): its size kept whole, and once records older than
/// 40 days are folded, with every view and route reading the same. `INSIGHTS_YEAR_TEST_HOME`
/// names a scratch home; `INSIGHTS_YEAR_TEST_SESSIONS` how many conversations a day (78 is a busy
/// computer's 14,000 records a day: about 6 GB a year kept whole, as #5574 measured on the Mini).
/// Each conversation's turns, calls and messages come at a real pace: a turn every few minutes
/// for an hour or two, ten or so calls a turn a few seconds apart.
#[test]
#[ignore = "writes a generated year to a scratch home"]
fn a_busy_year_folds_to_its_size() {
    let home = std::path::PathBuf::from(std::env::var("INSIGHTS_YEAR_TEST_HOME").unwrap());
    let per_day: u64 = std::env::var("INSIGHTS_YEAR_TEST_SESSIONS").map_or(8, |n| n.parse().unwrap());
    let service = Service::new(home.clone(), "Mini".into(), "first".into(), "fixture");
    for flag in [&service.caught_up, &service.native_ready, &service.engine_ready] {
        flag.store(true, Ordering::Release);
    }
    service.scope.lock().unwrap().peers = BTreeMap::from([("Ux1bJ3cK9mQ2vR7tY4wP8sD6fG0hL5nZaBcDeFgHiJk".into(), "Lab".into())]);
    let now = Timestamp::now().as_millisecond();
    let mut random = 0x9e37_79b9_7f4a_7c15_u64;
    let mut next = move |below: u64| {
        random ^= random << 13;
        random ^= random >> 7;
        random ^= random << 17;
        random % below
    };
    let computers = ["first", "Ux1bJ3cK9mQ2vR7tY4wP8sD6fG0hL5nZaBcDeFgHiJk"];
    let models = [("claude-opus-4-6", "claude"), ("claude-haiku-4-5", "claude"), ("gpt-6", "codex")];
    let skills = [json!([]), json!([]), json!([]), json!(["review"]), json!(["release-notes", "review"]), json!(["tests"])];
    let bots = [None, None, Some(("bot_lead", "Lead")), Some(("bot_review", "Reviewer"))];
    let started = std::time::Instant::now();
    let mut records = 0u64;
    // (A year made by an earlier run is used again: making it takes minutes. One cut short is
    // made again.)
    let made = home.join("made").exists();
    if !made {
        let _ = std::fs::remove_dir_all(home.join("agents"));
    }
    if made {
        records = service.open().unwrap().query_row("SELECT COUNT(*) FROM event", [], |r| r.get(0)).unwrap();
        assert!(records > 0 && service.open().unwrap().query_row("SELECT COUNT(*) FROM insight_rollup", [], |r| r.get::<_, i64>(0)).unwrap() == 0);
    }
    if !made {
        let mut db = service.open().unwrap();
        let mut seq = 0;
        for day in (0..365).rev() {
            let tx = db.transaction().unwrap();
            for conversation in 0..per_day {
                let session = format!("ses_{}", &hash(&json!([day, conversation]))[..26]);
                let computer = computers[usize::from(next(10) < 3)];
                let bot = bots[next(4) as usize];
                let skills = &skills[next(6) as usize];
                let title = format!("Conversation {conversation} on day {day} about a change to the box");
                let mut at = now - day * DAY - next(20 * HOUR as u64) as i64 - 2 * HOUR;
                for turn in 0..(5 + next(20)) {
                    let (model, provider) = models[if next(10) < 8 { 0 } else { 1 + next(2) as usize }];
                    let mut body = |key: String, at: i64, human: bool, supersedes: Option<&str>, tokens: u64| {
                        let mut body = json!({"key":key,"at":at,"session":session,"call":format!("call_{}", &key[..20]),
                            "computer":computer,"provider":provider,"account":format!("{computer}/{provider}-code"),
                            "model":model,"agent":"build","title":title,"skills":skills,"attributed":true,"accountObserved":true,
                            "nativeSession":format!("{}-{}", &hash(&json!([session]))[..8], &hash(&json!([session]))[8..36]),
                            "pricingModels":[model],"reportedTotal":tokens * 7,
                            "tokens":{"input":tokens,"output":tokens / 3,"cacheRead":tokens * 5,"cacheWrite5m":tokens / 2,"cacheWrite1h":0,"fast":false}});
                        if let Some((id, name)) = bot {
                            body["bot"] = json!(id);
                            body["botName"] = json!(name);
                            body["botOwn"] = json!(true);
                        }
                        if let Some(hidden) = supersedes {
                            body["supersedes"] = json!(hidden);
                        }
                        if human {
                            body["human"] = json!(true);
                            body.as_object_mut().unwrap().remove("tokens");
                        }
                        let n = |v: u64| (!human).then_some(v);
                        save_event(&tx, &mut seq, at, body, n(1).map(|_| tokens as f64 * 3e-6), n(tokens * 2), n(tokens * 7), n(tokens), n(tokens * 5), n(tokens / 2), n(tokens / 3)).unwrap();
                    };
                    body(hash(&json!([session, turn, "said"])), at, true, None, 0);
                    let step = hash(&json!([session, turn]));
                    let calls = 5 + next(11) as i64;
                    let mut call_at = at + 2_000;
                    for call in 0..calls {
                        call_at += 5_000 + next(25_000) as i64;
                        body(hash(&json!([session, turn, call])), call_at, false, Some(&step), 200 + next(20_000));
                    }
                    body(step.clone(), call_at, false, None, 1000);
                    records += calls as u64 + 2;
                    at = call_at + 60_000 + next(8 * 60_000) as i64;
                }
            }
            set(&tx, "sequence", &json!(seq)).unwrap();
            tx.commit().unwrap();
        }
        set(&db, "rust-local-scan", &json!(now)).unwrap();
        db.execute_batch("VACUUM").unwrap();
    }
    eprintln!("{records} records generated in {:?}", started.elapsed());
    if !made {
        std::fs::write(home.join("made"), "").unwrap();
        return;
    }
    let views = || {
        let ask = |pairs: &[(&str, &str)]| pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<BTreeMap<_, _>>();
        let mut views = json!({});
        let mut slowest = (Duration::ZERO, String::new());
        let mut timed = |name: String, answer: &dyn Fn() -> Value| {
            let at = std::time::Instant::now();
            let mut value = answer();
            if let Some(data) = value["data"].as_object_mut() {
                data.remove("asOf");
                data.remove("older");
                if let Some(calls) = data.get_mut("calls").and_then(Value::as_array_mut) {
                    calls.retain(|call| call["at"].as_i64().unwrap() >= now - rollup::FOLD_AFTER);
                }
            }
            eprintln!("{name}: {:?}", at.elapsed());
            if at.elapsed() > slowest.0 {
                slowest = (at.elapsed(), name.clone());
            }
            views[name] = value;
        };
        // (Days starting on a quarter hour. A debug build reads a year slowly: the views a year
        // and a quarter of one read.)
        for zone in ["Asia/Kathmandu"] {
            for period in ["90", "365"] {
                let base = [("period", period), ("zone", zone)];
                timed(format!("overview {zone} {period}"), &|| service.view(ask(&base), View::Overview).unwrap());
                timed(format!("sessions {zone} {period}"), &|| service.view(ask(&base), View::Sessions).unwrap());
                for (filter, value) in [("bot", "bot_lead"), ("computer", computers[1])] {
                    let mut narrowed = ask(&base);
                    narrowed.insert(filter.into(), value.into());
                    timed(format!("overview {zone} {period} {filter}"), &|| service.view(narrowed.clone(), View::Overview).unwrap());
                }
                if period != "365" {
                    timed(format!("summary {zone} {period}"), &|| service.summary(ask(&base)).unwrap());
                    let mut bot = ask(&base);
                    bot.insert("bot".into(), "bot_review".into());
                    timed(format!("summary {zone} {period} bot"), &|| service.summary(bot.clone()).unwrap());
                }
            }
        }
        eprintln!("slowest view {slowest:?}");
        views
    };
    let measure = |label: &str| -> (i64, i64) {
        let db = service.open().unwrap();
        db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(())).unwrap();
        let pages = Pages::read(&db).unwrap();
        let count = |sql: &str| db.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
        let (raw, rollups, keys) = (
            count("SELECT COUNT(*) FROM event"),
            count("SELECT COUNT(*) FROM insight_rollup"),
            count("SELECT COUNT(*) FROM insight_folded"),
        );
        let used = (pages.count - pages.free) * pages.size;
        eprintln!(
            "{label}: {} MB in use ({} MB file); {raw} records, {rollups} rollups, {keys} folded keys",
            used >> 20,
            std::fs::metadata(index_path(&home)).unwrap().len() >> 20
        );
        (used, raw)
    };
    // (In runs of a few minutes, each carrying on from the last, as passes after a restart: the
    // views before, then the fold, then the views after.)
    let kept = home.join("before.json");
    if !kept.exists() {
        let (whole, _) = measure("kept whole");
        let before = json!({"whole":whole,"records":records,"views":views()});
        std::fs::write(&kept, serde_json::to_vec(&before).unwrap()).unwrap();
        return;
    }
    let before: Value = serde_json::from_slice(&std::fs::read(&kept).unwrap()).unwrap();
    let (whole, records) = (before["whole"].as_i64().unwrap(), before["records"].as_u64().unwrap());
    let started = std::time::Instant::now();
    let (mut steps, mut longest) = (0, Duration::ZERO);
    let mut pass = Pass::default();
    loop {
        if started.elapsed() > Duration::from_secs(400) {
            eprintln!("{steps} steps, longest {longest:?}: not done, run again");
            return;
        }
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
    let (folded, _) = measure("folded");
    let after = views();
    // (A sum of costs is added up in another order from rollups: the same to a billionth.)
    fn same(a: &Value, b: &Value) -> bool {
        match (a, b) {
            (Value::Number(x), Value::Number(y)) if x.is_f64() || y.is_f64() => {
                let (x, y) = (x.as_f64().unwrap(), y.as_f64().unwrap());
                (x - y).abs() <= 1e-9 * x.abs().max(y.abs()).max(1.0)
            }
            (Value::Array(x), Value::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(x, y)| same(x, y)),
            (Value::Object(x), Value::Object(y)) => {
                x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| same(v, w)))
            }
            _ => a == b,
        }
    }
    for (name, view) in before["views"].as_object().unwrap() {
        assert!(same(&after[name], view), "{name} reads differently:\n{}\n{}", after[name], view);
    }
    // At a busy computer's 14,000 records a day: what's kept, and what it comes to in a year.
    let year = 14_000.0 * 365.0 / records as f64;
    eprintln!(
        "a year: {:.2} GB kept whole, {:.2} GB folded ({:.0} B a record whole)",
        whole as f64 * year / 1e9,
        folded as f64 * year / 1e9,
        whole as f64 / records as f64
    );
}

/// Two partial copies share b. The total alone can't tell us how much to subtract for it.
#[test]
fn saved_origins_distinguish_overlapping_groups_across_batches_and_rebuilds() {
    let mut union = BTreeMap::new();
    for calls in [[("a", 2), ("b", 4)], [("b", 4), ("c", 8)]] {
        let home = tempfile::tempdir().unwrap();
        let service = Service::new(home.path().into(), "Studio".into(), "first".into(), "fixture");
        let mut db = service.open().unwrap();
        let at = 100 * DAY;
        let tx = db.transaction().unwrap();
        let mut seq = 0;
        for (key, tokens) in calls {
            usage(&tx, &mut seq, at, key, "ses", "second", json!({"supersedes":"turn"}));
            tx.execute("UPDATE event SET tokens=? WHERE key=?", params![tokens, key]).unwrap();
        }
        usage(&tx, &mut seq, at, "other", "ses", "first", json!({}));
        while rollup::fold(&tx, at + 1, 1).unwrap() {}
        rollup::relabel(&tx, "ses", Some("root"), None).unwrap();
        tx.commit().unwrap();
        db.execute_batch("VACUUM").unwrap();
        let mut query = db.prepare(
            "SELECT r.computer,r.n,p.h,p.hidden,p.tokens FROM insight_rollup r
             JOIN insight_part p USING(group_id) JOIN insight_folded f ON f.h=p.h WHERE NOT f.superseded"
        ).unwrap();
        let mut rows = query.query([]).unwrap();
        let mut seen = 0;
        while let Some(row) = rows.next().unwrap() {
            seen += 1;
            let key = row.get::<_, i64>(2).unwrap();
            if key == rollup::key_hash("other") {
                assert_eq!(row.get::<_, String>(0).unwrap(), "first");
                assert_eq!(row.get::<_, i64>(1).unwrap(), 1);
                continue;
            }
            assert_eq!(row.get::<_, String>(0).unwrap(), "second");
            assert_eq!(row.get::<_, i64>(1).unwrap(), 2);
            assert_eq!(row.get::<_, i64>(3).unwrap(), rollup::key_hash("turn"));
            union.insert(key, row.get::<_, i64>(4).unwrap());
        }
        assert_eq!(seen, 3);
        assert!(rollup::let_go(&db, at + rollup::BUCKET, 10).unwrap());
        assert_eq!(db.query_row("SELECT COUNT(*) FROM insight_part", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
    }
    assert_eq!(union.len(), 3);
    assert_eq!(union.values().sum::<i64>(), 14);
}

#[test]
fn saved_origins_remember_only_local_deletions_until_the_call_expires_or_returns() {
    use crate::usage::insight_mail::Mail;
    let home = tempfile::tempdir().unwrap();
    let open = || Service::new(home.path().into(), "Studio".into(), "first".into(), "fixture");
    let now = Timestamp::now().as_millisecond();
    let at = now - DAY;
    let step = json!({"key":"turn","provider":"claude","at":at});
    let key = |i| hash(&json!(["call",i]));
    {
        let service = open();
        let pricing = service.pricing().unwrap();
        let mut db = service.open().unwrap();
        let tx = db.transaction().unwrap();
        let mut seq = 0;
        for i in 0..3 {
            usage(&tx, &mut seq, at, &key(i), "ses", "first", json!({"supersedes":"turn"}));
        }
        tx.execute("UPDATE event SET sender='second' WHERE key=?", [key(2)]).unwrap();
        reconcile_native_step(&tx, &mut seq, now, &pricing, &step, "claude-code", None, at).unwrap();
        tx.commit().unwrap();
    }
    let service = open();
    with_a_peer(&service);
    // A beta can open the index after a mark expires without having run the sweep.
    service.open().unwrap().execute(
        "INSERT INTO insight_deleted VALUES(unhex(?),?,?)", params![key(4), now-KEEP-DAY, now-DAY]
    ).unwrap();
    let page = Mail::Page {
        after: 0, next: 3, more: false, epoch: "fixture".into(), reset: false, scanned: Some(now), issues: vec![],
        records: [0, 3, 4].map(|i| serde_json::from_value(json!({
            "key":key(i),"at":at,"session":"ses","call":"test","computer":(if i == 0 {"first"} else {"second"}),"provider":"claude"
        })).unwrap()).to_vec(),
    };
    service.take_page("second", page).unwrap().unwrap();
    let db = service.open().unwrap();
    let count = |sql: &str| db.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
    assert_eq!(count("SELECT COUNT(*) FROM event"), 3, "only the unexpired mark blocks a copy");
    assert_eq!(count(&format!("SELECT COUNT(*) FROM event WHERE key='{}'", key(0))), 0);
    assert_eq!(count(&format!("SELECT COUNT(*) FROM insight_deleted WHERE at={at} AND deleted={now}")), 2);
    usage(&db, &mut 3, at, &key(1), "ses", "first", json!({"supersedes":"turn"}));
    assert_eq!(count("SELECT COUNT(*) FROM event"), 4);
    assert_eq!(count("SELECT COUNT(*) FROM insight_deleted"), 2);
    assert!(rollup::let_go(&db, at, 10).unwrap());
    assert_eq!(count("SELECT COUNT(*) FROM insight_deleted"), 1);
    assert!(rollup::let_go(&db, at + 1, 10).unwrap());
    assert_eq!(count("SELECT COUNT(*) FROM insight_deleted"), 0);
}

#[test]
fn a_native_correction_with_an_existing_mark_keeps_the_newer_deletion() {
    let home = tempfile::tempdir().unwrap();
    let service = Service::new(home.path().into(), "Studio".into(), "first".into(), "fixture");
    let pricing = service.pricing().unwrap();
    let mut db = service.open().unwrap();
    let tx = db.transaction().unwrap();
    let now = Timestamp::now().as_millisecond();
    let at = now - DAY;
    let step = json!({"key":"turn","provider":"claude","at":at});
    let key = hash(&json!(["call", 1]));
    let other = hash(&json!(["call", 2]));
    let mut seq = 0;
    let mark = |key: &str, deleted: i64| {
        tx.execute("INSERT INTO insight_deleted VALUES(unhex(?),?,?)", params![key, at - 1, deleted]).unwrap();
    };
    let saved = |key: &str| -> Option<(i64, i64)> {
        tx.query_row("SELECT at,deleted FROM insight_deleted WHERE key=unhex(?)", [key], |r| {
            Ok((r.get(0)?, r.get(1)?))
        }).optional().unwrap()
    };
    // A local observation can take over a peer's row through save_event's DO UPDATE.
    usage(&tx, &mut seq, at, &key, "ses", "first", json!({"supersedes":"turn"}));
    tx.execute("UPDATE event SET sender='second' WHERE key=?", [&key]).unwrap();
    mark(&key, now - 1);
    usage(&tx, &mut seq, at, &key, "ses", "first", json!({"supersedes":"turn"}));
    assert_eq!(saved(&key), None);

    // A rollback can also leave marks alongside local records. Neither conflicts
    // nor a clock correction should stop the rest of the turn from being read.
    usage(&tx, &mut seq, at, &other, "ses", "first", json!({"supersedes":"turn"}));
    mark(&key, now - 1);
    mark(&other, now + 1);
    reconcile_native_step(&tx, &mut seq, now, &pricing, &step, "claude-code", None, at).unwrap();
    assert_eq!(saved(&key), Some((at, now)));
    assert_eq!(saved(&other), Some((at - 1, now + 1)));
    assert_eq!(tx.query_row("SELECT COUNT(*) FROM event", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
    tx.commit().unwrap();
}

#[test]
fn saved_origins_leave_beta_contributions_unknown_through_an_upgrade_and_rollback() {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(SQL).unwrap();
    native_index::schema(&db).unwrap();
    // Both betas write rollups by name, and folded keys by position.
    let beta = |key: &str| {
        kuvo_store::insight_rollup::schema_in(&db, "main").unwrap();
        db.execute(
            "INSERT INTO insight_rollup(at,last,session,computer,provider,account,model,agent,title,human,skills,n,unpriced,partial,tokens)
             VALUES(0,1,'ses','first','claude','first/claude-code','claude-opus-4-6','build','About ses',0,'[\"review\"]',1,0,0,160)",
            [],
        ).unwrap();
        db.execute("INSERT INTO insight_folded VALUES(?,1,0)", [rollup::key_hash(key)]).unwrap();
    };
    beta("before");
    rollup::schema(&db).unwrap();
    usage(&db, &mut 0, 1, "during", "ses", "first", json!({}));
    rollup::fold(&db, 2, 10).unwrap();
    let read = || db.query_row("SELECT SUM(tokens) FROM insight_rollup WHERE computer='first'", [], |r| r.get::<_,i64>(0)).unwrap();
    assert_eq!(read(), 320);
    beta("after");
    // A beta can also add to a group made by the newer writer. It leaves the
    // original part intact and the additional amount has no linked key.
    db.execute("UPDATE insight_rollup SET n=n+1,tokens=tokens+15 WHERE group_id IS NOT NULL", []).unwrap();
    db.execute("INSERT INTO insight_folded VALUES(?,1,0)", [rollup::key_hash("extra")]).unwrap();
    rollup::schema(&db).unwrap();
    usage(&db, &mut 1, 1, "again", "ses", "first", json!({}));
    rollup::fold(&db, 2, 10).unwrap();
    for key in ["before", "during", "after", "extra", "again"] {
        assert!(rollup::folded(&db, key, None).unwrap());
    }
    assert_eq!(read(), 655);
    let unknown: i64 = db.query_row(
        "SELECT r.tokens-SUM(p.tokens) FROM insight_rollup r JOIN insight_part p USING(group_id) GROUP BY r.group_id",
        [], |r| r.get(0),
    ).unwrap();
    assert_eq!(unknown, 15);
    let origins: (i64, i64) = db.query_row(
        "SELECT SUM(group_id IS NULL), SUM(group_id IS NOT NULL) FROM insight_rollup", [], |r| Ok((r.get(0)?, r.get(1)?))
    ).unwrap();
    assert_eq!(origins, (2, 1));
    assert_eq!(db.query_row("SELECT COUNT(*) FROM insight_part WHERE h IN (?,?)",
        params![rollup::key_hash("during"), rollup::key_hash("again")], |r| r.get::<_,i64>(0)).unwrap(), 2);
}

/// Compact the same synthetic index with and without the additional data. Compare actual
/// file lengths so free pages or an uncheckpointed WAL can't hide the cost.
#[test]
fn saved_origins_have_a_bounded_disk_cost() {
    let calls: i64 = if std::env::var_os("KUVO_TEST_INSIGHTS_DISK").is_some() { 130_000 } else { 1_300 };
    let home = tempfile::tempdir().unwrap();
    let service = Service::new(home.path().into(), "Studio".into(), "first".into(), "fixture");
    let mut db = service.open().unwrap();
    // 90 days, ten native calls a turn. All have a price and all six token counts.
    db.execute(
        "WITH RECURSIVE calls(i) AS (SELECT 0 UNION ALL SELECT i+1 FROM calls WHERE i+1<?1)
         INSERT INTO event(key,received,at,session,computer,provider,human,partial,cost,tokens,input,
                           cache_read,cache_write,output,processed,skills,body,supersedes)
         SELECT printf('%064x',i),?2,?2+i*?3/?1,'ses','first','claude',0,0,0.031,
                2200+i%8000,1500+i%8000,18000,300,400,20200+i%8000,'[]','{}',printf('%064x',?1+i/10)
         FROM calls",
        params![calls, 100*DAY, 90*DAY],
    ).unwrap();
    for days in [50, 90] {
        let tx = db.transaction().unwrap();
        while rollup::fold(&tx, (100+days)*DAY, 250).unwrap() {}
        tx.commit().unwrap();
        let path = home.path().join(format!("day-{days}.sqlite"));
        db.execute("VACUUM INTO ?", [path.to_str().unwrap()]).unwrap();
        let copy = Connection::open(&path).unwrap();
        let size = || {
            copy.execute_batch("VACUUM; PRAGMA wal_checkpoint(TRUNCATE)").unwrap();
            std::fs::metadata(&path).unwrap().len()
        };
        let folded: u64 = copy.query_row("SELECT COUNT(*) FROM insight_part", [], |r| r.get(0)).unwrap();
        assert_eq!(folded, ((calls * days + 89) / 90) as u64);
        let current = size();
        let deleted = copy.execute(
            "INSERT INTO insight_deleted SELECT unhex(printf('%064llx',h)),at,? FROM insight_folded WHERE NOT superseded LIMIT ?",
            params![191*DAY, calls/100],
        ).unwrap();
        let marked = size();
        copy.execute_batch(
            "DROP TRIGGER insight_deleted_copy; DROP TRIGGER insight_deleted_return; DROP TRIGGER insight_deleted_local;
             DROP TABLE insight_deleted; DROP TRIGGER insight_parts_expire; DROP TABLE insight_part;
             ALTER TABLE insight_rollup DROP COLUMN group_id;"
        ).unwrap();
        let beta = size();
        eprintln!("Insights disk: {calls} calls, {folded} folded, {beta} -> {current} (+{} bytes), {deleted} extra marks +{} bytes", current-beta, marked-current);
        assert!(current-beta < 70*folded + 65536);
        assert!(marked-current < 120*deleted as u64 + 8192);
    }
}
