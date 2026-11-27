use super::*;

#[cfg(test)]
mod notice_and_peer_tests {
    use super::*;
    use crate::usage::readings::{CardPrediction, Source};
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
            notice_card: None,
        }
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
            notice_setup: Some("set_fixture".into()),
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
    pub(super) fn weekly_forecasts_combine_both_holders_and_survive_older_fallback_and_restart() {
        let key = weekly(START, 0.42).limit_key();
        let mut agreed = BTreeMap::new();
        let mut candidates = vec![];
        for hour in [0, 2, 4, 6] {
            candidates.push(Trail::new(weekly(START + hour * 60 * MIN, 0.42)).unwrap());
            if candidates.len() > 2 {
                candidates.remove(0);
            }
            reconcile_account_trails(
                &mut agreed,
                &mut BTreeMap::from([(key.clone(), candidates.clone())]),
            );
        }
        let now = START + 6 * 60 * MIN;
        assert_eq!(
            agreed[&key].card_prediction(now),
            Some(CardPrediction::Lasts)
        );
        reconcile_account_trails(
            &mut agreed,
            &mut BTreeMap::from([(
                key.clone(),
                vec![Trail::new(weekly(START + 4 * 60 * MIN, 0.42)).unwrap()],
            )]),
        );
        assert_eq!(agreed[&key].current.read, now);
        assert_eq!(
            agreed[&key].card_prediction(now),
            Some(CardPrediction::Lasts)
        );
        let scratch = tempfile::tempdir().unwrap();
        let file = scratch.path().join("peers.json");
        let mut book = Book {
            scope: Some("set_fixture".into()),
            ..Book::default()
        };
        book.groups.insert("account".into(), agreed);
        book.store(&file).unwrap();
        let kept = Book::read(&file).unwrap();
        assert_eq!(
            kept.groups["account"][&key].card_prediction(now),
            Some(CardPrediction::Lasts)
        );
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
        assert_eq!(first, at + 60 * MIN);
        let second = hold(first + 1, None);
        assert_eq!(second, first + 1 + 120 * MIN);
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
        assert_eq!(hold(told + 2, None), told + 2 + 60 * MIN);
    }
}
