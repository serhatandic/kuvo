use super::*;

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
                    "SELECT body,processed,cost FROM event WHERE session=?",
                    [session],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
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
        let kept = temp.path().join("agents/usage/insights-kept-rust.json");
        assert!(
            kept.exists(),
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
        assert!(kept.exists());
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
        let scanned = || service.counted(&service.open().unwrap()).unwrap();
        let mut index = service.subscribe_index();
        index.borrow_and_update();
        let (notices, taken) = tokio::sync::mpsc::unbounded_channel();
        let follower = tokio::spawn(service.clone().fold_notices(taken));
        let look = |notices: &tokio::sync::mpsc::UnboundedSender<kuvo_os::watch::Notice>| {
            let before = scanned();
            let started = std::time::Instant::now();
            notices.send(kuvo_os::watch::Notice::Rescan).unwrap();
            async move {
                while scanned() == before {
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                }
                started.elapsed()
            }
        };
        let first = look(&notices).await;
        tokio::time::timeout(std::time::Duration::from_secs(10), index.changed())
            .await
            .expect("the first look at everything is news")
            .unwrap();
        index.borrow_and_update();
        let again = look(&notices).await;
        // (Folded one after another: once a change to a conversation that isn't there is
        // looked at, the look before it has told whatever it was going to.)
        let before = scanned();
        let path = std::path::PathBuf::from("ses_absent/session.json");
        notices.send(kuvo_os::watch::Notice::Changed { paths: vec![path] }).unwrap();
        while scanned() == before {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        eprintln!("the first look took {first:?}, looking again {again:?}");
        assert!(!index.has_changed().unwrap(), "looking again told of a change when nothing changed");
        follower.abort();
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
