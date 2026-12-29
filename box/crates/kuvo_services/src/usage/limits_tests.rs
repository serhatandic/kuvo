use super::*;

#[cfg(test)]
mod notice_and_peer_tests {
    use super::*;
    use crate::usage::readings::Source;
    const MIN: u64 = 60_000;
    const START: u64 = 1_800_000_000_000;
    const WEEK: u64 = 7 * 24 * 60 * MIN;
    pub(super) fn weekly(at: u64, used: f64) -> Window {
        Window {
            id: "seven_day".into(),
            used,
            minutes: Some(10080),
            resets_at: Some(START + WEEK),
            model: None,
            name: None,
            amount: None,
            read: at,
            source: Source::Turn,
        }
    }
    pub(super) fn account() -> Account {
        Account {
            provider: "claude-code".into(),
            service: Provider::Claude,
            account: Some("default".into()),
            label: None,
            identity: Some("abcdefabcdefabcd".into()),
            sign_in: "fixture".into(),
            login: None,
            notice_card: None,
        }
    }
    #[tokio::test]
    async fn two_logins_with_the_same_plan_keep_distinct_names_when_one_changes_plan() {
        use crate::usage::plan_facts::Facts;
        let home = tempfile::tempdir().unwrap();
        let setup = kuvo_setup::SetupRuntime::prepare(home.path(), "Fixture".into(), false, None)
            .await.unwrap().start(None).unwrap();
        let service = Service::new(home.path().to_owned(),
            settings::Service::new(home.path().to_owned(), setup.handle()),
            Default::default(), "Studio".into(), "studio".into());
        let mut one = account();
        one.login = Some("one@example.test".into());
        let mut two = account();
        two.provider = "claude-code@second".into();
        two.account = Some("second".into());
        two.identity = Some("0123456789abcdef".into());
        two.login = Some("two@example.test".into());
        let observe = |account: Account, plan: &str, at| service.observe_facts(
            account, vec![Window { source: Source::Usage, ..weekly(at, 0.2) }],
            Some(Facts { plan: Some(plan.into()), checked: Some(at), ..Default::default() }), at
        ).unwrap();
        let names = |at| {
            let answer = service.answer(at);
            let data = &answer["data"];
            data["rows"].as_array().unwrap().iter().map(|row| {
                let short = row["shortName"].as_str().unwrap();
                assert_eq!(row["card"]["name"], short);
                let local = data["accounts"].as_array().unwrap().iter()
                    .find(|local| local["provider"] == row["provider"]).unwrap();
                assert_eq!(local["shortName"], short);
                assert_eq!(local["title"], row["card"]["title"]);
                row["card"]["title"].as_str().unwrap().to_owned()
            }).collect::<BTreeSet<_>>()
        };
        observe(one.clone(), "Max", START);
        observe(two, "Max", START);
        assert_eq!(names(START), BTreeSet::from([
            "Claude Code · Max · one@example.test".into(), "Claude Code · Max · two@example.test".into()
        ]));
        observe(one.clone(), "Ultra", START + MIN);
        assert_eq!(names(START + MIN), BTreeSet::from([
            "Claude Code · Ultra · one@example.test".into(), "Claude Code · Max · two@example.test".into()
        ]));
        observe(one.clone(), "Pro", START + 2 * MIN);
        assert!(names(START + 2 * MIN).contains("Claude Code · Pro · one@example.test"));
        service.observe_facts(one, vec![], Some(Facts {
            checked: Some(START + 3 * MIN),
            problem: Some(crate::usage::plan_facts::Problem::changed("Claude")),
            ..Default::default()
        }), START + 3 * MIN).unwrap();
        assert!(names(START + 3 * MIN).contains("Claude Code · Plan not checked · one@example.test"));
    }

    #[test]
    fn a_weekly_limit_can_use_a_full_window_between_usage_reads() {
        let stopped = START + 12 * MIN;
        let go = Account { provider: "opencode-go".into(), service: Provider::Opencode, account: None, ..account() };
        let week = Window { id: "weekly".into(), source: Source::Usage, ..weekly(START, 1.0) };
        let mut entry = Entry {
            account: go, facts: Default::default(),
            trails: BTreeMap::from([(week.limit_key(), Trail::new(week.clone()).unwrap())]),
            partial_missing: BTreeSet::new(), window_order: vec![], notices: vec![],
            refusals: 0, borrowed_until: None,
        };
        let reset = |entry: &Entry| entry.reset_after("deepseek-v4.1-flash", stopped, stopped, false);
        assert_eq!(reset(&entry), week.resets_at);
        for other in [
            Window { used: 0.3, ..week.clone() },
            Window { resets_at: Some(stopped - 1), ..week.clone() },
            Window { model: Some("other".into()), ..week.clone() },
        ] {
            entry.trails = BTreeMap::from([(other.limit_key(), Trail::new(other).unwrap())]);
            assert_eq!(reset(&entry), None);
        }
    }

    #[test]
    fn limit_reset_needs_new_relevant_accepted_readings_or_an_exhausted_windows_reset() {
        let stopped = START + MIN;
        let now = stopped + 1;
        let mut short = weekly(now, 0.2);
        short.id = "five_hour".into();
        short.minutes = Some(300);
        short.resets_at = Some(now + 5 * 60 * MIN);
        short.source = Source::Usage;
        let mut opus = weekly(now, 0.3);
        opus.model = Some("opus".into());
        opus.source = Source::Usage;
        let mut entry = Entry {
            account: account(),
            facts: crate::usage::plan_facts::Facts { checked: Some(now), ..Default::default() },
            trails: BTreeMap::from([(short.limit_key(), Trail::new(short.clone()).unwrap()),
                (opus.limit_key(), Trail::new(opus.clone()).unwrap())]),
            partial_missing: BTreeSet::new(),
            window_order: vec![],
            notices: vec![],
            refusals: 0,
            borrowed_until: None,
        };
        assert_eq!(entry.reset_after("claude-opus-4", stopped, now, true), Some(now));
        assert_eq!(entry.reset_after("claude-sonnet-4", stopped, now, true), None);
        entry.facts.checked = Some(stopped);
        assert_eq!(entry.reset_after("default", stopped, now, false), None);
        entry.facts.checked = Some(now);
        entry.facts.partial = true;
        assert_eq!(entry.reset_after("default", stopped, now, false), None);
        entry.facts.partial = false;
        opus.used = 1.0;
        entry.trails.insert(opus.limit_key(), Trail::new(opus.clone()).unwrap());
        assert_eq!(entry.reset_after("default", stopped, now, false), opus.resets_at);
        assert_eq!(entry.reset_after("default", stopped, now, true), opus.resets_at);
        // A previous window's old reset is not evidence about a new stop.
        opus.resets_at = Some(stopped - 1);
        entry.trails.insert(opus.limit_key(), Trail::new(opus).unwrap());
        assert_eq!(entry.reset_after("default", stopped, now, true), None);
    }

    /// #5779: Antigravity's windows are its groups', not a model's. agy says which of its models a
    /// group counts; a model's stop takes its own group's reset, never another's, and a later check
    /// that found nothing to ask (agy stopped) doesn't hide it.
    #[test]
    fn a_models_stop_takes_the_reset_of_the_group_agy_says_counts_it() {
        use crate::usage::plan_facts::{Facts, Problem, ProblemReason};
        let stopped = START + MIN;
        let now = stopped + MIN;
        let group = |id: &str, name: &str, used: f64, reset: u64| Window {
            id: id.into(),
            used,
            minutes: Some(10080),
            resets_at: Some(reset),
            model: None,
            name: Some(name.into()),
            amount: None,
            read: stopped + 30_000,
            source: Source::Usage,
        };
        let gemini = group("gemini-weekly", "Gemini · Weekly", 1.0, now + 3 * 60 * MIN);
        let others = group("3p-weekly", "Claude and GPT · Weekly", 1.0, now + 9 * 60 * MIN);
        let mut entry = Entry {
            account: Account { provider: "antigravity".into(), service: Provider::Antigravity, ..account() },
            facts: Facts { checked: Some(stopped + 30_000), ..Default::default() },
            trails: BTreeMap::from([
                (gemini.limit_key(), Trail::new(gemini.clone()).unwrap()),
                (others.limit_key(), Trail::new(others.clone()).unwrap()),
            ]),
            partial_missing: BTreeSet::new(),
            window_order: vec![],
            notices: vec![],
            refusals: 0,
            borrowed_until: None,
        };
        // (Before agy says which models a group counts, a model's stop has no reset of its own.)
        assert_eq!(entry.reset_after("gemini-4-neon-high", stopped, now, true), None);
        entry.facts.pool_models = BTreeMap::from([
            ("gemini-weekly".into(), vec!["gemini-4-neon-high".into(), "gemini-pro-orchestrator-neon".into()]),
            ("3p-weekly".into(), vec!["claude-opus-5-5-high".into()]),
        ]);
        assert_eq!(entry.reset_after("gemini-4-neon-high", stopped, now, true), gemini.resets_at);
        assert_eq!(entry.reset_after("claude-opus-5-5-high", stopped, now, true), others.resets_at);
        assert_eq!(entry.reset_after("gemini-9-unlisted", stopped, now, true), None);
        entry.facts.problem = Some(Problem::failed(ProblemReason::NoSource, "Antigravity's usage is read only while it runs."));
        entry.facts.checked = Some(now);
        assert_eq!(entry.reset_after("gemini-4-neon-high", stopped, now, true), gemini.resets_at);
    }

    #[test]
    pub(super) fn an_early_timer_wake_does_not_consume_the_real_projection_deadline() {
        let mut projected = START;
        let reset = START + MIN;
        assert!(!mark_projection_due(&mut projected, reset, reset - 1));
        assert_eq!(projected, START);
        assert!(mark_projection_due(&mut projected, reset, reset));
        assert_eq!(projected, reset);
        assert!(mark_projection_due(
            &mut projected,
            reset + MIN,
            reset + MIN + 5
        ));
        assert_eq!(projected, reset + MIN + 5);
    }
    #[test]
    pub(super) fn a_fresh_peer_defers_only_until_its_agreed_grace_period_ends() {
        let every = 30 * MIN;
        let deadline = START + 32 * MIN;
        assert_eq!(
            peer_borrow_until(START, START + MIN, every, None),
            Some(deadline)
        );
        assert_eq!(
            peer_borrow_until(START, START + 31 * MIN, every, None),
            None
        );
        assert_eq!(
            peer_borrow_until(START, START + 31 * MIN, every, Some(deadline)),
            Some(deadline)
        );
        assert_eq!(
            peer_borrow_until(START, deadline, every, Some(deadline)),
            None
        );
        assert_eq!(
            peer_borrow_until(START + 31 * MIN, deadline, every, Some(deadline)),
            Some(START + 63 * MIN)
        );
    }
    #[test]
    pub(super) fn parallel_notice_occurrences_reconcile_the_pin_and_keep_it_after_directory_changes()
     {
        let now = START + 10 * MIN;
        let window = weekly(now, 0.95);
        let account = account();
        let mut trail = Trail::new(window.clone()).unwrap();
        trail.mark_fired_at(Milestone::UnderTenPercent, now);
        let local = Fact::new(&account, "z", &window, Milestone::UnderTenPercent, 1);
        let mut remote = Fact::new(&account, "a", &window, Milestone::UnderTenPercent, 1);
        assert_eq!(local.id, remote.id);
        assert_ne!(
            local.id,
            Fact::new(&account, "a", &window, Milestone::UnderTenPercent, 2).id
        );
        remote.forwarder = Some("a".into());
        let mut state = Saved::default();
        state.entries.insert(
            account.provider.clone(),
            Entry {
                account: account.clone(),
                facts: Default::default(),
                trails: BTreeMap::from([(window.id.clone(), trail)]),
                partial_missing: BTreeSet::new(),
                window_order: vec![window.id.clone()],
                notices: vec![local],
                refusals: 0,
                borrowed_until: None,
            },
        );
        let mut book = Book::default();
        assert_eq!(
            reconcile_notice_pins(&mut state, &mut book, "z", now),
            (false, false)
        );
        assert!(state.entries["claude-code"].notices[0].forwarder.is_none());
        assert_eq!(
            update_notice_scope(&mut state, None, Some("set_fixture")),
            (true, false)
        );
        book.roster(
            &BTreeMap::from([("a".into(), "Peer".into())]),
            Some("set_fixture"),
        );
        assert_eq!(
            reconcile_notice_pins(&mut state, &mut book, "z", now),
            (true, false)
        );
        assert_eq!(
            state.entries["claude-code"].notices[0].forwarder.as_deref(),
            Some("z")
        );
        let incoming = Reading {
            at: now,
            accounts: vec![AccountMail {
                provider: account.provider.clone(),
                service: account.service.clone(),
                account: account.account.clone(),
                agent: Some(Provider::Claude),
                identity: account.identity.clone(),
                label: None,
                facts: Default::default(),
                windows: vec![window.clone()],
                notices: vec![remote],
                notice_state: BTreeMap::new(),
                agents_reset: false,
            }],
            ask: false,
            refresh: vec![],
            passive_refresh: false,
            notice_setup: Some("set_fixture".into()),
            resets_used: Default::default(),
            count_within: Default::default(),
        };
        let admitted = Reading::from(&incoming.wire(), now, Some("set_fixture")).unwrap();
        book.take("a", "Peer", admitted, now);
        assert_eq!(
            reconcile_notice_pins(&mut state, &mut book, "z", now),
            (true, false)
        );
        assert_eq!(
            state.entries["claude-code"].notices[0].forwarder.as_deref(),
            Some("a")
        );
        book.roster(&BTreeMap::new(), Some("set_fixture"));
        assert_eq!(
            reconcile_notice_pins(&mut state, &mut book, "z", now),
            (false, false)
        );
        let mut state: Saved =
            serde_json::from_slice(&serde_json::to_vec(&state).unwrap()).unwrap();
        assert_eq!(
            state.entries["claude-code"].notices[0].forwarder.as_deref(),
            Some("a")
        );
        assert_eq!(
            update_notice_scope(&mut state, Some("set_fixture"), Some("set_next")),
            (true, true)
        );
        let kept = &state.entries["claude-code"];
        assert!(kept.notices.is_empty());
        assert_eq!(
            kept.trails["seven_day"].occurrence(Milestone::UnderTenPercent),
            0
        );
        assert_eq!(kept.trails["seven_day"].current, window);
    }
    #[test]
    pub(super) fn weekly_readings_combine_both_holders_and_survive_older_fallback_and_restart() {
        let key = weekly(START, 0.42).limit_key();
        let mut agreed = BTreeMap::new();
        let mut candidates = vec![];
        for hour in [0, 2, 4, 6] {
            candidates.push(Trail::new(weekly(START + hour * 60 * MIN, 0.42)).unwrap());
            if candidates.len() > 2 {
                candidates.remove(0);
            }
            reconcile_account_trails(
                &Provider::Codex,
                &mut agreed,
                &mut BTreeMap::from([(key.clone(), candidates.clone())]),
                START + hour * 60 * MIN,
            );
        }
        let now = START + 6 * 60 * MIN;
        assert_eq!(agreed[&key].current.used, 0.42);
        reconcile_account_trails(
            &Provider::Codex,
            &mut agreed,
            &mut BTreeMap::from([(
                key.clone(),
                vec![Trail::new(weekly(START + 4 * 60 * MIN, 0.42)).unwrap()],
            )]),
            now,
        );
        assert_eq!(agreed[&key].current.read, now);
        assert_eq!(agreed[&key].current.used, 0.42);
        let scratch = tempfile::tempdir().unwrap();
        let file = scratch.path().join("peers.json");
        let mut book = Book {
            scope: Some("set_fixture".into()),
            ..Book::default()
        };
        book.groups.insert("account".into(), agreed);
        book.store(&file).unwrap();
        let kept = Book::read(&file).unwrap();
        assert_eq!(kept.groups["account"][&key].current.used, 0.42);
    }
    async fn codex_fixture() -> (tempfile::TempDir, Service, Account) {
        let home = tempfile::tempdir().unwrap();
        let setup = kuvo_setup::SetupRuntime::prepare(home.path(), "Mini".into(), false, None)
            .await.unwrap().start(None).unwrap();
        let service = Service::new(home.path().to_owned(),
            settings::Service::new(home.path().to_owned(), setup.handle()),
            Default::default(), "Mini".into(), "mini".into());
        let codex = Account { service: Provider::Codex, provider: "codex-cli".into(), ..account() };
        (home, service, codex)
    }

    #[tokio::test]
    async fn a_cards_resets_are_worded_in_your_time_zone_with_their_next_change() {
        let (home, service, codex) = codex_fixture().await;
        std::fs::create_dir_all(home.path().join("wakes")).unwrap();
        std::fs::write(home.path().join("wakes/timezone"), "Asia/Tokyo").unwrap();
        // START is Friday 17:00 in Tokyo.
        let window = |id: &str, minutes, resets| Window {
            id: id.into(), minutes: Some(minutes), resets_at: Some(resets), source: Source::Usage, ..weekly(START, 0.2)
        };
        let (five, week) = (START + 130 * MIN, START + 4 * 24 * 60 * MIN);
        service.observe(codex, vec![window("primary", 300, five), window("secondary", 10080, week)], START).unwrap();
        let answer = service.answer(START + 30_000);
        let data = &answer["data"];
        let resets = |window: &str| data["rows"][0]["card"]["lines"].as_array().unwrap().iter()
            .find(|line| line["window"] == window).unwrap()["resets"].clone();
        assert_eq!(resets("primary"), serde_json::json!({"text":"","at":five,"as":"in","tone":"muted",
            "words":"2h 9m","wordsChangeAt":START + MIN + 1}));
        assert_eq!((&resets("secondary")["words"], &resets("secondary")["at"]), (&"3d 23h".into(), &week.into()));
        // The first to change anywhere on the cards: when they were read.
        assert_eq!(data["rows"][0]["card"]["updated"][0]["words"], "Updated just now");
        assert_eq!(data["wordsChangeAt"], START + MIN);
        // Read again then, the words have moved on.
        assert_eq!(service.answer(START + MIN)["data"]["rows"][0]["card"]["updated"][0]["words"], "Updated 1m ago");
    }

    #[tokio::test]
    async fn usage_refreshes_idle_codex_plan_even_with_a_recent_turn() {
        use crate::usage::{plan_facts::Facts, readings::IDLE_READ_MS};
        let (_home, service, codex) = codex_fixture().await;
        service.confirm_accounts(std::slice::from_ref(&codex), START);
        service.observe_facts(
            codex.clone(), vec![Window { source: Source::Usage, ..weekly(START, 0.2) }],
            Some(Facts { plan: Some("pro".into()), checked: Some(START), ..Default::default() }),
            START,
        ).unwrap();
        assert!(!service.needs_native_refresh(&codex.provider, START + MIN));
        let at = START + IDLE_READ_MS;
        service.observe(codex.clone(), vec![weekly(at, 0.3)], at).unwrap();
        let row = &service.answer(at)["data"]["rows"][0];
        assert_eq!(row["rings"]["long"]["state"], "fresh");
        assert_eq!(row["currentPlan"], "pro");
        assert!(service.needs_native_refresh(&codex.provider, at));
    }

    #[tokio::test]
    async fn codex_prolite_turn_starts_the_week_after_an_idle_read() {
        let (_home, service, codex) = codex_fixture().await;
        let idle = Window { id: "secondary".into(), source: Source::Usage, ..weekly(START, 0.) };
        service.observe(codex.clone(), vec![idle.clone()], START).unwrap();
        let now = START + 36 * 60 * MIN;
        let reset = START + WEEK + 125 * MIN;
        let active = Window {
            id: "secondary".into(), resets_at: Some(reset), ..weekly(now, 0.37)
        };
        service.observe(codex.clone(), vec![active], now).unwrap();
        service.observe(codex.clone(), vec![idle], now + MIN).unwrap();
        let row = &service.answer(now + MIN)["data"]["rows"][0];
        assert_eq!(row["windows"].as_array().unwrap().len(), 1);
        assert_eq!(row["rings"]["long"]["used"], 0.37);
        assert_eq!(row["rings"]["long"]["state"], "fresh");
        assert_eq!(row["windows"][0]["resetsAt"], reset);
        assert_eq!(row["card"]["left"], 0.63);
        let words = service.describe_at(None, now + MIN);
        assert!(words.contains("weekly limit: 37% used") && words.contains("as of 1m ago"));
        assert!(!words.contains("5-hour"));
    }

    #[tokio::test]
    async fn codex_prolite_tool_withholds_old_percentages_even_after_a_recent_check() {
        let (_home, service, codex) = codex_fixture().await;
        assert_eq!(service.describe_at(None, START), "No plan readings are available on Mini yet.");
        let now = START + 36 * 60 * MIN;
        service.observe_facts(codex, vec![weekly(START, 0.), Window {
            id: "primary".into(), minutes: Some(300), resets_at: Some(now + 60 * MIN),
            ..weekly(now, 0.22)
        }], Some(crate::usage::plan_facts::Facts {
            checked: Some(now), plan: Some("Prolite".into()), ..Default::default()
        }), now).unwrap();
        let words = service.describe_at(None, now);
        assert!(words.contains("5-hour window: 22% used"), "{words}");
        assert!(words.contains("weekly limit: current usage unknown") && words.contains("36h ago"), "{words}");
        assert!(!words.contains("0% used"));
        let later = now + 40 * MIN;
        assert_eq!(service.answer(later)["data"]["rows"][0]["card"]["stale"], true);
        assert!(!service.describe_at(None, later).contains("% used"));
    }

    #[tokio::test]
    async fn codex_prolite_week_in_the_primary_log_slot_keeps_a_five_hour_reading() {
        use crate::usage::native_logs::{Kind, read};
        let (home, service, codex) = codex_fixture().await;
        service.confirm_accounts(&[codex.clone()], START);
        service.observe(codex.clone(), vec![Window {
            id: "primary".into(), minutes: Some(300), resets_at: Some(START + 300 * MIN),
            ..weekly(START, 0.22)
        }], START).unwrap();
        let now = START + MIN;
        let log = home.path().join("session.jsonl");
        let event = json!({"timestamp": jiff::Timestamp::from_millisecond(now as i64).unwrap().to_string(),
            "type":"event_msg","payload":{"type":"token_count","rate_limits":{
                "limit_id":"codex","plan_type":"prolite","primary":{"used_percent":37.0,
                    "window_minutes":10080,"resets_at":(now + WEEK)/1000},"secondary":null}}});
        std::fs::write(&log, format!("{event}\n")).unwrap();
        let changes = read(&log, Kind::Codex, &Default::default(), 0).unwrap().unwrap();
        service.observe_logged(&codex.provider, changes.limits, now);
        let words = service.describe_at(None, now);
        assert!(words.contains("weekly limit: 37% used"), "{words}");
        assert!(words.contains("5-hour window: 22% used"), "{words}");
    }

    const HOUR: u64 = 60 * MIN;
    const AG_LIMITS: [(&str, &str, u32); 4] = [
        ("gemini-5h", "Gemini · 5-hour", 300),
        ("gemini-weekly", "Gemini · Weekly", 10080),
        ("3p-5h", "Claude and GPT · 5-hour", 300),
        ("3p-weekly", "Claude and GPT · Weekly", 10080),
    ];
    /// One of Antigravity's four limits as agy answers it.
    fn ag_limit(id: &str, read: u64, used: f64, reset: u64) -> Window {
        let (id, name, minutes) = AG_LIMITS.into_iter().find(|limit| limit.0 == id).unwrap();
        Window {
            id: id.into(), used, minutes: Some(minutes), resets_at: Some(reset), model: None,
            name: Some(name.into()), amount: None, read, source: Source::Usage,
        }
    }
    /// A full answer from agy: both 5-hour limits untouched, so they reset five hours from when
    /// it was asked, and Gemini's week nearly used up.
    fn ag_answer(read: u64, gemini_week_reset: u64) -> Vec<Window> {
        vec![
            ag_limit("gemini-5h", read, 0., read + 5 * HOUR),
            ag_limit("gemini-weekly", read, 0.98, gemini_week_reset),
            ag_limit("3p-5h", read, 0., read + 5 * HOUR),
            ag_limit("3p-weekly", read, 0.1, START + 72 * HOUR),
        ]
    }
    async fn ag_fixture() -> (tempfile::TempDir, Service, Account) {
        let (home, service, codex) = codex_fixture().await;
        let account = Account {
            service: Provider::Antigravity, provider: "antigravity".into(), ..codex
        };
        (home, service.with_antigravity_limits(), account)
    }
    fn ag_read(service: &Service, account: &Account, windows: Vec<Window>, partial: bool, at: u64) {
        service.observe_facts(account.clone(), windows, Some(crate::usage::plan_facts::Facts {
            checked: Some(at), partial, ..Default::default()
        }), at).unwrap();
    }
    /// Each limit shown: whether it's current, when it was read, its use and its reset.
    fn ag_shown(service: &Service, at: u64) -> BTreeMap<String, (bool, u64, f64, u64)> {
        let answer = service.answer(at);
        let rows = answer["data"]["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 1, "{answer}");
        rows[0]["windows"].as_array().unwrap().iter().map(|w| {
            let line = rows[0]["card"]["lines"].as_array().unwrap().iter()
                .find(|line| line["window"] == w["id"]).unwrap();
            (w["id"].as_str().unwrap().into(), (
                line["stale"] != true, w["read"].as_u64().unwrap(),
                w["used"].as_f64().unwrap(), w["resetsAt"].as_u64().unwrap(),
            ))
        }).collect()
    }

    fn check_turn_freshness(service: Service, account: Account) {
        use crate::usage::plan_facts::{Facts, Problem, ProblemReason};
        let fail = |at| {
            service.observe_facts(account.clone(), vec![], Some(Facts {
                checked: Some(at),
                problem: Some(Problem::failed(ProblemReason::Timeout, "Timed out")),
                ..Default::default()
            }), at).unwrap();
        };
        let turn = |at, used| {
            service.observe(account.clone(), vec![weekly(at, used)], at).unwrap();
        };
        let current = |at| {
            let shown = ag_shown(&service, at);
            let &(fresh, read, used, _) = shown.values().next().unwrap();
            assert_eq!((read, used), (START + 2000, 0.91));
            fresh
        };
        turn(START, 0.90);
        fail(START + 1000);
        turn(START + 2000, 0.91);
        fail(START + 5000);
        assert!(current(START + 5000));
        // Replaying the same log record cannot interrupt consecutive failures.
        turn(START + 2000, 0.91);
        fail(START + 6000);
        assert!(!current(START + 6000));
    }

    #[tokio::test]
    async fn codex_turn_freshness() {
        let (_home, service, codex) = codex_fixture().await;
        check_turn_freshness(service, codex);
    }

    #[tokio::test]
    async fn claude_turn_freshness() {
        let (_home, service, _) = codex_fixture().await;
        check_turn_freshness(service, account());
    }

    #[tokio::test]
    async fn antigravity_turn_freshness() {
        let (_home, service, ag) = ag_fixture().await;
        check_turn_freshness(service, ag);
    }

    /// agy answered for all four limits, but three stayed grey with their old time. The
    /// untouched 5-hour limits had rolled forward and Gemini's week reset a second earlier.
    #[tokio::test]
    async fn a_full_antigravity_answer_makes_all_four_limits_current() {
        let (_home, service, account) = ag_fixture().await;
        let week = START + 48 * HOUR;
        ag_read(&service, &account, ag_answer(START, week), false, START);
        let at = START + 40 * MIN;
        assert!(ag_shown(&service, at).values().all(|limit| !limit.0));
        // (A second ↻ with the same amounts and resets stays current too.)
        for (read, week_said) in [(at, week - 1_000), (at + MIN, week - 1_000), (at + 2 * MIN, week + 1_000)] {
            let mut answer = ag_answer(read, week_said);
            for limit in &mut answer {
                if limit.minutes == Some(300) {
                    limit.resets_at = Some(at + 5 * HOUR);
                }
            }
            ag_read(&service, &account, answer, false, read);
            assert_eq!(ag_shown(&service, read), BTreeMap::from([
                ("gemini-5h".into(), (true, read, 0., at + 5 * HOUR)),
                ("gemini-weekly".into(), (true, read, 0.98, week)),
                ("3p-5h".into(), (true, read, 0., at + 5 * HOUR)),
                ("3p-weekly".into(), (true, read, 0.1, START + 72 * HOUR)),
            ]));
            let row = &service.answer(read)["data"]["rows"][0];
            for ring in row["rings"].as_object().unwrap().values() {
                assert_eq!(ring["state"], "fresh", "{row}");
            }
        }
    }

    /// A limit agy left out keeps its old number and its old time, whatever else was read.
    #[tokio::test]
    async fn an_antigravity_limit_missing_from_the_answer_is_never_dated_by_the_refresh() {
        let (_home, service, account) = ag_fixture().await;
        let week = START + 48 * HOUR;
        ag_read(&service, &account, ag_answer(START, week), false, START);
        let at = START + 40 * MIN;
        let only = ag_limit("3p-weekly", at, 0.1, START + 72 * HOUR - 1_000);
        ag_read(&service, &account, vec![only], true, at);
        let shown = ag_shown(&service, at);
        assert_eq!(shown["3p-weekly"], (true, at, 0.1, START + 72 * HOUR));
        assert_eq!(shown["gemini-5h"], (false, START, 0., START + 5 * HOUR));
        assert_eq!(shown["gemini-weekly"], (false, START, 0.98, week));
        assert_eq!(shown["3p-5h"], (false, START, 0., START + 5 * HOUR));
        // The next full answer brings them back.
        let at = at + MIN;
        ag_read(&service, &account, ag_answer(at, week - 1_000), false, at);
        assert!(ag_shown(&service, at).values().all(|limit| limit.0 && limit.1 == at));
    }

    /// One Antigravity account on two computers: the newer full answer is current on both while
    /// the older one is still young, and an older answer arriving late changes nothing.
    #[tokio::test]
    async fn a_newer_antigravity_answer_wins_on_both_computers() {
        let (_a_home, a, account) = ag_fixture().await;
        let (_b_home, b, _) = ag_fixture().await;
        let week = START + 48 * HOUR;
        let peers = BTreeMap::from([("peer".into(), "Peer".into())]);
        a.peer_roster(&peers, None, START);
        b.peer_roster(&peers, None, START);
        let send = |from: &Service, at: u64| from.peer_snapshot(None, at).wire();
        let take = |to: &Service, wire: &Value, sent: u64, at: u64| {
            to.take_peer("peer", "Peer", Reading::from(wire, sent, None).unwrap(), at);
        };
        ag_read(&a, &account, ag_answer(START, week), false, START);
        let older = send(&a, START);
        take(&b, &older, START, START);
        assert_eq!(ag_shown(&b, START), ag_shown(&a, START));

        let mut at = START;
        for (reader, other, said) in [(&b, &a, week - 1_000), (&a, &b, week + 1_000), (&b, &a, week - 1_000)] {
            at += 10 * MIN;
            ag_read(reader, &account, ag_answer(at, said), false, at);
            take(other, &send(reader, at), at, at);
            for service in [&a, &b] {
                let shown = ag_shown(service, at);
                assert_eq!(shown.len(), 4);
                assert!(shown.values().all(|limit| limit.0 && limit.1 == at), "{shown:?}");
                assert_eq!(shown["gemini-5h"].3, at + 5 * HOUR);
                assert!(shown["gemini-weekly"].3.abs_diff(week) <= 1_000);
            }
        }
        let newest = ag_shown(&b, at);
        take(&b, &older, START, at);
        assert_eq!(ag_shown(&b, at), newest);
    }

    /// What agy answers when it leaves Gemini's week out: the other three limits.
    fn ag_without_week(read: u64) -> Vec<Window> {
        let mut answer = ag_answer(read, 0);
        answer.retain(|limit| limit.id != "gemini-weekly");
        if read >= START + 72 * HOUR {
            answer.last_mut().unwrap().resets_at = Some(read + 72 * HOUR);
        }
        answer
    }
    /// All four again, with Gemini's new week 20% used.
    fn ag_next_week(read: u64) -> Vec<Window> {
        let mut answer = ag_without_week(read);
        answer.push(ag_limit("gemini-weekly", read, 0.2, read + 100 * HOUR));
        answer
    }
    /// The one account's figure, the same on its card and its ring: its tone and percent left.
    fn figure(service: &Service, at: u64) -> (String, Option<f64>) {
        let answer = service.answer(at);
        assert_eq!(answer["data"]["rows"].as_array().unwrap().len(), 1, "{answer}");
        let card = &answer["data"]["rows"][0]["card"];
        let meter = &answer["data"]["rail"][0]["meter"];
        assert_eq!((&meter["tone"], &meter["left"]), (&card["tone"], &card["left"]), "{answer}");
        (
            card["tone"].as_str().unwrap().into(),
            card["left"].as_f64().map(|left| (left * 100.).round()),
        )
    }
    fn unknown() -> (String, Option<f64>) {
        ("unknown".into(), None)
    }
    fn calm(left: f64) -> (String, Option<f64>) {
        ("calm".into(), Some(left))
    }
    /// The mail as a computer from before this wrote it: limits its partial readings left out
    /// are gone once they reset, and only Claude's complete readings are marked.
    fn older_mail(from: &Service, at: u64) -> Value {
        let mut wire = from.peer_snapshot(None, at).wire();
        for account in wire["accounts"].as_array_mut().unwrap() {
            account.as_object_mut().unwrap().shift_remove("windowSetRead");
            account["windows"].as_array_mut().unwrap()
                .retain(|limit| limit["resetsAt"].as_u64().is_none_or(|reset| reset > at));
        }
        wire
    }
    fn take_mail(to: &Service, wire: &Value, at: u64) {
        to.take_peer("peer", "Peer", Reading::from(wire, at, None).unwrap(), at);
    }

    /// A week that reset and wasn't in the answers since may be used up again: the room in the
    /// other limits isn't the account's.
    #[tokio::test]
    async fn a_limit_left_out_after_its_reset_keeps_the_account_unknown_until_a_complete_reading() {
        let (_home, service, account) = ag_fixture().await;
        ag_read(&service, &account, ag_answer(START, START + 2 * HOUR), false, START);
        let at = START + 3 * HOUR;
        // (Also once the week is older than it lasts, so no longer listed.)
        for read in [at, at + MIN, START + 8 * 24 * HOUR] {
            ag_read(&service, &account, ag_without_week(read), true, read);
            assert_eq!(figure(&service, read), unknown());
            // What was read is still shown as current.
            let answer = service.answer(read);
            let lines = answer["data"]["rows"][0]["card"]["lines"].as_array().unwrap();
            assert_eq!(lines.iter().filter(|line| line["stale"] != true).count(), 3, "{answer}");
        }
        let read = START + 8 * 24 * HOUR + MIN;
        ag_read(&service, &account, ag_next_week(read), false, read);
        assert_eq!(figure(&service, read), calm(80.));
        // A complete answer without the week says it's gone, and later partial ones don't undo it.
        ag_read(&service, &account, ag_without_week(read + MIN), false, read + MIN);
        ag_read(&service, &account, ag_without_week(read + 2 * MIN), true, read + 2 * MIN);
        assert_eq!(figure(&service, read + 2 * MIN), calm(90.));
    }

    /// The same through another computer, on this version or an older one that forgets the week.
    #[tokio::test]
    async fn a_limit_another_computer_left_out_after_its_reset_keeps_the_account_unknown() {
        let peers = BTreeMap::from([("peer".into(), "Peer".into())]);
        let current = |from: &Service, at: u64| from.peer_snapshot(None, at).wire();
        for mail in [older_mail as fn(&Service, u64) -> Value, current] {
            let at = START + 3 * HOUR;
            // Who answers completely in the end: that computer, this one, or this one without a week.
            for last in ["theirs", "ours", "ours, no week"] {
                let (_there_home, there, account) = ag_fixture().await;
                let (_here_home, here, _) = ag_fixture().await;
                here.peer_roster(&peers, None, START);
                ag_read(&there, &account, ag_answer(START, START + 2 * HOUR), false, START);
                take_mail(&here, &mail(&there, START), START);
                for read in [at, at + MIN] {
                    ag_read(&there, &account, ag_without_week(read), true, read);
                    take_mail(&here, &mail(&there, read), read);
                    assert_eq!(figure(&here, read), unknown(), "{last}");
                }
                let read = at + 2 * MIN;
                if last == "theirs" {
                    ag_read(&there, &account, ag_next_week(read), false, read);
                    take_mail(&here, &mail(&there, read), read);
                    assert_eq!(figure(&here, read), calm(80.));
                } else if last == "ours" {
                    ag_read(&here, &account, ag_next_week(read), false, read);
                    assert_eq!(figure(&here, read), calm(80.));
                } else {
                    ag_read(&here, &account, ag_without_week(read), false, read);
                    assert_eq!(figure(&here, read), calm(90.));
                    // Partial answers on either computer don't bring the week back.
                    let read = read + MIN;
                    ag_read(&there, &account, ag_without_week(read), true, read);
                    take_mail(&here, &mail(&there, read), read);
                    ag_read(&here, &account, ag_without_week(read + MIN), true, read + MIN);
                    assert_eq!(figure(&here, read + MIN), calm(90.));
                }
            }
        }
    }

    /// An account with one limit is complete however its answers are marked, also as the limit's
    /// next month is a day longer.
    #[tokio::test]
    async fn an_account_with_a_single_limit_stays_known_through_partial_answers() {
        let (_there_home, there, antigravity) = ag_fixture().await;
        let (_here_home, here, _) = ag_fixture().await;
        here.peer_roster(&BTreeMap::from([("peer".into(), "Peer".into())]), None, START);
        let cursor = Account {
            service: Provider::Cursor, provider: "cursor".into(), ..antigravity
        };
        let total = |read: u64, used: f64, days: u32, reset: u64| Window {
            id: "total".into(), used, minutes: Some(days * 1440), resets_at: Some(reset),
            model: None, name: Some("Total usage".into()), amount: None, read, source: Source::Usage,
        };
        let at = START + 3 * HOUR;
        for (read, limit, partial, left) in [
            (START, total(START, 0.4, 30, START + 2 * HOUR), false, 60.),
            (at, total(at, 0.1, 31, at + 30 * 24 * HOUR), true, 90.),
            (at + MIN, total(at + MIN, 0.1, 31, at + 30 * 24 * HOUR), true, 90.),
        ] {
            ag_read(&there, &cursor, vec![limit], partial, read);
            take_mail(&here, &older_mail(&there, read), read);
            for service in [&there, &here] {
                assert_eq!(figure(service, read), calm(left));
                let answer = service.answer(read);
                assert_eq!(answer["data"]["rows"][0]["windows"].as_array().unwrap().len(), 1);
            }
        }
    }

    /// Cursor's own checks read its plan's limits but never Grok Bot's, which only a ↻ asks for:
    /// an unread Grok Bot limit that hasn't started over leaves the account unknown, while one
    /// that has started over no longer counts and the account follows its current Total.
    #[tokio::test]
    async fn a_cursor_account_is_unknown_while_its_grok_bot_limit_is_unread() {
        let (_there_home, there, antigravity) = ag_fixture().await;
        let (_here_home, here, _) = ag_fixture().await;
        here.peer_roster(&BTreeMap::from([("peer".into(), "Peer".into())]), None, START);
        let cursor = Account {
            service: Provider::Cursor, provider: "cursor".into(), ..antigravity
        };
        let limit = |id: &str, name: &str, used: f64, days: u32, reset: u64, read: u64| Window {
            id: id.into(), used, minutes: Some(days * 1440), resets_at: Some(reset),
            model: None, name: Some(name.into()), amount: None, read, source: Source::Usage,
        };
        let total = |read| limit("total", "Total usage", 0.2, 30, START + 20 * 24 * HOUR, read);
        let bot = |read, used, reset| limit("grok_bot", "Grok Bot usage", used, 7, reset, read);
        let reset = START + 2 * HOUR;
        let (late, again) = (reset + HOUR, reset + 2 * HOUR);
        let next = late + 48 * HOUR;
        for (read, answer, partial, shown, bot_started_over) in [
            (START, vec![total(START), bot(START, 0.5, reset)], false, calm(50.), false),
            // Recent enough to count, then too old, then reset.
            (START + 20 * MIN, vec![total(START + 20 * MIN)], true, calm(50.), false),
            (START + 31 * MIN, vec![total(START + 31 * MIN)], true, unknown(), false),
            (reset + MIN, vec![total(reset + MIN)], true, calm(80.), true),
            (late, vec![total(late)], true, calm(80.), true),
            (late + MIN, vec![total(late + MIN), bot(late + MIN, 0.4, next)], false, calm(60.), false),
            // Unread again, then a ↻ that says there's no such limit any more.
            (again, vec![total(again)], true, unknown(), false),
            (again + MIN, vec![total(again + MIN)], false, calm(80.), false),
            (again + 2 * MIN, vec![total(again + 2 * MIN)], true, calm(80.), false),
        ] {
            ag_read(&there, &cursor, answer, partial, read);
            take_mail(&here, &there.peer_snapshot(None, read).wire(), read);
            for service in [&there, &here] {
                assert_eq!(figure(service, read), shown, "{} minutes in", (read - START) / MIN);
                let answer = service.answer(read);
                let lines = answer["data"]["rows"][0]["card"]["lines"].as_array().unwrap();
                let total_line = lines.iter().find(|line| line["window"] == "total").unwrap();
                assert!(total_line["stale"] != true, "{answer}");
                if bot_started_over {
                    assert_eq!(total_line["tone"], "calm", "{answer}");
                    let bot_line = lines.iter().find(|line| line["window"] == "grok_bot").unwrap();
                    assert_eq!(bot_line["stale"], true, "{answer}");
                    assert_eq!(bot_line["tone"], "unknown", "{answer}");
                    assert_eq!(bot_line["words"][0]["text"], "Started over, not read since", "{answer}");
                }
            }
        }
    }

    /// A limit one account left out is never another's, nor one whose account isn't known.
    #[tokio::test]
    async fn a_limit_left_out_stays_with_its_own_account() {
        let at = START + 3 * HOUR;
        for (before, after) in [
            (json!("abcdefabcdefabcd"), json!("fedcba9876543210")),
            (Value::Null, Value::Null),
        ] {
            let (_there_home, there, account) = ag_fixture().await;
            let (_here_home, here, _) = ag_fixture().await;
            here.peer_roster(&BTreeMap::from([("peer".into(), "Peer".into())]), None, START);
            for (read, answer, partial, identity) in [
                (START, ag_answer(START, START + 2 * HOUR), false, before),
                (at, ag_without_week(at), true, after),
            ] {
                ag_read(&there, &account, answer, partial, read);
                let mut wire = older_mail(&there, read);
                wire["accounts"][0]["identity"] = identity;
                take_mail(&here, &wire, read);
            }
            assert_eq!(figure(&here, at), calm(90.));
        }
        // Another account signed in on this computer.
        let (_home, service, account) = ag_fixture().await;
        ag_read(&service, &account, ag_answer(START, START + 2 * HOUR), false, START);
        let other = Account {
            identity: Some("fedcba9876543210".into()), sign_in: "other".into(), ..account
        };
        ag_read(&service, &other, ag_without_week(at), true, at);
        assert_eq!(figure(&service, at), calm(90.));
    }

    #[test]
    fn an_antigravity_limits_first_use_moves_its_reset_and_warns_once() {
        let milestone = Milestone::UnderTenPercent;
        let toggles = BTreeSet::from([milestone]);
        let mut trail = Trail::new(ag_limit("gemini-5h", START, 0., START + 5 * HOUR)).unwrap();
        // First used 25 minutes after the idle reading: that's when its five hours began.
        let (at, reset) = (START + 30 * MIN, START + 25 * MIN + 5 * HOUR);
        for (read, used, said, told) in [
            (at, 0.95, reset, vec![milestone]),
            (at + MIN, 0.96, reset - 1_000, vec![]),
        ] {
            let next = ag_limit("gemini-5h", read, used, said);
            assert_eq!(
                trail.observe_for(&Provider::Antigravity, next, Some(&toggles), read),
                Some(told)
            );
            assert_eq!((trail.current.used, trail.current.resets_at), (used, Some(reset)));
        }
        assert_eq!(trail.occurrence(milestone), 1);
    }

    #[test]
    fn antigravity_still_refuses_older_backward_and_unproven_readings() {
        let reset = START + 5 * HOUR;
        let at = START + 10 * MIN;
        let limit = |read, used, reset| ag_limit("gemini-5h", read, used, reset);
        let turn = Window { source: Source::Turn, ..limit(at, 0., at + 5 * HOUR) };
        for (why, kept, next) in [
            ("read earlier", 0., limit(START - MIN, 0., reset + 2 * MIN)),
            ("untouched, reset well before", 0., limit(at, 0., reset - 5 * MIN - 1)),
            ("in use, reset well before", 0.5, limit(at, 0.5, reset - 5 * MIN - 1)),
            ("in use, reset well after", 0.5, limit(at, 0.5, at + 5 * HOUR)),
            ("a refill seen once", 0.5, limit(at, 0., at + 5 * HOUR)),
            ("reset further off than the limit lasts", 0., limit(at, 0., at + 5 * HOUR + 6 * MIN)),
            ("not read from agy's own answer", 0., turn),
        ] {
            let kept = limit(START, kept, reset);
            let mut direct = Trail::new(kept.clone()).unwrap();
            let heard = direct.observe_for(&Provider::Antigravity, next.clone(), Some(&BTreeSet::new()), at);
            assert_eq!(heard, None, "{why}");
            assert_eq!(direct.current, kept, "{why}");
            let mut shared = Trail::new(kept.clone()).unwrap();
            shared.merge_for(&Provider::Antigravity, Trail::new(next).unwrap(), at);
            assert_eq!(shared.current, kept, "shared: {why}");
        }

        // A lower amount still needs a second matching answer, even as its reset wavers.
        for (used, said) in [(0., [at + 5 * HOUR; 2]), (0.2, [reset - 1_000, reset + 1_000])] {
            let mut trail = Trail::new(limit(START, 0.5, reset)).unwrap();
            for (read, said, taken) in [(at, said[0], false), (at + MIN, said[1], true)] {
                let next = limit(read, used, said);
                let heard = trail.observe_for(&Provider::Antigravity, next, Some(&BTreeSet::new()), read);
                assert_eq!(heard.is_some(), taken);
                assert_eq!(trail.current.used, if taken { used } else { 0.5 });
            }
        }
    }

    // A holder can return after a rollback with a real, already accepted reading.
    // The receiving computer must not pin its stale account-wide snapshot.
    #[tokio::test]
    async fn freshest_confirmed_codex_reading_wins_across_two_computers() {
        let homes = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
        let mut services = Vec::new();
        for (i, home) in homes.iter().enumerate() {
            let key = format!("fixture-{i}");
            let setup = kuvo_setup::SetupRuntime::prepare(home.path(), key.clone(), false, None)
                .await
                .unwrap()
                .start(None)
                .unwrap();
            services.push(Service::new(
                home.path().to_owned(),
                settings::Service::new(home.path().to_owned(), setup.handle()),
                Default::default(),
                key.clone(),
                key,
            ));
        }
        let [old, fresh] = services.as_slice() else {
            unreachable!()
        };
        let at = START + 24 * 60 * MIN;
        let mut codex = account();
        codex.service = Provider::Codex;
        codex.provider = "codex-cli".into();
        let old_window = weekly(at - 24 * 60 * MIN, 0.);
        let new_window = Window {
            resets_at: Some(START + WEEK + 60 * MIN),
            ..weekly(at, 0.18)
        };
        old.observe(codex.clone(), vec![old_window], at - 24 * 60 * MIN)
            .unwrap();
        fresh.observe(codex, vec![new_window.clone()], at).unwrap();
        old.peer_roster(
            &BTreeMap::from([("fixture-1".into(), "Fresh".into())]),
            None,
            at,
        );
        fresh.peer_roster(
            &BTreeMap::from([("fixture-0".into(), "Old".into())]),
            None,
            at,
        );
        // Seed the persisted shared snapshot before the other computer speaks.
        assert_eq!(old.answer(at)["data"]["rows"][0]["windows"][0]["used"], 0.);
        // The returning computer may also have an older cached snapshot on this receiver.
        let prior = old.peer_snapshot(None, at).wire();
        old.take_peer(
            "fixture-1",
            "Fresh",
            Reading::from(&prior, at, None).unwrap(),
            at,
        );
        for (receiver, sender, key, name) in [
            (old, fresh, "fixture-1", "Fresh"),
            (fresh, old, "fixture-0", "Old"),
        ] {
            // Older readers use the same account/window envelope; no new wire field is needed.
            let wire = sender.peer_snapshot(None, at).wire();
            receiver.take_peer(key, name, Reading::from(&wire, at, None).unwrap(), at);
            let answer = receiver.answer(at);
            let row = &answer["data"]["rows"][0];
            assert_eq!(row["windows"][0]["used"], 0.18, "{row}");
            assert_eq!(row["windows"][0]["read"], at);
            assert_eq!(row["windows"][0]["resetsAt"], new_window.resets_at.unwrap());
            assert!((row["card"]["left"].as_f64().unwrap() - 0.82).abs() < 1e-9);
            assert_eq!(row["usage"]["meters"][0]["value"], "18%");
        }
        // The peer goes away while its reading is still young enough by age.
        let offline = at + AWAY + 1;
        assert!(old.describe_at(None, at).contains("18% used"));
        assert_eq!(old.answer(offline)["data"]["rows"][0]["card"]["stale"], true);
        assert!(old.describe_at(None, offline).contains("weekly limit: current usage unknown"));
    }
    #[test]
    fn a_stale_same_window_correction_rearms_the_next_limit_warning() {
        let milestone = Milestone::UnderTenPercent;
        let toggles = BTreeSet::from([milestone]);
        let mut previous = Trail::new(weekly(START, 0.8)).unwrap();
        assert_eq!(
            previous.observe(weekly(START + MIN, 0.99), &toggles),
            Some(vec![milestone])
        );
        let at = START + 60 * MIN;
        let candidate = Trail::new(weekly(at, 0.18)).unwrap();
        let key = candidate.current.limit_key();
        let mut agreed = BTreeMap::from([(key.clone(), previous)]);
        reconcile_account_trails(
            &Provider::Codex,
            &mut agreed,
            &mut BTreeMap::from([(key.clone(), vec![candidate])]),
            at,
        );
        let current = agreed.get_mut(&key).unwrap();
        assert_eq!(current.current.used, 0.18);
        assert_eq!(current.occurrence(milestone), 1);
        assert_eq!(
            current.observe(weekly(at + MIN, 0.95), &toggles),
            Some(vec![milestone])
        );
        assert_eq!(current.occurrence(milestone), 2);
    }
    /// This computer's own Codex sign-in, with no name, is also held on another computer as an
    /// account added there ("Earlier sign-in"): the circle keeps this computer's name for it.
    #[tokio::test]
    pub(super) async fn another_computers_name_for_its_sign_in_does_not_rename_this_ones() {
        use crate::usage::plan_facts::Facts;
        let home = tempfile::tempdir().unwrap();
        let setup = kuvo_setup::SetupRuntime::prepare(home.path(), "Fixture".into(), false, None)
            .await
            .unwrap()
            .start(None)
            .unwrap();
        let service = Service::new(
            home.path().to_owned(),
            settings::Service::new(home.path().to_owned(), setup.handle()),
            Default::default(),
            "Mini".into(),
            "fixture-local".into(),
        );
        let at = now();
        let mut codex = account();
        codex.provider = "codex-cli".into();
        codex.service = Provider::Codex;
        service
            .observe(codex.clone(), vec![weekly(at, 0.41)], at)
            .unwrap();
        service.peer_roster(
            &BTreeMap::from([("peer".into(), "Server".into())]),
            None,
            at,
        );
        let mail = |provider: &str, label: Option<&str>| AccountMail {
            provider: provider.into(),
            service: Provider::Codex,
            account: Some(
                if label.is_some() {
                    "5e9389de"
                } else {
                    "default"
                }
                .into(),
            ),
            agent: Some(Provider::Codex),
            identity: codex.identity.clone(),
            label: label.map(str::to_owned),
            facts: Facts {
                checked: Some(at),
                ..Default::default()
            },
            windows: vec![weekly(at, 0.41)],
            notices: vec![],
            notice_state: BTreeMap::new(),
            agents_reset: false,
        };
        let shared = Reading {
            at,
            accounts: vec![
                mail("codex-cli", None),
                mail("codex-cli@5e9389de", Some("Earlier sign-in")),
            ],
            ask: false,
            refresh: vec![],
            passive_refresh: false,
            notice_setup: None,
            resets_used: Default::default(),
            count_within: Default::default(),
        };
        let shared = Reading::from(&shared.wire(), at, None).unwrap();
        service.take_peer("peer", "Server", shared, at);
        let answer = service.answer(at);
        let rows = answer["data"]["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 1, "{answer}");
        assert_eq!(rows[0]["account"], "default");
        assert_eq!(answer["data"]["rail"][0]["title"], rows[0]["title"]);
    }
    #[test]
    fn a_newer_direct_snapshot_within_the_same_window_wins_even_when_usage_falls() {
        let at = START + 2 * MIN;
        let mut old = weekly(at - MIN, 0.8);
        old.source = Source::Usage;
        let mut new = weekly(at, 0.4);
        new.source = Source::Usage;
        let key = old.limit_key();
        let mut agreed = BTreeMap::new();
        reconcile_account_trails(
            &Provider::Codex,
            &mut agreed,
            &mut BTreeMap::from([(
                key.clone(),
                vec![Trail::new(old).unwrap(), Trail::new(new).unwrap()],
            )]),
            at,
        );
        assert_eq!(agreed[&key].current.used, 0.4);
    }

    #[tokio::test]
    async fn duplicate_sign_ins_keep_the_freshest_window_on_two_and_three_computers() {
        use crate::usage::plan_facts::Facts;
        let home = tempfile::tempdir().unwrap();
        let setup = kuvo_setup::SetupRuntime::prepare(home.path(), "Fixture".into(), false, None)
            .await
            .unwrap()
            .start(None)
            .unwrap();
        let service = Service::new(
            home.path().to_owned(),
            settings::Service::new(home.path().to_owned(), setup.handle()),
            Default::default(),
            "Mini".into(),
            "mini".into(),
        );
        let at = START + 120 * MIN;
        let local = account();
        service
            .observe(local.clone(), vec![weekly(at - 5 * MIN, 0.4)], at - 5 * MIN)
            .unwrap();
        let mail = |provider: &str, read: u64, used: f64| AccountMail {
            provider: provider.into(),
            service: Provider::Claude,
            account: Some(provider.into()),
            agent: Some(Provider::Claude),
            identity: local.identity.clone(),
            label: None,
            facts: Facts {
                checked: Some(read),
                ..Default::default()
            },
            windows: vec![weekly(read, used)],
            notices: vec![],
            notice_state: BTreeMap::new(),
            agents_reset: false,
        };
        let roster = BTreeMap::from([
            ("laptop".into(), "Laptop".into()),
            ("server".into(), "Server".into()),
        ]);
        service.peer_roster(&roster, None, at);
        let deliver = |key: &str, accounts: Vec<AccountMail>| {
            let reading = Reading {
                at,
                accounts,
                ask: false,
                refresh: vec![],
                passive_refresh: false,
                notice_setup: None,
                resets_used: Default::default(),
                count_within: Default::default(),
            };
            service.take_peer(
                key,
                &roster[key],
                Reading::from(&reading.wire(), at, None).unwrap(),
                at,
            );
        };
        let assert_read = |used: f64| {
            let answer = service.answer(at);
            let rows = answer["data"]["rows"].as_array().unwrap();
            assert_eq!(rows.len(), 1, "{answer}");
            assert_eq!(rows[0]["windows"][0]["used"], used, "{answer}");
            assert_eq!(rows[0]["usage"]["meters"][0]["share"], used, "{answer}");
        };
        deliver(
            "laptop",
            vec![
                mail("claude-code", at, 0.8),
                mail("claude-code@old", at - 10 * MIN, 0.3),
            ],
        );
        assert_read(0.8);
        deliver("server", vec![mail("claude-code", at - MIN, 0.7)]);
        assert_read(0.8);
        deliver(
            "laptop",
            vec![
                mail("claude-code@old", at - 10 * MIN, 0.3),
                mail("claude-code", at, 0.8),
            ],
        );
        assert_read(0.8);
    }

    // The maker can round either way for hours. Local readings, accepted peer readings and
    // the sign-in credited with a reading all have to agree, including at the warning crossing.
    fn check_reset_jitter(provider: Provider, first: Window) {
        let reset = first.resets_at.unwrap();
        let almost = Milestone::UnderTenPercent;
        let toggles = BTreeSet::from([almost]);
        let mut local = Trail::new(first.clone()).unwrap();
        let mut peer = local.clone();
        for (i, offset) in [-1_000, 7_000, -12_000, 300_000, -300_000].into_iter().enumerate() {
            let read = START + (i as u64 + 1) * 40 * MIN;
            let used = [0.54, 0.78, 0.91, 0.92, 0.95][i];
            let next = Window { read, used, resets_at: Some(reset.checked_add_signed(offset).unwrap()), ..first.clone() };
            let fired = local.observe_for(&provider, next.clone(), Some(&toggles), read);
            assert_eq!(fired, Some(if i == 2 { vec![almost] } else { vec![] }));
            peer.merge_for(&provider, Trail::new(next.clone()).unwrap(), read);
            for trail in [&local, &peer] {
                assert!(trail.current.same_observation(&next));
                assert_eq!(trail.current.resets_at, Some(reset));
                assert_eq!(trail.current.read, read);
            }
        }
        assert_eq!(local.occurrence(almost), 1);

        // A different sign-in can still be on the previous window.
        let read = START + 201 * MIN;
        let older = Window { read, used: 0.99, resets_at: Some(reset - 60 * MIN), ..first };
        assert_eq!(local.observe_for(&provider, older.clone(), Some(&toggles), read), None);
        peer.merge_for(&provider, Trail::new(older).unwrap(), read);
        assert_eq!(local.current.used, 0.95);
        assert_eq!(peer.current, local.current);
    }

    #[test]
    fn codex_reset_jitter() {
        for source in [Source::Turn, Source::Usage] {
            check_reset_jitter(Provider::Codex, Window { source, ..weekly(START, 0.43) });
        }
    }

    #[test]
    fn claude_reset_jitter() {
        check_reset_jitter(Provider::Claude, Window { source: Source::Usage, ..weekly(START, 0.43) });
    }

    #[test]
    fn rolling_reset_jitter() {
        check_reset_jitter(Provider::Opencode, Window {
            source: Source::Usage, id: "rolling".into(), minutes: Some(300),
            resets_at: Some(START + 300 * MIN), ..weekly(START, 0.43)
        });
    }

    #[test]
    fn joined_go_sign_ins_keep_the_same_reset_as_they_take_turns_reading() {
        let reset = START + 300 * MIN;
        let reading = |read, used, at| {
            let window = Window {
                source: Source::Usage, id: "rolling".into(), minutes: Some(300),
                resets_at: Some(at), ..weekly(read, used)
            };
            BTreeMap::from([(window.id.clone(), Trail::new(window).unwrap())])
        };
        let other = reading(START + MIN, 0.54, reset - 7_000);
        for (at, used, expected) in [(START, 0.43, 0.54), (START + 2 * MIN, 0.55, 0.55)] {
            let lead = reading(at, used, reset);
            let joined = joined_trails(&Provider::Opencode, [&lead, &other].into_iter(), START + 2 * MIN);
            let current = &joined.values().next().unwrap().current;
            assert_eq!((current.used, current.resets_at), (expected, Some(reset)));
        }
    }

    #[test]
    fn reset_jitter_does_not_admit_an_older_week_or_prove_a_refill() {
        let reset = START + WEEK;
        let mut trail = Trail::new(weekly(START, 0.43)).unwrap();
        let sample = |minutes, used, at| Window {
            resets_at: Some(at), ..weekly(START + minutes * MIN, used)
        };
        let toggles = BTreeSet::new();
        let older = sample(1, 0.99, reset - 5 * MIN - 1);
        assert_eq!(trail.observe(older.clone(), &toggles), None);
        trail.merge_for(&Provider::Codex, Trail::new(older).unwrap(), START + MIN);
        assert_eq!(trail.current.used, 0.43);
        assert_eq!(trail.observe(sample(2, 0.01, reset - 7_000), &toggles), None);
        assert_eq!(trail.current.used, 0.43);
        assert_eq!(trail.observe(sample(3, 0.02, reset + 4_000), &toggles), Some(vec![]));
        assert_eq!(trail.current.resets_at, Some(reset));
        assert_eq!(trail.current.used, 0.02);
    }

    #[tokio::test]
    async fn reset_jitter_between_computers_does_not_echo_their_readings() {
        let (_a, mini, codex) = codex_fixture().await;
        let (_b, mut studio, _) = codex_fixture().await;
        studio.key = "studio".into();
        let scope = Some("set_fixture");
        let now = START + MIN;
        let reset = START + WEEK;
        for (here, there, read, used, at) in [
            (&mini, "studio", START, 0.43, reset),
            (&studio, "mini", now, 0.54, reset - 1_000),
        ] {
            here.peer_roster(&BTreeMap::from([(there.into(), there.into())]), scope, START);
            here.observe(codex.clone(), vec![Window {
                source: Source::Usage, id: "secondary".into(), resets_at: Some(at), ..weekly(read, used)
            }], read).unwrap();
        }
        let snapshot = |service: &Service| service.peer_snapshot(scope.map(str::to_owned), now).wire();
        let readings = [snapshot(&mini), snapshot(&studio)];
        for _ in 0..3 {
            for (here, there, wire, at) in [
                (&mini, "studio", &readings[1], reset),
                (&studio, "mini", &readings[0], reset - 1_000),
            ] {
                here.take_peer(there, there, Reading::from(wire, now, scope).unwrap(), now);
                let answer = here.answer(now);
                let ring = &answer["data"]["rows"][0]["rings"]["long"];
                assert_eq!(ring["used"], 0.54);
                assert_eq!(ring["resetsAt"], at);
            }
            assert_eq!([snapshot(&mini), snapshot(&studio)], readings);
        }
    }

    #[tokio::test]
    async fn reset_jitter_heals_a_saved_group_on_the_first_read() {
        let (home, service, codex) = codex_fixture().await;
        let reset = START + WEEK;
        let at = START + 3 * HOUR;
        let week = |read, used, at| Window {
            id: "secondary".into(), source: Source::Usage, resets_at: Some(at), ..weekly(read, used)
        };
        // A sign-in's own trail can start fresh while its account keeps the older reading.
        service.observe(codex.clone(), vec![week(at - MIN, 0.53, reset - 1_000)], at - MIN).unwrap();
        let path = home.path().join("agents/usage/accepted-limits-peers.json");
        let mut book = Book::default();
        let old = week(START, 0.43, reset);
        let key = old.limit_key();
        let row = codex.row("mini");
        book.groups.insert(row.clone(), BTreeMap::from([(key.clone(), Trail::new(old).unwrap())]));
        book.store(&path).unwrap();
        let reopened = Service::new(home.path().to_owned(), service.settings.clone(), Default::default(),
            "Mini".into(), "mini".into());
        reopened.observe(codex, vec![week(at, 0.54, reset - 1_000)], at).unwrap();
        let answer = reopened.answer(at);
        let ring = &answer["data"]["rows"][0]["rings"]["long"];
        assert_eq!(ring["used"], 0.54);
        assert_eq!(ring["state"], "fresh");
        assert_eq!(ring["resetsAt"], reset);
        assert_eq!(Book::read(&path).unwrap().groups[&row][&key].current, week(at, 0.54, reset));
        assert!(reopened.describe_at(None, at).contains("54% used"));
    }

    #[test]
    fn claude_reset_timestamp_jitter_does_not_lose_a_limit_warning() {
        let first = Window { source: Source::Usage, ..weekly(START + MIN, 0.89) };
        let reset = first.resets_at.unwrap();
        let mut trail = Trail::new(first.clone()).unwrap();
        let toggles = BTreeSet::from([Milestone::UnderTenPercent]);
        let next = Window { used: 0.91, read: START + 2 * MIN,
            resets_at: Some(reset - 1), ..first.clone() };
        assert_eq!(
            trail.observe_for(&Provider::Claude, next, Some(&toggles), START + 2 * MIN),
            Some(vec![Milestone::UnderTenPercent])
        );
        assert_eq!(trail.current.used, 0.91);
        assert_eq!(trail.current.resets_at, Some(reset));
        let next = Window { used: 0.92, read: START + 3 * MIN,
            resets_at: Some(reset + 1), ..first };
        assert_eq!(trail.observe_for(&Provider::Claude, next, Some(&toggles), START + 3 * MIN), Some(vec![]));
        assert_eq!(trail.current.used, 0.92);
        assert_eq!(trail.current.resets_at, Some(reset));
    }

    // Two real limits services exchange their peer readings. A direct Claude
    // snapshot is the full maker view, whereas a turn only reports one meter.
    #[tokio::test]
    async fn claude_maker_snapshot_corrects_turn_values_and_resets_on_both_computers() {
        use crate::usage::plan_facts::Facts;
        let homes = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
        let mut services = Vec::new();
        for (i, home) in homes.iter().enumerate() {
            let key = format!("fixture-{i}");
            let setup = kuvo_setup::SetupRuntime::prepare(home.path(), key.clone(), false, None)
                .await.unwrap().start(None).unwrap();
            services.push(Service::new(home.path().to_owned(),
                settings::Service::new(home.path().to_owned(), setup.handle()),
                Default::default(), key.clone(), key));
        }
        let [a, b] = services.as_slice() else { unreachable!() };
        let at = START + 5 * MIN;
        let shared = account();
        let mut second = account();
        second.provider = "claude-code@second".into();
        second.account = Some("second".into());
        second.identity = Some("0123456789abcdef".into());
        let facts = |read| Facts { checked: Some(read), plan: Some("Max 5x".into()), ..Default::default() };
        // A turn's cached reset is well beyond the actual provider reset and
        // the reported utilization is higher. Neither should pin the meter.
        let turn = weekly(at - MIN, 0.94);
        let maker = Window { source: Source::Usage, resets_at: Some(START + WEEK - 6 * MIN),
            ..weekly(at, 0.21) };
        let old_model = Window { id: "seven_day_opus".into(), model: Some("Opus".into()), ..turn.clone() };
        a.observe(shared.clone(), vec![turn.clone(), old_model.clone()], at - MIN).unwrap();
        a.observe_facts(shared.clone(), vec![maker.clone()], Some(facts(at)), at).unwrap();
        b.observe_facts(shared.clone(), vec![turn.clone(), old_model], Some(Facts {
            checked: Some(at - MIN), plan: Some("Pro".into()), ..Default::default()
        }), at - MIN).unwrap();
        // A successful response that omits the plan must not make the old
        // label newer than the other computer's independently named plan.
        b.observe_facts(shared.clone(), vec![Window { read: at + MIN, ..turn }], Some(Facts {
            checked: Some(at + MIN), partial: true, ..Default::default()
        }), at + MIN).unwrap();
        assert_eq!(b.answer(at + MIN)["data"]["rows"][0]["windows"].as_array().unwrap().len(), 2);
        b.observe_facts(shared.clone(), vec![], Some(Facts {
            checked: Some(at + MIN),
            problem: Some(crate::usage::plan_facts::Problem::changed("Claude")),
            ..Default::default()
        }), at + MIN).unwrap();
        b.observe_facts(second, vec![Window { used: 0.07, ..maker.clone() }],
            Some(facts(at)), at).unwrap();
        let now = at + MIN;
        a.peer_roster(&BTreeMap::from([("fixture-1".into(), "Laptop".into())]), None, now);
        b.peer_roster(&BTreeMap::from([("fixture-0".into(), "Mini".into())]), None, now);
        for (receiver, sender, key) in [(a,b,"fixture-1"), (b,a,"fixture-0")] {
            let reading = Reading::from(&sender.peer_snapshot(None, now).wire(), now, None).unwrap();
            receiver.take_peer(key, key, reading, now);
            let answer = receiver.answer(now);
            let rows = answer["data"]["rows"].as_array().unwrap();
            assert_eq!(rows.len(), 2, "{answer}");
            let row = rows.iter().find(|r| r["id"] == shared.row(key)).unwrap();
            assert_eq!(row["boxes"].as_array().unwrap().len(), 2);
            assert_eq!(row["windows"].as_array().unwrap().len(), 1, "{row}");
            assert_eq!(row["windows"][0]["used"], 0.21, "{row}");
            assert_eq!(row["windows"][0]["resetsAt"], maker.resets_at.unwrap());
            assert_eq!(row["usage"]["meters"][0]["value"], "21%");
            assert_eq!(row["plan"], "Max 5x");
            let other = rows.iter().find(|r| r["id"] != shared.row(key)).unwrap();
            assert_eq!(other["windows"][0]["used"], 0.07);
        }
        // The next authenticated turn should not overwrite the fresh maker reading locally either.
        a.observe(shared.clone(), vec![weekly(now + 1, 0.98)], now + 1).unwrap();
        assert_eq!(a.answer(now + 1)["data"]["rows"][0]["windows"][0]["used"], 0.21);
        let later = now + 12 * MIN;
        a.observe_facts(shared, vec![], Some(Facts {
            checked: Some(later),
            problem: Some(crate::usage::plan_facts::Problem::changed("Claude")),
            ..Default::default()
        }), later).unwrap();
        let stale = a.answer(later);
        assert_eq!(stale["data"]["rows"][0]["windows"].as_array().unwrap().len(), 1);
        assert!(stale["data"]["rows"][0]["plan"].is_null());
    }

    /// OpenCode Go on this computer ("studio") and what other computers say of theirs. `month` is
    /// when the subscription's month starts over.
    struct Go {
        _home: tempfile::TempDir,
        /// Its settings are saved only while it runs.
        _setup: kuvo_setup::SetupRuntime,
        service: Service,
        at: u64,
        month: u64,
    }
    impl Go {
        async fn new() -> Self {
            let home = tempfile::tempdir().unwrap();
            let setup = kuvo_setup::SetupRuntime::prepare(home.path(), "Fixture".into(), false, None)
                .await.unwrap().start(None).unwrap();
            let settings = settings::Service::new(home.path().to_owned(), setup.handle());
            let service = Service::new(home.path().to_owned(), settings, Default::default(), "Studio".into(), "studio".into());
            let at = now();
            service.peer_roster(&BTreeMap::from([("mini".into(), "mini".into()), ("pc".into(), "windows-pc".into())]), None, at);
            Self { _home: home, _setup: setup, service, at, month: at + 12 * 24 * 60 * MIN }
        }
        fn windows(&self, at: u64, month: u64, used: [f64; 3]) -> Vec<Window> {
            [("rolling", 300, None), ("weekly", 10080, Some(self.at + 6 * 24 * 60 * MIN)), ("monthly", 43200, Some(month))]
                .into_iter().zip(used).map(|((id, minutes, resets_at), used)| Window {
                    source: Source::Usage, id: id.into(), minutes: Some(minutes), resets_at, ..weekly(at, used)
                }).collect()
        }
        /// This computer reads its own, with a key.
        fn key_here(&self, used: [f64; 3]) {
            let go = Account { provider: "opencode-go".into(), service: Provider::Opencode, account: None, ..account() };
            let facts = crate::usage::plan_facts::Facts { go_api_key: true, checked: Some(self.at), ..Default::default() };
            self.service.observe_facts(go, self.windows(self.at, self.month, used), Some(facts), self.at).unwrap();
        }
        /// Another computer says its own: a key, or a sign-in through OpenCode's website.
        fn there(&self, computer: &str, identity: &str, key: bool, at: u64, month: u64, used: [f64; 3]) {
            let account = AccountMail {
                provider: if key { "opencode-go" } else { "opencode" }.into(), service: Provider::Opencode, account: None, agent: None,
                identity: Some(identity.into()), label: None,
                facts: crate::usage::plan_facts::Facts { go_api_key: key, checked: Some(at), ..Default::default() },
                windows: self.windows(at, month, used), notices: vec![], notice_state: BTreeMap::new(), agents_reset: false,
            };
            let mail = Reading { at, accounts: vec![account], ask: false, refresh: vec![], passive_refresh: false, notice_setup: None, resets_used: Default::default(), count_within: Default::default() };
            self.service.take_peer(computer, computer, Reading::from(&mail.wire(), at, None).unwrap(), at);
        }
        /// Each row's computers, as the cards list them, and how many the menu bar and the Windows
        /// tray list.
        fn rows(&self, at: u64) -> (Vec<Vec<String>>, usize) {
            let answer = self.service.answer(at);
            let mut rows = answer["data"]["rows"].as_array().unwrap().iter().map(|row| {
                let mut on = row["boxes"].as_array().unwrap().iter().map(|b| b["key"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
                on.sort();
                on
            }).collect::<Vec<_>>();
            rows.sort();
            (rows, self.service.menu.rings().len())
        }
    }
    const SITE: &str = "aaaaaaaaaaaaaaaa";
    const OTHER_SITE: &str = "bbbbbbbbbbbbbbbb";
    const KEY: &str = "cccccccccccccccc";

    /// The cards and the Windows tray both listed one OpenCode Go subscription twice: windows-pc
    /// signed in through OpenCode's website, the others with a key.
    #[tokio::test]
    async fn one_go_subscription_is_one_row_whether_by_key_or_website_and_stays_one() {
        let go = Go::new().await;
        let all = || vec![vec!["mini".to_owned(), "pc".into(), "studio".into()]];
        go.key_here([0., 0.01, 0.53]);
        go.there("mini", KEY, true, go.at, go.month, [0., 0.01, 0.53]);
        go.there("pc", SITE, false, go.at, go.month, [0., 0.01, 0.53]);
        assert_eq!(go.rows(go.at), (all(), 1));
        // A computer that reads a little later has used more: still the one subscription.
        let later = go.at + 5 * MIN;
        go.there("pc", SITE, false, later, go.month, [0.04, 0.02, 0.54]);
        assert_eq!(go.rows(later), (all(), 1));
        assert_eq!(go.service.answer(later)["data"]["rail"][0]["rows"].as_array().unwrap().len(), 1);
        // Its month starts over, and one computer has read since.
        let next = go.month + 2 * MIN;
        go.there("pc", SITE, false, next, go.month + 31 * 24 * 60 * MIN, [0., 0., 0.]);
        assert_eq!(go.rows(next), (all(), 1));
    }

    #[tokio::test]
    async fn go_subscriptions_that_differ_or_cant_be_told_stay_apart() {
        let alone = |on: &[&str]| on.iter().map(|on| vec![(*on).to_owned()]).collect::<Vec<_>>();
        let used = [0., 0.01, 0.53];
        // Another month: another subscription, even with the same use.
        let go = Go::new().await;
        go.key_here(used);
        go.there("pc", SITE, false, go.at, go.month + MIN, used);
        assert_eq!(go.rows(go.at), (alone(&["pc", "studio"]), 2));
        // Two website sign-ins are two workspaces, whatever they read, and a key like both is
        // neither's for certain.
        let go = Go::new().await;
        go.there("mini", OTHER_SITE, false, go.at, go.month, used);
        go.there("pc", SITE, false, go.at, go.month, used);
        assert_eq!(go.rows(go.at), (alone(&["mini", "pc"]), 2));
        go.key_here(used);
        assert_eq!(go.rows(go.at), (alone(&["mini", "pc", "studio"]), 3));
    }

    /// A joined subscription whose limits all started over keeps its circle, empty, and counts as
    /// one account beside another.
    #[tokio::test]
    async fn a_joined_go_row_that_started_over_keeps_one_place() {
        let go = Go::new().await;
        let used = [0.2, 0.3, 0.6];
        go.key_here(used);
        go.there("pc", SITE, false, go.at, go.month, used);
        let over = go.month + 60 * MIN;
        let titles = |data: &serde_json::Value| data["rows"].as_array().unwrap().iter()
            .map(|row| row["card"]["title"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
        let data = go.service.answer(over)["data"].clone();
        let rail = data["rail"].as_array().unwrap();
        assert_eq!((rail.len(), rail[0]["rows"].as_array().unwrap().len()), (1, 1), "{rail:?}");
        assert_eq!(rail[0]["meter"], json!({"tone":"unknown"}), "empty, not full");
        assert_eq!(titles(&data).iter().filter(|title| title.contains(" · ")).count(), 0, "one account needs no name of its own");
        // Another subscription, still running: two accounts, each named.
        go.there("mini", OTHER_SITE, false, over, go.month + 5 * 24 * 60 * MIN, used);
        let data = go.service.answer(over)["data"].clone();
        let rail = data["rail"].as_array().unwrap();
        assert_eq!((rail.len(), rail[0]["rows"].as_array().unwrap().len()), (1, 2), "{rail:?}");
        let titles = titles(&data);
        assert!(titles.len() == 2 && titles.iter().all(|title| title.contains(" · ")), "{titles:?}");
    }

    /// The pause set on the joined row holds on each of its computers, whichever sign-in it has.
    #[tokio::test]
    async fn a_pause_on_a_joined_go_row_holds_for_every_sign_in_in_it() {
        let go = Go::new().await;
        go.key_here([0.85, 0.01, 0.53]);
        go.there("pc", SITE, false, go.at, go.month, [0.85, 0.01, 0.53]);
        let row = go.service.answer(go.at)["data"]["rows"][0].clone();
        assert_ne!(row["id"], go.service.plan_identity("opencode-go").unwrap(), "the row goes by the website's sign-in here");
        let set = async |percent: u8| {
            let accounts = json!({(row["id"].as_str().unwrap()):{"session":percent}});
            go.service.settings.route(Some(json!({"pauseCaps":{"accounts":accounts}})), false).await.ok().unwrap();
        };
        set(80).await;
        assert_eq!(go.service.plan_cap_at("opencode-go", "glm", &[], go.at).map(|cap| cap.percent), Some(80));
        set(90).await;
        assert!(go.service.plan_cap_at("opencode-go", "glm", &[], go.at).is_none());
    }

    #[tokio::test]
    async fn go_keys_with_matching_windows_share_one_pinnable_account() {
        let home = tempfile::tempdir().unwrap();
        let setup = kuvo_setup::SetupRuntime::prepare(home.path(), "Fixture".into(), false, None)
            .await.unwrap().start(None).unwrap();
        let settings = settings::Service::new(home.path().to_owned(), setup.handle());
        let service = Service::new(home.path().to_owned(), settings,
            Default::default(), "Studio".into(), "studio".into());
        let at = now();
        let go = Account { provider: "opencode-go".into(), service: Provider::Opencode, account: None, ..account() };
        let windows = vec![
            Window { source: Source::Usage, id: "weekly".into(), resets_at: Some(at + WEEK), ..weekly(at, 0.05) },
            Window { source: Source::Usage, id: "rolling".into(), minutes: Some(300), resets_at: None, ..weekly(at, 0.) },
            Window { source: Source::Usage, id: "monthly".into(), minutes: Some(43200), resets_at: Some(at + WEEK * 3), ..weekly(at, 0.03) },
        ];
        let facts = crate::usage::plan_facts::Facts { go_api_key: true, checked: Some(at), ..Default::default() };
        service.observe_facts(go.clone(), windows.clone(), Some(facts), at).unwrap();
        service.peer_roster(&BTreeMap::from([("peer".into(), "mini".into())]), None, at);
        let mut peer = AccountMail {
            provider: go.provider.clone(), service: Provider::Opencode, account: None, agent: None,
            identity: Some("0123456789abcdef".into()), label: None, facts: Default::default(),
            windows, notices: vec![], notice_state: BTreeMap::new(), agents_reset: false,
        };
        let send = |account, at| {
            let mail = Reading {
                at, accounts: vec![account], ask: false, refresh: vec![], passive_refresh: false, notice_setup: None,
                resets_used: Default::default(), count_within: Default::default(),
            };
            service.take_peer("peer", "mini", Reading::from(&mail.wire(), at, None).unwrap(), at);
        };
        send(peer.clone(), at);
        peer.facts.go_api_key = true;
        peer.facts.checked = Some(at + 1);
        send(peer.clone(), at + 1);
        let at = at + 1;
        let answer = service.answer(at);
        let rows = answer["data"]["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["boxes"].as_array().unwrap().len(), 2);
        assert_eq!(rows[0]["card"]["ringPin"]["allowed"], true);
        use kuvo_server::{Caller, DispatchRequest, LineTiming, LocalOrigin, Transport};
        let mut routes = Registry::new();
        register(&mut routes, service.clone(), || async {});
        let dispatcher = routes.build(LineTiming::default());
        let reply = dispatcher.dispatch(DispatchRequest {
            method: http::Method::PUT, path: "kuvo/agents/api/kuvo/limits/ring-pin".into(),
            headers: http::HeaderMap::new(),
            body: json!({"agent":"opencode", "row":rows[0]["id"], "based":null}).to_string().into(),
            caller: Caller::Local(Transport::Http { origin: LocalOrigin::App, internal: false }),
        }, tokio_util::sync::CancellationToken::new()).await;
        assert_eq!(reply.status, StatusCode::OK);
        assert_eq!(service.answer(at)["data"]["rail"][0]["pinned"], rows[0]["id"]);
    }

    /// Two Claude accounts: this computer's own, and one signed in only on mini-local.
    /// Both are rows of the agent's one circle, with account names distinct from the computer that
    /// holds each one.
    #[tokio::test]
    pub(super) async fn an_account_signed_in_only_on_another_computer_gets_its_own_row() {
        use crate::usage::plan_facts::Facts;
        let home = tempfile::tempdir().unwrap();
        let setup = kuvo_setup::SetupRuntime::prepare(home.path(), "Fixture".into(), false, None)
            .await
            .unwrap()
            .start(None)
            .unwrap();
        let service = Service::new(
            home.path().to_owned(),
            settings::Service::new(home.path().to_owned(), setup.handle()),
            Default::default(),
            "MacBook".into(),
            "fixture-local".into(),
        );
        let at = now();
        let max = account();
        service
            .observe(max.clone(), vec![weekly(at, 0.08)], at)
            .unwrap();
        service.peer_roster(
            &BTreeMap::from([("peer".into(), "mini-local".into())]),
            None,
            at,
        );
        let mail = |provider: &str, identity: &str, used: f64| AccountMail {
            provider: provider.into(),
            service: Provider::Claude,
            account: Some("default".into()),
            agent: Some(Provider::Claude),
            identity: Some(identity.into()),
            label: None,
            facts: Facts {
                checked: Some(at),
                ..Default::default()
            },
            windows: vec![weekly(at, used)],
            notices: vec![],
            notice_state: BTreeMap::new(),
            agents_reset: false,
        };
        let shared = Reading {
            at,
            accounts: vec![
                mail("claude-code", max.identity.as_deref().unwrap(), 0.08),
                mail("claude-code@dc31da4f", "0123456789abcdef", 0.21),
            ],
            ask: false,
            refresh: vec![],
            passive_refresh: false,
            notice_setup: None,
            resets_used: Default::default(),
            count_within: Default::default(),
        };
        let shared = Reading::from(&shared.wire(), at, None).unwrap();
        service.take_peer("peer", "mini-local", shared, at);
        let answer = service.answer(at);
        let rail = answer["data"]["rail"].as_array().unwrap();
        assert_eq!(rail.len(), 1, "{answer}");
        assert_eq!(rail[0]["key"], "claude");
        assert_eq!(
            rail[0]["strip"].as_array().map(Vec::len),
            Some(2),
            "{answer}"
        );
        let rows = answer["data"]["rows"].as_array().unwrap();
        let names = rows
            .iter()
            .map(|row| row["card"]["name"].as_str().unwrap())
            .collect::<BTreeSet<_>>();
        assert_eq!(names.len(), 2);
        let remote = rows
            .iter()
            .find(|row| row["provider"] == "claude-code@dc31da4f")
            .unwrap();
        assert!(remote["title"].as_str().unwrap().contains("mini-local"));
        assert!(rail[0]["rows"].as_array().unwrap().contains(&remote["id"]));
        // (Its row's tooltip names where it's signed in.)
        assert!(
            remote["card"]["tip"][0]["text"]
                .as_str()
                .unwrap()
                .contains("mini-local"),
            "{remote}"
        );
    }
    /// One Codex account, read on three computers: one of them through an earlier sign-in still
    /// on the week before a reset was used (99% used), the others on the current week (41%). The
    /// circle shows the current week whichever reading came first, and stays there.
    #[test]
    pub(super) fn an_account_read_on_an_older_window_by_one_sign_in_shows_its_current_window() {
        let window = |at: u64, used: f64, reset: u64| Window {
            id: "primary".into(),
            resets_at: Some(reset),
            source: Source::Usage,
            ..weekly(at, used)
        };
        let older = START + WEEK;
        let current = older + 3 * 24 * 60 * MIN;
        let at = START + 6 * 24 * 60 * MIN;
        let others = [
            Trail::new(window(at + MIN / 3, 0.41, current)).unwrap(),
            Trail::new(window(at + MIN / 2, 0.41, current)).unwrap(),
            Trail::new(window(at + 200 * MIN, 0.41, current)).unwrap(),
        ];
        let key = others[0].current.limit_key();
        for first_read in [true, false] {
            let read = if first_read { at } else { at + 300 * MIN };
            let mut candidates = others.to_vec();
            candidates.push(Trail::new(window(read, 0.99, older)).unwrap());
            let mut agreed = BTreeMap::new();
            // Every answer goes over every holder's reading again.
            for _ in 0..3 {
                reconcile_account_trails(
                    &Provider::Codex,
                    &mut agreed,
                    &mut BTreeMap::from([(key.clone(), candidates.clone())]),
                    at + 300 * MIN,
                );
                assert_eq!(
                    agreed[&key].current.used, 0.41,
                    "earlier read first: {first_read}"
                );
                assert_eq!(agreed[&key].current.resets_at, Some(current));
            }
        }
    }
    #[test]
    fn codex_empty_week_recovery_requires_fresh_and_independent_maker_evidence() {
        use crate::usage::plan_facts::Facts;
        let now = START + 5 * 24 * 60 * MIN;
        let earlier = now + 2 * 24 * 60 * MIN;
        let zero_at = now - 90 * MIN;
        let later = zero_at + WEEK;
        let make = |computer: &str, at, used, reset| {
            let mut account = account();
            account.service = Provider::Codex;
            account.provider = "codex-cli".into();
            let w = Window {
                resets_at: Some(reset),
                source: Source::Usage,
                ..weekly(at, used)
            };
            view::Member {
                entry: Entry {
                    account,
                    facts: Facts {
                        checked: Some(at),
                        ..Default::default()
                    },
                    trails: BTreeMap::from([(w.id.clone(), Trail::new(w).unwrap())]),
                    partial_missing: BTreeSet::new(),
                    window_order: vec!["seven_day".into()],
                    notices: vec![],
                    refusals: 0,
                    borrowed_until: None,
                },
                computer: computer.into(),
                name: computer.into(),
                here: computer == "Mini",
                away: now.saturating_sub(at) > 25 * MIN,
                away_at: None,
            }
        };
        let mini = make("Mini", now - MIN, 0.78, earlier);
        let server = make("Server", zero_at - 60 * MIN, 0.41, earlier);
        let laptop = make("Laptop", zero_at, 0., later);
        let recover = |zero: &view::Member, candidates: &[view::Member]| {
            let t = zero.entry.trails["seven_day"].clone();
            let key = t.current.limit_key();
            let mut agreed = BTreeMap::from([(key.clone(), t)]);
            recover_empty_codex_week(&mut agreed, candidates, now);
            agreed[&key].current.clone()
        };
        let corrected = recover(&laptop, &[laptop.clone(), server.clone(), mini.clone()]);
        assert_eq!(corrected.used, 0.78);
        assert_eq!(corrected.resets_at, Some(earlier));

        // Two credentials held by the same computer are not two witnesses.
        let same_holder = make("Mini", zero_at - 60 * MIN, 0.41, earlier);
        let kept = recover(&laptop, &[laptop.clone(), same_holder, mini.clone()]);
        assert_eq!(kept.used, 0.);
        assert_eq!(kept.resets_at, Some(later));

        // A recent zero or a zero agreed by independent computers may be
        // a genuine refill; it is not corrected by stale old-window reads.
        let recent = make("Laptop", now - 2 * MIN, 0., later);
        assert_eq!(
            recover(&recent, &[recent.clone(), server.clone(), mini.clone()]).used,
            0.
        );
        let second_zero = make("Other", zero_at - MIN, 0., later);
        assert_eq!(
            recover(&laptop, &[laptop.clone(), second_zero, server, mini]).used,
            0.
        );

        // Once the earlier window ended, it cannot be restored by more usage.
        let elapsed = now - MIN;
        let old_mini = make("Mini", now - MIN / 2, 0.99, elapsed);
        let old_server = make("Server", zero_at - MIN, 0.81, elapsed);
        assert_eq!(
            recover(&laptop, &[laptop.clone(), old_mini, old_server]).used,
            0.
        );
    }
    /// Other computers ask this one to refresh the sign-in it holds faster than it reads the asks
    /// (more than its queue keeps). It still reads, and keeps answering later asks: before, the
    /// listener stopped for good and the circle it holds was never refreshed again (#5154).
    #[tokio::test]
    pub(super) async fn refresh_asks_that_overflow_still_read_and_later_asks_are_still_heard() {
        use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
        let home = tempfile::tempdir().unwrap();
        let setup = kuvo_setup::SetupRuntime::prepare(home.path(), "Fixture".into(), false, None)
            .await
            .unwrap()
            .start(None)
            .unwrap();
        let service = Service::new(
            home.path().to_owned(),
            settings::Service::new(home.path().to_owned(), setup.handle()),
            Default::default(),
            "Mini".into(),
            "fixture-local".into(),
        );
        let at = now();
        service
            .observe(account(), vec![weekly(at, 0.41)], at)
            .unwrap();
        let row = account().row(&service.key);
        let reads = Arc::new(AtomicUsize::new(0));
        let counted = reads.clone();
        let listener = routes::follow_local_refreshes(
            service.clone(),
            Arc::new(move |_: Option<String>, _: bool| {
                counted.fetch_add(1, SeqCst);
                async { false }
            }),
        );
        let settle = || async {
            for _ in 0..20 {
                tokio::task::yield_now().await;
            }
        };
        // The asks for this computer's sign-in overflow; the ones kept name one held elsewhere,
        // so only the read for what was lost can read here.
        for _ in 0..32 {
            service.local_refresh.send(vec![row.clone()]).unwrap();
        }
        for _ in 0..8 {
            service
                .local_refresh
                .send(vec!["claude#elsewhere".into()])
                .unwrap();
        }
        settle().await;
        assert!(
            !listener.is_finished(),
            "the listener survives falling behind"
        );
        let after_overflow = reads.load(SeqCst);
        assert!(after_overflow >= 1, "the lost asks still read");
        service.local_refresh.send(vec![row.clone()]).unwrap();
        settle().await;
        assert!(
            reads.load(SeqCst) > after_overflow,
            "a later ask is still heard"
        );
        listener.abort();
    }
    #[tokio::test]
    async fn a_previous_codex_sign_in_cannot_supply_new_log_rings_after_switch() {
        let home = tempfile::tempdir().unwrap();
        let setup = kuvo_setup::SetupRuntime::prepare(home.path(), "Fixture".into(), false, None)
            .await
            .unwrap()
            .start(None)
            .unwrap();
        let service = || {
            Service::new(
                home.path().to_owned(),
                settings::Service::new(home.path().to_owned(), setup.handle()),
                Default::default(),
                "Mini".into(),
                "fixture-local".into(),
            )
        };
        let limits = service();
        let mut first = account();
        first.provider = "codex-cli".into();
        first.service = Provider::Codex;
        let at = START;
        limits.confirm_accounts(&[first.clone()], at);
        limits.observe_logged(&first.provider, vec![weekly(at, 0.71)], at);
        let used = |limits: &Service, at| {
            limits.answer(at)["data"]["rows"][0]["rings"]["long"]["used"].as_f64()
        };
        assert_eq!(used(&limits, at), Some(0.71));
        // Normal token renewal does not remove log admission.
        first.sign_in = "renewed".into();
        limits.confirm_accounts(&[first.clone()], at + 1);
        limits.observe_logged(&first.provider, vec![weekly(at + 1, 0.72)], at + 1);
        assert_eq!(used(&limits, at + 1), Some(0.72));
        let mut second = first;
        second.identity = Some("0123456789abcdef".into());
        second.sign_in = "second".into();
        // A verified turn may arrive before the account watcher has admitted B.
        limits
            .observe(second.clone(), vec![weekly(at + 2, 0.03)], at + 2)
            .unwrap();
        limits.observe_logged(&second.provider, vec![weekly(at + 3, 0.99)], at + 3);
        assert_eq!(used(&limits, at + 3), Some(0.03));
        // A sign-out before restart must not forget that the folder once held A.
        limits.confirm_accounts(&[], at + 4);
        drop(limits);
        let limits = service();
        limits.confirm_accounts(&[second.clone()], at + 5);
        assert!(limits.needs_native_refresh(&second.provider, at + 5));
        limits.observe_logged(&second.provider, vec![weekly(at + 6, 0.99)], at + 6);
        assert_eq!(used(&limits, at + 6), None);
        limits
            .observe(second.clone(), vec![weekly(at + 7, 0.03)], at + 7)
            .unwrap();
        limits.observe_logged(&second.provider, vec![weekly(at + 8, 0.97)], at + 8);
        assert_eq!(used(&limits, at + 8), Some(0.03));
    }

    #[tokio::test]
    async fn a_peer_refresh_waits_for_the_read_already_under_way() {
        let home = tempfile::tempdir().unwrap();
        let setup = kuvo_setup::SetupRuntime::prepare(home.path(), "Fixture".into(), false, None)
            .await
            .unwrap()
            .start(None)
            .unwrap();
        let service = Service::new(
            home.path().to_owned(),
            settings::Service::new(home.path().to_owned(), setup.handle()),
            Default::default(),
            "Mini".into(),
            "fixture-local".into(),
        );
        let at = now();
        service
            .observe(account(), vec![weekly(at, 0.41)], at)
            .unwrap();
        let row = account().row(&service.key);
        let (read, mut heard) = tokio::sync::mpsc::unbounded_channel();
        let reader = routes::follow_local_refreshes(
            service.clone(),
            Arc::new(move |provider: Option<String>, explicit| {
                let read = read.clone();
                async move {
                    read.send((provider, explicit)).unwrap();
                    false
                }
            }),
        );
        let busy = service.refreshing.lock().await;
        service.local_refresh.send(vec![row]).unwrap();
        // Wait until the listener has received the ask, while the prior round
        // remains locked. It must not discard the ask or start a concurrent read.
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while !service.local_refresh.is_empty() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert!(heard.try_recv().is_err());
        drop(busy);
        assert_eq!(
            tokio::time::timeout(std::time::Duration::from_secs(2), heard.recv())
                .await
                .unwrap(),
            Some((Some(account().provider), true)),
        );
        reader.abort();
    }
    #[tokio::test]
    pub(super) async fn idle_checks_keep_only_a_current_plan() {
        use crate::usage::plan_facts::{Facts, Problem, ProblemKind, ProblemReason};
        let home = tempfile::tempdir().unwrap();
        let setup = kuvo_setup::SetupRuntime::prepare(home.path(), "Fixture".into(), false, None)
            .await
            .unwrap()
            .start(None)
            .unwrap();
        let service = Service::new(
            home.path().to_owned(),
            settings::Service::new(home.path().to_owned(), setup.handle()),
            Default::default(),
            "Fixture".into(),
            "fixture-local".into(),
        );
        let mut said = account();
        said.provider = "cursor".into();
        said.service = Provider::Cursor;
        let at = now();
        let read = |time, plan: Option<&str>, problem: Option<Problem>| {
            service.confirm_standalone_accounts(std::slice::from_ref(&said), &Default::default(), time);
            let mut window = weekly(time, 0.3);
            window.source = Source::Usage;
            let windows = if problem.is_none() { vec![window] } else { vec![] };
            let facts = Facts { checked: Some(time), plan: plan.map(str::to_owned), problem, ..Default::default() };
            service.observe_confirmed_facts(said.clone(), windows, facts, time, time).unwrap();
            service.answer(time)["data"]["rows"][0]["currentPlan"].clone()
        };
        let idle = || Some(Problem::failed(ProblemReason::NoSource, "idle"));
        assert_eq!(read(at, Some("pro"), None), "pro");
        assert_eq!(read(at + 6 * MIN, None, idle()), "pro");
        assert_eq!(read(at + 30 * MIN, None, idle()), "pro");
        assert!(service.answer(at + 30 * MIN + 1)["data"]["rows"][0]["currentPlan"].is_null());
        assert_eq!(read(at + 31 * MIN, Some("pro"), None), "pro");
        assert!(read(at + 32 * MIN, None, Some(Problem::new(ProblemKind::Expired, "expired"))).is_null());
        assert!(read(at + 33 * MIN, None, idle()).is_null());
    }

    /// #5781: who an account is, once its maker said it (Antigravity's agy while it runs), stays
    /// known for the same sign-in when a later read can't say it, so its row stays one with its
    /// other computers'; a new sign-in starts unknown. (Any agent: here Cursor's row, as
    /// Antigravity's are off in this crate's tests.)
    #[tokio::test]
    pub(super) async fn who_an_account_is_stays_known_for_its_sign_in_between_reads() {
        use crate::usage::plan_facts::{Facts, Problem, ProblemReason};
        let home = tempfile::tempdir().unwrap();
        let setup = kuvo_setup::SetupRuntime::prepare(home.path(), "Fixture".into(), false, None)
            .await
            .unwrap()
            .start(None)
            .unwrap();
        let service = Service::new(
            home.path().to_owned(),
            settings::Service::new(home.path().to_owned(), setup.handle()),
            Default::default(),
            "Fixture".into(),
            "fixture-local".into(),
        );
        let mut said = account();
        said.provider = "cursor".into();
        said.service = Provider::Cursor;
        let unknown = Account { identity: None, ..said.clone() };
        let at = now();
        let read = |account: &Account, at: u64, windows: Vec<Window>, problem: Option<Problem>| {
            service.confirm_standalone_accounts(std::slice::from_ref(account), &Default::default(), at);
            service
                .observe_confirmed_facts(account.clone(), windows, Facts { checked: Some(at), problem, ..Default::default() }, at, at)
                .unwrap();
            service.answer(at)["data"]["rows"][0]["identity"].clone()
        };
        let mut window = weekly(at, 0.3);
        window.source = Source::Usage;
        assert_eq!(read(&said, at, vec![window], None), "abcdefabcdefabcd");
        let idle = Problem::failed(ProblemReason::NoSource, "Nothing to ask just now.");
        assert_eq!(read(&unknown, at + MIN, vec![], Some(idle.clone())), "abcdefabcdefabcd", "kept between runs");
        let other = Account { sign_in: "another-sign-in".into(), ..unknown };
        assert!(read(&other, at + 2 * MIN, vec![], Some(idle)).is_null(), "a new sign-in starts unknown");
    }
    #[tokio::test]
    pub(super) async fn cursor_no_header_hold_doubles_and_an_answer_clears_it() {
        use crate::usage::plan_facts::{Facts, Problem, ProblemKind};
        let home = tempfile::tempdir().unwrap();
        let setup = kuvo_setup::SetupRuntime::prepare(home.path(), "Fixture".into(), false, None)
            .await
            .unwrap()
            .start(None)
            .unwrap();
        let service = Service::new(
            home.path().to_owned(),
            settings::Service::new(home.path().to_owned(), setup.handle()),
            Default::default(),
            "Fixture".into(),
            "fixture-local".into(),
        );
        let mut given = account();
        given.provider = "cursor".into();
        given.service = Provider::Cursor;
        let at = now();
        let hold = |at: u64, until: Option<u64>| {
            let facts = Facts {
                checked: Some(at),
                problem: Some(Problem {
                    kind: ProblemKind::RateLimited,
                    reason: None,
                    message: "Held".into(),
                    until,
                    unknown: false,
                }),
                ..Default::default()
            };
            service.confirm_standalone_accounts(
                std::slice::from_ref(&given),
                &Default::default(),
                at,
            );
            service
                .observe_confirmed_facts(given.clone(), vec![], facts, at, at)
                .unwrap();
            service.answer(at)["data"]["rows"][0]["problem"]["until"]
                .as_u64()
                .unwrap()
        };
        let first = hold(at, None);
        assert_eq!(first, at + 5 * MIN);
        let second = hold(first + 1, None);
        assert_eq!(second, first + 1 + 10 * MIN);
        let told = second + 61_000;
        assert_eq!(hold(second + 1, Some(told)), told);
        service
            .observe_confirmed_facts(
                given.clone(),
                vec![],
                Facts {
                    checked: Some(told + 1),
                    ..Default::default()
                },
                told + 1,
                told + 1,
            )
            .unwrap();
        assert_eq!(hold(told + 2, None), told + 2 + 5 * MIN);
    }
    /// Antigravity's limits kept from when they were read, and shared by another computer, are
    /// not shown while the switch is off: no row, ring, card, notice, tool line or share.
    #[tokio::test]
    pub(super) async fn kept_and_shared_antigravity_limits_are_not_shown_while_the_switch_is_off() {
        use crate::usage::plan_facts::Facts;
        let home = tempfile::tempdir().unwrap();
        let setup = kuvo_setup::SetupRuntime::prepare(home.path(), "Fixture".into(), false, None)
            .await
            .unwrap()
            .start(None)
            .unwrap();
        let service = || {
            Service::new(
                home.path().to_owned(),
                settings::Service::new(home.path().to_owned(), setup.handle()),
                Default::default(),
                "Fixture".into(),
                "fixture-local".into(),
            )
        };
        let at = now();
        let claude = account();
        let mut antigravity = account();
        antigravity.provider = "antigravity".into();
        antigravity.service = Provider::Antigravity;
        antigravity.identity = Some("0123456789abcdef".into());
        let mail = |given: &Account, agent| AccountMail {
            provider: given.provider.clone(),
            service: given.service.clone(),
            account: given.account.clone(),
            agent: Some(agent),
            identity: Some("fedcba9876543210".into()),
            label: None,
            facts: Facts {
                checked: Some(at),
                ..Default::default()
            },
            windows: vec![weekly(at, 0.95)],
            notices: vec![],
            notice_state: BTreeMap::new(),
            agents_reset: false,
        };
        // Read while it was on: kept here, and another computer shares its own.
        let before = service().with_antigravity_limits();
        before.confirm_standalone_accounts(
            std::slice::from_ref(&antigravity),
            &Default::default(),
            at,
        );
        let read = Facts {
            checked: Some(at),
            ..Default::default()
        };
        before
            .observe_confirmed_facts(antigravity.clone(), vec![weekly(at, 0.95)], read, at, at)
            .unwrap();
        before
            .observe(claude.clone(), vec![weekly(at, 0.3)], at)
            .unwrap();
        before.peer_roster(&BTreeMap::from([("peer".into(), "Peer".into())]), None, at);
        let shared = Reading {
            at,
            accounts: vec![
                mail(&antigravity, Provider::Antigravity),
                mail(&claude, Provider::Claude),
            ],
            ask: false,
            refresh: vec![],
            passive_refresh: false,
            notice_setup: None,
            resets_used: Default::default(),
            count_within: Default::default(),
        };
        let shared = Reading::from(&shared.wire(), at, None).unwrap();
        before.take_peer("peer", "Peer", shared, at);
        let named = |answer: &Value, key: &str| {
            answer["data"][key]
                .as_array()
                .unwrap()
                .iter()
                .filter(|r| r.to_string().contains("antigravity"))
                .count()
        };
        let on = before.answer(at);
        assert!(named(&on, "rows") > 0 && named(&on, "rail") > 0, "{on}");
        assert!(before.describe(Some("UTC")).contains("Antigravity"));

        let off = service();
        off.peer_roster(&BTreeMap::from([("peer".into(), "Peer".into())]), None, at);
        let answer = off.answer(at);
        for key in [
            "accounts",
            "rows",
            "rail",
            "services",
            "notices",
            "ownNotices",
        ] {
            assert_eq!(named(&answer, key), 0, "{key}: {answer}");
        }
        let others = |answer: &Value, key: &str| {
            answer["data"][key]
                .as_array()
                .unwrap()
                .iter()
                .filter(|r| !r.to_string().contains("antigravity"))
                .cloned()
                .collect::<Vec<_>>()
        };
        // The other circles, cards and counts stay as they were.
        for key in ["accounts", "rows", "rail"] {
            assert_eq!(others(&answer, key), others(&on, key), "{key}");
        }
        // Claude here and the other computer's Claude: only the Antigravity rows left.
        assert_eq!(others(&answer, "rows").len(), 2);
        let words = off.describe(Some("UTC"));
        assert!(
            !words.contains("Antigravity") && words.contains("Claude"),
            "{words}"
        );
        assert!(
            off.computer_services()
                .values()
                .flatten()
                .all(|(id, _)| id != "antigravity")
        );
        let lent = off.peer_snapshot(None, at);
        assert!(
            lent.accounts
                .iter()
                .all(|a| a.service != Provider::Antigravity)
        );
        assert_eq!(lent.accounts.len(), 1);
        assert!(
            off.peer_refresh_targets_for(at, false, |_| true)
                .values()
                .flatten()
                .all(|id| !id.contains("antigravity"))
        );
    }
}

/// No client or quota window is needed for an ended provider to be checked again.
#[tokio::test]
async fn ended_engine_plans_are_rechecked_without_clients_or_windows() {
    use crate::usage::plan_facts::{Facts, Problem, ProblemKind};
    let home = tempfile::tempdir().unwrap();
    let setup = kuvo_setup::SetupRuntime::prepare(home.path(), "Fixture".into(), false, None)
        .await.unwrap().start(None).unwrap();
    let service = Service::new(
        home.path().to_owned(),
        settings::Service::new(home.path().to_owned(), setup.handle()),
        Default::default(),
        "Fixture".into(),
        "fixture-local".into(),
    );
    let at = now();
    let accounts = [
        ("opencode-go", Provider::Opencode, "Go"),
        ("xai", Provider::Grok, "SuperGrok"),
    ].map(|(provider, maker, plan)| {
        let account = Account {
            provider: provider.into(),
            service: maker,
            account: None,
            label: None,
            identity: Some(Account::identity_of(provider)),
            sign_in: "fixture".into(),
            login: None,
            notice_card: None,
        };
        service.observe_facts(account.clone(), vec![], Some(Facts {
            problem: Some(Problem::new(ProblemKind::Ended, "Subscription ended")),
            checked: Some(at - 1),
            next: Some(at),
            ..Default::default()
        }), at).unwrap();
        (account, plan)
    });
    let (sent, mut received) = tokio::sync::mpsc::unbounded_channel();
    let mut registry = Registry::new();
    register_refresh(&mut registry, service.clone(), {
        let service = service.clone();
        move |selected, _| {
            let (service, sent, accounts) = (service.clone(), sent.clone(), accounts.clone());
            async move {
                let selected = selected.expect("Only the ended provider needs polling");
                let (account, plan) = accounts.iter().find(|(a, _)| a.provider == selected).unwrap();
                let at = now().max(at);
                service.observe_facts(account.clone(), vec![], Some(Facts {
                    plan: Some((*plan).into()),
                    checked: Some(at),
                    ..Default::default()
                }), at).unwrap();
                sent.send(selected).unwrap();
                false
            }
        }
    }, || async {});
    let mut renewed = BTreeSet::new();
    for _ in 0..2 {
        renewed.insert(tokio::time::timeout(std::time::Duration::from_secs(3), received.recv())
            .await.expect("The deadline reader did not run").unwrap());
    }
    assert_eq!(renewed, BTreeSet::from(["opencode-go".into(), "xai".into()]));
    let answer = service.answer(now());
    let accounts = answer["data"]["accounts"].as_array().unwrap();
    for provider in renewed {
        let row = accounts.iter().find(|row| row["provider"] == provider).unwrap();
        assert!(row["problem"].is_null(), "Renewed account still reads as ended: {row}");
    }
}

/// Real limit service; maker answers are scripted at independent simulated
/// times. Other reads must not move either account's idle schedule.
#[tokio::test]
async fn cursor_and_grok_keep_current_through_two_idle_rounds() {
    use crate::usage::{
        plan_facts::{Facts, Problem, ProblemReason},
        readings::{IDLE_READ_MS, Source},
    };
    let home = tempfile::tempdir().unwrap();
    let setup = kuvo_setup::SetupRuntime::prepare(home.path(), "Fixture".into(), false, None)
        .await
        .unwrap()
        .start(None)
        .unwrap();
    let service = Service::new(
        home.path().to_owned(),
        settings::Service::new(home.path().to_owned(), setup.handle()),
        Default::default(),
        "Fixture".into(),
        "fixture-local".into(),
    );
    let at = 1_800_000_000_000;
    let minute = 60_000;
    let accounts = [
        Provider::Cursor,
        Provider::Grok,
        Provider::Claude,
        Provider::Codex,
        Provider::Antigravity,
        Provider::Opencode,
    ]
    .map(|maker| Account {
        provider: maker.name().into(),
        service: maker,
        account: Some("default".into()),
        label: None,
        identity: None,
        sign_in: "fixture".into(),
        login: None,
        notice_card: None,
    });
    let read = |account: &Account, started: u64, completed: u64, problem: Option<Problem>| {
        let windows = if problem.is_some() {
            vec![]
        } else {
            vec![Window {
                id: "weekly".into(),
                used: 0.5,
                minutes: Some(10080),
                resets_at: Some(at + 7 * 24 * 60 * minute),
                model: None,
                name: None,
                amount: None,
                read: completed,
                source: Source::Usage,
            }]
        };
        service
            .observe_facts(
                account.clone(),
                windows,
                Some(Facts {
                    checked: Some(completed),
                    next: Some(completed + IDLE_READ_MS),
                    problem,
                    ..Default::default()
                }),
                completed.max(started),
            )
            .unwrap();
    };
    let mut polls = vec![vec![]; accounts.len()];
    for elapsed in 0..=30 {
        let tick = at + elapsed * minute;
        for (i, account) in accounts.iter().enumerate() {
            // A slow account finishes after this minute's poll,
            // but it must still be due at 15 and 30, not 16 and 32.
            if !service.defer_passive(account, tick, IDLE_READ_MS) {
                polls[i].push(elapsed);
                read(account, tick, tick + i as u64 * 1000, None);
            }
            // A manual read on just Cursor doesn't reset its idle clock.
            if elapsed == 12 && account.service == Provider::Cursor {
                read(account, tick, tick + 10, None);
            }
        }
        let answer = service.answer(tick + 10_000);
        for provider in [Provider::Cursor, Provider::Grok] {
            let row = answer["data"]["rows"]
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["service"] == provider.name())
                .unwrap();
            assert_eq!(row["usage"]["meters"][0]["state"], "fresh", "{row}");
        }
    }
    assert_eq!(polls, vec![vec![0, 15, 30]; accounts.len()]);
    let timeout = || Some(Problem::failed(ProblemReason::Timeout, "slow maker"));
    let cursor = &accounts[0];
    let first = at + 31 * minute;
    read(cursor, first, first, timeout());
    let meter = |at| {
        service.answer(at)["data"]["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["service"] == "cursor")
            .unwrap()["usage"]["meters"][0]["state"]
            .clone()
    };
    assert_eq!(meter(first), "fresh");
    let peer = Reading::from(&service.peer_snapshot(None, first).wire(), first, None).unwrap();
    assert_eq!(peer.accounts.iter().find(|a| a.service == Provider::Cursor).unwrap().facts.consecutive_failures, Some(1));
    read(cursor, first + 5 * minute, first + 5 * minute, timeout());
    assert_eq!(meter(first + 5 * minute), "stale");
}

/// The actual shared settings service and accepted readings. The clock for window
/// expiry is explicit; no projected percentage is used to make the decision.
#[tokio::test]
async fn configured_plan_caps_are_saved_per_account_and_conversation_and_expire_with_the_window() {
    use kuvo_server::{Caller, DispatchRequest, LineTiming, LocalOrigin, Transport};
    use http::{Method, HeaderMap};
    use crate::usage::readings::Source;
    let home = tempfile::tempdir().unwrap();
    let setup = kuvo_setup::SetupRuntime::prepare(home.path(), "Fixture".into(), false, None)
        .await.unwrap().start(None).unwrap();
    let prefs = settings::Service::new(home.path().to_owned(), setup.handle());
    let service = Service::new(home.path().to_owned(), prefs.clone(), Default::default(), "Fixture".into(), "fixture-local".into());
    let mut routes = Registry::new();
    settings::register(&mut routes, prefs.clone(), None);
    let dispatcher = routes.build(LineTiming::default());
    let put = |value: Value| {
        let dispatcher = dispatcher.clone();
        async move {
            let answer = dispatcher.dispatch(DispatchRequest {
                method: Method::PUT, path: "kuvo/agents/api/kuvo/usage/settings".into(), headers: HeaderMap::new(),
                body: value.to_string().into(),
                caller: Caller::Local(Transport::Http { origin: LocalOrigin::App, internal: false }),
            }, tokio_util::sync::CancellationToken::new()).await;
            answer.status
        }
    };
    let account = |id: &str| Account {
        provider: id.into(), service: Provider::Claude, account: Some(id.into()), label: Some(id.into()),
        identity: Some(Account::identity_of(id)), sign_in: id.into(), login: None, notice_card: None,
    };
    let max = account("claude-max");
    let pro = account("claude-pro");
    let at = now();
    let reset = at + 3_600_000;
    let weekly = Window { id: "seven_day".into(), used: 0.8, name: None, model: None, minutes: Some(10080),
        resets_at: Some(reset), amount: None, read: at, source: Source::Usage };
    for a in [&max, &pro] {
        service.observe(a.clone(), vec![weekly.clone()], at).unwrap();
    }
    assert!(service.plan_cap_at(&max.provider, "opus", &[], at).is_none());
    let edit = |percent, based: Value| json!({"accountCap":{"account":max.row("fixture-local"),"minutes":10080,"percent":percent,"based":based}});
    assert_eq!(put(edit(73, Value::Null)).await, StatusCode::BAD_REQUEST);
    assert_eq!(put(edit(75, Value::Null)).await, StatusCode::OK);
    assert_eq!(service.plan_cap_at(&max.provider, "opus", &[], at).unwrap().percent, 75);
    assert!(service.plan_cap_at(&pro.provider, "opus", &[], at).is_none());
    assert_eq!(put(edit(0, Value::Null)).await, StatusCode::CONFLICT);
    let read = prefs.route(None, false).await.ok().unwrap();
    assert_eq!(read["data"]["accountCaps"]["accounts"][max.row("fixture-local")]["weekly"], 75);
    assert_eq!(put(edit(0, read["data"]["accountCaps"]["based"].clone())).await, StatusCode::OK);
    assert!(service.plan_cap_at(&max.provider, "opus", &[], at).is_none());
    assert_eq!(put(json!({"pauseCaps":{"default":{"weekly":101}}})).await, StatusCode::BAD_REQUEST);
    assert_eq!(put(json!({"pauseCaps":{"default":{"weekly":90},
        "accounts":{(max.row("fixture-local")):{"weekly":80}},
        "conversations":{"ses_lead":{"weekly":70},"ses_child":{"weekly":95}}}})).await, StatusCode::OK);
    let cap = service.plan_cap_at(&max.provider, "opus", &[], at).unwrap();
    assert_eq!((cap.percent, cap.resets_at, cap.from.as_deref()), (80, Some(reset), Some("account")));
    assert!(service.plan_cap_at(&pro.provider, "opus", &[], at).is_none());
    let lead = service.plan_cap_at(&pro.provider, "opus", &["ses_lead".into()], at).unwrap();
    assert_eq!((lead.percent, lead.from.as_deref()), (70, Some("own")));
    let child = service.plan_cap_at(&pro.provider, "opus", &["ses_child".into(),"ses_lead".into()], at).unwrap();
    assert_eq!((child.percent, child.from.as_deref()), (70, Some("lead")));
    assert!(service.plan_cap_at(&max.provider, "opus", &[], reset).is_none());
    // A cap without a provider reset is not cleared just because the window's
    // last reading has aged out. It needs a positive new reading or setting change.
    let unknown = account("claude-unknown");
    let mut no_reset = weekly.clone();
    no_reset.resets_at = None;
    no_reset.used = 0.95;
    service.observe(unknown.clone(), vec![no_reset], at).unwrap();
    let held = service.plan_cap_at(&unknown.provider, "opus", &[], at).unwrap();
    assert_eq!(held.resets_at, None);
    let aged = at + 10080 * 60_000;
    assert!(service.plan_cap_at(&unknown.provider, "opus", &[], aged).is_none());
    assert!(!service.plan_cap_cleared_at(&unknown.provider, &[], &held, aged));
    assert_eq!(prefs.pause_caps().unwrap().default.weekly, Some(90));
    let path = "kuvo/agents/api/kuvo/usage/settings?conversation=ses_child";
    let request = |method: Method, body: Value| {
        let dispatcher = dispatcher.clone();
        async move {
            let answer = dispatcher.dispatch(DispatchRequest { method: method.clone(), path: path.into(),
                headers: HeaderMap::new(), body: body.to_string().into(),
                caller: Caller::Local(Transport::Http { origin: LocalOrigin::App, internal: false }),
            }, tokio_util::sync::CancellationToken::new()).await;
            let status = answer.status;
            let bytes = answer.checked_body(method.as_str(), path).await;
            (status, serde_json::from_slice::<Value>(&bytes).unwrap_or_default())
        }
    };
    let (status, shown) = request(Method::GET, Value::Null).await;
    assert_eq!(status, StatusCode::OK);
    let caps = &shown["data"]["conversationCaps"];
    let rows = caps["rows"].as_array().unwrap();
    // Typed, with what an empty field follows as its placeholder.
    assert_eq!((rows[1]["kind"].as_str(), rows[1]["value"].as_str(), rows[1]["unit"]["name"].as_str()), (Some("text"), Some("95"), Some("%")));
    assert_eq!((rows[0]["value"].as_str(), rows[0]["placeholder"].as_str()), (Some(""), Some("Off")));
    assert_eq!(rows[1]["placeholder"], "90%");
    assert_eq!((caps["own"].as_str(), caps["follow"].as_str()), (Some("This session’s own"), Some("Follow Settings")));
    let based = rows[1]["based"].clone();
    for typed in ["101", "6.5", "sixty", "-5"] {
        let (status, answer) = request(Method::PUT, json!({"window":"weekly","value":typed,"based":based})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{typed}");
        assert_eq!(answer["message"], "Enter a whole percentage from 0 to 100, such as 65.", "{typed}");
    }
    // "65%" as typed: a cap of its own lower than its lead's.
    let (status, shown) = request(Method::PUT, json!({"window":"weekly","value":" 65% ","based":based})).await;
    assert_eq!(status, StatusCode::OK, "{shown}");
    let child = service.plan_cap_at(&pro.provider, "opus", &["ses_child".into(),"ses_lead".into()], at).unwrap();
    assert_eq!((child.percent, child.from.as_deref()), (65, Some("own")));
    assert_eq!(shown["data"]["conversationCaps"]["rows"][1]["value"], "65");
    let (status, _) = request(Method::PUT, json!({"window":"weekly","value":"","based":based})).await;
    assert_eq!(status, StatusCode::CONFLICT);
    // Off for it: the lead's cap still applies.
    let based = shown["data"]["conversationCaps"]["based"].clone();
    let (status, shown) = request(Method::PUT, json!({"window":"weekly","value":"off","based":based})).await;
    assert_eq!(status, StatusCode::OK, "{shown}");
    assert_eq!(shown["data"]["conversationCaps"]["rows"][1]["value"], "Off");
    let child = service.plan_cap_at(&pro.provider, "opus", &["ses_child".into(),"ses_lead".into()], at).unwrap();
    assert_eq!((child.percent, child.from.as_deref()), (70, Some("lead")));
    // Follow Settings: both windows follow again.
    let based = shown["data"]["conversationCaps"]["based"].clone();
    let (status, shown) = request(Method::PUT, json!({"follow":true,"based":based})).await;
    assert_eq!(status, StatusCode::OK, "{shown}");
    assert!(shown["data"]["conversationCaps"]["own"].is_null());
    assert!(!prefs.pause_caps().unwrap().conversations.contains_key("ses_child"));
    let reopened = settings::Service::new(home.path().to_owned(), setup.handle());
    assert_eq!(reopened.pause_caps().unwrap().default.weekly, Some(90));
}

/// A cap of 65% holds at exactly 65% of the window and not a hair under it, and a bot's own
/// cap is its session's.
#[tokio::test]
async fn a_typed_cap_holds_at_exactly_its_share_and_names_where_it_comes_from() {
    use crate::usage::readings::Source;
    let home = tempfile::tempdir().unwrap();
    let setup = kuvo_setup::SetupRuntime::prepare(home.path(), "Fixture".into(), false, None)
        .await.unwrap().start(None).unwrap();
    let prefs = settings::Service::new(home.path().to_owned(), setup.handle());
    let service = Service::new(home.path().to_owned(), prefs.clone(), Default::default(), "Fixture".into(), "fixture-local".into());
    let mut routes = Registry::new();
    settings::register(&mut routes, prefs.clone(), None);
    let dispatcher = routes.build(kuvo_server::LineTiming::default());
    let put = json!({"pauseCaps":{"default":{"session":90},"conversations":{"bot_mira":{"weekly":65}}}});
    let answer = dispatcher.dispatch(kuvo_server::DispatchRequest {
        method: http::Method::PUT, path: "kuvo/agents/api/kuvo/usage/settings".into(), headers: http::HeaderMap::new(),
        body: put.to_string().into(),
        caller: kuvo_server::Caller::Local(kuvo_server::Transport::Http { origin: kuvo_server::LocalOrigin::App, internal: false }),
    }, tokio_util::sync::CancellationToken::new()).await;
    assert_eq!(answer.status, StatusCode::OK);
    let at = now();
    let window = |used: f64, minutes: u32| Window { id: format!("w{minutes}"), used, name: None, model: None, minutes: Some(minutes),
        resets_at: Some(at + 3_600_000), amount: None, read: at, source: Source::Usage };
    let mira = ["ses_mira".to_owned(), "bot_mira".to_owned()];
    for (used, holds) in [(0.6499, false), (0.65, true), (0.57, false), (0.66, true)] {
        let id = format!("claude-{}", (used * 10_000.) as u32);
        let account = Account { provider: id.clone(), service: Provider::Claude, account: Some(id.clone()), label: Some(id.clone()),
            identity: Some(Account::identity_of(&id)), sign_in: id.clone(), login: None, notice_card: None };
        service.observe(account, vec![window(used, 10080), window(0.2, 300)], at).unwrap();
        let cap = service.plan_cap_at(&id, "opus", &mira, at);
        assert_eq!(cap.is_some(), holds, "{used}");
        if let Some(cap) = cap {
            assert_eq!((cap.percent, cap.minutes, cap.from.as_deref()), (65, 10080, Some("bot")));
        }
        // (Its own session, with no bot cap, follows Settings' 5-hour 90%, not reached.)
        assert!(service.plan_cap_at(&id, "opus", &["ses_other".into()], at).is_none());
    }
}

/// A plan is used up when one of its windows is, whatever the caps say; of two, the later one tells
/// when it's usable again; and once that has reset it's usable.
#[tokio::test]
async fn a_used_up_plan_names_the_limit_that_lasts_longest() {
    use crate::usage::readings::Source;
    let home = tempfile::tempdir().unwrap();
    let setup = kuvo_setup::SetupRuntime::prepare(home.path(), "Fixture".into(), false, None)
        .await.unwrap().start(None).unwrap();
    let prefs = settings::Service::new(home.path().to_owned(), setup.handle());
    let service = Service::new(home.path().to_owned(), prefs, Default::default(), "Fixture".into(), "fixture-local".into());
    let at = now();
    let window = |used: f64, minutes: u32| Window { id: format!("w{minutes}"), used, name: None, model: None, minutes: Some(minutes),
        resets_at: Some(at + u64::from(minutes) * 60_000), amount: None, read: at, source: Source::Usage };
    for (id, session, weekly, resets) in [("free", 0.99, 0.5, None), ("session", 1.0, 0.5, Some(300)), ("both", 1.0, 1.0, Some(10080))] {
        let account = Account { provider: id.into(), service: Provider::Claude, account: Some(id.into()), label: Some(id.into()),
            identity: Some(Account::identity_of(id)), sign_in: id.into(), login: None, notice_card: None };
        service.observe(account, vec![window(session, 300), window(weekly, 10080)], at).unwrap();
        let used = service.used_up_at(id, "opus", at);
        assert_eq!(used.map(|(_, until)| until), resets.map(|minutes: u64| Some(at + minutes * 60_000)), "{id}");
    }
    assert!(service.used_up_at("nobody", "opus", at).is_none());
}

/// What the Activity card draws of a conversation's plan, through the settings route: the window
/// its turns are held on, the cap in force and whose it is, and never an empty meter for a reading
/// that isn't current.
#[tokio::test]
async fn a_conversations_caps_show_the_plans_use_and_the_cap_in_force() {
    use crate::usage::readings::Source;
    use std::sync::atomic::{AtomicU64, Ordering};
    let home = tempfile::tempdir().unwrap();
    let setup = kuvo_setup::SetupRuntime::prepare(home.path(), "Fixture".into(), false, None)
        .await.unwrap().start(None).unwrap();
    let prefs = settings::Service::new(home.path().to_owned(), setup.handle());
    let service = Service::new(home.path().to_owned(), prefs.clone(), Default::default(), "Fixture".into(), "fixture-local".into());
    let at = now();
    let clock = Arc::new(AtomicU64::new(at));
    let mut routes = Registry::new();
    // (The engine's part: ses_mira is Mira's on Max, ses_child one she started; Opus, both.)
    let facts = settings::CapFacts {
        meters: {
            let (service, clock) = (service.clone(), clock.clone());
            Arc::new(move |session: String| -> settings::MetersRead {
                let conversations: Vec<String> = match session.as_str() {
                    "ses_mira" => vec!["ses_mira".into(), "bot_mira".into()],
                    "ses_child" => vec!["ses_child".into(), "ses_mira".into(), "bot_mira".into()],
                    _ => return Box::pin(async { None }),
                };
                let meters = service.plan_meters_at("claude-max", "claude-opus-5-5", &conversations, clock.load(Ordering::SeqCst));
                Box::pin(async move { meters })
            })
        },
    };
    settings::register(&mut routes, prefs.clone(), Some(facts));
    let dispatcher = routes.build(kuvo_server::LineTiming::default());
    let call = |method: http::Method, query: &str, body: Value| {
        let (dispatcher, path) = (dispatcher.clone(), format!("kuvo/agents/api/kuvo/usage/settings{query}"));
        async move {
            let answer = dispatcher.dispatch(kuvo_server::DispatchRequest {
                method: method.clone(), path: path.clone(), headers: http::HeaderMap::new(), body: body.to_string().into(),
                caller: kuvo_server::Caller::Local(kuvo_server::Transport::Http { origin: kuvo_server::LocalOrigin::App, internal: false }),
            }, tokio_util::sync::CancellationToken::new()).await;
            let status = answer.status;
            let bytes = answer.checked_body(method.as_str(), &path).await;
            (status, serde_json::from_slice::<Value>(&bytes).unwrap_or_default())
        }
    };
    let rows = |answer: &Value| answer["data"]["conversationCaps"]["rows"].as_array().unwrap().clone();
    let max = Account { provider: "claude-max".into(), service: Provider::Claude, account: Some("max".into()), label: Some("Max".into()),
        identity: Some(Account::identity_of("max")), sign_in: "max".into(), login: None, notice_card: None };
    let window = |id: &str, model: Option<&str>, used: f64, minutes: u32, read: u64, resets: u64| Window { id: id.into(), used, name: None,
        model: model.map(Into::into), minutes: Some(minutes), resets_at: Some(resets), amount: None, read, source: Source::Usage };
    let mira = "?conversation=bot_mira&session=ses_mira";
    let (status, _) = call(http::Method::PUT, "", json!({"pauseCaps":{"default":{"weekly":80},"conversations":{"bot_mira":{"weekly":65}}}})).await;
    assert_eq!(status, StatusCode::OK);

    // The account wasn't read yet: said, not drawn as nothing used.
    let (_, shown) = call(http::Method::GET, mira, Value::Null).await;
    for row in rows(&shown) {
        assert_eq!((row["unread"].as_str(), row.get("meter"), row.get("cap")), (Some("No current reading"), None, None), "{row}");
    }

    // Read: the plan's 5 hours; and the fuller of the weeks Opus counts in, never Sonnet's.
    let reset = at + 3_600_000;
    service.observe(max.clone(), vec![window("five_hour", None, 0.22, 300, at, reset), window("seven_day", None, 0.5, 10080, at, reset),
        window("seven_day_opus", Some("Opus"), 0.64, 10080, at, reset), window("seven_day_sonnet", Some("Sonnet"), 0.97, 10080, at, reset)], at).unwrap();
    let (_, shown) = call(http::Method::GET, mira, Value::Null).await;
    let read = rows(&shown);
    assert_eq!((&read[0]["meter"], read[0].get("cap")), (&json!({"used":0.22,"near":false}), None));
    assert_eq!((&read[1]["meter"], &read[1]["cap"]), (&json!({"used":0.64,"near":true}), &json!({"percent":65,"from":"bot"})));
    assert!(read[1].get("stricter").is_none(), "its own cap is the one typed");

    // One Mira started follows Settings' 80%, and is held at hers: what's said is what holds it.
    let (_, shown) = call(http::Method::GET, "?conversation=ses_child", Value::Null).await;
    let child = rows(&shown);
    assert_eq!((child[1]["placeholder"].as_str(), &child[1]["cap"]), (Some("80%"), &json!({"percent":65,"from":"lead"})));
    assert!(child[1]["stricter"].as_str().is_some_and(|words| words.ends_with("65% of the week.")), "{child:?}");
    let family = ["ses_child".to_owned(), "ses_mira".to_owned(), "bot_mira".to_owned()];
    assert!(service.plan_cap_at("claude-max", "claude-opus-5-5", &family, at).is_none(), "64% holds nothing at 65%");

    // A change answers with what's in force now, the account's lower cap named.
    let based = shown["data"]["conversationCaps"]["based"].clone();
    let (status, _) = call(http::Method::PUT, "", json!({"based":{"pauseCaps":based},"pauseCaps":{"default":{"weekly":80},
        "accounts":{(max.row("fixture-local")):{"weekly":60}},"conversations":{"bot_mira":{"weekly":65}}}})).await;
    assert_eq!(status, StatusCode::OK);
    let (_, shown) = call(http::Method::GET, mira, Value::Null).await;
    let based = shown["data"]["conversationCaps"]["based"].clone();
    let (status, shown) = call(http::Method::PUT, mira, json!({"window":"weekly","value":"90%","based":based})).await;
    assert_eq!(status, StatusCode::OK, "{shown}");
    let week = &rows(&shown)[1];
    assert_eq!((week["value"].as_str(), &week["cap"]), (Some("90"), &json!({"percent":60,"from":"account"})));
    assert_eq!(week["stricter"], "Claude · Max pauses every conversation at 60% of the week.");
    let held = service.plan_cap_at("claude-max", "claude-opus-5-5", &["ses_mira".into(), "bot_mira".into()], at).unwrap();
    assert_eq!((held.percent, held.from.as_deref()), (60, Some("account")), "the cap shown is the one that holds");

    // Its reset passed with nothing read since, then a new reading: the meter is back.
    clock.store(reset, Ordering::SeqCst);
    let (_, shown) = call(http::Method::GET, mira, Value::Null).await;
    assert_eq!((rows(&shown)[1]["unread"].as_str(), rows(&shown)[1].get("meter")), (Some("Checking the reset"), None));
    service.observe(max.clone(), vec![window("seven_day", None, 0.02, 10080, reset, reset + 3_600_000),
        window("seven_day_opus", Some("Opus"), 0.01, 10080, reset, reset + 3_600_000)], reset).unwrap();
    let (_, shown) = call(http::Method::GET, mira, Value::Null).await;
    assert_eq!(rows(&shown)[1]["meter"], json!({"used":0.02,"near":false}));

    // A bot's card with no session named, or not one at all.
    let (_, shown) = call(http::Method::GET, "?conversation=bot_mira", Value::Null).await;
    assert_eq!(rows(&shown)[1]["unread"], "No current reading");
    let (status, _) = call(http::Method::GET, "?conversation=bot_mira&session=mira", Value::Null).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

/// Saves `value`'s parts of the usage settings, as Settings and the Activity card do.
async fn save_settings(routes: &kuvo_server::Dispatcher, value: Value) {
    let answer = routes.dispatch(kuvo_server::DispatchRequest {
        method: http::Method::PUT, path: "kuvo/agents/api/kuvo/usage/settings".into(), headers: http::HeaderMap::new(),
        body: value.to_string().into(),
        caller: kuvo_server::Caller::Local(kuvo_server::Transport::Http { origin: kuvo_server::LocalOrigin::App, internal: false }),
    }, tokio_util::sync::CancellationToken::new()).await;
    assert_eq!(answer.status, StatusCode::OK, "{value}");
}

/// The feed an open Activity card follows tells of a cap changed in the setup, whichever computer
/// changed it, as it tells of a reading; another setting isn't news there.
#[tokio::test]
async fn the_limits_feed_tells_of_a_changed_cap_and_of_no_other_setting() {
    use http_body_util::BodyExt;
    use std::time::Duration;
    /// Whether the feed says something changed `within` this long.
    async fn changes(feed: &mut kuvo_server::Body, within: Duration) -> bool {
        tokio::time::timeout(within, async {
            loop {
                let frame = feed.frame().await.expect("the feed ended").unwrap();
                let Ok(lines) = frame.into_data() else { continue };
                if lines.split(|byte| *byte == b'\n').filter(|line| !line.is_empty())
                    .any(|line| serde_json::from_slice::<Value>(line).unwrap()["changed"] == true)
                {
                    return;
                }
            }
        }).await.is_ok()
    }
    let home = tempfile::tempdir().unwrap();
    let setup = kuvo_setup::SetupRuntime::prepare(home.path(), "Fixture".into(), false, None)
        .await.unwrap().start(None).unwrap();
    let prefs = settings::Service::new(home.path().to_owned(), setup.handle());
    let service = Service::new(home.path().to_owned(), prefs.clone(), Default::default(), "Fixture".into(), "fixture-local".into());
    let mut routes = Registry::new();
    settings::register(&mut routes, prefs, None);
    register_refresh(&mut routes, service, |_, _| async { false }, || async {});
    let routes = routes.build(kuvo_server::LineTiming::default());
    let answer = routes.dispatch(kuvo_server::DispatchRequest {
        method: http::Method::GET, path: "kuvo/agents/api/kuvo/limits/events".into(), headers: http::HeaderMap::new(),
        body: Default::default(),
        caller: kuvo_server::Caller::Local(kuvo_server::Transport::Http { origin: kuvo_server::LocalOrigin::App, internal: false }),
    }, tokio_util::sync::CancellationToken::new()).await;
    assert_eq!(answer.status, StatusCode::OK);
    let mut feed = answer.body;
    let (quiet, soon) = (Duration::from_millis(500), Duration::from_secs(10));
    assert!(changes(&mut feed, soon).await, "it says so as it opens");
    // (Opening it also asks for a read, which says when it's done.)
    while changes(&mut feed, quiet).await {}

    save_settings(&routes, json!({(kuvo_setup::auto_archive::DAYS): 30})).await;
    assert!(!changes(&mut feed, quiet).await, "not a cap");
    for weekly in [80, 65] {
        save_settings(&routes, json!({"pauseCaps":{"default":{"weekly":weekly}}})).await;
        assert!(changes(&mut feed, soon).await, "the cap is {weekly}% now");
        while changes(&mut feed, quiet).await {}
    }
}

/// A cap saved (or accepted from the setup after another computer changed it) wakes the limits
/// watch the engine's queue holds, so a held conversation rechecks promptly.
#[tokio::test]
async fn an_accepted_cap_change_wakes_the_queue_limits_watch() {
    use std::time::Duration;
    let home = tempfile::tempdir().unwrap();
    let setup = kuvo_setup::SetupRuntime::prepare(home.path(), "Fixture".into(), false, None)
        .await.unwrap().start(None).unwrap();
    let prefs = settings::Service::new(home.path().to_owned(), setup.handle());
    let service = Service::new(home.path().to_owned(), prefs.clone(), Default::default(), "Fixture".into(), "fixture-local".into());
    let mut routes = Registry::new();
    settings::register(&mut routes, prefs, None);
    let routes = routes.build(kuvo_server::LineTiming::default());
    let mut changed = service.subscribe();
    changed.borrow_and_update();
    let soon = Duration::from_secs(5);
    save_settings(&routes, json!({"pauseCaps":{"default":{"weekly":80}}})).await;
    tokio::time::timeout(soon, changed.changed()).await.expect("the cap change woke the watch").unwrap();
    changed.borrow_and_update();
    // Another setting doesn't wake the cap watch.
    save_settings(&routes, json!({(kuvo_setup::auto_archive::DAYS): 30})).await;
    assert!(tokio::time::timeout(Duration::from_millis(300), changed.changed()).await.is_err());
    // A tighter cap wakes it again.
    save_settings(&routes, json!({"pauseCaps":{"default":{"weekly":65}}})).await;
    tokio::time::timeout(soon, changed.changed()).await.expect("the changed cap woke the watch").unwrap();
}

/// Another computer's: the bot there that started a conversation here, whose cap is the strictest,
/// and its newer reading of the same account. What holds the next turn and what the card shows are
/// one cap and one reading, also once the reset passed unread, and after a reading with room.
#[tokio::test]
async fn another_computers_cap_and_reading_hold_a_turn_and_show_alike() {
    use crate::usage::readings::Source;
    use kuvo_engine::PlanReading;
    let homes = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
    let mut made = Vec::new();
    for (home, key) in homes.iter().zip(["here", "studio"]) {
        let setup = kuvo_setup::SetupRuntime::prepare(home.path(), key.into(), false, None)
            .await.unwrap().start(None).unwrap();
        let prefs = settings::Service::new(home.path().to_owned(), setup.handle());
        let service = Service::new(home.path().to_owned(), prefs.clone(), Default::default(), key.into(), key.into());
        // (The setup stops when dropped.)
        made.push((service, prefs, setup));
    }
    let (here, studio) = (&made[0].0, &made[1].0);
    let mut routes = Registry::new();
    settings::register(&mut routes, made[0].1.clone(), None);
    let routes = routes.build(kuvo_server::LineTiming::default());
    save_settings(&routes, json!({"pauseCaps":{"default":{"weekly":80},"conversations":{"bot_far":{"weekly":65}}}})).await;

    let max = Account { provider: "claude-max".into(), service: Provider::Claude, account: Some("max".into()), label: Some("Max".into()),
        identity: Some(Account::identity_of("max")), sign_in: "max".into(), login: None, notice_card: None };
    let week = |used: f64, read: u64, resets_at: u64| Window { id: "seven_day".into(), used, name: None, model: None,
        minutes: Some(10080), resets_at: Some(resets_at), amount: None, read, source: Source::Usage };
    let (at, minute) = (now(), 60_000);
    let (heard, reset) = (at + minute, at + 60 * minute);
    let started = ["ses_here".to_owned(), "ses_far".to_owned(), "bot_far".to_owned()];
    let own = &started[..1];
    let holds = |conversations: &[String], now: u64| here.plan_cap_at("claude-max", "opus", conversations, now);
    let shows = |conversations: &[String], now: u64| {
        let week = here.plan_meters_at("claude-max", "opus", conversations, now).unwrap().remove(1);
        (week.reading, week.cap.map(|cap| (cap.percent, cap.from, cap.whose)))
    };
    let leads = Some((65, "lead", Some("bot_far".to_owned())));

    here.observe(max.clone(), vec![week(0.5, at, reset)], at).unwrap();
    assert!(holds(&started, at).is_none());
    assert_eq!(shows(&started, at), (PlanReading::Used(0.5), leads.clone()));

    // Studio used more of it since.
    studio.observe(max.clone(), vec![week(0.66, heard, reset)], heard).unwrap();
    here.peer_roster(&BTreeMap::from([("studio".into(), "Studio".into())]), None, heard);
    here.take_peer("studio", "Studio", Reading::from(&studio.peer_snapshot(None, heard).wire(), heard, None).unwrap(), heard);
    let held = holds(&started, heard).expect("held at the bot's 65%");
    assert_eq!((held.percent, held.from.as_deref(), held.whose.as_deref()), (65, Some("lead"), Some("bot_far")));
    assert_eq!(shows(&started, heard), (PlanReading::Used(0.66), leads.clone()));
    // (One it didn't start follows the 80%, which isn't reached.)
    assert!(holds(own, heard).is_none());
    assert_eq!(shows(own, heard).1.map(|cap| cap.0), Some(80));

    // Nothing read since the reset: no reading is shown, and what waits isn't let go on that.
    assert!(!here.plan_cap_cleared_at("claude-max", &started, &held, reset));
    assert_eq!(shows(&started, reset), (PlanReading::Resetting, leads.clone()));
    let after = reset + minute;
    here.observe(max, vec![week(0.02, after, reset + 10080 * minute)], after).unwrap();
    assert!(here.plan_cap_cleared_at("claude-max", &started, &held, after) && holds(&started, after).is_none());
    assert_eq!(shows(&started, after), (PlanReading::Used(0.02), leads));
}
