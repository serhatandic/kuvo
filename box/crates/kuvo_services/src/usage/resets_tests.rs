use super::*;

#[cfg(test)]
mod admission_tests {
    use super::*;
    use crate::usage::{
        limits::Provider,
        plan_facts::{Extra, Facts},
        readings::{Source, Window},
        settings,
    };
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    #[derive(Default)]
    struct Maker {
        chose: AtomicUsize,
        used: AtomicUsize,
    }
    impl Port for Maker {
        fn choose<'a>(
            &'a self,
            _: &'a Account,
        ) -> futures_util::future::BoxFuture<'a, Result<String, Outcome>> {
            Box::pin(async move {
                self.chose.fetch_add(1, Ordering::SeqCst);
                Ok("fixture-credit".into())
            })
        }
        fn consume<'a>(
            &'a self,
            _: &'a Account,
            _: &'a str,
            _: &'a str,
        ) -> futures_util::future::BoxFuture<'a, Completion> {
            Box::pin(async move {
                self.used.fetch_add(1, Ordering::SeqCst);
                Completion::maker(Outcome::Reset)
            })
        }
        fn refresh<'a>(&'a self, _: &'a str) -> futures_util::future::BoxFuture<'a, ()> {
            Box::pin(async {})
        }
    }
    #[derive(Default)]
    struct Directory(AtomicBool);
    impl PeerTransport for Directory {
        fn known(&self) -> bool {
            self.0.load(Ordering::SeqCst)
        }
        fn member(&self, key: &str) -> bool {
            self.known() && key == "fixture-peer"
        }
        fn reachable(&self, key: &str) -> bool {
            self.member(key)
        }
        fn send<'a>(
            &'a self,
            _: &'a str,
            _: ResetMail,
        ) -> futures_util::future::BoxFuture<'a, bool> {
            Box::pin(async { false })
        }
    }

    #[tokio::test]
    pub(super) async fn a_kept_allowance_cannot_spend_before_the_directory_is_known_or_after_the_holder_turns_it_off()
     {
        let home = tempfile::tempdir().unwrap();
        let setup = kuvo_setup::SetupRuntime::prepare(home.path(), "Fixture".into(), false, None)
            .await
            .unwrap()
            .start(None)
            .unwrap();
        let prefs = settings::Service::new(home.path().to_owned(), setup.handle());
        let limits = Service::new(
            home.path().to_owned(),
            prefs,
            Default::default(),
            "Fixture".into(),
            "fixture-local".into(),
        );
        let account = Account {
            provider: "codex-cli".into(),
            service: Provider::Codex,
            account: Some("default".into()),
            label: None,
            identity: Some("0123456789abcdef".into()),
            sign_in: "fixture".into(),
            login: None,
            notice_card: None,
        };
        let row = account.row("fixture-local");
        let at = now();
        limits
            .observe_facts(
                account,
                vec![Window {
                    id: "primary".into(),
                    used: 1.0,
                    minutes: Some(300),
                    resets_at: Some(at + 3600000),
                    model: None,
                    name: None,
                    amount: None,
                    read: at,
                    source: Source::Usage,
                }],
                Some(Facts {
                    checked: Some(at),
                    extras: vec![Extra::Resets {
                        id: "resets".into(),
                        name: "Rate Limit Resets".into(),
                        count: 1,
                        expiries: vec![at + 3600000],
                        refills: vec!["primary".into()],
                        usable: true,
                        read: Some(at),
                        knew: Default::default(),
                    }],
                    ..Default::default()
                }),
                at,
            )
            .unwrap();
        let maker = Arc::new(Maker::default());
        let directory = Arc::new(Directory::default());
        let resets = Resets::new(home.path(), limits, maker.clone()).with_peers(directory.clone());
        assert!(resets.always(Some(&row), None, true).await.is_ok());
        let refused = resets.spend_for(&row, "fixture-agent", false, true).await;
        assert!(refused.1);
        assert!(refused.0.contains("Ask the user"), "{:?}", refused);
        assert_eq!(maker.chose.load(Ordering::SeqCst), 0);
        assert_eq!(maker.used.load(Ordering::SeqCst), 0);
        let saved = std::fs::read(home.path().join("agents/limits-resets.json")).unwrap();
        assert!(
            serde_json::from_slice::<Journal>(&saved)
                .unwrap()
                .spends
                .is_empty()
        );
        directory.0.store(true, Ordering::SeqCst);
        assert!(resets.always(Some(&row), None, false).await.is_ok());
        let answer = resets
            .take_ask(
                "fixture-peer",
                RemoteAsk {
                    id: "fixture-ask".into(),
                    row: row.clone(),
                    by: Some("fixture-agent".into()),
                    unasked: true,
                },
            )
            .await;
        assert_eq!(answer.outcome, Outcome::Failed);
        assert!(
            answer
                .message
                .unwrap_or_default()
                .contains("Always Allow is off")
        );
        assert_eq!(maker.chose.load(Ordering::SeqCst), 0);
        assert_eq!(maker.used.load(Ordering::SeqCst), 0);
        assert!(resets.always(Some(&row), None, true).await.is_ok());
        let done = resets.spend_for(&row, "fixture-agent", false, true).await;
        assert!(!done.1, "{:?}", done);
        assert_eq!(maker.used.load(Ordering::SeqCst), 1);
    }

    /// A limits service on a scratch home, for a computer named Fixture.
    async fn limits_at(home: &std::path::Path) -> Service {
        let setup = kuvo_setup::SetupRuntime::prepare(home, "Fixture".into(), false, None)
            .await
            .unwrap()
            .start(None)
            .unwrap();
        let prefs = settings::Service::new(home.to_owned(), setup.handle());
        Service::new(
            home.to_owned(),
            prefs,
            Default::default(),
            "Fixture".into(),
            "fixture-local".into(),
        )
    }

    /// A Codex account's facts: one reset left, which refills its five-hour window.
    fn with_a_reset(at: u64) -> Facts {
        Facts {
            checked: Some(at),
            extras: vec![Extra::Resets {
                id: "resets".into(),
                name: "Rate Limit Resets".into(),
                count: 1,
                expiries: vec![at + 3600000],
                refills: vec!["primary".into()],
                usable: true,
                read: Some(at),
                knew: Default::default(),
            }],
            ..Default::default()
        }
    }

    fn five_hours(at: u64) -> Window {
        Window {
            id: "primary".into(),
            used: 1.0,
            minutes: Some(300),
            resets_at: Some(at + 3600000),
            model: None,
            name: None,
            amount: None,
            read: at,
            source: Source::Usage,
        }
    }

    /// What was asked, as given (a refusal fails the case, with its status).
    fn granted<T>(answer: std::result::Result<T, Refusal>) -> T {
        answer.unwrap_or_else(|refusal| panic!("Refused: {}", refusal.status()))
    }

    async fn message(refusal: Refusal) -> String {
        use http_body_util::BodyExt;
        let body = refusal.reply().body.collect().await.unwrap().to_bytes();
        serde_json::from_slice::<Value>(&body).unwrap()["message"]
            .as_str()
            .unwrap_or_default()
            .to_owned()
    }

    /// While its maker turns requests away, a reset is neither offered nor asked of it: an offer
    /// made before then spends nothing, and isn't left to read as maybe used.
    #[tokio::test]
    pub(super) async fn a_maker_turning_requests_away_is_offered_nothing_and_asked_nothing() {
        use crate::usage::plan_facts::{Problem, ProblemKind};
        let home = tempfile::tempdir().unwrap();
        let limits = limits_at(home.path()).await;
        let account = Account {
            provider: "codex-cli".into(),
            service: Provider::Codex,
            account: Some("default".into()),
            label: None,
            identity: Some("0123456789abcdef".into()),
            sign_in: "fixture".into(),
            login: None,
            notice_card: None,
        };
        let row = account.row("fixture-local");
        let at = now();
        limits
            .observe_facts(account.clone(), vec![five_hours(at)], Some(with_a_reset(at)), at)
            .unwrap();
        let maker = Arc::new(Maker::default());
        let resets = Resets::new(home.path(), limits.clone(), maker.clone());
        let offered = granted(resets.offer(&row).await);
        let confirm = offered["confirm"].as_str().unwrap().to_owned();
        let mut problem = Problem::new(ProblemKind::RateLimited, "Too many requests.");
        problem.until = Some(at + 600_000);
        let held = Facts {
            checked: Some(at),
            next: Some(at + 600_000),
            problem: Some(problem),
            ..Default::default()
        };
        limits.observe_facts(account, vec![], Some(held), at).unwrap();
        let refused = resets.offer(&row).await.unwrap_err();
        assert_eq!(refused.status(), StatusCode::CONFLICT);
        assert_eq!(
            message(refused).await,
            "Its maker is turning requests away for now: try again later."
        );
        let done = granted(resets.spend(&row, &confirm, None, false).await);
        assert_eq!(done["outcome"], json!(Outcome::NotNow), "{done}");
        assert_eq!(maker.chose.load(Ordering::SeqCst), 0);
        assert_eq!(maker.used.load(Ordering::SeqCst), 0);
    }

    /// An offer for an account held on another computer carries that computer's Always Allow,
    /// unless it was turned off here.
    #[tokio::test]
    pub(super) async fn an_offer_held_elsewhere_carries_the_holders_always_allow() {
        use crate::usage::limits_peers::{AccountMail, Reading};
        let home = tempfile::tempdir().unwrap();
        let limits = limits_at(home.path()).await;
        let at = now();
        limits.peer_roster(
            &std::collections::BTreeMap::from([("fixture-peer".into(), "Studio".into())]),
            None,
            at,
        );
        let held = AccountMail {
            provider: "codex-cli".into(),
            service: Provider::Codex,
            account: Some("default".into()),
            agent: Some(Provider::Codex),
            identity: Some("0123456789abcdef".into()),
            label: None,
            facts: with_a_reset(at),
            windows: vec![five_hours(at)],
            notices: vec![],
            notice_state: Default::default(),
            agents_reset: true,
        };
        let reading = Reading {
            at,
            accounts: vec![held],
            ask: false,
            refresh: vec![],
            passive_refresh: false,
            notice_setup: None,
            resets_used: Default::default(),
            count_within: Default::default(),
        };
        let reading = Reading::from(&reading.wire(), at, None).unwrap();
        limits.take_peer("fixture-peer", "Studio", reading, at);
        let row = limits.answer(at)["data"]["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["provider"] == "codex-cli")
            .and_then(|row| row["id"].as_str())
            .unwrap()
            .to_owned();
        let directory = Arc::new(Directory(AtomicBool::new(true)));
        let resets = Resets::new(home.path(), limits, Arc::new(Maker::default()))
            .with_peers(directory);
        let offered = granted(resets.offer(&row).await);
        assert_eq!(offered["on"]["key"], "fixture-peer", "{offered}");
        assert_eq!(offered["always"], true, "{offered}");
        granted(resets.always(Some(&row), None, false).await);
        assert_eq!(granted(resets.offer(&row).await)["always"], false);
    }
}
