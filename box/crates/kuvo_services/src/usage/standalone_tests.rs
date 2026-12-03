use super::google::*;
use super::*;

#[cfg(test)]
mod parity_corpus {
    use super::*;
    use serde_json::{Value, json};
    pub(super) fn labels(name: &str) -> &str {
        match name {
            "Session" => "Gemini · 5-hour",
            "Weekly" => "Gemini · Weekly",
            "Claude" => "Claude and GPT · 5-hour",
            "Claude Weekly" => "Claude and GPT · Weekly",
            "Argon Weekly" => "Gemini 4 Argon · Weekly",
            n => n,
        }
    }
    pub(super) fn shaped(windows: &[Window]) -> Value {
        json!(windows.iter().map(|w|json!({"label":w.name,"used":(w.used*100.).round() as u64,"periodMs":w.minutes.map(|m|m as u64*60_000)})).collect::<Vec<_>>())
    }
    pub(super) fn expected(raw: &Value) -> Value {
        let Some(items) = raw.as_array() else {
            return Value::Null;
        };
        json!(
            items
                .iter()
                .map(|item| {
                    let mut item = item.clone();
                    item["label"] = json!(labels(item["label"].as_str().unwrap_or_default()));
                    item
                })
                .collect::<Vec<_>>()
        )
    }
    #[test]
    pub(super) fn shared_antigravity_summary_corpus() {
        let cases: Value = serde_json::from_str(include_str!(
            "../../../../test/fixtures/usage/antigravity-plan-cases.json"
        ))
        .unwrap();
        for case in cases.as_array().unwrap() {
            let got = antigravity_summary(case["bodies"].as_array().unwrap(), 1_794_916_800_000)
                .as_deref()
                .map(shaped)
                .unwrap_or(Value::Null);
            assert_eq!(got, expected(&case["expected"]), "{}", case["name"]);
        }
    }
    #[test]
    pub(super) fn shared_legacy_quota_and_plan_name_corpus() {
        let cases: Value = serde_json::from_str(include_str!(
            "../../../../test/fixtures/usage/antigravity-legacy-plan-cases.json"
        ))
        .unwrap();
        for case in cases["legacy"].as_array().unwrap() {
            assert_eq!(
                shaped(&antigravity_legacy(
                    case["configs"].as_array().unwrap(),
                    1_794_916_800_000
                )),
                expected(&case["expected"])
            );
        }
        for case in cases["plans"].as_array().unwrap() {
            assert_eq!(
                json!(str_at(&case["input"]).map(google_plan)),
                case["expected"]
            );
        }
    }
    #[test]
    pub(super) fn exact_quota_clamp_and_first_usable_pool() {
        let buckets = ["gemini-5h", "gemini-weekly", "3p-5h", "3p-weekly"]
            .map(|id| json!({"bucketId":id,"remainingFraction":0.754}));
        let summary = json!({"groups":[{"buckets":buckets}]});
        let found = antigravity_summary(&[json!({"groups":[{"buckets":[{"bucketId":"gemini-5h","remainingFraction":"bad"},{"bucketId":"gemini-image-5h","remainingFraction":0},{"bucketId":"gemini-weekly","remainingFraction":-1}]}]}), summary], 0).unwrap();
        assert_eq!(
            found
                .iter()
                .map(|w| (w.id.as_str(), w.used))
                .collect::<Vec<_>>(),
            [
                ("gemini-5h", 0.246),
                ("gemini-weekly", 1.0),
                ("3p-5h", 0.246),
                ("3p-weekly", 0.246)
            ]
        );
        assert!(antigravity_summary(&[json!({})], 0).is_none());
        assert!(
            antigravity_summary(&[json!({"groups":[]})], 0)
                .unwrap()
                .is_empty()
        );
    }
    #[test]
    pub(super) fn argon_bucket_requires_an_unambiguous_enabled_weekly_pool() {
        let b = json!({"bucketId":"argon","window":"weekly","remainingFraction":0.5});
        let windows = |buckets: Vec<Value>| {
            antigravity_summary(
                &[json!({"groups":[{"displayName":"Gemini 4 Argon","buckets":buckets}]})],
                0,
            )
            .unwrap()
        };
        assert_eq!(windows(vec![b.clone()])[0].id, "argon-weekly");
        assert!(windows(vec![b.clone(), b.clone()]).is_empty());
        for field in [json!(true), json!("false")] {
            let mut disabled = b.clone();
            disabled["disabled"] = field;
            assert!(windows(vec![disabled]).is_empty());
        }
        let mut wrong = b.clone();
        wrong["bucketId"] = json!("gemini-weekly");
        assert!(windows(vec![wrong]).is_empty());
    }
    #[test]
    pub(super) fn legacy_quota_keeps_worst_and_ignores_hidden_models() {
        let configs = json!([{"label":"Gemini 3 Pro","quotaInfo":{"remainingFraction":0.8}},{"label":"Gemini 3 Flash"},{"label":"Claude","quotaInfo":{"remainingFraction":0.5}},{"label":"Gemini 4 Argon"},{"label":"Hidden","model":"MODEL_CHAT_20706"}]);
        assert_eq!(
            antigravity_legacy(configs.as_array().unwrap(), 0)
                .iter()
                .map(|w| (w.name.as_deref().unwrap_or_default(), w.used))
                .collect::<Vec<_>>(),
            [("Gemini · 5-hour", 1.0), ("Claude and GPT · 5-hour", 0.5)]
        );
    }
    /// Grok's billing for an account with no SuperGrok (xAI's free allowance, nothing used, which
    /// Grok leaves out) is no plan: no window, so no circle with all of it left. A subscription is
    /// drawn with its name; a Grok without a tier or usage reading has no known allowance.
    #[test]
    pub(super) fn grok_without_a_subscription_has_no_window() {
        let config =
            json!({"currentPeriod":{"start":"2026-11-26T06:51:16Z","end":"2026-12-03T06:51:16Z"}});
        for tier in [Value::Null, json!(""), json!("free")] {
            let body = json!({"config":config,"on_demand_enabled":false,"subscription_tier":tier});
            let (windows, facts, _) = grok(&body, 0).unwrap();
            assert!(windows.is_empty(), "{tier}: {windows:?}");
            assert_eq!(facts.plan, None);
        }
        let mut paid = config.clone();
        paid["creditUsagePercent"] = json!(30);
        let (windows, facts, _) = grok(
            &json!({"config":paid,"subscription_tier":"supergrok_heavy"}),
            0,
        )
        .unwrap();
        assert_eq!(windows.len(), 1);
        assert_eq!(windows[0].used, 0.3);
        assert_eq!(facts.plan.as_deref(), Some("SuperGrok Heavy"));
        let (windows, facts, _) = grok(&json!({"config":config}), 0).unwrap();
        assert!(windows.is_empty());
        assert_eq!(facts.no_allowance, Some(true));
        // A paid tier establishes the allowance; the protobuf JSON default
        // is zero when the maker omits its numeric usage field.
        let (windows, facts, _) = grok(
            &json!({"config":config,"subscription_tier":"x_premium_plus"}),
            0,
        )
        .unwrap();
        assert_eq!(windows[0].used, 0.0);
        assert_eq!(facts.plan.as_deref(), Some("X Premium+"));
        assert_eq!(
            grok(&json!({"config":config,"subscription_tier":"expired"}), 0)
                .unwrap_err()
                .kind,
            ProblemKind::Failed
        );
        // A future tier can still report an explicit usage reading.
        assert_eq!(
            grok(&json!({"config":paid,"subscription_tier":"future"}), 0)
                .unwrap()
                .0[0]
                .used,
            0.3
        );
        for invalid in [Value::Null, json!("not a number")] {
            let mut malformed = config.clone();
            malformed["creditUsagePercent"] = invalid;
            assert_eq!(
                grok(
                    &json!({"config":malformed,"subscription_tier":"x_premium_plus"}),
                    0,
                )
                .unwrap_err()
                .kind,
                ProblemKind::Failed
            );
        }
        let (windows, facts, _) = grok(
            &json!({"config":{"isUnifiedBillingUser":true},"subscription_tier":"free"}),
            0,
        )
        .unwrap();
        assert!(windows.is_empty());
        assert_eq!(facts.no_allowance, Some(true));
        assert_eq!(grok(&json!({}), 0).unwrap_err().kind, ProblemKind::Failed);
        let mut zero = config.clone();
        zero["creditUsagePercent"] = json!(0);
        let (windows, facts, _) = grok(&json!({"config":zero}), 0).unwrap();
        assert_eq!(windows[0].used, 0.0);
        assert_eq!(facts.no_allowance, Some(false));
    }
}

#[tokio::test]
async fn a_grok_refusal_pauses_passive_reads_only_until_the_next_read_is_due() {
    use crate::usage::{
        plan_facts::{Facts, Problem, ProblemKind},
        settings,
    };
    let home = tempfile::tempdir().unwrap();
    let setup = kuvo_setup::SetupRuntime::prepare(home.path(), "Fixture".into(), false, None)
        .await
        .unwrap()
        .start(None)
        .unwrap();
    let limits = Service::new(
        home.path().to_owned(),
        settings::Service::new(home.path().to_owned(), setup.handle()),
        Default::default(),
        "Fixture".into(),
        "fixture-local".into(),
    );
    let account = Account {
        provider: "grok-cli".into(),
        service: Provider::Grok,
        account: Some("default".into()),
        identity: Some("abcdefabcdefabcd".into()),
        sign_in: "fixture-sign-in".into(),
        label: None,
        login: None,
        notice_card: None,
    };
    let at = 1_800_000_000_000;
    let every = 10 * MINUTE;
    limits.confirm_standalone_accounts(&[account.clone()], &Default::default(), at);
    limits
        .observe_facts(
            account.clone(),
            vec![],
            Some(Facts {
                checked: Some(at),
                next: Some(at + every),
                problem: Some(Problem::new(
                    ProblemKind::Expired,
                    "Fixture sign-in refused",
                )),
                ..Default::default()
            }),
            at,
        )
        .unwrap();
    assert!(limits.defer_passive(&account, at + every - 1, every));
    assert!(!limits.defer_passive(&account, at + every, every));
}
