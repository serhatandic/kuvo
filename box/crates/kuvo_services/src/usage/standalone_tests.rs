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
    pub(super) fn a_used_up_bucket_without_a_number_is_zero_when_its_reset_is_known() {
        let bodies = [json!({"groups":[
            {"buckets":[
                {"bucketId":"gemini-5h","remainingFraction":0.2,"resetTime":"2026-12-12T10:52:34.000Z"},
                {"bucketId":"gemini-weekly","window":"weekly","resetTime":"2026-12-15T10:52:22.000Z"},
                {"bucketId":"3p-weekly","window":"weekly"}
            ]},
            {"displayName":"Gemini 4 Argon","buckets":[
                {"bucketId":"argon-7d","window":"weekly","resetTime":"2026-12-17T10:52:17.000Z"}
            ]}
        ]})];
        let windows = antigravity_summary(&bodies, 0).unwrap();
        assert_eq!(
            windows.iter().map(|w| (w.id.as_str(), w.used)).collect::<Vec<_>>(),
            [("gemini-5h", 0.8), ("gemini-weekly", 1.0), ("argon-weekly", 1.0)]
        );
        assert!(windows[1].resets_at.is_some());
        assert!(windows[2].resets_at.is_some());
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

/// Cursor's calls as a local stand-in answers them: each path's status and body, else a 404.
mod cursor_calls {
    use super::*;
    use std::sync::Mutex;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    const AT: u64 = 1_800_000_000_000;
    const HOUR: u64 = 60 * MINUTE;
    type Replies = Arc<Mutex<BTreeMap<String, (u16, Value)>>>;

    async fn answer(mut stream: tokio::net::TcpStream, replies: Replies) -> std::io::Result<()> {
        let mut asked = Vec::new();
        let head = loop {
            let mut chunk = [0; 1024];
            let n = stream.read(&mut chunk).await?;
            asked.extend_from_slice(&chunk[..n]);
            if let Some(end) = asked.windows(4).position(|bytes| bytes == b"\r\n\r\n") {
                break end + 4;
            }
            if n == 0 {
                return Ok(());
            }
        };
        let text = String::from_utf8_lossy(&asked[..head]).to_string();
        let length = text
            .lines()
            .filter_map(|line| line.split_once(':'))
            .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
            .map_or(0, |(_, value)| value.trim().parse().unwrap());
        let mut rest = vec![0; (head + length).saturating_sub(asked.len())];
        stream.read_exact(&mut rest).await?;
        let path = text.split_whitespace().nth(1).unwrap().trim_start_matches("/cursor/");
        let path = path.split("?user=").next().unwrap();
        let (status, body) = replies.lock().unwrap().get(path).cloned().unwrap_or((404, json!({})));
        let body = body.to_string();
        stream.write_all(format!(
            "HTTP/1.1 {status} Fixture\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        ).as_bytes()).await
    }

    struct Cursor {
        _home: tempfile::TempDir,
        readers: Readers,
        replies: Replies,
        server: tokio::task::JoinHandle<()>,
    }
    impl Drop for Cursor {
        fn drop(&mut self) {
            self.server.abort();
        }
    }
    impl Cursor {
        async fn new() -> Self {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let replies = Replies::default();
            let served = replies.clone();
            let server = tokio::spawn(async move {
                while let Ok((stream, _)) = listener.accept().await {
                    let _ = answer(stream, served.clone()).await;
                }
            });
            let folder = tempfile::tempdir().unwrap();
            let home = kuvo_store::home::Home::new(folder.path().join(".kuvo-code")).unwrap();
            let readers = Readers {
                kuvo: home.root().to_owned(),
                root: home.root().join("agents"),
                personal: folder.path().to_owned(),
                accounts: Accounts::for_home(&home),
                env: Default::default(),
                client: reqwest::Client::builder().no_proxy().build().unwrap(),
                fixture: Some(url::Url::parse(&format!("http://{address}/")).unwrap()),
                isolated: true,
                cursor: Default::default(),
                antigravity: Default::default(),
                agents: Default::default(),
            };
            // (Signed in as "auth0|fixture-user".)
            let cursor = Self { _home: folder, readers, replies, server };
            cursor.says("exchange", 200, json!({
                "accessToken":"e30.eyJzdWIiOiJhdXRoMHxmaXh0dXJlLXVzZXIifQ.fixture"
            }));
            cursor
        }
        fn says(&self, path: &str, status: u16, body: Value) {
            self.replies.lock().unwrap().insert(path.into(), (status, body));
        }
        /// A Pro plan with its total, 20% used, and every other call answered with nothing more.
        fn pro(&self) {
            self.says("GetCurrentPeriodUsage", 200, json!({
                "enabled":true,"billingCycleStart":AT - 10 * DAY,"billingCycleEnd":AT + 20 * DAY,
                "planUsage":{"limit":10000,"totalPercentUsed":20}
            }));
            self.says("GetPlanInfo", 200, json!({"planInfo":{"planName":"pro"}}));
            for path in [
                "GetCreditGrantsBalance", "auth/stripe", "GetSandUsageStatus", "usage-summary",
                "usage", "GetComplatCreditBalance", "dashboard/v2/usage-status?scope=user",
            ] {
                self.says(path, 200, json!({}));
            }
        }
        async fn read(&self, at: u64) -> (Vec<Window>, Facts) {
            let (windows, facts, _) = self
                .readers
                .cursor_read(&account(), "fixture-cursor", at, true)
                .await
                .unwrap_or_else(|problem| panic!("{problem:?}"));
            (windows, facts)
        }
    }
    fn account() -> Account {
        Account {
            provider: "cursor".into(),
            service: Provider::Cursor,
            account: Some("default".into()),
            identity: Some("abcdefabcdefabcd".into()),
            sign_in: "fixture-sign-in".into(),
            label: None,
            login: None,
            notice_card: None,
        }
    }
    fn time(at: u64) -> Value {
        json!(jiff::Timestamp::from_millisecond(at as i64).unwrap().to_string())
    }
    fn grok_bot(used: u64, reset: u64) -> Value {
        json!({"usagePercent":used,"currentPeriodStart":time(reset - 7 * DAY),
            "nextResetTimestampUtc":time(reset)})
    }

    async fn cursor_limits() -> (tempfile::TempDir, Service) {
        let home = tempfile::tempdir().unwrap();
        let setup = kuvo_setup::SetupRuntime::prepare(home.path(), "Fixture".into(), false, None)
            .await
            .unwrap()
            .start(None)
            .unwrap();
        let limits = Service::new(
            home.path().to_owned(),
            crate::usage::settings::Service::new(home.path().to_owned(), setup.handle()),
            Default::default(),
            "Fixture".into(),
            "fixture-local".into(),
        );
        (home, limits)
    }

    #[tokio::test]
    async fn usage_skips_cursor_model_pools_until_the_plan_is_known() {
        let cursor = Cursor::new().await;
        cursor.pro();
        cursor.says("GetPlanInfo", 503, json!({}));
        cursor.says("GetCurrentPeriodUsage", 200, json!({
            "enabled":true, "billingCycleEnd":AT + 20 * DAY,
            "planUsage":{"totalPercentUsed":20,"autoPercentUsed":10,"apiPercentUsed":30}
        }));
        let (windows, facts) = cursor.read(AT).await;
        assert!(facts.partial);
        assert_eq!(windows.iter().map(|w| w.id.as_str()).collect::<Vec<_>>(), ["total"]);
    }

    #[tokio::test]
    async fn usage_drops_legacy_cursor_pools_on_a_partial_merged_read() {
        let cursor = Cursor::new().await;
        cursor.pro();
        cursor.says("GetCurrentPeriodUsage", 200, json!({
            "enabled":true, "billingCycleStart":AT - DAY, "billingCycleEnd":AT + 20 * DAY,
            "planUsage":{"totalPercentUsed":20,"autoPercentUsed":10,"apiPercentUsed":30}
        }));
        let (_home, limits) = cursor_limits().await;
        let (windows, facts) = cursor.read(AT).await;
        assert_eq!(windows.iter().map(|w| w.id.as_str()).collect::<Vec<_>>(), ["total", "auto", "api"]);
        limits.observe_facts(account(), windows, Some(Facts { checked: Some(AT), ..facts }), AT).unwrap();

        let at = AT + 6 * HOUR;
        cursor.says("GetPlanInfo", 200, json!({"isMerged":true,"planInfo":{"planName":"pro"}}));
        let (windows, facts, _) = cursor.readers.cursor_read(&account(), "fixture-cursor", at, false)
            .await.unwrap();
        assert!(facts.partial);
        limits.observe_facts(account(), windows, Some(Facts { checked: Some(at), ..facts }), at).unwrap();
        let row = &limits.answer(at)["data"]["rows"][0];
        assert_eq!(row["windows"].as_array().unwrap().len(), 1, "{row}");
        assert_eq!(row["windows"][0]["id"], "total");
        assert_eq!(row["card"]["left"], 0.8);
    }

    /// A ↻ whose question about Grok Bot's limit failed hasn't learnt that the limit is gone: an
    /// unread Grok Bot limit that hasn't started over keeps the account unknown, while one that has
    /// started over leaves the account on its current Total.
    #[tokio::test]
    async fn a_refresh_that_could_not_read_grok_bot_keeps_the_account_unknown() {
        let cursor = Cursor::new().await;
        cursor.pro();
        let (_home, limits) = cursor_limits().await;
        let reset = AT + 2 * HOUR;
        let late = reset + HOUR;
        let read = grok_bot(50, reset);
        let gone = json!({"hasNonZeroIncludedLimit":false});
        for (at, status, body, tone, left, bot_started_over) in [
            (AT, 200, read, "calm", Some(50.), false),
            (AT + HOUR, 503, json!({}), "unknown", None, false),
            (late, 503, json!({}), "calm", Some(80.), true),
            (late + MINUTE, 200, grok_bot(40, late + 2 * DAY), "calm", Some(60.), false),
            (late + HOUR, 503, json!({}), "unknown", None, false),
            (late + 2 * HOUR, 200, gone, "calm", Some(80.), false),
            (late + 3 * HOUR, 503, json!({}), "calm", Some(80.), false),
        ] {
            cursor.says("GetSandUsageStatus", status, body);
            let (windows, facts) = cursor.read(at).await;
            assert_eq!(facts.partial, status != 200);
            limits
                .observe_facts(account(), windows, Some(Facts { checked: Some(at), ..facts }), at)
                .unwrap();
            let answer = limits.answer(at);
            let card = &answer["data"]["rows"][0]["card"];
            assert_eq!(card["tone"], tone, "{answer}");
            assert_eq!(card["left"].as_f64().map(|left| (left * 100.).round()), left, "{answer}");
            if bot_started_over {
                let lines = card["lines"].as_array().unwrap();
                let total = lines.iter().find(|line| line["window"] == "total").unwrap();
                assert!(total["stale"] != true, "{answer}");
                assert_eq!(total["tone"], "calm", "{answer}");
                let bot = lines.iter().find(|line| line["window"] == "grok_bot").unwrap();
                assert_eq!(bot["stale"], true, "{answer}");
                assert_eq!(bot["tone"], "unknown", "{answer}");
                assert_eq!(bot["words"][0]["text"], "Started over, not read since", "{answer}");
            }
        }
    }

    /// Only an answered call says a limit is gone. A failed one that could have held a limit the
    /// reading lacks leaves the reading partial; one that only says credits, or a limit already
    /// read elsewhere, doesn't.
    #[tokio::test]
    async fn a_cursor_reading_is_partial_only_when_a_limits_call_failed() {
        let cursor = Cursor::new().await;
        let usage = |plan: Value, spend: Value| json!({
            "enabled":true,"billingCycleStart":AT - 10 * DAY,"billingCycleEnd":AT + 20 * DAY,
            "planUsage":plan,"spendLimitUsage":spend
        });
        let total = json!({"limit":10000,"totalSpend":2000,"totalPercentUsed":20});
        let pro = usage(total.clone(), Value::Null);
        let capped = usage(total.clone(), json!({"individualLimit":5000,"individualUsed":1000}));
        let team = usage(total.clone(), json!({"limitType":"team"}));
        let requests = usage(json!({}), Value::Null);
        let named = json!({"planInfo":{"planName":"pro"}});
        let merged = json!({"isMerged":true,"planInfo":{"planName":"pro"}});
        let summary = json!({"individualUsage":{"plan":{"totalPercentUsed":20}}});
        let status = "dashboard/v2/usage-status?scope=user";
        for (usage, info, failed, partial) in [
            (&pro, &named, "", false),
            (&pro, &named, "GetSandUsageStatus", true),
            (&pro, &named, "GetCreditGrantsBalance", false),
            (&pro, &named, "auth/stripe", false),
            // Without the plan's details, whether it has a separate on-demand limit isn't known.
            (&pro, &named, "GetPlanInfo", true),
            (&capped, &named, "GetPlanInfo", false),
            (&team, &named, "", false),
            (&team, &named, "usage-summary", true),
            (&pro, &merged, "", false),
            (&pro, &merged, "GetComplatCreditBalance", false),
            (&pro, &merged, status, true),
            (&requests, &named, "", false),
            (&requests, &named, "usage-summary", true),
            // (The summary has the total too.)
            (&requests, &named, "usage", false),
        ] {
            cursor.pro();
            cursor.says("GetCurrentPeriodUsage", 200, usage.clone());
            cursor.says("GetPlanInfo", 200, info.clone());
            cursor.says("usage-summary", 200, summary.clone());
            if failed == "usage-summary" {
                cursor.says("usage", 200, json!({"gpt-4":{"numRequests":100,"maxRequestUsage":500}}));
            }
            if !failed.is_empty() {
                cursor.says(failed, 503, json!({}));
            }
            let (windows, facts) = cursor.read(AT).await;
            assert_eq!(facts.partial, partial, "{failed} failed: {usage} {info}");
            let shown = windows.iter().find(|limit| limit.id == "total").unwrap();
            assert_eq!(shown.used, 0.2, "{failed} failed: {usage} {info}");
        }
        // Every way Cursor says there's no Grok Bot limit is an answer.
        for said in [
            json!({"usesPooledEnterpriseAllowance":true,"usagePercent":5}),
            json!({"hasNonZeroIncludedLimit":false,"usagePercent":5}),
            json!({"includedLimitZero":true,"usagePercent":5}),
        ] {
            cursor.pro();
            cursor.says("GetSandUsageStatus", 200, said.clone());
            let (windows, facts) = cursor.read(AT).await;
            assert!(!facts.partial, "{said}");
            assert!(!windows.iter().any(|limit| limit.id == "grok_bot"), "{said}");
        }
    }
}

/// #5779: which of agy's models each quota window counts, from agy's own answers as agy 1.5.27
/// gave them on the Mac mini: a group's description names its models, its status lists each
/// model's label (with its thinking level) and ID. A group naming no model agy lists counts none.
#[test]
fn agys_groups_name_the_models_each_window_counts() {
    use serde_json::json;
    let summary = json!({"response":{"groups":[
        {"displayName":"Gemini Models","description":"Models within this group: Gemini 4 Neon, Gemini 4 Carbon, Orchestrator (Neon)",
         "buckets":[{"bucketId":"gemini-weekly","window":"weekly","remainingFraction":0.1168623,"resetTime":"2026-12-12T22:23:57Z"},
                    {"bucketId":"gemini-5h","window":"5h","remainingFraction":1,"resetTime":"2026-12-09T19:17:24Z"}]},
        {"displayName":"Claude and GPT models","description":"Models within this group: Claude Opus 5.5",
         "buckets":[{"bucketId":"3p-weekly","window":"weekly","remainingFraction":0.94261146,"resetTime":"2026-12-16T13:46:07Z"}]},
        {"displayName":"Gemini 4 Argon","description":"Models within this group: Gemini 4 Argon",
         "buckets":[{"bucketId":"argon-7d","window":"weekly","remainingFraction":1}]},
        {"displayName":"Unnamed","buckets":[{"bucketId":"other-5h","remainingFraction":1}]}
    ]}});
    let config = |label: &str, id: &str| json!({"label":label,"modelId":id,"quotaInfo":{"remainingFraction":0.1168623}});
    let status = json!({"userStatus":{"cascadeModelConfigData":{"clientModelConfigs":[
        config("Gemini 4 Neon (High)", "gemini-4-neon-high"), config("Gemini 4 Neon (Low)", "gemini-4-neon-low"),
        config("Gemini 4 Carbon (Medium)", "gemini-4-carbon-medium"), config("Orchestrator (Neon)", "gemini-pro-orchestrator-neon"),
        config("Gemini 4 Neonish (High)", "not-in-a-group"), config("Claude Opus 5.5 (High)", "claude-opus-5-5-high"),
        config("Gemini 4 Argon (High)", "gemini-4-argon-high")
    ]}}});
    let pools = super::google::antigravity_pools(&[summary], &status);
    let gemini = vec!["gemini-4-carbon-medium", "gemini-4-neon-high", "gemini-4-neon-low", "gemini-pro-orchestrator-neon"];
    assert_eq!(pools["gemini-weekly"], gemini);
    assert_eq!(pools["gemini-5h"], gemini);
    assert_eq!(pools["3p-weekly"], vec!["claude-opus-5-5-high"]);
    assert_eq!(pools["argon-weekly"], vec!["gemini-4-argon-high"]);
    assert!(!pools.contains_key("other-5h"));
    assert!(super::google::antigravity_pools(&[json!({"groups":[]})], &status).is_empty());
}

/// #5305, on a real computer with Antigravity signed in and idle (not run by default): a ↻'s read
/// through agy itself. agy is opened with a conversation and nothing sent, its own server read,
/// then closed, and its conversations and their folders are as they were. agy runs in its own
/// Antigravity folder with its own sign-in (Kuvo never reads it); its holder and Kuvo's own files
/// are in a folder of the test's.
///
/// `KUVO_TEST_REAL_AGY_HOLDER=<built kuvo-box> cargo test … -- --ignored a_refresh_reads_idle_agy`
#[tokio::test]
#[ignore = "real agy and its sign-in on this computer"]
async fn a_refresh_reads_idle_agy_and_leaves_its_conversations_as_they_were() {
    use kuvo_agents::{accounts::AgentKind, roster::Factory};
    let holder = std::path::PathBuf::from(std::env::var("KUVO_TEST_REAL_AGY_HOLDER").expect("KUVO_TEST_REAL_AGY_HOLDER"));
    let personal = std::path::PathBuf::from(std::env::var("HOME").unwrap());
    let folder = personal.join(".kuvo-code/agents/antigravity");
    let profile = folder.join("profile");
    let acp = profile.join("antigravity-acp");
    let listed = |name: &str| {
        let mut names = std::fs::read_dir(acp.join(name)).unwrap().flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned()).collect::<Vec<_>>();
        names.sort();
        names
    };
    let (conversations, brain) = (listed("conversations"), listed("brain"));
    let scratch = tempfile::tempdir().unwrap();
    let home = kuvo_store::home::Home::new(scratch.path().join(".kuvo-code")).unwrap();
    std::fs::create_dir_all(home.root().join("agents")).unwrap();
    let record: AgentAccount = serde_json::from_value(serde_json::json!({"kind":"antigravity","id":"default"})).unwrap();
    let agent = kuvo_agents::acp::AcpFactory::new(AgentKind::Antigravity, home.clone(), holder, None)
        .create(&record, Some(folder.clone()))
        .unwrap();
    let readers = Readers {
        kuvo: home.root().to_owned(),
        root: home.root().join("agents"),
        personal: personal.clone(),
        accounts: Accounts::for_home(&home),
        env: std::env::vars_os().collect(),
        client: reqwest::Client::new(),
        fixture: None,
        isolated: false,
        cursor: Default::default(),
        antigravity: Default::default(),
        agents: Default::default(),
    };
    let account = Account {
        provider: "antigravity".into(),
        service: Provider::Antigravity,
        account: Some("default".into()),
        label: None,
        identity: None,
        sign_in: "real".into(),
        login: None,
        notice_card: None,
    };
    let at = now();
    // (Idle: nothing to read without opening it.)
    let idle = readers.google_read(&account, &profile, at).await;
    assert!(matches!(&idle, Err(p) if p.reason == Some(ProblemReason::NoSource)), "{:?}", idle.map(|(w, ..)| w.len()));
    let (windows, facts, who) = readers
        .google_read_opening(|| agent.open_for_usage(), &account, &profile, at)
        .await
        .expect("a reading through agy");
    // (#5781: agy says who the account is, hashed here as every account's identity is.)
    let who = who.expect("agy says who the account is");
    assert!(who.len() == 16 && who.bytes().all(|b| b.is_ascii_hexdigit()), "{who}");
    for w in &windows {
        eprintln!("{}: {:.0}% used, resets {:?}, read {}", w.title(), w.used * 100., w.resets_at, w.read);
    }
    eprintln!("plan {:?}, models per window {:?}", facts.plan, facts.pool_models);
    assert!(windows.iter().any(|w| w.id == "gemini-weekly"));
    assert!(windows.iter().all(|w| w.read >= at));
    // (agy ended with its conversation: nothing of it runs on.)
    let running = std::process::Command::new("ps").args(["-axww", "-o", "command="]).output().unwrap();
    let running = String::from_utf8_lossy(&running.stdout);
    assert!(!running.lines().any(|line| line.contains(" hold ") && line.contains(&scratch.path().to_string_lossy().into_owned())),
        "its holder still runs");
    assert_eq!(listed("conversations"), conversations, "agy's conversations as they were");
    assert_eq!(listed("brain"), brain, "and their folders");
}
