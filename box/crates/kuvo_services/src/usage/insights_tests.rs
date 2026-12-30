use super::*;

#[test]
fn a_failed_schema_change_leaves_no_partial_usage_tables() {
    let home = tempfile::tempdir().unwrap();
    let service = Service::new(home.path().to_owned(), "Here".into(), String::new(), "here");
    let path = index_path(home.path());
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let db = Connection::open(&path).unwrap();
    // The last table can't be made while an index has its name.
    db.execute_batch("CREATE TABLE insight_before(id INTEGER);
                      CREATE INDEX insight_project ON insight_before(id);").unwrap();
    assert!(service.open().is_err());
    let exists = |name: &str| db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name=?1)",
        [name], |row| row.get::<_, bool>(0),
    ).unwrap();
    assert!(!exists("native_root"));
    db.execute_batch("DROP TABLE insight_before;").unwrap();
    service.open().unwrap();
    assert!(exists("native_root"));
    assert!(exists("insight_project"));
}

#[cfg(test)]
mod price_cache {
    use super::*;

    #[test]
    pub(super) fn day_bounds_follow_civil_midnight_across_dst_and_fractional_offsets() {
        let epoch = |time: &str| time.parse::<Timestamp>().unwrap().as_millisecond();
        let zone = TimeZone::get("America/New_York").unwrap();
        let bounds = time_bounds(epoch("2026-03-09T12:00:00Z"), &zone, 7).unwrap();
        assert_eq!(
            bounds[5],
            ("2026-03-08".into(), epoch("2026-03-08T05:00:00Z"))
        );
        assert_eq!(
            bounds[6],
            ("2026-03-09".into(), epoch("2026-03-09T04:00:00Z"))
        );
        let fall = time_bounds(epoch("2026-11-02T12:00:00Z"), &zone, 7).unwrap();
        assert_eq!(
            fall[5],
            ("2026-11-01".into(), epoch("2026-11-01T04:00:00Z"))
        );
        assert_eq!(
            fall[6],
            ("2026-11-02".into(), epoch("2026-11-02T05:00:00Z"))
        );
        let nepal = time_bounds(
            epoch("2026-11-18T12:00:00Z"),
            &TimeZone::get("Asia/Kathmandu").unwrap(),
            7,
        )
        .unwrap();
        assert_eq!(
            nepal[6],
            ("2026-11-18".into(), epoch("2026-11-17T18:15:00Z"))
        );
    }

    #[test]
    pub(super) fn a_price_book_is_shared_until_a_catalog_file_changes() {
        let scratch = tempfile::tempdir().unwrap();
        let service = Service::new(
            scratch.path().to_owned(),
            "Fixture".into(),
            "fixture".into(),
            "fixture",
        );
        let first = service.pricing().unwrap();
        assert!(Arc::ptr_eq(&first, &service.pricing().unwrap()));
        let folder = scratch.path().join("agents/usage/pricing");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("litellm.json"), br#"{"models":{}}"#).unwrap();
        let newer = service.pricing().unwrap();
        assert!(!Arc::ptr_eq(&first, &newer));
        assert!(Arc::ptr_eq(&newer, &service.pricing().unwrap()));
    }
}

#[cfg(test)]
mod lineage_repair_tests {
    use super::*;

    #[test]
    pub(super) fn a_manual_engine_header_refresh_repairs_retained_calls_without_recounting_their_origin() {
        let temp = tempfile::tempdir().unwrap();
        let service = Service::new(
            temp.path().into(),
            "New computer".into(),
            "new-key".into(),
            "fixture",
        );
        let folder = service.home.join("data/opencode");
        std::fs::create_dir_all(&folder).unwrap();
        let maker = folder.join("opencode.db");
        let at = Timestamp::now().as_millisecond() - 60_000;
        let db = Connection::open(&maker).unwrap();
        db.execute_batch("CREATE TABLE session_v2(id TEXT PRIMARY KEY,title TEXT,parent_id TEXT,metadata TEXT);CREATE TABLE session_message(id TEXT,session_id TEXT,time_created INTEGER,time_updated INTEGER,type TEXT,data TEXT);").unwrap();
        for (id, parent, metadata) in [
            ("starter", None, json!({"kuvo":{"startedBy":"bot-chat"}})),
            ("work", None, json!({"kuvo":{"startedBy":"starter"}})),
            (
                "child",
                Some("work"),
                json!({"kuvo":{"by":{"bot":"other"}}}),
            ),
        ] {
            db.execute(
                "INSERT INTO session_v2 VALUES(?,?,?,?)",
                params![id, id, parent, metadata.to_string()],
            )
            .unwrap();
        }
        // The maker has an old copy with different counts. It is not a local
        // observation of the retained call and must not replace its origin.
        db.execute("INSERT INTO session_message VALUES(?,?,?,?,?,?)",params!["old","work",at,at,"assistant",json!({"model":{"providerID":"claude","id":"claude-opus-4-6"},"time":{"completed":at,"origin":"first"},"tokens":{"input":9999,"output":50,"cache":{"read":500,"write":2}}}).to_string()]).unwrap();
        drop(db);
        // As the box names it (engine_index::databases): its real path, as a temporary
        // folder may be behind a link (/var on a Mac).
        let maker = maker.canonicalize().unwrap();
        let bot = service.home.join("bots/bot_lead");
        std::fs::create_dir_all(&bot).unwrap();
        std::fs::write(
            bot.join("bot.json"),
            json!({"id":"bot_lead","kuvo":1,"name":"Lead"}).to_string(),
        )
        .unwrap();
        std::fs::write(bot.join("session"), "bot-chat").unwrap();
        service.fold_engine(vec![maker.clone()], false).unwrap();
        // The other computer's observations arrive after the maker channel's
        // first scan. The next explicit refresh must recover their lineage even
        // though that channel's database revision did not change.
        let db = service.open().unwrap();
        let mut seq = 0;
        for session in ["work", "child"] {
            let key = hash(&json!(["engine", session, "old"]));
            save_event(&db,&mut seq,at,json!({"key":key,"at":at,"session":session,"call":"old","computer":"first","provider":"claude","model":"claude-opus-4-6","attributed":true,"tokens":{"input":100,"output":50,"cacheRead":500,"cacheWrite5m":2,"cacheWrite1h":0}}),Some(0.123),Some(152),Some(652),Some(100),Some(500),Some(2),Some(50)).unwrap();
        }
        set(&db, "sequence", &json!(seq)).unwrap();
        drop(db);
        service.fold_engine(vec![maker.clone()], true).unwrap();
        let db = service.open().unwrap();
        for (session, root) in [("work", None), ("child", Some("work"))] {
            let (body, processed, cost): (String, u64, f64) = db
                .query_row(
                    &format!("SELECT processed,cost,{} FROM event WHERE session=?", body_columns("event")),
                    [session],
                    |row| Ok((body_of(row, 2)?, row.get(0)?, row.get(1)?)),
                )
                .unwrap();
            let body: Value = serde_json::from_str(&body).unwrap();
            assert_eq!(body["computer"], "first");
            assert_eq!(processed, 652);
            assert_eq!(cost, 0.123);
            assert_eq!(body["bot"], "bot_lead");
            assert_eq!(body["root"].as_str(), root);
        }
        let key = format!(
            "scan/rust-engine-v1/{}",
            hex::encode(Sha256::digest(maker.as_os_str().as_encoded_bytes()))
        );
        assert_eq!(get(&db, &format!("{key}/decoded")).unwrap(), Some(json!(0)));
    }
}

#[cfg(test)]
mod more_coverage {
    use super::*;
    use crate::usage::insight_mail::{Cursor, Mail, Record, Scope};
    use std::sync::atomic::Ordering::Release;
    pub(super) fn ready(service: &Service) {
        service.caught_up.store(true, Release);
        service.native_ready.store(true, Release);
        service.engine_ready.store(true, Release);
    }
    pub(super) fn query() -> BTreeMap<String, String> {
        BTreeMap::from([("period".into(), "7".into()), ("zone".into(), "UTC".into())])
    }
    pub(super) fn record(at: i64, session: &str, call: &str, computer: &str, attributed: bool) -> Record {
        serde_json::from_value(json!({"key":hash(&json!([session,call])),"at":at,"session":session,"call":call,"computer":computer,"provider":"claude-code","model":"fixture-peer-price","bot":"bot_demo","botName":"Demo","attributed":attributed,"tokens":{"input":100,"output":50,"cacheRead":500,"cacheWrite5m":2,"cacheWrite1h":0}})).unwrap()
    }
    #[tokio::test]
    async fn only_a_committed_last_page_covers_a_sleeping_sandbox() {
        let home = tempfile::tempdir().unwrap();
        let service = Service::new(home.path().into(), "Desk".into(), "desk".into(), "fixture");
        let mut scope = Scope {
            setup: Some("setup".into()), own: Some("desk".into()),
            peers: [("lab".into(), "Lab".into())].into(), rentals: ["lab".into()].into(),
            ..Default::default()
        };
        service.peer_roster(scope.clone()).unwrap();
        let now = kuvo_store::now_ms();
        let late = || service.behind_computers(None, &json!([]), now + DAY).1;
        let missing = late();
        assert_eq!(missing[0]["standby"], true);
        assert_eq!(missing[0]["away"], false);
        let page = |after, next| Mail::Page {
            after, next, epoch: "e1".into(), more: false, reset: false, scanned: Some(now),
            issues: vec![], records: vec![],
        };
        scope.connected.insert("lab".into());
        service.peer_roster(scope.clone()).unwrap();
        service.take_page("lab", page(0, 1)).unwrap();
        assert!(!service.take_last_page("lab", page(0, 2)).unwrap());
        scope.connected.clear();
        service.peer_roster(scope.clone()).unwrap();
        assert_eq!(late().len(), 1, "an old or out-of-order copy isn't a final receipt");
        scope.connected.insert("lab".into());
        service.peer_roster(scope.clone()).unwrap();
        assert!(service.take_last_page("lab", page(1, 2)).unwrap());
        scope.connected.clear();
        service.peer_roster(scope.clone()).unwrap();
        assert!(late().is_empty(), "the final copy stays complete throughout standby");
        scope.connected.insert("lab".into());
        service.peer_roster(scope.clone()).unwrap();
        scope.connected.clear();
        service.peer_roster(scope).unwrap();
        assert_eq!(late().len(), 1, "a later unclean stop isn't covered by that receipt");
    }

    #[tokio::test]
    async fn a_missed_screen_delta_is_replaced_from_the_last_checked_digest() {
        let home = tempfile::tempdir().unwrap();
        let make = |here: &str, other: &str| {
            let service = Service::new(home.path().join(here), here.into(), here.into(), "fixture");
            service.peer_roster(Scope {
                setup: Some("fixture-setup".into()), own: Some(here.into()),
                peers: BTreeMap::from([(other.into(), other.into())]),
                connected: BTreeSet::from([other.into()]), ..Default::default()
            }).unwrap();
            ready(&service);
            service
        };
        let reader = make("studio", "lab");
        let writer = make("lab", "studio");
        let now = kuvo_store::now_ms();
        let db = writer.open().unwrap();
        let mut seq = 0;
        let mut call = |n: usize| {
            let session = hash(&json!(n % 200));
            let row = record(now - 1, &session, &format!("msg_{n}"), "lab", true);
            save_event(&db, &mut seq, now, serde_json::to_value(row).unwrap(), Some(0.000252),
                Some(152), Some(652), Some(100), Some(500), Some(2), Some(50)).unwrap();
            set(&db, "sequence", &json!(seq)).unwrap();
            writer.changed_summary();
        };
        for n in 0..200 { call(n); }
        reader.summary_reply(query()).unwrap();
        let request = || reader.summary_pull("lab", &reader.looks.borrow()).unwrap();
        let answer = |pull| writer.peer_summary("studio", pull, 0).unwrap().unwrap();
        let first = answer(request());
        assert!(first["groups"].is_string());
        assert!(reader.take_summary("lab", first, now).unwrap());
        let before = request();
        assert!(answer(before.clone()).get("groups").is_none());
        call(200);
        let mut missed = answer(before.clone());
        assert!(missed["delta"].is_object());
        missed["delta"]["base"] = json!("wrong");
        assert!(!reader.take_summary("lab", missed, now).unwrap());
        assert_eq!(request(), before);
        let repair = answer(request());
        assert!(repair["groups"].is_string());
        assert!(reader.take_summary("lab", repair, now).unwrap());
        assert_eq!(reader.summary(query()).unwrap()["data"]["totals"]["tokens"], 201 * 652);
        let mut older = request();
        older.as_object_mut().unwrap().remove("delta");
        call(201);
        assert!(answer(older)["groups"].is_string());
    }

    #[test]
    fn a_moved_conversations_new_title_survives_usage_arriving_late() {
        let temp = tempfile::tempdir().unwrap();
        let service = Service::new(temp.path().into(), "Studio".into(), "first".into(), "fixture");
        service.peer_roster(Scope {
            setup: Some("fixture-setup".into()), own: Some("first".into()),
            peers: BTreeMap::from([("second".into(), "Lab".into())]),
            connected: BTreeSet::from(["second".into()]), ..Default::default()
        }).unwrap();
        let at = kuvo_store::now_ms() - 1000;
        let folder = temp.path().join("agents/sessions/ses_moved");
        std::fs::create_dir_all(&folder).unwrap();
        let mut db = service.open().unwrap();
        for title in ["Earlier", "Here"] {
            std::fs::write(folder.join("session.json"), json!({"id":"ses_moved","title":title,
                "time":{"created":at,"updated":at}}).to_string()).unwrap();
            service.scan(&mut db, at).unwrap();
        }
        let mut earlier = record(at, "ses_moved", "msg_call", "second", true);
        earlier.title = Some("Earlier".into());
        assert!(service.take_page("second", Mail::Page {
            after:0, next:1, more:false, epoch:"fixture-epoch".into(), reset:false,
            scanned:Some(at), issues:vec![], records:vec![earlier],
        }).unwrap().is_some());
        assert_eq!(db.query_row("SELECT count(*) FROM event WHERE session='ses_moved'", [], |r| r.get::<_,u32>(0)).unwrap(), 1);
        let titles = newest::titles(&db, ["ses_moved"].into_iter(), &["second".into()], true).unwrap();
        assert_eq!(titles["ses_moved"], "Here");
    }

    #[test]
    pub(super) fn incoming_pages_wait_for_a_complete_peer_copy_and_price_locally_without_reassigning_origin() {
        let temp = tempfile::tempdir().unwrap();
        let service = Service::new(
            temp.path().into(),
            "Studio".into(),
            "first".into(),
            "fixture",
        );
        let at = Timestamp::now().as_millisecond() - 1000;
        let folder = temp.path().join("agents/usage/pricing");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join("litellm.json"),
            br#"{"models":{"fixture-peer-price":{"i":1,"o":2,"cw":1,"cr":0.1}}}"#,
        )
        .unwrap();
        ready(&service);
        let db = service.open().unwrap();
        let mut seq = 0;
        let local = record(at, "session", "before", "first", true);
        save_event(
            &db,
            &mut seq,
            at,
            serde_json::to_value(&local).unwrap(),
            Some(0.000252),
            Some(152),
            Some(652),
            Some(100),
            Some(500),
            Some(2),
            Some(50),
        )
        .unwrap();
        set(&db, "sequence", &json!(seq)).unwrap();
        set(&db, "rust-local-scan", &json!(at)).unwrap();
        drop(db);
        let mut scope = Scope {
            setup: Some("fixture-setup".into()),
            own: Some("first".into()),
            peers: BTreeMap::from([("second".into(), "Lab".into())]),
            connected: BTreeSet::from(["second".into()]),
            ..Default::default()
        };
        service.peer_roster(scope.clone()).unwrap();
        let loading = service.summary(query()).unwrap();
        assert_eq!(loading["data"]["state"], "ready");
        assert_eq!(loading["data"]["totals"]["tokens"], 652);
        assert!(loading["data"]["asOf"].is_number());
        assert_eq!(
            loading["data"]["pendingComputers"],
            json!([{"id":"second","name":"Lab"}])
        );
        assert_eq!(
            std::fs::read_dir(temp.path().join("agents/usage/answers")).unwrap().count(), 1,
            "The local figures must be retained even while a peer is pending"
        );
        let page = |after, next, more, records| Mail::Page {
            after,
            next,
            more,
            epoch: "fixture-epoch".into(),
            reset: false,
            scanned: Some(at),
            issues: vec![],
            records,
        };
        let duplicate = record(at, "session", "before", "second", false);
        let later = record(at, "session", "after", "second", true);
        let vouched = record(at, "foreign", "not-admitted", "unknown", true);
        assert_eq!(
            service
                .take_page("second", page(0, 2, true, vec![duplicate, later.clone()]))
                .unwrap(),
            Some(Cursor {
                after: 2,
                epoch: Some("fixture-epoch".into())
            })
        );
        let partial = service.summary(query()).unwrap();
        assert_eq!(partial["data"]["state"], "ready");
        assert_eq!(partial["data"]["totals"]["tokens"], 1304);
        assert_eq!(partial["data"]["pendingComputers"], json!([{"id":"second","name":"Lab"}]));
        assert!(partial["data"]["asOf"].is_number());
        assert!(temp.path().join("agents/usage/answers").exists());
        assert!(
            service
                .take_page("unknown", page(0, 1, false, vec![vouched.clone()]))
                .unwrap()
                .is_none()
        );
        assert!(
            service
                .take_page("second", page(0, 1, false, vec![vouched.clone()]))
                .unwrap()
                .is_none()
        );
        assert_eq!(
            service
                .take_page("second", page(2, 3, false, vec![vouched]))
                .unwrap()
                .unwrap()
                .after,
            3
        );
        let ready = service.summary(query()).unwrap();
        assert_eq!(ready["data"]["state"], "ready");
        assert_eq!(ready["data"]["totals"]["tokens"], 1304);
        let db = service.open().unwrap();
        let (origin, cost): (String, f64) = db
            .query_row(
                "SELECT computer,cost FROM event WHERE key=?",
                [&local.key],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(origin, "first");
        assert_eq!(cost, 0.000252);
        let price: f64 = db
            .query_row("SELECT cost FROM event WHERE key=?", [&later.key], |r| {
                r.get(0)
            })
            .unwrap();
        assert!((price - 0.000252).abs() < 1e-12);
        assert_eq!(
            db.query_row("SELECT COUNT(*) FROM event", [], |r| r.get::<_, u32>(0))
                .unwrap(),
            2
        );
        // Repeated empty peer pages update freshness without writing usage again.
        db.execute_batch("BEGIN").unwrap();
        let _: u64 = db.query_row("SELECT COUNT(*) FROM event", [], |row| row.get(0)).unwrap();
        let wal = || std::fs::metadata(temp.path().join("agents/usage/insights-2.sqlite-wal")).map_or(0, |m| m.len());
        let before = wal();
        let mut heartbeat = page(3, 3, false, vec![]);
        if let Mail::Page { ref mut scanned, .. } = heartbeat { *scanned = Some(at+1); }
        assert!(service.take_page("second", heartbeat).unwrap().is_none());
        assert_eq!(wal(), before, "an empty peer heartbeat rewrote usage");
        assert_eq!(service.peer_scan(&db, "second").unwrap().unwrap()["scanned"], at+1);
        db.execute_batch("ROLLBACK").unwrap();
        drop(db);
        scope.connected.clear();
        service.peer_roster(scope).unwrap();
        assert_eq!(
            service.summary(query()).unwrap()["data"]["totals"]["tokens"],
            1304
        );
        // Filter after merging copies; the resumed session is once, and the old bot's call stays on Studio.
        for who in ["first", "second"] {
            let mut params = query();
            params.insert("computer".into(), who.into());
            params.insert("bot".into(), "bot_demo".into());
            assert_eq!(
                service.summary(params).unwrap()["data"]["totals"]["tokens"],
                652
            );
        }
    }
    #[test]
    pub(super) fn learning_own_peer_key_keeps_the_unchanged_transcript_checkpoint() {
        let temp = tempfile::tempdir().unwrap();
        let service = Service::new(temp.path().into(), "Studio".into(), "".into(), "fixture");
        let at = Timestamp::now().as_millisecond() - 1000;
        let folder = temp.path().join("agents/sessions/ses_local");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join("session.json"),
            json!({"id":"ses_local","title":"Local","time":{"created":at-1000,"updated":at}})
                .to_string(),
        )
        .unwrap();
        std::fs::write(
            folder.join("messages.json"),
            json!([{"type":"user","id":"prompt","text":"fixture","time":{"created":at}}])
                .to_string(),
        )
        .unwrap();
        let mut db = service.open().unwrap();
        service.scan(&mut db, at + 1000).unwrap();
        let key = "scan/rust-transcript-v1/ses_local";
        let before = get(&db, key).unwrap().unwrap();
        drop(db);
        let mut scope = service.scope();
        scope.own = Some("own-peer-key".into());
        scope.setup = Some("new-setup".into());
        service.peer_roster(scope).unwrap();
        let mut db = service.open().unwrap();
        service.scan(&mut db, at + 2000).unwrap();
        assert_eq!(get(&db, key).unwrap(), Some(before));
    }
}

#[cfg(test)]
mod quiet_index {
    use super::*;

    #[test]
    fn a_rescan_waits_for_an_existing_writer_before_reading_its_checkpoint() {
        // Release the other connection exactly when SQLite asks to wait. Upgrading
        // a read transaction to a write would fail without calling the busy handler.
        let temp = tempfile::tempdir().unwrap();
        let service = Service::new(temp.path().into(), "Studio".into(), "".into(), "fixture");
        let mut db = service.open().unwrap();
        let writer = Connection::open(index_path(temp.path())).unwrap();
        writer.execute_batch("BEGIN IMMEDIATE").unwrap();
        let mut writer = Some(writer);
        db.busy_handler(Some(move |_| writer.take().is_some())).unwrap();
        let now = kuvo_store::now_ms();
        service.scan(&mut db, now).unwrap();
        assert_eq!(get(&db, "rust-local-scan").unwrap(), Some(json!(now)));
    }

    /// After the first look at everything, looking again (a watch that may have missed a
    /// change) tells no one the index changed when nothing did. Each such look told everyone,
    /// whose work (the usage told to other computers, seven seconds on the Mini) then held up
    /// the next look until the watch overflowed and asked for another: a loop (#5165). (That
    /// look also wrote every conversation's line into its events again, about six seconds on
    /// the Mini's 300,000 events; now only the first look does.)
    #[tokio::test(flavor = "multi_thread")]
    async fn looking_at_everything_again_redoes_nothing() {
        let temp = tempfile::tempdir().unwrap();
        let service = Service::new(temp.path().into(), "Studio".into(), "".into(), "fixture");
        let at = Timestamp::now().as_millisecond() - 86_400_000;
        for n in 0..30 {
            let id = format!("ses_fixture{n:02}");
            let folder = temp.path().join("agents/sessions").join(&id);
            std::fs::create_dir_all(&folder).unwrap();
            let header = json!({"id": id, "title": format!("Fixture {n}"), "time": {"created": at, "updated": at}});
            std::fs::write(folder.join("session.json"), header.to_string()).unwrap();
            let rows = (0..500i64).map(|k| json!({
                "type": "assistant", "id": format!("msg_{n}_{k}"),
                "time": {"created": at + k, "completed": at + k},
                "model": {"providerID": "anthropic", "id": "claude-sonnet-4-5"},
                "tokens": {"input": 1200, "output": 300, "cache": {"read": 5000, "write": 0}},
            })).collect::<Vec<_>>();
            std::fs::write(folder.join("messages.json"), json!(rows).to_string()).unwrap();
        }
        let mut index = service.subscribe_index();
        let look = async || {
            // Closing after one notice lets us await the entire batch, including
            // its notification. Reading through open() while it ran took a second
            // writer, and a failed scan never advanced the polled timestamp.
            let (notices, taken) = tokio::sync::mpsc::unbounded_channel();
            notices.send(kuvo_os::watch::Notice::Rescan).unwrap();
            drop(notices);
            tokio::time::timeout(std::time::Duration::from_secs(10), service.clone().fold_notices(taken))
                .await
                .expect("the rescan did not finish");
            // Only a committed scan sets this, even if two scans finish in the same millisecond.
            assert_ne!(service.local_counted.swap(0, std::sync::atomic::Ordering::AcqRel), 0, "rescan failed");
        };
        look().await;
        assert!(index.has_changed().unwrap(), "the first look at everything is news");
        index.borrow_and_update();
        let written = || service.open().unwrap().total_changes();
        let first = written();
        assert!(first > 0);
        look().await;
        assert_eq!(written(), first, "looking again rewrote the index");
        assert!(!index.has_changed().unwrap(), "looking again told of a change when nothing changed");
    }

    /// A conversation only read (its transcript opened, as listing it does) changes nothing in
    /// the index, so nothing that follows the index works again: the usage told to your other
    /// computers was rebuilt for every such read, all the time (#5165).
    #[tokio::test(flavor = "multi_thread")]
    async fn a_conversation_only_read_leaves_the_index_unchanged() {
        let temp = tempfile::tempdir().unwrap();
        let service = Service::new(temp.path().into(), "Studio".into(), "".into(), "fixture");
        let at = Timestamp::now().as_millisecond() - 60_000;
        let folder = temp.path().join("agents/sessions/ses_local");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join("session.json"),
            json!({"id":"ses_local","title":"Local","time":{"created":at-1000,"updated":at}})
                .to_string(),
        )
        .unwrap();
        let said = |turns: i64| {
            let rows = (0..turns)
                .map(|n| json!({"type":"user","id":format!("prompt_{n}"),"text":"fixture","time":{"created":at+n}}))
                .collect::<Vec<_>>();
            std::fs::write(folder.join("messages.json"), json!(rows).to_string()).unwrap();
        };
        said(1);
        let mut db = service.open().unwrap();
        service.scan(&mut db, at + 1000).unwrap();
        drop(db);
        let mut index = service.subscribe_index();
        index.borrow_and_update();
        let follower = service.follow(kuvo_os::watch::WatchHub::default());
        // A real new turn is told (also once the watcher is listening).
        let mut turns = 1;
        loop {
            turns += 1;
            said(turns);
            if tokio::time::timeout(std::time::Duration::from_secs(2), index.changed()).await.is_ok() {
                break;
            }
            assert!(turns < 10, "a new turn never reached the index");
        }
        index.borrow_and_update();
        let scanned = || service.counted(&service.open().unwrap()).unwrap();
        // Then only read: SQLite's shared memory beside the transcript, and the header written
        // again as it was.
        for round in 0..3 {
            let before = scanned();
            std::fs::write(folder.join("messages-v1.sqlite-shm"), [round; 32]).unwrap();
            let header = std::fs::read(folder.join("session.json")).unwrap();
            std::fs::write(folder.join("session.json"), header).unwrap();
            let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
            while scanned() == before && tokio::time::Instant::now() < deadline {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(400)).await;
        assert!(!index.has_changed().unwrap(), "reading a conversation changed the index");
        follower.abort();
    }
}

#[test]
fn engine_text_progress_does_not_rewrite_usage_history() {
    quiet_engine_progress(true);
}

#[test]
fn legacy_engine_text_progress_does_not_rewrite_usage_history() {
    quiet_engine_progress(false);
}

fn quiet_engine_progress(modern: bool) {
    let temp = tempfile::tempdir().unwrap();
    let service = Service::new(
        temp.path().into(),
        "Fixture".into(),
        "fixture".into(),
        "fixture",
    );
    let folder = service.home.join("data/opencode");
    std::fs::create_dir_all(&folder).unwrap();
    let maker = folder.join("opencode.db");
    let engine = Connection::open(&maker).unwrap();
    engine
        .execute_batch(
            "CREATE TABLE session_v2(id TEXT PRIMARY KEY,title TEXT,parent_id TEXT,metadata TEXT);",
        )
        .unwrap();
    let table = if modern {
        engine.execute_batch("CREATE TABLE session_message(id TEXT,session_id TEXT,time_created INTEGER,time_updated INTEGER,type TEXT,data TEXT);").unwrap();
        "session_message"
    } else {
        engine
            .execute_batch(
                "CREATE TABLE message(id TEXT,session_id TEXT,time_created INTEGER,data TEXT);",
            )
            .unwrap();
        "message"
    };
    let at = Timestamp::now().as_millisecond() - 60_000;
    for n in 0..320 {
        let id = format!("ses_fixture_{n}");
        engine
            .execute(
                "INSERT INTO session_v2 VALUES(?,?,NULL,'{}')",
                params![id, id],
            )
            .unwrap();
        let body = json!({"role":"assistant","model":{"providerID":"opencode-go","id":"fixture"},"time":{"completed":at},"cost":0.02,"tokens":{"input":10,"output":5,"cache":{"read":0,"write":0}},"content":[]}).to_string();
        if modern {
            engine
                .execute(
                    "INSERT INTO session_message VALUES(?,?,?,?,?,?)",
                    params![id, id, at, at, "assistant", body],
                )
                .unwrap();
        } else {
            engine
                .execute(
                    "INSERT INTO message VALUES(?,?,?,?)",
                    params![id, id, at, body],
                )
                .unwrap();
        }
    }
    let maker = maker.canonicalize().unwrap();
    service.fold_engine(vec![maker.clone()], false).unwrap();
    let path = index_path(&service.home);
    let reader = kuvo_store::sqlite::open_index(&path, kuvo_store::sqlite::INSIGHTS_BUSY).unwrap();
    reader.execute_batch("BEGIN").unwrap();
    assert_eq!(
        reader
            .query_row("SELECT COUNT(*) FROM engine_hosted_call", [], |r| r
                .get::<_, u64>(0))
            .unwrap(),
        320
    );
    let wal = || std::fs::metadata(path.with_extension("sqlite-wal")).map_or(0, |m| m.len());
    let before = wal();
    let started = std::time::Instant::now();
    for n in 0..20 {
        let content = json!([{"type":"text","text":format!("text progress {n}")}]).to_string();
        if modern {
            engine.execute("UPDATE session_message SET data=json_set(data,'$.content',json(?)),time_updated=? WHERE id=?", params![content,at+n,format!("ses_fixture_{}",n%3)]).unwrap();
        } else {
            engine
                .execute(
                    "UPDATE message SET data=json_set(data,'$.content',json(?)) WHERE id=?",
                    params![content, format!("ses_fixture_{}", n % 3)],
                )
                .unwrap();
        }
        service.fold_engine(vec![maker.clone()], false).unwrap();
        assert!(
            service.issues.lock().unwrap().is_empty(),
            "the maker must be read successfully"
        );
    }
    let bytes = wal() - before;
    eprintln!(
        "{table} usage WAL: {bytes} bytes for 20 updates, {:.3} MB/min at 120 updates/min; elapsed {:?}",
        bytes as f64 * 6. / 1_000_000.,
        started.elapsed()
    );
    reader.execute_batch("ROLLBACK").unwrap();
    assert_eq!(bytes, 0, "text-only progress must not rewrite usage data");
    if modern {
        engine.execute("UPDATE session_message SET data=json_set(data,'$.cost',0.03,'$.tokens.input',20),time_updated=? WHERE id='ses_fixture_0'",[at+21]).unwrap();
    } else {
        engine.execute("UPDATE message SET data=json_set(data,'$.cost',0.03,'$.tokens.input',20) WHERE id='ses_fixture_0'",[]).unwrap();
        engine
            .execute("DELETE FROM message WHERE id='ses_fixture_1'", [])
            .unwrap();
    }
    service.fold_engine(vec![maker.clone()], false).unwrap();
    assert_eq!(
        reader
            .query_row(
                "SELECT cost FROM engine_hosted_call WHERE call='ses_fixture_0'",
                [],
                |r| r.get::<_, f64>(0)
            )
            .unwrap(),
        0.03
    );
    assert_eq!(
        reader
            .query_row(
                "SELECT input FROM event WHERE session='ses_fixture_0'",
                [],
                |r| r.get::<_, u64>(0)
            )
            .unwrap(),
        20
    );
    if !modern {
        assert_eq!(
            reader
                .query_row("SELECT COUNT(*) FROM engine_hosted_call", [], |r| r
                    .get::<_, u64>(0))
                .unwrap(),
            319,
            "a call removed from an older maker table must leave its billed history"
        );
    }
    // An older durable projection migrates once even if its actual records
    // already have the correct shape; the next restart can skip unchanged data.
    let db = service.open().unwrap();
    let key = format!(
        "scan/rust-engine-v1/{}",
        hex::encode(Sha256::digest(maker.as_os_str().as_encoded_bytes()))
    );
    db.execute(
        "UPDATE state SET body=json_set(body,'$.token_version',0) WHERE key=?",
        [&key],
    )
    .unwrap();
    drop(db);
    let restarted = Service::new(
        service.home.clone(),
        "Fixture".into(),
        "fixture".into(),
        "fixture",
    );
    restarted.fold_engine(vec![maker], false).unwrap();
    assert_eq!(get(&reader, &key).unwrap().unwrap()["token_version"], 1);
}

#[tokio::test]
async fn native_text_progress_does_not_rewrite_usage_history() {
    use std::io::Write;
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().to_owned();
    let setup = kuvo_setup::SetupRuntime::prepare(&home, "Fixture".into(), false, None)
        .await
        .unwrap()
        .start(None)
        .unwrap();
    let limits = super::super::limits::Service::new(
        home.clone(),
        super::super::settings::Service::new(home.clone(), setup.handle()),
        Default::default(),
        "Fixture".into(),
        "fixture".into(),
    );
    let service = Service::new(home.clone(), "Fixture".into(), "fixture".into(), "fixture");
    let logs = home.join("logs");
    std::fs::create_dir(&logs).unwrap();
    let root = native_index::Root::fixture(
        logs.clone(),
        super::super::native_logs::Kind::Claude,
        "claude-code",
    );
    let log = logs.join("thread.jsonl");
    let at = Timestamp::now();
    let usage = |id: &str| json!({"timestamp":at.to_string(),"sessionId":"thread","message":{"id":id,"model":"claude-opus-4-6","usage":{"input_tokens":10,"output_tokens":5}}});
    std::fs::write(&log, format!("{}\n", usage("first"))).unwrap();
    service
        .fold_native(native_index::Change::Roster(vec![root.clone()]), &limits)
        .unwrap();
    service
        .fold_native_files(&root, vec![log.clone()], &limits, at.as_millisecond())
        .unwrap();
    let changes = service.subscribe_index();
    service.fold_native(native_index::Change::Roster(vec![root.clone()]), &limits).unwrap();
    service.fold_native(native_index::Change::Scan(root.clone()), &limits).unwrap();
    assert!(!changes.has_changed().unwrap(), "unchanged native records are not news");
    let path = index_path(&home);
    let reader = kuvo_store::sqlite::open_index(&path, kuvo_store::sqlite::INSIGHTS_BUSY).unwrap();
    reader.execute_batch("BEGIN").unwrap();
    assert_eq!(
        reader
            .query_row("SELECT COUNT(*) FROM native_call", [], |r| r
                .get::<_, u64>(0))
            .unwrap(),
        1
    );
    let wal = || std::fs::metadata(path.with_extension("sqlite-wal")).map_or(0, |m| m.len());
    let before = wal();
    let mut writer = std::fs::OpenOptions::new().append(true).open(&log).unwrap();
    for n in 0..20 {
        writeln!(writer, "{}", json!({"text":format!("progress {n}")})).unwrap();
        service
            .fold_native_files(&root, vec![log.clone()], &limits, at.as_millisecond() + n)
            .unwrap();
    }
    // A read or rewrite of identical compact observations does not count as new usage.
    let text = std::fs::read_to_string(&log).unwrap();
    std::fs::write(&log, &text).unwrap();
    service
        .fold_native_files(&root, vec![log.clone()], &limits, at.as_millisecond() + 21)
        .unwrap();
    let bytes = wal() - before;
    eprintln!(
        "native usage WAL: {bytes} bytes for 20 text updates and identical rewrite; {:.3} MB/min at 120 updates/min",
        bytes as f64 * 6. / 1_000_000.
    );
    reader.execute_batch("ROLLBACK").unwrap();
    assert_eq!(
        bytes, 0,
        "text-only progress must not rewrite native usage data"
    );
    assert_eq!(
        service
            .local_accounts(&service.open().unwrap(), at.as_millisecond() + 21)
            .unwrap()[0]
            .scanned,
        Some(at.as_millisecond() + 21)
    );
    // A restart can revisit text from the last durable cursor and must still observe new calls.
    drop(writer);
    let restarted = Service::new(home.clone(), "Fixture".into(), "fixture".into(), "fixture");
    let mut writer = std::fs::OpenOptions::new().append(true).open(&log).unwrap();
    writeln!(writer, "{}", usage("second")).unwrap();
    restarted
        .fold_native_files(&root, vec![log], &limits, at.as_millisecond() + 22)
        .unwrap();
    assert_eq!(
        reader
            .query_row("SELECT COUNT(*) FROM native_call", [], |r| r
                .get::<_, u64>(0))
            .unwrap(),
        2
    );
}

#[tokio::test]
async fn codex_keeps_the_model_and_running_totals_across_unwritten_progress() {
    use std::io::Write;
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().to_owned();
    let setup = kuvo_setup::SetupRuntime::prepare(&home, "Fixture".into(), false, None)
        .await
        .unwrap()
        .start(None)
        .unwrap();
    let limits = super::super::limits::Service::new(
        home.clone(),
        super::super::settings::Service::new(home.clone(), setup.handle()),
        Default::default(),
        "Fixture".into(),
        "fixture".into(),
    );
    let service = Service::new(home.clone(), "Fixture".into(), "fixture".into(), "fixture");
    let logs = home.join("logs");
    std::fs::create_dir(&logs).unwrap();
    let root = native_index::Root::fixture(
        logs.clone(),
        super::super::native_logs::Kind::Codex,
        "codex-cli",
    );
    let log = logs.join("rollout.jsonl");
    let at = Timestamp::now();
    let context = |model: &str| json!({"type":"turn_context","timestamp":at.to_string(),"payload":{"model":model}});
    let usage = |input: u64, output: u64| json!({"type":"event_msg","timestamp":at.to_string(),"payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":input,"output_tokens":output,"total_tokens":input+output}}}});
    let quota = |used: u64| json!({"type":"event_msg","timestamp":at.to_string(),"payload":{"type":"token_count","rate_limits":{"primary":{"used_percent":used,"window_minutes":300}}}});
    std::fs::write(
        &log,
        format!(
            "{}\n{}\n{}\n{}\n",
            json!({"type":"session_meta","timestamp":at.to_string(),"payload":{"id":"thread"}}),
            context("gpt-5"),
            usage(100, 10),
            quota(20)
        ),
    )
    .unwrap();
    service
        .fold_native(native_index::Change::Roster(vec![root.clone()]), &limits)
        .unwrap();
    let fold = |service: &Service, now| {
        service
            .fold_native_files(&root, vec![log.clone()], &limits, now)
            .unwrap()
    };
    fold(&service, at.as_millisecond());
    let db = service.open().unwrap();
    db.execute(
        "UPDATE native_file SET cursor=json_set(cursor,'$.codex_format',0)",
        [],
    )
    .unwrap();
    let revision: u64 = db
        .query_row("SELECT revision FROM native_sequence", [], |r| r.get(0))
        .unwrap();
    // The usage history's prices are derived from the calls; stale ones are put
    // right by the migration even when the calls themselves are unchanged.
    let prices = |db: &rusqlite::Connection| {
        let mut q = db
            .prepare("SELECT position,ordinal,model,tokens FROM native_price ORDER BY position,ordinal")
            .unwrap();
        q.query_map([], |r| {
            Ok((r.get::<_, u64>(0)?, r.get::<_, u64>(1)?, r.get::<_, String>(2)?, r.get::<_, u64>(3)?))
        })
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap()
    };
    let priced = prices(&db);
    assert!(!priced.is_empty());
    db.execute("DELETE FROM native_price", []).unwrap();
    drop(db);
    fold(&service, at.as_millisecond());
    let db = service.open().unwrap();
    assert_eq!(prices(&db), priced, "a parser migration puts the usage history's prices right");
    assert_eq!(
        db.query_row(
            "SELECT json_extract(cursor,'$.codex_format') FROM native_file",
            [],
            |r| r.get::<_, u64>(0)
        )
        .unwrap(),
        1
    );
    assert_eq!(
        db.query_row("SELECT revision FROM native_sequence", [], |r| r
            .get::<_, u64>(0))
            .unwrap(),
        revision,
        "a parser migration doesn't rewrite identical observations"
    );
    drop(db);
    let path = index_path(&home);
    let reader = kuvo_store::sqlite::open_index(&path, kuvo_store::sqlite::INSIGHTS_BUSY).unwrap();
    let rows = || {
        let mut q = reader
            .prepare(
                "SELECT json_extract(body,'$.model'),processed FROM native_call ORDER BY position",
            )
            .unwrap();
        q.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, u64>(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap()
    };
    reader.execute_batch("BEGIN").unwrap();
    assert_eq!(rows(), vec![("gpt-5".into(), 110)]);
    let wal = || std::fs::metadata(path.with_extension("sqlite-wal")).map_or(0, |m| m.len());
    let before = wal();
    let mut writer = std::fs::OpenOptions::new().append(true).open(&log).unwrap();
    writeln!(writer, "{}", context("gpt-5.1")).unwrap();
    fold(&service, at.as_millisecond() + 1);
    assert_eq!(wal(), before, "a model context alone is not usage");
    assert_eq!(reader.query_row("SELECT json_extract(body,'$.used') FROM native_limit", [], |r| r.get::<_, f64>(0)).unwrap(), 0.2);
    writeln!(writer, "{}", quota(20)).unwrap();
    fold(&service, at.as_millisecond() + 2);
    assert_eq!(wal(), before, "an exact repeated quota snapshot is not new usage");
    reader.execute_batch("ROLLBACK").unwrap();
    writeln!(writer, "{}", quota(21)).unwrap();
    writeln!(writer, "{}", usage(150, 20)).unwrap();
    fold(&service, at.as_millisecond() + 2);
    assert_eq!(rows(), vec![("gpt-5".into(), 110), ("gpt-5.1".into(), 60)]);
    assert_eq!(reader.query_row("SELECT json_extract(body,'$.used') FROM native_limit", [], |r| r.get::<_, f64>(0)).unwrap(), 0.21);
    writeln!(writer, "{}", context("gpt-5.2")).unwrap();
    fold(&service, at.as_millisecond() + 3);
    let restarted = Service::new(home, "Fixture".into(), "fixture".into(), "fixture");
    writeln!(writer, "{}", usage(160, 25)).unwrap();
    fold(&restarted, at.as_millisecond() + 4);
    assert_eq!(
        rows(),
        vec![
            ("gpt-5".into(), 110),
            ("gpt-5.1".into(), 60),
            ("gpt-5.2".into(), 15)
        ]
    );
}

#[test]
fn native_opencode_usage_does_not_publish_terminal_conversation_history() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("box");
    std::fs::create_dir_all(home.join("data")).unwrap();
    let service = Service::new(home.clone(), "Fixture".into(), "fixture".into(), "fixture");
    let maker = temp.path().join("terminal.db");
    let db = Connection::open(&maker).unwrap();
    db.execute_batch("CREATE TABLE session_v2(id TEXT PRIMARY KEY,title TEXT,parent_id TEXT,metadata TEXT); CREATE TABLE session_message(id TEXT,session_id TEXT,time_created INTEGER,time_updated INTEGER,type TEXT,data TEXT);").unwrap();
    let at = Timestamp::now().as_millisecond() - 60_000;
    let body = json!({"role":"assistant","model":{"providerID":"opencode-go","id":"fixture"},
        "time":{"completed":at},"cost":0.02,"tokens":{"input":10,"output":5,"cache":{"read":0,"write":0}},"content":[]}).to_string();
    for (id, title, parent) in [
        ("ses_owned", "Kuvo conversation", Some("ses_terminal")),
        ("ses_terminal", "Unrelated terminal conversation", None),
    ] {
        db.execute("INSERT INTO session_v2 VALUES(?,?,?,'{}')", params![id,title,parent]).unwrap();
        db.execute("INSERT INTO session_message VALUES(?,?,?,?,?,?)",params![format!("msg_{id}"),id,at,at,"assistant",body]).unwrap();
    }
    drop(db);
    let maker = maker.canonicalize().unwrap();
    std::fs::write(home.join("data/opencode-native-migration.json"), json!({
        "version":1, "database":maker, "complete":true, "sessions":["ses_owned"]
    }).to_string()).unwrap();
    service.fold_engine(vec![maker], false).unwrap();
    let db = service.open().unwrap();
    let events = db.prepare(&format!("SELECT {} FROM event", body_columns("event"))).unwrap()
        .query_map([], |row| body_of(row, 0)).unwrap().collect::<rusqlite::Result<Vec<_>>>().unwrap();
    assert_eq!(events.len(), 1);
    assert!(events[0].contains("Kuvo conversation"));
    assert!(!events[0].contains("ses_terminal"));
    assert!(!events[0].contains("Unrelated terminal conversation"));
}

/// The engine reads only what changed lately in its database: a renamed conversation's older
/// calls aren't read again, and it's called what it's called now all the same.
#[test]
fn an_opencode_conversation_renamed_long_after_its_calls_has_its_new_title() {
    let temp = tempfile::tempdir().unwrap();
    let service = Service::new(temp.path().join("box"), "Fixture".into(), "fixture".into(), "fixture");
    let maker = temp.path().join("opencode.db");
    let db = Connection::open(&maker).unwrap();
    db.execute_batch("CREATE TABLE session_v2(id TEXT PRIMARY KEY,title TEXT,parent_id TEXT,metadata TEXT); CREATE TABLE session_message(id TEXT,session_id TEXT,time_created INTEGER,time_updated INTEGER,type TEXT,data TEXT);").unwrap();
    db.execute("INSERT INTO session_v2 VALUES('ses_one','Zebra',NULL,'{}')", []).unwrap();
    let now = Timestamp::now().as_millisecond();
    let say = |id: &str, session: &str, at: i64| {
        let body = json!({"role":"assistant","model":{"providerID":"opencode-go","id":"fixture"},
            "time":{"completed":at},"cost":0.02,"tokens":{"input":10,"output":5,"cache":{"read":0,"write":0}},"content":[]}).to_string();
        db.execute("INSERT INTO session_message VALUES(?,?,?,?,'assistant',?)", params![id, session, at, at, body]).unwrap();
    };
    for n in 0..5 {
        say(&format!("msg_{n}"), "ses_one", now - (10 - n) * DAY);
    }
    let maker = maker.canonicalize().unwrap();
    service.fold_engine(vec![maker.clone()], false).unwrap();
    db.execute("UPDATE session_v2 SET title='Apple'", []).unwrap();
    db.execute("INSERT INTO session_v2 VALUES('ses_two','Other',NULL,'{}')", []).unwrap();
    say("msg_other", "ses_two", now - 1000);
    service.fold_engine(vec![maker], false).unwrap();
    let ask = [("period", "30"), ("zone", "UTC")].map(|(k, v)| (k.to_string(), v.to_string()));
    let seen = service.view(ask.into_iter().collect(), View::Sessions).unwrap();
    let titles = seen["data"]["sessions"].as_array().unwrap().iter().map(|row| row["title"].clone()).collect::<Vec<_>>();
    assert_eq!(titles, [json!("Other"), json!("Apple")]);
}

#[tokio::test]
async fn rail_orders_account_ids_by_recent_turns_across_computers() {
    use crate::usage::{insight_mail::Scope, limits, readings::{Source, Window}, settings};
    let home = tempfile::tempdir().unwrap();
    let setup = kuvo_setup::SetupRuntime::prepare(home.path(), "Fixture".into(), false, None)
        .await.unwrap().start(None).unwrap();
    let settings = settings::Service::new(home.path().into(), setup.handle());
    let limits = limits::Service::new(home.path().into(), settings.clone(), Default::default(),
        "Studio".into(), "studio".into()).with_antigravity_limits();
    let insights = Service::new(home.path().into(), "Studio".into(), "studio".into(), "fixture")
        .with_history(settings, limits.clone());
    insights.peer_roster(Scope {
        setup: Some("setup".into()), own: Some("studio".into()),
        peers: BTreeMap::from([("mini".into(), "Mini".into())]),
        ..Default::default()
    }).unwrap();
    let now = 1_800_000_000_000_i64;
    for provider in ["claude-code", "codex-cli", "cursor", "xai", "opencode-go", "antigravity"] {
        let service = if provider == "xai" { "grok" } else { kuvo_agents::accounts::Provider::model_kind(provider).unwrap() };
        let account = limits::Account {
            provider: provider.into(), service: serde_json::from_value(json!(service)).unwrap(),
            account: (!matches!(provider, "opencode-go" | "xai")).then(|| "default".into()),
            identity: Some("abcdefabcdefabcd".into()), sign_in: provider.into(),
            label: None, login: None, notice_card: None,
        };
        limits.observe(account, vec![Window {
            id: "weekly".into(), used: 0.2, minutes: Some(10080),
            resets_at: Some((now + 7 * DAY) as u64), read: now as u64, source: Source::Usage,
            model: None, name: None, amount: None,
        }], now as u64).unwrap();
    }
    let mut peer = limits.peer_snapshot(None, now as u64);
    let other = peer.accounts.iter_mut().find(|a| a.provider == "antigravity").unwrap();
    other.provider = "antigravity@work".into();
    other.account = Some("work".into());
    limits.peer_roster(&BTreeMap::from([("mini".into(), "Mini".into())]), None, now as u64);
    limits.take_peer("mini", "Mini", peer, now as u64);
    let db = insights.open().unwrap();
    let mut seq = 0;
    let mut add = |computer: &str, provider: &str, ago: i64, human: bool| {
        let key = format!("event-{seq}");
        save_event(&db, &mut seq, now, json!({
            "key":key,"session":"ses_fixture","computer":computer,"provider":provider,
            "account":format!("{computer}/{provider}"),"at":now-ago,"human":human
        }), None, None, None, None, None, None, None).unwrap();
    };
    add("studio", "claude-code", 10, true);
    add("studio", "codex-cli", 20, true);
    add("studio", "opencode-go", 30, true);
    add("mini", "opencode-go", 40, true);
    add("mini", "antigravity@work", 5, true);
    add("studio", "xai", 15 * DAY, true);
    add("studio", "cursor", 1, false);
    add("studio", "cursor@removed", 1, true);
    add("unrelated", "cursor", 2, true);
    assert_eq!(insights.refresh_rail(now).unwrap(), Some(now + 14 * DAY - 40));
    let order = || limits.answer(now as u64)["data"]["rail"].as_array().unwrap().iter()
        .map(|item| item["ring"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
    assert_eq!(order(), ["opencode#abcdefabcdefabcd", "antigravity#abcdefabcdefabcd",
        "claude#abcdefabcdefabcd", "codex#abcdefabcdefabcd", "grok#abcdefabcdefabcd", "cursor#abcdefabcdefabcd"]);
    // Started again, the circles are in the same places before Insights is read.
    let again = limits::Service::new(home.path().into(), settings::Service::new(home.path().into(), setup.handle()), Default::default(),
        "Studio".into(), "studio".into()).with_antigravity_limits();
    // (As it starts: your computers, then what each last said, both kept.)
    again.peer_roster(&BTreeMap::from([("mini".into(), "Mini".into())]), None, now as u64);
    let started: Vec<_> = again.answer(now as u64)["data"]["rail"].as_array().unwrap().iter().map(|item| item["key"].clone()).collect();
    assert_eq!(started, ["opencode", "antigravity", "claude", "codex", "grok", "cursor"]);
    insights.refresh_rail(now + 14 * DAY - 40).unwrap();
    assert_eq!(order()[0], "antigravity#abcdefabcdefabcd");
    add("mini", "codex-cli", 1, true);
    insights.refresh_rail(now).unwrap();
    assert_eq!(order()[0], "codex#abcdefabcdefabcd");
}

#[tokio::test]
async fn rail_counts_bot_started_opencode_go_turns_from_another_computer() {
    use crate::usage::{insight_mail::Scope, limits, readings::{Source, Window}, settings};
    let now = Timestamp::now().as_millisecond();
    let mini_home = tempfile::tempdir().unwrap();
    let mini = Service::new(mini_home.path().into(), "Mini".into(), "mini".into(), "fixture");
    let folder = mini.home.join("data/opencode");
    std::fs::create_dir_all(&folder).unwrap();
    let maker = folder.join("opencode.db");
    let engine = Connection::open(&maker).unwrap();
    engine.execute_batch(
        "CREATE TABLE session_v2(id TEXT PRIMARY KEY,title TEXT,parent_id TEXT,metadata TEXT,model TEXT);
         CREATE TABLE session_message(id TEXT PRIMARY KEY,session_id TEXT,time_created INTEGER,time_updated INTEGER,type TEXT,data TEXT);"
    ).unwrap();
    for n in 0..5 {
        let session = format!("ses_bot_go_{n}");
        let at = now - 60_000 + n * 1_000;
        let model = json!({"id":"deepseek-v4.1-flash","providerID":"opencode-go"}).to_string();
        let metadata = json!({"kuvo":{"startedBy":"ses_lead","by":{"bot":"bot_lead","name":"Lead"}}}).to_string();
        engine.execute("INSERT INTO session_v2 VALUES(?,?,NULL,?,?)",
            params![session,"Work",metadata,model]).unwrap();
        engine.execute("INSERT INTO session_message VALUES(?,?,?,?,?,?)",
            params![format!("m_user_{n}"),session,at,at,"user",
                json!({"role":"user","time":{"created":at}}).to_string()]).unwrap();
        engine.execute("INSERT INTO session_message VALUES(?,?,?,?,?,?)",
            params![format!("m_assistant_{n}"),session,at+1000,at+1000,"assistant",
                json!({"role":"assistant","model":{"providerID":"opencode-go","id":"deepseek-v4.1-flash"},
                    "time":{"completed":at+1000},"tokens":{"input":10,"output":5,"cache":{"read":0,"write":0}}}).to_string()]).unwrap();
    }
    drop(engine);
    let maker = maker.canonicalize().unwrap();
    mini.peer_roster(Scope {
        setup: Some("setup".into()), own: Some("mini".into()),
        peers: BTreeMap::from([("studio".into(), "Studio".into())]),
        ..Default::default()
    }).unwrap();
    mini.fold_engine(vec![maker], false).unwrap();
    let mini_db = mini.open().unwrap();
    let (provider, bot): (String, String) = mini_db.query_row(
        "SELECT provider,bot FROM event WHERE human=1 AND session='ses_bot_go_0'", [],
        |row| Ok((row.get(0)?, row.get(1)?))).unwrap();
    assert_eq!(provider, "opencode-go");
    assert_eq!(bot, "bot_lead");
    drop(mini_db);
    let home = tempfile::tempdir().unwrap();
    let setup = kuvo_setup::SetupRuntime::prepare(home.path(), "Fixture".into(), false, None)
        .await.unwrap().start(None).unwrap();
    let settings = settings::Service::new(home.path().into(), setup.handle());
    let limits = limits::Service::new(home.path().into(), settings.clone(), Default::default(),
        "Studio".into(), "studio".into());
    let insights = Service::new(home.path().into(), "Studio".into(), "studio".into(), "fixture")
        .with_history(settings, limits.clone());
    insights.peer_roster(Scope {
        setup: Some("setup".into()), own: Some("studio".into()),
        peers: BTreeMap::from([("mini".into(), "Mini".into())]),
        ..Default::default()
    }).unwrap();
    for provider in ["claude-code", "codex-cli", "opencode-go"] {
        let service = kuvo_agents::accounts::Provider::model_kind(provider).unwrap();
        let account = limits::Account {
            provider: provider.into(), service: serde_json::from_value(json!(service)).unwrap(),
            account: (!matches!(provider, "opencode-go" | "xai")).then(|| "default".into()),
            identity: Some("abcdefabcdefabcd".into()), sign_in: provider.into(),
            label: None, login: None, notice_card: None,
        };
        limits.observe(account, vec![Window {
            id: "weekly".into(), used: 0.2, minutes: Some(10080),
            resets_at: Some((now + 7 * DAY) as u64), read: now as u64, source: Source::Usage,
            model: None, name: None, amount: None,
        }], now as u64).unwrap();
    }
    let peer = limits.peer_snapshot(None, now as u64);
    limits.peer_roster(&BTreeMap::from([("mini".into(), "Mini".into())]), None, now as u64);
    limits.take_peer("mini", "Mini", peer, now as u64);
    let db = insights.open().unwrap();
    let mut seq = 0;
    let mut add = |provider: &str, ago: i64| {
        let key = format!("event-{seq}");
        save_event(&db, &mut seq, now, json!({
            "key":key,"session":"ses_fixture","computer":"studio","provider":provider,
            "account":format!("studio/{provider}"),"at":now-ago,"human":true
        }), None, None, None, None, None, None, None).unwrap();
    };
    add("claude-code", 10);
    add("claude-code", 20);
    add("codex-cli", 30);
    drop(db);
    let mail = mini.peer_page("studio", Default::default(), false).unwrap().unwrap();
    assert!(insights.take_page("mini", mail).unwrap().is_some());
    insights.refresh_rail(now).unwrap();
    let order = limits.answer(now as u64)["data"]["rail"].as_array().unwrap().iter()
        .map(|item| item["ring"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
    assert_eq!(order, ["opencode#abcdefabcdefabcd", "claude#abcdefabcdefabcd", "codex#abcdefabcdefabcd"]);
}

#[tokio::test]
async fn one_of_several_accounts_is_counted_by_its_row_and_a_computer_out_of_reach_is_named() {
    use crate::usage::{insight_mail::Scope, limits, readings::{Source, Window}, settings, used_words};
    let home = tempfile::tempdir().unwrap();
    let setup = kuvo_setup::SetupRuntime::prepare(home.path(), "Fixture".into(), false, None)
        .await.unwrap().start(None).unwrap();
    let settings = settings::Service::new(home.path().into(), setup.handle());
    let limits = limits::Service::new(home.path().into(), settings.clone(), Default::default(), "Studio".into(), "studio".into());
    // (The index was made before this computer had its key: its calls go by another name.)
    let insights = Service::new(home.path().into(), "Studio".into(), "studio".into(), "local").with_history(settings, limits.clone());
    insights.peer_roster(Scope {
        setup: Some("setup".into()), own: Some("studio".into()),
        peers: BTreeMap::from([("mini".into(), "Mini".into())]), ..Default::default()
    }).unwrap();
    let now = kuvo_store::now_ms();
    for (provider, identity, label) in [("claude-code", "aaaaaaaaaaaaaaaa", None), ("claude-code@work", "bbbbbbbbbbbbbbbb", Some("Work"))] {
        let account = limits::Account {
            provider: provider.into(), service: serde_json::from_value(json!("claude")).unwrap(), account: Some(provider.into()),
            identity: Some(identity.into()), sign_in: provider.into(), label: label.map(str::to_owned), login: None, notice_card: None,
        };
        limits.observe(account, vec![Window {
            id: "weekly".into(), used: 0.2, minutes: Some(10080), resets_at: Some((now + 7 * DAY) as u64), read: now as u64,
            source: Source::Usage, model: None, name: None, amount: None,
        }], now as u64).unwrap();
    }
    let db = insights.open().unwrap();
    let mut seq = 0;
    for (at, (provider, input)) in [("claude-code", 100), ("claude-code@work", 30), ("claude-code@work", 5)].into_iter().enumerate() {
        save_event(&db, &mut seq, now, json!({
            "key":format!("event-{at}"),"session":format!("ses_{at}"),"computer":insights.alias(),"provider":"claude",
            "account":format!("{}/{provider}", insights.alias()),"at":now - 1000,"human":false
        }), None, Some(input), Some(input), Some(input), None, None, None).unwrap();
    }
    drop(db);
    let accounts = limits.accounts_named();
    let used = |params: &[(&str, &str)]| {
        let mut params: BTreeMap<String, String> = params.iter().map(|(key, value)| (key.to_string(), value.to_string())).collect();
        params.insert("period".into(), "7".into());
        insights.summary_reply(params).unwrap()["data"].clone()
    };
    assert_eq!(used(&[])["totals"]["tokens"], 135);
    let used_words::Whose::Account { id, .. } = used_words::whose("work", &accounts, &Value::Null) else { panic!("{accounts:?}") };
    let work = used(&[("account", &id)]);
    assert_eq!((&work["state"], &work["totals"]["tokens"]), (&json!("ready"), &json!(35)), "{work}");
    let other = accounts.iter().find(|account| account.id != id).unwrap();
    assert_eq!(used(&[("account", &other.id)])["totals"]["tokens"], 100);
    assert_eq!(work["behindComputers"], json!([{ "id": "mini", "name": "Mini", "away": true }]));
    // Connected, and all of its usage came: nothing is missing, however long ago it last ran something.
    let mut scope = insights.scope();
    scope.connected.insert("mini".into());
    insights.peer_roster(scope.clone()).unwrap();
    let quiet: crate::usage::insight_mail::Mail = serde_json::from_value(json!({
        "action":"page","epoch":"e1","after":0,"next":0,"records":[],"more":false,"scanned":now - 9 * 60 * 60 * 1000,"issues":[]
    })).unwrap();
    assert!(insights.take_page("mini", quiet).unwrap().is_none(), "An empty last page ends the exchange.");
    assert_eq!(used(&[]).get("behindComputers"), None, "{}", used(&[]));
    // Out of reach again, it's named with the time all of it came.
    scope.connected.clear();
    insights.peer_roster(scope.clone()).unwrap();
    let away = used(&[]);
    assert_eq!(away["behindComputers"][0]["away"], true);
    assert!(away["behindComputers"][0]["at"].as_i64().unwrap() >= now, "{away}");
    // This computer reaches nobody: that's no word on the other one. Nor is a moment after it starts.
    scope.cut_off = true;
    scope.connected.insert("mini".into());
    insights.peer_roster(scope.clone()).unwrap();
    insights.peer_whole.lock().unwrap().insert("mini".into(), now - 5 * 60_000);
    let cut = used(&[]);
    assert_eq!((&cut["behindComputers"][0]["away"], &cut["behindComputers"][0]["cutOff"]), (&json!(false), &json!(true)));
    assert!(cut["computerNotes"][0].as_str().unwrap().starts_with("This computer can’t reach the others"), "{cut}");
    for page in [View::Overview, View::Sessions] {
        assert_eq!(insights.view(BTreeMap::from([("period".into(), "7".into())]), page).unwrap()["data"]["behindComputers"], cut["behindComputers"]);
    }
    // Nor is one that sends it when asked awaited then: nothing can come.
    scope.on_demand.insert("mini".into());
    insights.peer_roster(scope.clone()).unwrap();
    assert_eq!((&used(&[])["behindComputers"], used(&[]).get("updatingComputers")), (&cut["behindComputers"], None));
    scope.on_demand.clear();
    scope.connected.clear();
    scope.cut_off = false;
    insights.peer_roster(scope.clone()).unwrap();
    insights.reach_changed(kuvo_store::now_ms());
    let started = used(&[]);
    assert_eq!((&started["updatingComputers"][0]["id"], started.get("behindComputers"), started.get("computerNotes")), (&json!("mini"), None, None), "{started}");
    insights.reach_changed(0);
    // In reach with a version that doesn't send its usage: that's why, not its reach.
    scope.unsupported.insert("mini".into());
    insights.peer_roster(scope.clone()).unwrap();
    let older = used(&[]);
    assert_eq!((&older["behindComputers"][0]["away"], &older["behindComputers"][0]["older"]), (&json!(false), &json!(true)));
    // It left and came back, and is still reading its own: not all of its usage is here.
    let peers = std::mem::take(&mut scope.peers);
    scope.unsupported.clear();
    insights.peer_roster(scope.clone()).unwrap();
    scope.peers = peers;
    scope.connected.insert("mini".into());
    insights.peer_roster(scope).unwrap();
    let starting: crate::usage::insight_mail::Mail = serde_json::from_value(json!({
        "action":"page","epoch":"e1","after":0,"next":0,"records":[],"more":false,"issues":[]
    })).unwrap();
    insights.take_page("mini", starting).unwrap();
    assert!(insights.peer_whole.lock().unwrap().is_empty());
}

/// While agents work the index changes all the time: a kept count says when it was made, also when
/// counting again gave the same.
#[tokio::test]
async fn a_kept_count_says_when_it_was_made() {
    let home = tempfile::tempdir().unwrap();
    let insights = Service::new(home.path().into(), "Fixture".into(), "".into(), "fixture");
    insights.caught_up.store(true, std::sync::atomic::Ordering::Release);
    insights.native_ready.store(true, std::sync::atomic::Ordering::Release);
    insights.engine_ready.store(true, std::sync::atomic::Ordering::Release);
    let params = BTreeMap::from([("period".to_owned(), "7".to_owned()), ("zone".into(), "UTC".into())]);
    let mut asked = kuvo_store::now_ms();
    for _ in 0..2 {
        assert_ne!(insights.summary(params.clone()).unwrap()["data"]["settling"], true);
        insights.changed_summary();
        let kept = insights.summary_reply(params.clone()).unwrap();
        assert_eq!(kept["data"]["settling"], true);
        assert!(kept["data"]["madeAt"].as_i64().unwrap() >= asked, "{kept}");
        std::thread::sleep(std::time::Duration::from_millis(3));
        asked = kuvo_store::now_ms();
    }
}

/// Looked at the moment it started: the relay isn't reached yet and nobody was asked.
#[test]
fn nobody_is_called_behind_as_this_computer_starts() {
    use crate::usage::insight_mail::Scope;
    let home = tempfile::tempdir().unwrap();
    let service = Service::new(home.path().into(), "Studio".into(), "studio".into(), "studio");
    let now = kuvo_store::now_ms();
    for cut_off in [true, false] {
        let scope = Scope {
            setup: Some("setup".into()), own: Some("studio".into()), cut_off,
            peers: BTreeMap::from([("lab".into(), "Lab".into())]), ..Default::default()
        };
        service.peer_roster_at_start(scope, now).unwrap();
        let told = |at| { let (updating, behind) = service.behind_computers(None, &json!([]), at); (updating.len(), behind.len()) };
        assert_eq!((told(now), told(now + 29_000), told(now + 31_000)), ((1, 0), (1, 0), (0, 1)));
    }
}

/// A start names the other computers before anything else can go on: it mustn't wait for the index,
/// which can be large or on a slow disk. How old their usage is comes right after.
#[test]
fn naming_the_other_computers_never_opens_the_index() {
    use crate::usage::insight_mail::Scope;
    let home = tempfile::tempdir().unwrap();
    let service = || Service::new(home.path().into(), "Studio".into(), "studio".into(), "studio");
    let scope = Scope {
        setup: Some("setup".into()), own: Some("studio".into()),
        peers: BTreeMap::from([("lab".into(), "Lab".into())]), connected: ["lab".into()].into(), ..Default::default()
    };
    let first = service();
    first.peer_roster(scope.clone()).unwrap();
    assert!(!index_path(home.path()).exists(), "the start waited for the index");
    // Nor while something else keeps it, as a first count does: that this one is connected is known.
    std::thread::scope(|threads| {
        let counting = first.gate.lock().unwrap();
        let reading = threads.spawn(|| first.peer_ages().is_ok());
        first.peer_roster(Scope { cut_off: true, ..scope.clone() }).unwrap();
        first.peer_roster(scope.clone()).unwrap();
        assert!(!first.scope().cut_off && first.peer_ages_due());
        drop(counting);
        assert!(reading.join().unwrap());
    });
    assert!(!first.peer_ages_due());
    assert_eq!(first.whole_at("lab"), None);
    let page = serde_json::from_value(json!({"action":"page","epoch":"e1","after":0,"next":0,"records":[],"more":false,"scanned":1,"issues":[]})).unwrap();
    first.take_page("lab", page).unwrap();
    let at = first.whole_at("lab").unwrap();
    // Started again, and then without it.
    let next = service();
    next.peer_roster(scope.clone()).unwrap();
    next.peer_ages().unwrap();
    assert_eq!(next.whole_at("lab"), Some(at));
    next.peer_roster(Scope { peers: BTreeMap::new(), ..scope.clone() }).unwrap();
    next.peer_roster(scope).unwrap();
    next.peer_ages().unwrap();
    assert_eq!(next.whole_at("lab"), None);
    // It's awaited from when it was asked, not from when somebody looked.
    let mut scope = next.scope();
    scope.on_demand.insert("lab".into());
    next.peer_roster(scope).unwrap();
    let now = kuvo_store::now_ms();
    let late = |at| { let (updating, behind) = next.behind_computers(None, &json!([]), at); (updating.len(), behind.len()) };
    next.looked(now);
    assert_eq!(late(now + 60_000), (1, 0));
    next.asked("lab", now + 60_000);
    assert_eq!((late(now + 80_000), late(now + 95_000)), ((1, 0), (0, 1)));
}

/// Two real indexes and the actual multipart mail codec. The clock stands in for
/// a minute of calls in one long conversation, one completed call each second.
#[test]
fn a_new_computer_does_not_restart_a_streaming_sessions_history_on_the_main() {
    use crate::usage::insight_mail::{Mail, Scope};
    use kuvo_peers::{PeerMailParts, usage_peer_mails};

    let temp = tempfile::tempdir().unwrap();
    let computer = |id: &str, peer: &str| {
        let service = Service::new(temp.path().join(id), id.into(), id.into(), id);
        service
            .peer_roster(Scope {
                setup: Some("setup".into()),
                own: Some(id.into()),
                peers: BTreeMap::from([(peer.into(), peer.into())]),
                ..Default::default()
            })
            .unwrap();
        service
    };
    let worker = computer("worker", "main");
    let main = computer("main", "worker");
    let now = kuvo_store::now_ms();
    let append = |count: u64| {
        let mut db = worker.open().unwrap();
        let tx = db.transaction().unwrap();
        let mut seq = get(&tx, "sequence").unwrap().and_then(|n| n.as_u64()).unwrap_or(0);
        for _ in 0..count {
            let id = format!("{seq:064x}");
            let body = json!({"key":id,"call":id,"session":"ses_long","computer":"worker",
                "at":now - 86_400_000 + seq as i64 * 1000,"provider":"fixture","model":"model",
                "title":"One long conversation about a project with many files and many changes",
                "nativeSession":"long-session-with-many-calls","agent":"fixture","bot":"bot_demo",
                "botName":"Demo","root":"ses_start","accountObserved":true,"attributed":true,
                "account":"worker/fixture","tokens":{"input":100,"output":20,"cacheRead":5,
                    "cacheWrite5m":0,"cacheWrite1h":0}});
            save_event(
                &tx,
                &mut seq,
                now,
                body,
                None,
                Some(120),
                Some(125),
                Some(100),
                Some(5),
                Some(0),
                Some(20),
            )
            .unwrap();
        }
        set(&tx, "sequence", &json!(seq)).unwrap();
        tx.commit().unwrap();
    };
    let public = |byte| kuvo_wire::keys::Identity::from_bytes([byte; 32], [0; 32]).public();
    let (sender, receiver) = (public(1), public(2));
    let sync = |worker: &Service, main: &Service| {
        let mut cursor = main.peer_cursor("worker").unwrap().unwrap();
        let mut parts = PeerMailParts::default();
        let (mut bytes, mut rows, mut frames) = (0, 0, 0);
        loop {
            let mail = worker.peer_page("main", cursor, true).unwrap().unwrap();
            if let Mail::Page { records, .. } = &mail {
                rows += records.len();
            }
            let mut body = serde_json::to_value(mail).unwrap();
            body["kind"] = "insights".into();
            let mut page = None;
            for frame in usage_peer_mails(body, now).unwrap() {
                let sealed = frame.seal(&[1; 32], &receiver).unwrap();
                bytes += sealed.len() + 17; // Same address header as the relay minute log.
                frames += 1;
                let mail = kuvo_wire::mail::Envelope::open(&sealed[5..], &[2; 32], &sender).unwrap();
                page = parts.take("worker", &mail);
            }
            let received = serde_json::from_value(page.unwrap()).unwrap();
            let more = matches!(&received, Mail::Page { more: true, .. });
            let next = main.take_page("worker", received).unwrap();
            if !more { break; }
            cursor = next.expect("a continuation advances the cursor");
        }
        (bytes, rows, frames)
    };
    let history = if std::env::var_os("KUVO_TEST_MEASURE_INSIGHTS").is_some() {
        12_000
    } else {
        200
    };
    append(history);
    let last = worker.peer_page("main", crate::usage::insight_mail::Cursor {
        after: history - 100, epoch: None,
    }, false).unwrap().unwrap();
    assert!(matches!(last, Mail::Page { more: false, records, .. } if records.len() == 100),
        "a full last page needs no extra pull");
    assert_eq!(sync(&worker, &main).1, history as usize);
    for service in [&worker, &main] {
        let mut scope = service.scope();
        scope.peers.insert("rental".into(), "Rental".into());
        service.peer_roster(scope).unwrap();
    }
    let (mut bytes, mut records, mut frames) = (0, 0, 0);
    for _ in 0..60 {
        append(1);
        let sent = sync(&worker, &main);
        bytes += sent.0;
        records += sent.1;
        frames += sent.2;
    }
    eprintln!("minute with {history} prior calls: {bytes} bytes, {frames} frames, {records} records");
    let db = main.open().unwrap();
    let totals: (u64, u64) = db
        .query_row("SELECT COUNT(*), SUM(output) FROM event", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    assert_eq!(totals, (history + 60, (history + 60) * 20));
    assert_eq!(sync(&worker, &main).1, 0);
    // Lose the acknowledgement of a full page, then reconnect with both
    // processes reading only their saved state. Resume at the receiver's
    // committed cursor even when the sender remembers an older one.
    append(125);
    let cursor = main.peer_cursor("worker").unwrap().unwrap();
    let first = worker.peer_page("main", cursor, true).unwrap().unwrap();
    assert!(main.take_page("worker", first).unwrap().is_some());
    let rejoin = |id: &str, old: &Service| {
        let new = Service::new(temp.path().join(id), id.into(), id.into(), id);
        new.peer_roster(old.scope()).unwrap();
        new
    };
    let reconnected = rejoin("worker", &worker);
    let resumed = rejoin("main", &main);
    let catch_up = sync(&reconnected, &resumed);
    assert_eq!((catch_up.1, catch_up.2), (25, 1));
    for _ in 0..4 {
        let idle = sync(&reconnected, &resumed);
        assert_eq!((idle.1, idle.2), (0, 1));
        assert!(idle.0 < 512);
    }
    assert_eq!(
        resumed
            .open()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM event", [], |r| r.get::<_, u64>(0))
            .unwrap(),
        history + 185
    );
    assert_eq!((records, frames), (60, 60));
    assert!(bytes < 90_000);

    // After a restart the sender's served cursor can still lag the final page.
    // Bill both directions of one drain, including the sealed offer and receipt.
    let mut scope = resumed.scope();
    scope.rentals.insert("worker".into());
    scope.connected.insert("worker".into());
    resumed.peer_roster(scope).unwrap();
    more_coverage::ready(&reconnected);
    reconnected.remember_counted(now);
    for changed in [true, false] {
        if changed { append(1); }
        let cursor = resumed.peer_cursor("worker").unwrap().unwrap();
        let mut bytes = Vec::new();
        let mut exchange = |mut payload: Value, sending: bool| {
            payload["closing"] = json!("abcdefghijklmnop");
            let frames = usage_peer_mails(payload, now).unwrap();
            assert_eq!(frames.len(), 1);
            let (from, to, a, b) = if sending { (1, 2, sender, receiver) } else { (2, 1, receiver, sender) };
            let sealed = frames[0].seal(&[from; 32], &b).unwrap();
            bytes.push(sealed.len() + 17);
            let mail = kuvo_wire::mail::Envelope::open(&sealed[5..], &[to; 32], &a).unwrap();
            PeerMailParts::default().take("other", &mail).unwrap()
        };
        exchange(json!({"kind":"insights","action":"closing"}), true);
        let pull = exchange(Mail::Pull { cursor, refresh: false }.into_wire(false).unwrap(), false);
        let (Mail::Pull { cursor, .. }, _) = Mail::from_wire(pull).unwrap() else { panic!() };
        let page = reconnected.peer_page("main", cursor, false).unwrap().unwrap();
        let wire = exchange(page.into_wire(true).unwrap(), true);
        let (page, _) = Mail::from_wire(wire).unwrap();
        assert!(matches!(&page, Mail::Page { records, .. } if records.len() == usize::from(changed)));
        assert!(resumed.take_last_page("worker", page).unwrap());
        exchange(json!({"kind":"insights","action":"closed"}), false);
        eprintln!("before sleep after {} calls, one new = {changed}, bytes = {bytes:?}", history + 185);
        assert!(bytes.iter().sum::<usize>() < if changed { 2048 } else { 1280 });
    }

}

/// A page as it goes to a computer that reads packed ones, to one that doesn't, and as one that
/// doesn't would read a packed page sent to it by mistake.
#[test]
fn a_packed_page_brings_the_same_records_and_an_older_computer_never_takes_it_as_empty() {
    use crate::usage::insight_mail::{Cursor, Mail, Record};
    let at = kuvo_store::now_ms();
    let record = |key: Value, call: &str| -> Record {
        serde_json::from_value(json!({"key":hash(&key),"at":at,"session":"ses_a","call":call,"computer":"worker",
            "provider":"claude","nativeSession":"thread","title":"A title","tokens":{"input":1,"output":2,
            "cacheRead":3,"cacheWrite5m":4,"cacheWrite1h":5}})).unwrap()
    };
    // The three ways a key is made, and one from a release that made it another way.
    let records = vec![
        record(json!(["engine", "ses_a", "one"]), "one"),
        record(json!(["kuvo", "ses_a", "two"]), "two"),
        record(json!(["claude", "thread", "three"]), "three"),
        record(json!(["another way"]), "four"),
    ];
    let page = |records: Vec<Record>| Mail::Page {
        after: 0, next: 4, more: false, epoch: "epoch".into(), reset: false, scanned: Some(at),
        issues: vec![], records,
    };
    let said = |mail: &Mail| serde_json::to_value(mail).unwrap();
    let plain = page(records.clone()).into_wire(false).unwrap();
    assert_eq!(plain["records"], said(&page(records.clone()))["records"]);
    let packed = page(records.clone()).into_wire(true).unwrap();
    for wire in [plain, packed.clone()] {
        let (mail, _) = Mail::from_wire(wire).unwrap();
        assert_eq!(said(&mail), said(&page(records.clone())));
    }
    // (As a release before packed pages reads mail.)
    assert!(serde_json::from_value::<Mail>(packed.clone()).is_err());
    let mut broken = packed;
    broken["packed"] = json!("bm90IHBhY2tlZA==");
    assert!(Mail::from_wire(broken).is_none());

    let pull = || Mail::Pull { cursor: Cursor { after: 7, epoch: Some("epoch".into()) }, refresh: false };
    let asked = pull().into_wire(false).unwrap();
    // An earlier release reads this pull as its own, and its own says nothing of packed pages.
    assert_eq!(said(&serde_json::from_value(asked.clone()).unwrap()), said(&pull()));
    assert!(Mail::from_wire(asked).unwrap().1);
    assert!(!Mail::from_wire(said(&pull())).unwrap().1);
}

/// Each new call of a running turn lands in the managed log. The transcript
/// records the completed turn later, at which point all its calls are read.
#[test]
fn a_live_call_does_not_reread_completed_turns_but_a_late_call_still_repairs_one() {
    use std::io::Write;
    let home = tempfile::tempdir().unwrap();
    let service = Service::new(home.path().into(), "Fixture".into(), "fixture".into(), "fixture");
    let mut db = service.open().unwrap();
    let now = kuvo_store::now_ms();
    let old = now - 60_000;
    let mut root = native_index::Root::fixture(
        home.path().into(),
        super::super::native_logs::Kind::Claude,
        "claude-code",
    );
    root.managed = true;
    let mut seq = 0;
    save_event(
        &db,
        &mut seq,
        now,
        json!({
            "key":"step", "session":"ses_one","computer":"fixture","at":old,
            "provider":"claude","account":"fixture/claude-code","partial":true
        }),
        None,
        None,
        None,
        None,
        None,
        None,
        None,
    )
    .unwrap();
    set(&db, "sequence", &json!(seq)).unwrap();
    db.execute("INSERT INTO native_thread VALUES('claude-code','thread','ses_one')", [])
        .unwrap();
    db.execute(
        "INSERT INTO native_step VALUES('step','ses_one','claude-code','thread',?)",
        [old - 500],
    )
    .unwrap();
    let pricing = service.pricing().unwrap();
    let mut observations = native_index::Observations::new();
    let log = home.path().join("thread.jsonl");
    let mut writer = std::fs::File::create(&log).unwrap();
    let mut append = |id: &str, at| {
        writeln!(writer, "{}", json!({"timestamp":Timestamp::from_millisecond(at).unwrap().to_string(),
            "sessionId":"thread","message":{"id":id,"model":"fixture","usage":{"input_tokens":10,"output_tokens":5}}})).unwrap();
        native_index::fold_file(
            &mut db,
            home.path(),
            &root,
            &log,
            now,
            &pricing,
            None,
            &mut observations,
        )
        .unwrap()
    };
    let session = BTreeSet::from(["ses_one".to_owned()]);
    assert_eq!(append("first", old), session);
    assert!(append("live", now).is_empty());
    let late = append("late", old);
    assert_eq!(late, session);
    assert!(service.reconcile_native(late, now).unwrap());
    assert_eq!(
        db.query_row("SELECT count(*) FROM event WHERE supersedes='step'", [], |r| r
            .get::<_, u64>(0))
            .unwrap(),
        2
    );
}

/// A computer with more conversations than any number the reader could hold in mind, each with a
/// real transcript, as its writer leaves them. Counted: the transcripts opened.
#[cfg(test)]
mod transcripts_opened {
    use super::*;
    use kuvo_agents::session_store::SessionStore;
    use std::sync::atomic::Ordering::Relaxed;

    const MANY: usize = 1024;

    struct Computer {
        temp: tempfile::TempDir,
        service: Service,
        now: i64,
    }

    fn service(home: &Path) -> Service {
        Service::new(home.into(), "Studio".into(), "".into(), "fixture")
    }

    fn id(n: usize) -> String {
        format!("ses_fixture{n:04}")
    }

    fn step(id: &str, at: i64) -> Value {
        json!({
            "type": "assistant", "id": id, "time": {"created": at, "completed": at},
            "model": {"providerID": "anthropic", "id": "claude-sonnet-4-5"},
            "tokens": {"input": 100, "output": 20, "cache": {"read": 0, "write": 0}}, "content": [],
        })
    }

    impl Computer {
        async fn new() -> Self {
            Self::with(MANY).await
        }
        /// `many` conversations of one counted step each.
        async fn with(many: usize) -> Self {
            let temp = tempfile::tempdir().unwrap();
            let now = kuvo_store::now_ms();
            let this = Self { service: service(temp.path()), temp, now };
            this.header(&id(0));
            this.write(&id(0), vec![step("msg_first", now - 60_000)]).await;
            for n in 1..many {
                this.header(&id(n));
                std::fs::copy(this.transcript(&id(0)), this.transcript(&id(n))).unwrap();
            }
            this
        }
        fn folder(&self, id: &str) -> PathBuf {
            self.temp.path().join("agents/sessions").join(id)
        }
        fn transcript(&self, id: &str) -> PathBuf {
            self.folder(id).join("messages-v1.sqlite")
        }
        fn header(&self, id: &str) {
            std::fs::create_dir_all(self.folder(id)).unwrap();
            let header = json!({"id": id, "title": "Fixture", "time": {"created": self.now, "updated": self.now}});
            std::fs::write(self.folder(id).join("session.json"), header.to_string()).unwrap();
        }
        async fn write(&self, id: &str, rows: Vec<Value>) {
            let store = SessionStore::new(self.temp.path().join("agents/sessions"));
            assert!(store.write_messages(id, rows).await.unwrap());
        }
        /// As a writer's last checkpoint does: written again, with nothing new in it.
        fn tidy(&self, id: &str) {
            let file = std::fs::File::options().write(true).open(self.transcript(id)).unwrap();
            let at = file.metadata().unwrap().modified().unwrap();
            file.set_modified(at + std::time::Duration::from_secs(1)).unwrap();
        }
        /// A look at everything, or at `changed` alone: how many transcripts it opened.
        fn look(&self, changed: Option<&BTreeSet<String>>) -> usize {
            let before = self.service.transcripts_opened.load(Relaxed);
            let mut db = self.service.open().unwrap();
            self.service.scan_changed(&mut db, self.now, changed, false).unwrap();
            self.service.transcripts_opened.load(Relaxed) - before
        }
        fn restart(&mut self) {
            self.service = service(self.temp.path());
        }
        fn calls(&self, id: &str) -> usize {
            let db = self.service.open().unwrap();
            db.query_row("SELECT COUNT(*) FROM event WHERE session=?", [id], |row| row.get(0)).unwrap()
        }
        fn remembered(&self, id: &str) -> bool {
            let db = self.service.open().unwrap();
            get(&db, &format!("scan/rust-transcript-v1/{id}")).unwrap().is_some()
        }
    }

    #[tokio::test]
    async fn each_conversation_is_opened_once_for_each_change_however_many_there_are() {
        let mut computer = Computer::new().await;
        assert_eq!(computer.look(None), MANY, "each is read once");
        assert_eq!(computer.look(None), 0, "reading them changed nothing");
        for n in 0..MANY {
            computer.tidy(&id(n));
        }
        assert_eq!(computer.look(None), MANY);
        assert_eq!(computer.look(None), 0, "a second look at everything");
        assert_eq!(computer.look(None), 0, "a third look at everything");

        computer.write(&id(700), vec![step("msg_second", computer.now - 1000)]).await;
        assert_eq!(computer.look(None), 1, "one conversation changed");
        assert_eq!(computer.calls(&id(700)), 2);
        assert_eq!(computer.look(None), 0);

        computer.restart();
        assert_eq!(computer.look(None), 0, "a restart remembers");
    }

    impl Computer {
        fn called(&self, id: &str, title: &str) {
            let header = json!({"id": id, "title": title, "time": {"created": self.now, "updated": self.now}});
            std::fs::write(self.folder(id).join("session.json"), header.to_string()).unwrap();
        }
        fn bot(&self, session: &str, name: &str) {
            let folder = self.temp.path().join("bots/bot_helper");
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join("bot.json"), json!({"kuvo": 1, "id": "bot_helper", "name": name}).to_string()).unwrap();
            std::fs::write(folder.join("session"), session).unwrap();
        }
        fn sequence(&self) -> u64 {
            get(&self.service.open().unwrap(), "sequence").unwrap().and_then(|v| v.as_u64()).unwrap()
        }
        fn asked(&self, view: View) -> Value {
            let ask = [("period", "30"), ("zone", "UTC")].map(|(k, v)| (k.to_string(), v.to_string()));
            self.service.view(ask.into_iter().collect(), view).unwrap()["data"].clone()
        }
    }

    /// A long conversation renamed writes its newest record alone, which is all the other computers
    /// get, and is called that in every view, whichever title comes first in the alphabet.
    #[tokio::test]
    async fn a_rename_writes_one_record_however_long_the_conversation_is() {
        let computer = Computer::with(1).await;
        let steps = (0..60).map(|n| step(&format!("msg_{n}"), computer.now - (60 - n) * 3_600_000)).collect();
        computer.write(&id(0), steps).await;
        computer.called(&id(0), "Zebra");
        computer.look(None);
        let calls = computer.calls(&id(0));
        assert!(calls >= 60);
        for title in ["Apple", "Yak", "Bear"] {
            let before = computer.sequence();
            computer.called(&id(0), title);
            assert_eq!(computer.look(Some(&BTreeSet::from([id(0)]))), 0, "the title needs no transcript");
            assert_eq!(computer.sequence(), before + 1, "one record is written again");
            assert_eq!(computer.asked(View::Sessions)["sessions"][0]["title"], title);
            let summary = computer.service.summary([("period", "30"), ("zone", "UTC")].map(|(k, v)| (k.into(), v.into())).into()).unwrap();
            assert_eq!(summary["data"]["lists"][0]["rows"][0]["name"], title);
        }
        assert_eq!(computer.calls(&id(0)), calls);
        // Read again whole, as after a restore, the older ones stay as they are.
        let before = computer.sequence();
        let db = computer.service.open().unwrap();
        db.execute("DELETE FROM state WHERE key LIKE 'scan/rust-transcript-v1/%'", []).unwrap();
        computer.look(None);
        assert_eq!(computer.sequence(), before);
        // What's said next has the title, and the conversation keeps it.
        computer.write(&id(0), vec![step("msg_next", computer.now - 1000)]).await;
        computer.look(None);
        assert_eq!(computer.sequence(), before + 1);
        assert_eq!(computer.asked(View::Sessions)["sessions"][0]["title"], "Bear");
    }

    #[tokio::test]
    async fn a_full_reread_leaves_an_earlier_prompt_with_its_provider() {
        let computer = Computer::with(1).await;
        let session = id(0);
        let store = SessionStore::new(computer.temp.path().join("agents/sessions"));
        let choose = |provider: &str| json!({"providerID":provider,"id":"one"});
        store.select_model(&session, choose("codex-cli"), None, true).await.unwrap().unwrap();
        computer.write(&session, vec![json!({"type":"user","id":"msg_first_prompt","time":{"created":computer.now - 5000}})]).await;
        computer.look(None);
        let db = computer.service.open().unwrap();
        let attribution = || db.query_row("SELECT provider,account FROM event WHERE human=1", [],
            |row| Ok((row.get::<_,String>(0)?,row.get::<_,String>(1)?))).unwrap();
        let first = attribution();
        assert_eq!(first.0, "codex");
        store.select_model(&session, choose("claude-code"), None, true).await.unwrap().unwrap();
        db.execute("DELETE FROM state WHERE key=?", [format!("scan/rust-transcript-v1/{session}")]).unwrap();
        assert_eq!(computer.look(None), 1);
        assert_eq!(attribution(), first);
    }

    #[tokio::test]
    async fn changing_conversation_facts_leaves_usage_alone_until_the_next_step() {
        use kuvo_agents::session_store::SessionPatch;
        let mut computer = Computer::with(1).await;
        let session = id(0);
        let store = SessionStore::new(computer.temp.path().join("agents/sessions"));
        let changed = BTreeSet::from([session.clone()]);
        computer.write(&session, vec![json!({"type":"user","id":"msg_user","time":{"created":computer.now - 4000}})]).await;
        let mut db = computer.service.open().unwrap();
        computer.service.scan(&mut db, computer.now).unwrap();
        let before = get(&db, "sequence").unwrap().unwrap().as_u64().unwrap();
        let pages = db.total_changes();
        let check = |db: &mut Connection| {
            computer.service.scan_changed(db, computer.now, Some(&changed), false).unwrap();
            assert_eq!(db.total_changes(), pages, "no usage data changed");
        };
        let opened = computer.service.transcripts_opened.load(Relaxed);
        for key in ["kuvo.pinned", "kuvo.archived"] {
            let metadata = Some([(key.to_owned(), json!(true))].into_iter().collect());
            store.update(&session, SessionPatch { metadata, ..Default::default() }).await.unwrap().unwrap();
            check(&mut db);
        }
        store.view(&session, Some(computer.now as u64)).await.unwrap();
        check(&mut db);
        assert_eq!(computer.service.transcripts_opened.load(Relaxed), opened);
        // These leave notices in the transcript. They can require checking its
        // revision, but do not change any earlier message's attribution.
        store.select_agent(&session, "review").await.unwrap().unwrap();
        check(&mut db);
        for provider in ["codex-cli", "claude-code"] {
            let model = json!({"providerID":provider,"id":"next"});
            store.select_model(&session, model, None, true).await.unwrap().unwrap();
            check(&mut db);
        }
        drop(db);
        computer.restart();
        computer.called(&session, "A new name");
        computer.write(&session, vec![step("msg_next", computer.now - 1000)]).await;
        assert_eq!(computer.look(Some(&changed)), 1);
        assert_eq!(computer.calls(&session), 3);
        assert_eq!(computer.sequence(), before + 1);
        assert_eq!(computer.asked(View::Sessions)["sessions"][0]["title"], "A new name");
    }

    /// A bot's name is the bot's: renamed, none of its records is written again.
    #[tokio::test]
    async fn a_bot_renamed_writes_none_of_its_records_again() {
        let computer = Computer::with(1).await;
        let steps = (0..60).map(|n| step(&format!("msg_{n}"), computer.now - (60 - n) * 3_600_000)).collect();
        computer.write(&id(0), steps).await;
        computer.bot(&id(0), "Zoe");
        computer.look(None);
        let before = computer.sequence();
        computer.bot(&id(0), "Ada");
        assert_eq!(computer.look(None), 0, "its name needs no transcript");
        assert_eq!(computer.sequence(), before);
        let named = || {
            let seen = computer.asked(View::Overview);
            let agents = seen["breakdowns"]["agent"].as_array().unwrap().iter().map(|row| row["name"].clone()).collect::<Vec<_>>();
            (seen["bots"].clone(), agents)
        };
        assert_eq!(named(), (json!([{"key":"bot_helper","name":"Ada"}]), vec![json!("Ada")]));
        // Gone, it's called what its newest record has.
        computer.write(&id(0), vec![step("msg_next", computer.now - 1000)]).await;
        computer.look(None);
        std::fs::remove_dir_all(computer.temp.path().join("bots")).unwrap();
        assert_eq!(named(), (json!([{"key":"bot_helper","name":"Ada"}]), vec![json!("Ada")]));
    }

    #[tokio::test]
    async fn what_was_learned_from_single_changes_outlives_a_restart() {
        let mut computer = Computer::new().await;
        computer.look(None);
        for part in 0..4 {
            let changed = (part * 150..(part + 1) * 150).map(id).collect::<BTreeSet<_>>();
            changed.iter().for_each(|id| computer.tidy(id));
            assert_eq!(computer.look(Some(&changed)), 150);
        }
        // (The next conversation with something to count writes what the others taught.)
        computer.write(&id(900), vec![step("msg_second", computer.now - 1000)]).await;
        assert_eq!(computer.look(Some(&BTreeSet::from([id(900)]))), 1);
        computer.restart();
        assert_eq!(computer.look(None), 0);
    }

    #[tokio::test]
    async fn restored_and_imported_conversations_are_read_and_removed_ones_forgotten() {
        let mut computer = Computer::new().await;
        computer.look(None);
        // A backup restored while Kuvo was stopped: the transcript as it was, one step behind.
        let backup = computer.temp.path().join("backup.sqlite");
        std::fs::copy(computer.transcript(&id(5)), &backup).unwrap();
        computer.write(&id(5), vec![step("msg_later", computer.now - 1000)]).await;
        assert_eq!(computer.look(None), 1);
        assert_eq!(computer.calls(&id(5)), 2);
        std::fs::remove_dir_all(computer.folder(&id(5))).unwrap();
        computer.header(&id(5));
        std::fs::copy(&backup, computer.transcript(&id(5))).unwrap();
        computer.restart();
        assert_eq!(computer.look(None), 1, "the restored conversation is read");
        computer.write(&id(5), vec![step("msg_after", computer.now - 500)]).await;
        assert_eq!(computer.look(None), 1);
        assert_eq!(computer.calls(&id(5)), 3, "what's said after the restore counts");

        // One brought from another computer, with a history of its own.
        computer.header("ses_brought");
        computer.write("ses_brought", vec![step("msg_there", computer.now - 2000)]).await;
        assert_eq!(computer.look(None), 1);
        assert_eq!(computer.calls("ses_brought"), 1);

        // Gone, told by the watch or found missing.
        for (gone, told) in [("ses_brought", true), ("ses_fixture0009", false)] {
            assert!(computer.remembered(gone));
            std::fs::remove_dir_all(computer.folder(gone)).unwrap();
            let changed = told.then(|| BTreeSet::from([gone.to_owned()]));
            assert_eq!(computer.look(changed.as_ref()), 0);
            assert!(!computer.remembered(gone));
        }
        assert_eq!(computer.look(None), 0);
    }

    #[tokio::test]
    async fn a_saved_record_that_cant_be_read_is_read_again() {
        let computer = Computer::with(3).await;
        computer.look(None);
        let db = computer.service.open().unwrap();
        db.execute("UPDATE state SET body='{\"stamp\":' WHERE key='scan/rust-transcript-v1/ses_fixture0001'", [])
            .unwrap();
        assert_eq!(computer.look(None), 1, "that conversation, and the others go on");
        assert_eq!(computer.look(None), 0);
        assert_eq!(computer.calls(&id(1)), 1);
    }

    /// A transcript held open by its writer, which has written a step to its files that SQLite
    /// doesn't show readers yet: its shared memory is as before the step until `show`.
    #[cfg(unix)]
    struct Writing {
        _writer: Connection,
        memory: PathBuf,
        shown: Vec<u8>,
    }

    #[cfg(unix)]
    impl Writing {
        /// The start of the shared memory: how much of the WAL readers see, said twice.
        const SEEN: usize = 136;

        fn begin(computer: &Computer, id: &str) -> Self {
            let writer = Connection::open(computer.transcript(id)).unwrap();
            writer.execute_batch("PRAGMA wal_autocheckpoint=0; UPDATE message SET artifacts=NULL").unwrap();
            let memory = computer.folder(id).join("messages-v1.sqlite-shm");
            let before = std::fs::read(&memory).unwrap()[..Self::SEEN].to_vec();
            let body = step("msg_second", computer.now - 1000).to_string();
            writer
                .execute(
                    "INSERT INTO message(position,id,body,insight) SELECT MAX(position)+1,'msg_second',?1,?1 FROM message",
                    [body],
                )
                .unwrap();
            let shown = std::fs::read(&memory).unwrap()[..Self::SEEN].to_vec();
            assert_ne!(before, shown);
            let this = Self { _writer: writer, memory, shown };
            this.put(&before);
            this
        }
        fn put(&self, seen: &[u8]) {
            use std::os::unix::fs::FileExt;
            let memory = std::fs::File::options().write(true).open(&self.memory).unwrap();
            memory.write_all_at(seen, 0).unwrap();
        }
        fn show(&self) {
            self.put(&self.shown);
        }
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_step_being_saved_as_its_conversation_is_read_is_counted() {
        let computer = Computer::with(2).await;
        computer.look(None);
        let writing = Writing::begin(&computer, &id(1));
        let (notices, taken) = tokio::sync::mpsc::unbounded_channel();
        let follower = tokio::spawn(computer.service.clone().fold_notices(taken));
        let opened = || computer.service.transcripts_opened.load(Relaxed);
        let before = opened();
        let until = async |done: &dyn Fn() -> bool, what: &str| {
            let end = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
            while !done() {
                assert!(tokio::time::Instant::now() < end, "{what}");
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        };
        // The writer's one notice comes while the step is still to be shown, and nothing after it.
        let path = PathBuf::from(id(1)).join("messages-v1.sqlite-wal");
        notices.send(kuvo_os::watch::Notice::Changed { paths: vec![path] }).unwrap();
        until(&|| !computer.service.unsettled.lock().unwrap().is_empty() && opened() == before + 1, "the look at the change").await;
        assert_eq!(computer.calls(&id(1)), 1);
        writing.show();
        until(&|| computer.calls(&id(1)) == 2, "the step was never counted").await;
        until(&|| computer.service.unsettled.lock().unwrap().is_empty(), "it's looked at again and again").await;
        assert_eq!(opened(), before + 2, "one more look");
        assert_eq!(computer.look(None), 0);
        follower.abort();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_file_dated_ahead_of_the_clock_settles_after_one_more_look() {
        let mut computer = Computer::with(2).await;
        computer.look(None);
        let writing = Writing::begin(&computer, &id(1));
        writing.show();
        let wal = std::fs::File::options().write(true).open(computer.folder(&id(1)).join("messages-v1.sqlite-wal")).unwrap();
        wal.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(3600)).unwrap();
        assert_eq!(computer.look(None), 1);
        assert_eq!(computer.look(None), 0, "not yet");
        computer.now += 2000;
        assert_eq!(computer.look(None), 1, "one more look");
        for _ in 0..3 {
            computer.now += 2000;
            assert_eq!(computer.look(None), 0);
        }
        computer.restart();
        assert_eq!(computer.look(None), 0);
    }
}

/// The coding agents' own logs, more of them than were once kept in mind, each written on without
/// anything to count: read once for that, also after a restart.
#[tokio::test]
async fn logs_written_on_without_usage_are_read_once() {
    use std::io::Write;
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().canonicalize().unwrap();
    let logs = home.join("logs");
    std::fs::create_dir_all(&logs).unwrap();
    let setup = kuvo_setup::SetupRuntime::prepare(&home, "Fixture".into(), false, None)
        .await
        .unwrap()
        .start(None)
        .unwrap();
    let limits = super::super::limits::Service::new(
        home.clone(),
        super::super::settings::Service::new(home.clone(), setup.handle()),
        Default::default(),
        "Fixture".into(),
        "fixture".into(),
    );
    let root = native_index::Root::fixture(
        logs.clone(),
        super::super::native_logs::Kind::Claude,
        "claude-code",
    );
    let at = Timestamp::now();
    let paths = (0..600).map(|n| logs.join(format!("thread-{n:03}.jsonl"))).collect::<Vec<_>>();
    for (n, path) in paths.iter().enumerate() {
        let usage = json!({"timestamp":at.to_string(),"sessionId":format!("thread-{n}"),"message":{"id":format!("call-{n}"),"model":"claude-opus-4-6","usage":{"input_tokens":10,"output_tokens":5}}});
        std::fs::write(path, format!("{usage}\n")).unwrap();
    }
    let service = Service::new(home.clone(), "Fixture".into(), "fixture".into(), "fixture");
    let scan = |service: &Service| {
        service.fold_native(native_index::Change::Scan(root.clone()), &limits).unwrap();
    };
    service.fold_native(native_index::Change::Roster(vec![root.clone()]), &limits).unwrap();
    scan(&service);
    for path in &paths {
        let mut log = std::fs::File::options().append(true).open(path).unwrap();
        writeln!(log, "{}", json!({"text":"progress"})).unwrap();
    }
    scan(&service);
    for service in [service, Service::new(home.clone(), "Fixture".into(), "fixture".into(), "fixture")] {
        service.fold_native_files(&root, paths.clone(), &limits, at.as_millisecond() + 1).unwrap();
        assert_eq!(service.native_observations.lock().unwrap().len(), 0, "a log was read again");
    }
}

/// A new price list prices again only the usage of the models it has another price for.
#[cfg(test)]
mod new_price_lists {
    use super::*;
    use crate::usage::{cursor_history_store, engine_codex_history, engine_index, history, native_logs};
    use std::sync::atomic::Ordering::Relaxed;

    const MINUTE: i64 = 60_000;

    struct Computer {
        home: tempfile::TempDir,
        service: Service,
        now: i64,
        lists: std::cell::Cell<u32>,
    }

    impl Computer {
        /// Three models' usage in each of the four histories, `first` and `second` with a price.
        fn new() -> Self {
            let home = tempfile::tempdir().unwrap();
            let this = Self {
                service: Self::service(home.path()),
                home,
                now: kuvo_store::now_ms(),
                lists: Default::default(),
            };
            for list in ["models_dev", "supplement"] {
                this.write(list, &json!({"models":{},"pricing":{},"alias_rules":[],"updated_at":"2099-01-01"}));
            }
            this.list(&[("first", 1.0), ("second", 2.0)]);
            for model in ["first", "second", "third"] {
                this.uses(model);
            }
            this.look();
            this
        }
        fn service(home: &std::path::Path) -> Service {
            Service::new(home.into(), "Studio".into(), "own".into(), "fixture")
        }
        fn restart(&mut self) {
            self.service = Self::service(self.home.path());
        }
        fn write(&self, name: &str, body: &Value) {
            let folder = self.home.path().join("agents/usage/pricing");
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join(format!("{name}.json")), body.to_string()).unwrap();
        }
        /// A new list, with these models' prices and one nobody here uses.
        fn list(&self, prices: &[(&str, f64)]) {
            self.lists.set(self.lists.get() + 1);
            let mut models = serde_json::Map::new();
            for (model, price) in prices {
                models.insert(model.to_string(), json!({"i":price,"o":price * 5.0,"cw":price,"cr":price / 10.0}));
            }
            models.insert("unused".repeat(self.lists.get() as usize), json!({"i":9,"o":9,"cw":9,"cr":9}));
            self.write("litellm", &json!({"models":models}));
        }
        /// Two uses of a model in each history, at the prices of now.
        fn uses(&self, model: &str) {
            let pricing = self.service.pricing().unwrap();
            let mut db = self.service.open().unwrap();
            let mut seq = integer(&db);
            for n in 1..=2i64 {
                let at = self.now - n * MINUTE;
                // One names its models itself.
                let mut body = json!({"key":format!("{model}-{n}"),"at":at,"session":"ses_1","call":format!("{model}-{n}"),"computer":"own","provider":"grok","model":model,"attributed":true,"tokens":{"input":100*n,"output":50,"cacheRead":500,"cacheWrite5m":2,"cacheWrite1h":0}});
                if n == 2 {
                    body["provider"] = json!("codex");
                    body["model"] = json!("shown");
                    body["pricingModels"] = json!([model]);
                }
                let cost = estimate_body(&body, &pricing, self.now);
                save_event(&db, &mut seq, self.now, body, cost, Some(150), Some(652), Some(100), Some(500), Some(2), Some(50)).unwrap();
                let (kind, name) = if n == 1 { (native_logs::Kind::Claude, "claude") } else { (native_logs::Kind::Codex, "codex") };
                let counts = json!({"input":100*n,"output":50,"cacheRead":500,"cacheWrite5m":2,"cacheWrite1h":0,"reasoning":0,"total":652,"fast":false,"ultrafast":false});
                let call = json!({"at":at,"session":null,"model":model,"pricing_model":null,"counts":counts,"billed":null,"call":null,"message":null,"request":null,"sidechain":false,"has_speed":false});
                db.execute(
                    "INSERT INTO native_call VALUES(?1,?2,0,?3,?3,0,?1||?2,NULL,0,652,0,NULL,?4,?5,1)",
                    params![model, n, name, at, call.to_string()],
                )
                .unwrap();
                let call = serde_json::from_value(call).unwrap();
                history::put(&db, model, n as u64, 0, &call, kind, &pricing, None).unwrap();
                engine_codex_history::observe(&db, "engine", &engine_index::Record {
                    session: "ses_2".into(),
                    call: format!("{model}-{n}"),
                    role: "assistant".into(),
                    created: at,
                    completed: Some(at),
                    provider: Some("openai".into()),
                    model: Some(model.into()),
                    agent: None,
                    usage: Some(json!({"input":100*n,"output":50,"reasoning":0,"cache":{"read":500,"write":2}})),
                    skills: None,
                    source: None,
                    origin: None,
                    observed_account: None,
                    cost: None,
                    version: 1,
                    codex_history: true,
                }, &pricing).unwrap();
            }
            set(&db, "sequence", &json!(seq)).unwrap();
            let day = cursor_history_store::Day {
                start: self.now.div_euclid(DAY) * DAY,
                complete: true,
                uses: (1..=2)
                    .map(|n| cursor_history_store::Use {
                        slot: self.now.div_euclid(DAY) * DAY + n * 900_000,
                        model: model.into(),
                        counts: native_logs::Counts { input: 100, output: 50, ..Default::default() },
                    })
                    .collect(),
            };
            cursor_history_store::save_day(&mut db, model, day, &pricing, self.now).unwrap();
        }
        /// How much usage a look at the lists prices again.
        fn look(&self) -> usize {
            let before = self.service.priced_again.load(Relaxed);
            let mut db = self.service.open().unwrap();
            self.service.price_index(&mut db, self.now).unwrap();
            self.service.priced_again.load(Relaxed) - before
        }
        /// Every price kept, by model.
        fn prices(&self) -> BTreeMap<String, Vec<Option<f64>>> {
            let db = self.service.open().unwrap();
            let mut query = db.prepare(
                "SELECT 'event '||key,cost FROM event UNION ALL SELECT 'call '||source||position,cost FROM native_price
                 UNION ALL SELECT 'engine '||call,cost FROM engine_codex_call UNION ALL SELECT 'cursor '||model||slot,cost FROM cursor_use ORDER BY 1",
            ).unwrap();
            let mut prices = BTreeMap::<String, Vec<Option<f64>>>::new();
            for row in query.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get(1)?))).unwrap() {
                let (row, cost) = row.unwrap();
                let model = ["first", "second", "third", "fourth"].into_iter().find(|model| row.contains(model)).unwrap();
                prices.entry(model.into()).or_default().push(cost);
            }
            prices
        }
        /// The same as pricing everything by the lists of now.
        fn is_right(&self) {
            let kept = self.prices();
            let db = self.service.open().unwrap();
            db.execute("DELETE FROM state WHERE key LIKE '%price-v1'", []).unwrap();
            assert_eq!(self.look(), 8 * kept.len(), "everything");
            assert_eq!(kept, self.prices());
        }
        /// As a release that priced everything for each list left it.
        fn left_by_an_older_release(&self) {
            self.service.pricing().unwrap();
            let stamp = self.service.prices.lock().unwrap().as_ref().unwrap().stamp;
            let catalog = hash(&json!(["usage-pricing-v1", stamp]));
            let db = self.service.open().unwrap();
            set(&db, "native-price-v1", &json!(hash(&json!([catalog, null])))).unwrap();
            set(&db, "rust-insight-price-v1", &json!(catalog)).unwrap();
        }
    }
    const DAY: i64 = 86_400_000;
    fn integer(db: &Connection) -> u64 {
        get(db, "sequence").unwrap().and_then(|v| v.as_u64()).unwrap_or(0)
    }

    #[test]
    fn a_list_without_another_price_for_a_model_used_here_prices_nothing_again() {
        let mut computer = Computer::new();
        let prices = computer.prices();
        assert!(prices["first"].iter().chain(&prices["second"]).all(Option::is_some));
        assert_eq!(prices["third"], [None; 8]);
        for _ in 0..3 {
            computer.list(&[("first", 1.0), ("second", 2.0)]);
            assert_eq!(computer.look(), 0);
        }
        computer.restart();
        computer.list(&[("first", 1.0), ("second", 2.0)]);
        assert_eq!(computer.look(), 0, "nor after a restart");
        assert_eq!(computer.prices(), prices);
        computer.is_right();
    }

    #[test]
    fn another_price_prices_only_that_models_usage_again() {
        let computer = Computer::new();
        let before = computer.prices();
        for (prices, changed) in [
            (&[("first", 1.0), ("second", 3.0)][..], "second"),
            // One that had no price gets one, and loses it.
            (&[("first", 1.0), ("second", 3.0), ("third", 4.0)], "third"),
            (&[("first", 1.0), ("second", 3.0)], "third"),
            (&[("second", 3.0)], "first"),
        ] {
            let was = computer.prices();
            computer.list(prices);
            assert_eq!(computer.look(), 8, "{changed}");
            let is = computer.prices();
            for model in ["first", "second", "third"] {
                assert_eq!(was[model] != is[model], model == changed, "{model} as {changed} changed");
            }
            assert_eq!(computer.look(), 0);
        }
        assert_eq!(computer.prices()["first"], [None; 8]);
        assert_ne!(computer.prices()["second"], before["second"]);
        computer.is_right();
    }

    #[test]
    fn a_model_first_used_after_the_last_list_is_priced_by_the_next() {
        let computer = Computer::new();
        computer.list(&[("first", 1.0), ("second", 2.0), ("fourth", 4.0)]);
        assert_eq!(computer.look(), 0);
        computer.uses("fourth");
        let prices = computer.prices();
        assert!(prices["fourth"].iter().all(Option::is_some));
        computer.list(&[("first", 1.0), ("second", 2.0), ("fourth", 5.0)]);
        assert_eq!(computer.look(), 8);
        assert_ne!(computer.prices()["fourth"], prices["fourth"]);
        computer.list(&[("first", 1.0), ("second", 2.0), ("fourth", 5.0)]);
        assert_eq!(computer.look(), 0);
        computer.is_right();
    }

    #[test]
    fn an_update_keeps_the_prices_of_the_older_release_and_a_rollback_is_put_right() {
        let mut computer = Computer::new();
        // The first start after the update, with the lists it last priced everything by.
        computer.left_by_an_older_release();
        computer.service.open().unwrap().execute_batch("DROP TABLE usage_priced;").unwrap();
        computer.restart();
        assert_eq!(computer.look(), 0);
        computer.list(&[("first", 1.0), ("second", 3.0)]);
        assert_eq!(computer.look(), 8);
        // A rollback: the older release prices everything by a list this one never saw.
        computer.list(&[("first", 7.0), ("second", 7.0)]);
        computer.left_by_an_older_release();
        computer.service.open().unwrap().execute_batch(
            "UPDATE event SET cost=7; UPDATE native_price SET cost=7; UPDATE engine_codex_call SET cost=7; UPDATE cursor_use SET cost=7;",
        ).unwrap();
        // By the time it's this one again, the prices are what they were before.
        computer.list(&[("first", 1.0), ("second", 3.0)]);
        computer.restart();
        assert_eq!(computer.look(), 24);
        assert_eq!(computer.prices()["third"], [None; 8]);
        computer.is_right();
    }

    #[test]
    fn a_fallback_prices_only_codex_calls_without_a_price_of_their_own() {
        let computer = Computer::new();
        let pricing = computer.service.pricing().unwrap();
        let fallback = pricing.fallback_choices("codex").remove(0);
        let mut db = computer.service.open().unwrap();
        let before = computer.prices();
        let tx = db.transaction().unwrap();
        // (One of the two calls of the model without a price is Codex's.)
        assert_eq!(history::reprice(&tx, &pricing, Some(&fallback), computer.now).unwrap(), 1);
        assert_eq!(history::reprice(&tx, &pricing, Some(&fallback), computer.now).unwrap(), 0);
        tx.commit().unwrap();
        let after = computer.prices();
        assert_eq!((&after["first"], &after["second"]), (&before["first"], &before["second"]));
        assert_eq!(after["third"].iter().flatten().count(), 1);
        assert_eq!(history::reprice(&db, &pricing, None, computer.now).unwrap(), 1);
        assert_eq!(computer.prices(), before);
    }

    /// Usage that waited its turn while a new list was held against the rest.
    #[test]
    fn usage_written_as_a_list_comes_is_priced_by_that_list() {
        use crate::usage::insight_mail::{Mail, Scope};
        let computer = Computer::new();
        computer.service.peer_roster(Scope {
            setup: Some("setup".into()),
            own: Some("own".into()),
            peers: BTreeMap::from([("lab".into(), "Lab".into())]),
            connected: BTreeSet::from(["lab".into()]),
            ..Default::default()
        }).unwrap();
        let mut record = more_coverage::record(computer.now - MINUTE, "ses_3", "first-3", "lab", true);
        record.model = Some("first".into());
        let key = record.key.clone();
        let page = Mail::Page { after: 0, next: 1, more: false, epoch: "epoch".into(), reset: false, scanned: Some(computer.now), issues: vec![], records: vec![record] };
        let gate = computer.service.gate.lock().unwrap();
        let service = computer.service.clone();
        let taking = std::thread::spawn(move || service.take_page("lab", page).unwrap());
        // (Time to come as far as it can without the gate. Too little would only miss a fault.)
        std::thread::sleep(std::time::Duration::from_millis(300));
        computer.list(&[("first", 6.0), ("second", 2.0)]);
        assert_eq!(computer.look(), 8);
        drop(gate);
        taking.join().unwrap().unwrap();
        let cost = |db: &Connection| db.query_row("SELECT cost FROM event WHERE key=?", [&key], |r| r.get::<_, f64>(0)).unwrap();
        let expected = (100.0 * 6.0 + 50.0 * 30.0 + 2.0 * 6.0 + 500.0 * 0.6) / 1e6;
        assert!((cost(&computer.service.open().unwrap()) - expected).abs() < 1e-12);
    }
}
