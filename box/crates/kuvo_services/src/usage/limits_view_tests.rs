use super::*;
use crate::usage::{
    limits::Account,
    plan_facts::{Balance, Facts, Problem, Unit},
    readings::Trail,
};
const NOW: u64 = 1_794_916_800_000;

pub(super) fn window(id: &str, minutes: u32, used: f64, read: u64, reset: Option<u64>) -> Window {
    Window {
        id: id.into(),
        minutes: Some(minutes),
        used,
        read,
        resets_at: reset,
        source: Source::Usage,
        model: None,
        name: None,
        amount: None,
    }
}
pub(super) fn member(name: &str, windows: Vec<Window>, facts: Facts) -> Member {
    let window_order = windows.iter().map(|w| w.id.clone()).collect();
    let trails = windows
        .into_iter()
        .map(|w| (w.id.clone(), Trail::new(w).unwrap()))
        .collect();
    Member {
        computer: name.into(),
        name: name.into(),
        here: name == "Studio",
        away: false,
        away_at: None,
        entry: Entry {
            account: Account {
                provider: "claude-code".into(),
                service: Provider::Claude,
                account: Some("default".into()),
                label: None,
                identity: Some("0123456789abcdef".into()),
                sign_in: "fixture".into(),
                login: None,
                notice_card: None,
            },
            facts,
            trails,
            window_order,
            notices: vec![],
            partial_missing: BTreeSet::new(),
            refusals: 0,
            borrowed_until: None,
        },
    }
}
pub(super) fn usage(m: &Member, at: u64) -> Value {
    display(&m.entry, std::slice::from_ref(m), at)
}

#[test]
pub(super) fn usage_names_percentage_meters_and_keeps_their_own_readings() {
    let mut sonnet = window("sonnet", 10080, 0.95, NOW - MINUTE, Some(NOW + 10 * MINUTE));
    sonnet.model = Some("Sonnet".into());
    let mut premium = window(
        "premium",
        43200,
        0.425,
        NOW - MINUTE,
        Some(NOW + 10 * MINUTE),
    );
    premium.name = Some("Premium requests".into());
    let m = member(
        "Studio",
        vec![
            window("five", 300, 0.425, NOW - MINUTE, Some(NOW + 10 * MINUTE)),
            window("weekly", 10080, 0.71, NOW - MINUTE, Some(NOW + 10 * MINUTE)),
            sonnet,
            window("monthly", 43200, 0.70, NOW - MINUTE, None),
            premium,
        ],
        Facts::default(),
    );
    let data = usage(&m, NOW);
    assert_eq!(data["computers"], json!([{"name":"Studio","here":true}]));
    let meters = data["meters"].as_array().unwrap();
    assert_eq!(
        meters
            .iter()
            .map(|m| (&m["title"], &m["value"], &m["level"]))
            .collect::<Vec<_>>(),
        vec![
            (&json!("5-hour"), &json!("43%"), &json!("calm")),
            (&json!("Weekly"), &json!("71%"), &json!("near")),
            (&json!("Sonnet · Weekly"), &json!("95%"), &json!("over")),
            (&json!("Monthly"), &json!("70%"), &json!("calm")),
            (&json!("Premium requests"), &json!("43%"), &json!("calm"))
        ]
    );
    assert_eq!(meters[0]["share"], 0.425);
    assert_eq!(meters[0]["freshForMs"], 10 * MINUTE);
    assert!(meters.iter().all(|m| m["readAt"] == NOW - MINUTE));
    assert_eq!(meters[0]["resetsAt"], NOW + 10 * MINUTE);
    assert!(meters[3].get("resetsAt").is_none());
}

#[test]
pub(super) fn merged_meters_show_only_the_computers_that_read_them() {
    let studio = member(
        "Studio",
        vec![
            window(
                "five",
                300,
                0.425,
                NOW - 3 * MINUTE,
                Some(NOW + 10 * MINUTE),
            ),
            window(
                "weekly",
                10080,
                0.425,
                NOW - MINUTE,
                Some(NOW + 10 * MINUTE),
            ),
        ],
        Facts::default(),
    );
    let build = member(
        "Build",
        vec![
            window("primary", 300, 0.83, NOW, Some(NOW + 10 * MINUTE)),
            window(
                "secondary",
                10080,
                0.425,
                NOW - 2 * MINUTE,
                Some(NOW + 10 * MINUTE),
            ),
        ],
        Facts::default(),
    );
    // These are the two winning accepted observations after account merge.
    let mut merged = studio.entry.clone();
    merged.trails.remove("five");
    merged
        .trails
        .insert("primary".into(), build.entry.trails["primary"].clone());
    merged.window_order = vec!["primary".into(), "weekly".into()];
    let view = display(&merged, &[studio, build], NOW);
    assert_eq!(
        view["computers"],
        json!([{"name":"Build","here":false},{"name":"Studio","here":true}])
    );
    assert_eq!(view["meters"][0]["value"], "83%");
    assert_eq!(view["meters"][0]["readAt"], NOW);
    assert_eq!(view["meters"][1]["readAt"], NOW - MINUTE);
    assert_eq!(view["meters"].as_array().unwrap().len(), 2);
}

#[test]
pub(super) fn overdue_reset_never_displays_the_old_percentage_as_current() {
    let m = member(
        "Studio",
        vec![window("five", 300, 0.425, NOW - MINUTE, Some(NOW))],
        Facts::default(),
    );
    assert_eq!(usage(&m, NOW - 1)["meters"][0]["freshForMs"], 1);
    let meter = &usage(&m, NOW)["meters"][0];
    assert_eq!(meter["value"], "0%");
    assert_eq!(meter["share"], 0.0);
    assert!(meter.get("resetsAt").is_none());
    assert_eq!(meter["freshForMs"], 0);
    assert_eq!(
        meter["resetLabels"][0]["words"],
        "Reset · waiting for a reading"
    );
    let (_, row) = super::super::project(&m.entry, "fixture", "Studio", NOW);
    assert_eq!(row["windows"][0]["used"], 0.0);
    assert_eq!(row["windows"][0]["expired"], true);
    assert_eq!(row["windows"][0]["title"], "Session");
    assert!(row["rings"].get("short").is_none());
}

#[test]
pub(super) fn stale_away_or_failed_meter_uses_its_own_freshness() {
    for minutes in [15, 29, 30, 31] {
        let m = member(
            "Studio",
            vec![window("five", 300, 0.425, NOW - minutes * MINUTE, None)],
            Facts {
                checked: Some(NOW),
                ..Default::default()
            },
        );
        assert_eq!(
            usage(&m, NOW)["meters"][0]["freshForMs"],
            30u64.saturating_sub(minutes) * MINUTE
        );
    }
    let mut m = member(
        "Build",
        vec![window("five", 300, 0.425, NOW - MINUTE, None)],
        Facts::default(),
    );
    m.away_at = Some(NOW + MINUTE);
    assert_eq!(usage(&m, NOW)["meters"][0]["freshForMs"], MINUTE);
    m.away = true;
    assert_eq!(usage(&m, NOW)["meters"][0]["freshForMs"], 0);
    m.away = false;
    m.entry.facts.problem = Some(Problem::failed(ProblemReason::Timeout, "PRIVATE_ERROR"));
    m.entry.refusals = 1;
    assert_eq!(usage(&m, NOW)["meters"][0]["freshForMs"], MINUTE);
    m.entry.refusals = 2;
    assert_eq!(usage(&m, NOW)["meters"][0]["freshForMs"], 0);
    m.entry.refusals = 1;
    m.entry.facts.problem = Some(Problem::new(ProblemKind::RateLimited, "PRIVATE_ERROR"));
    assert_eq!(usage(&m, NOW)["meters"][0]["freshForMs"], MINUTE);
    m.entry.facts.problem = Some(Problem::new(ProblemKind::Expired, "PRIVATE_ERROR"));
    assert_eq!(usage(&m, NOW)["meters"][0]["freshForMs"], 0);
}

#[test]
pub(super) fn display_status_hides_private_maker_errors_and_handles_ended_or_absent_plans() {
    for (kind, words) in [
        (
            ProblemKind::Failed,
            "Couldn’t read limits. Check the connection, then try again.",
        ),
        (
            ProblemKind::Expired,
            "Sign-in expired on Build. Sign in again in Settings, under Build › Accounts.",
        ),
        (
            ProblemKind::Unreadable,
            "Can’t read limits. Check the sign-in under Accounts.",
        ),
        (
            ProblemKind::RateLimited,
            "The provider paused readings. Kuvo will try again.",
        ),
    ] {
        let m = member(
            "Build",
            vec![],
            Facts {
                problem: Some(Problem::new(kind, "PRIVATE_ERROR")),
                ..Default::default()
            },
        );
        let view = usage(&m, NOW);
        assert_eq!(view["status"], json!({"words":words,"warning":true}));
        assert_eq!(view["meters"], json!([]));
        assert!(!view.to_string().contains("PRIVATE_ERROR"));
    }
    let waiting = member("Studio", vec![], Facts::default());
    assert_eq!(
        usage(&waiting, NOW)["status"]["words"],
        "Waiting for the first reading."
    );
    let checked = member(
        "Studio",
        vec![],
        Facts {
            checked: Some(NOW),
            ..Default::default()
        },
    );
    assert_eq!(
        usage(&checked, NOW)["status"]["words"],
        "No limits reported."
    );
    let ended = member(
        "Studio",
        vec![window("five", 300, 0.425, NOW - MINUTE, None)],
        Facts {
            checked: Some(NOW),
            problem: Some(Problem::new(ProblemKind::Ended, "PRIVATE_ERROR")),
            ..Default::default()
        },
    );
    let view = usage(&ended, NOW);
    assert_eq!(
        view["status"],
        json!({"words":"Plan ended.","warning":false})
    );
    assert_eq!(view["meters"], json!([]));
    assert_eq!(view["updatedAt"], NOW);
}

#[test]
fn an_unread_duplicate_cannot_hide_a_failed_sign_in() {
    use crate::usage::plan_facts::{Problem, ProblemReason};
    let expired = member(
        "Build",
        vec![],
        Facts {
            checked: Some(NOW),
            problem: Some(Problem::new(ProblemKind::Expired, "refused")),
            ..Default::default()
        },
    );
    let unread = member("Studio", vec![], Facts::default());
    let members = [unread, expired];
    let mut entry = members[0].entry.clone();
    entry.facts = merged_facts(&members);
    let view = display(&entry, &members, NOW);
    assert_eq!(view["problemOn"]["name"], "Build");
    assert_eq!(
        view["status"]["words"],
        "Sign-in expired on Build. Sign in again in Settings, under Build › Accounts."
    );
    for (reason, words) in [
        (
            ProblemReason::Connection,
            "Couldn't reach Grok Build's usage reader.",
        ),
        (
            ProblemReason::Timeout,
            "Grok Build's usage reader took too long to answer.",
        ),
        (
            ProblemReason::InvalidResponse,
            "Grok Build's usage reader returned an answer Kuvo couldn't read.",
        ),
        (
            ProblemReason::RequestRefused,
            "Grok Build's usage reader refused the request (HTTP 503).",
        ),
        (
            ProblemReason::NoSource,
            "Antigravity's usage is read only while it runs.",
        ),
    ] {
        let m = member(
            "Studio",
            vec![],
            Facts {
                checked: Some(NOW),
                problem: Some(Problem::failed(reason, words)),
                ..Default::default()
            },
        );
        assert_eq!(usage(&m, NOW)["status"]["words"], words);
        let (_, mut row) = super::super::project(&m.entry, "studio", "Studio", NOW);
        row["usage"] = usage(&m, NOW);
        assert_eq!(card(&m.entry, &row, NOW, 1, 1, &Beside::default())["note"], words);
    }
}

#[test]
pub(super) fn capped_credits_and_extras_draw_meters_without_time_windows() {
    let m = member(
        "Studio",
        vec![],
        Facts {
            checked: Some(NOW - MINUTE),
            balance: Some(Balance {
                left: 20.,
                limit: Some(100.),
                unit: Unit::Usd,
            }),
            extras: vec![Extra::Capped {
                id: "monthly".into(),
                name: "Monthly spend".into(),
                amount: 45.,
                limit: 50.,
                unit: Unit::Usd,
                resets_at: Some(NOW + 60 * MINUTE),
            }],
            ..Default::default()
        },
    );
    let view = usage(&m, NOW);
    assert!(view.get("status").is_none());
    assert_eq!(view["updatedAt"], NOW - MINUTE);
    let meters = view["meters"].as_array().unwrap();
    assert_eq!(meters.len(), 2);
    assert_eq!(meters[0]["title"], "Credits");
    assert_eq!(meters[0]["value"], "80%");
    assert_eq!(meters[0]["level"], "near");
    assert_eq!(meters[1]["title"], "Monthly spend");
    assert_eq!(meters[1]["value"], "90%");
    assert_eq!(meters[1]["level"], "over");
    assert_eq!(meters[1]["resetsAt"], NOW + 60 * MINUTE);
    let (_, row) = super::super::project(&m.entry, "fixture", "Studio", NOW);
    assert_eq!(row["rings"], json!({}));
    assert_eq!(row["level"], "over");
}

#[test]
pub(super) fn reset_countdowns_round_up_across_hour_day_and_dst_boundaries() {
    let hour = 60 * MINUTE;
    let day = 24 * hour;
    for (span, words) in [
        (hour - MINUTE - 1, Some("resets in 59 min")),
        (hour - 1, Some("resets in 1 h")),
        (hour, Some("resets in 1 h")),
        (hour + 1, Some("resets in 2 h")),
        (2 * hour - MINUTE, Some("resets in 2 h")),
        (day - 1, Some("resets in 24 h")),
        (day, None),
        (day + 1, None),
    ] {
        assert_eq!(
            labels(Some(NOW + span), NOW, NOW)
                .first()
                .map(|x| x.words.as_str()),
            words
        );
    }
    assert_eq!(
        serde_json::to_value(labels(Some(NOW + day), NOW, NOW + 1)).unwrap(),
        json!([{"at":NOW+1,"words":"resets in 24 h"}])
    );
    let at = |s: &str| s.parse::<jiff::Timestamp>().unwrap().as_millisecond() as u64;
    let before = at("2026-03-08T01:30:00-05:00");
    let after = at("2026-03-08T04:29:00-04:00");
    assert_eq!(
        serde_json::to_value(labels(Some(after), before, before)).unwrap(),
        json!([{"at":before,"words":"resets in 2 h"}])
    );
}
#[test]
pub(super) fn rings_use_the_plan_pool_and_expiry_not_a_model_or_the_old_amount() {
    use crate::usage::plan_facts::Amount;
    let short = |id, used| window(id, 300, used, NOW - MINUTE, Some(NOW + 10 * MINUTE));
    let long = |id, used| window(id, 10080, used, NOW - MINUTE, Some(NOW + 60 * MINUTE));
    let project = |service, windows, facts| {
        let mut m = member("Studio", windows, facts);
        m.entry.account.service = service;
        super::super::project(&m.entry, "fixture", "Studio", NOW).1
    };
    let mut spark = short("spark_primary", 0.95);
    spark.model = Some("Spark".into());
    let row = project(
        Provider::Codex,
        vec![spark, short("primary", 0.2), long("secondary", 0.75)],
        Facts::default(),
    );
    assert_eq!(row["rings"]["short"]["window"], "primary");
    assert_eq!(row["rings"]["long"]["window"], "secondary");
    assert_eq!(row["bar"], "long");
    assert_eq!(row["level"], "near");
    for (first, second, expected) in [
        (0.95, 0.1, "short"),
        (0.5, 0.5, "short"),
        (0.3, 0.8, "long"),
    ] {
        let row = project(
            Provider::Claude,
            vec![short("five_hour", first), long("seven_day", second)],
            Facts::default(),
        );
        assert_eq!(row["bar"], expected);
    }
    let one = project(
        Provider::Claude,
        vec![long("seven_day", 0.1)],
        Facts::default(),
    );
    assert_eq!(one["rings"].as_object().unwrap().len(), 1);
    assert_eq!(one["bar"], "long");
    assert_eq!(one["level"], "calm");
    let empty = project(Provider::Claude, vec![], Facts::default());
    assert_eq!(empty["rings"], json!({}));
    assert!(empty.get("bar").is_none() && empty.get("level").is_none());
    let mut expired = short("five_hour", 0.95);
    expired.resets_at = Some(NOW);
    let mut searches = window("searches", 300, 0.97, NOW - MINUTE, Some(NOW - 1));
    searches.minutes = None;
    searches.name = Some("Web searches".into());
    searches.amount = Some(Amount {
        used: 97.,
        limit: 100.,
        unit: Unit::Requests,
    });
    let row = project(
        Provider::Claude,
        vec![expired, long("seven_day", 0.75), searches],
        Facts::default(),
    );
    assert!(row["rings"].get("short").is_none());
    assert_eq!(row["bar"], "long");
    let windows = row["windows"].as_array().unwrap();
    for expired in windows.iter().filter(|w| w["expired"] == true) {
        assert_eq!(expired["used"], 0);
        assert_eq!(expired["level"], "calm");
        assert!(expired.get("resetsAt").is_none() && expired.get("amount").is_none());
    }
    assert_eq!(windows.iter().filter(|w| w["expired"] == true).count(), 2);
    let pool = |id: &str, name: &str, min, used| {
        let mut w = window(id, min, used, NOW - MINUTE, Some(NOW + 60 * MINUTE));
        w.name = Some(name.into());
        w
    };
    let ag = project(
        Provider::Antigravity,
        vec![
            pool("gemini-5h", "Gemini · 5-hour", 300, 0.6),
            pool("gemini-weekly", "Gemini · Weekly", 10080, 0.2),
            pool("3p-5h", "Claude and GPT · 5-hour", 300, 0.1),
            pool("3p-weekly", "Claude and GPT · Weekly", 10080, 0.85),
        ],
        Facts::default(),
    );
    assert_eq!(ag["rings"]["short"]["window"], "3p-5h");
    assert_eq!(ag["rings"]["long"]["window"], "3p-weekly");
    let mut searches = window("web_search", 43200, 0.99, NOW - MINUTE, Some(NOW + MINUTE));
    searches.name = Some("Web searches".into());
    let zai = project(
        Provider::Zai,
        vec![short("session", 0.2), long("weekly", 0.3), searches],
        Facts::default(),
    );
    assert_eq!(zai["rings"]["short"]["window"], "session");
    assert_eq!(zai["rings"]["long"]["window"], "weekly");
    let mut key = window("key", 300, 0.2, NOW, None);
    key.minutes = None;
    key.name = Some("Key limit".into());
    let key_row = project(Provider::Openrouter, vec![key], Facts::default());
    assert_eq!(key_row["rings"]["long"]["window"], "key");
    for (balance, expected) in [(80., "calm"), (25., "near"), (4., "over")] {
        let r = project(
            Provider::Openrouter,
            vec![],
            Facts {
                balance: Some(Balance {
                    left: balance,
                    limit: Some(100.),
                    unit: Unit::Usd,
                }),
                ..Default::default()
            },
        );
        assert_eq!(r["rings"], json!({}));
        assert_eq!(r["level"], expected);
    }
    let unbounded = project(
        Provider::Openrouter,
        vec![],
        Facts {
            balance: Some(Balance {
                left: 10.,
                limit: None,
                unit: Unit::Usd,
            }),
            ..Default::default()
        },
    );
    assert!(unbounded.get("level").is_none());
    let calm = project(
        Provider::Codex,
        vec![long("secondary", 0.1)],
        Facts {
            balance: Some(Balance {
                left: 1.,
                limit: Some(100.),
                unit: Unit::Credits,
            }),
            ..Default::default()
        },
    );
    assert_eq!(calm["level"], "calm");
}

#[test]
pub(super) fn known_service_and_window_names_are_projected_by_the_resident() {
    let cases = [
        (Provider::Claude, true, "Claude", "Session", 300),
        (Provider::Codex, true, "Codex", "Weekly", 10080),
        (Provider::Codex, false, "ChatGPT", "8-hour", 480),
        (Provider::Grok, true, "Grok", "6-day", 8640),
        (Provider::Grok, false, "SuperGrok", "Weekly", 10080),
        (Provider::Cursor, true, "Grok Build", "Monthly", 43200),
        (Provider::Antigravity, true, "Antigravity", "Session", 300),
        (Provider::Copilot, false, "Copilot", "Monthly", 43200),
        (Provider::Openrouter, false, "OpenRouter", "Monthly", 43200),
        (Provider::Zai, false, "Z.ai", "Session", 300),
        (Provider::Opencode, false, "OpenCode Go", "Monthly", 44640),
        (Provider::Ollama, false, "Ollama", "Limit", 1),
    ];
    for (service, native, name, window_name, minutes) in cases {
        let mut m = member(
            "Studio",
            vec![window("window", minutes, 0.1, NOW, None)],
            Facts::default(),
        );
        m.entry.account.provider = service.name().into();
        m.entry.account.service = service;
        m.entry.account.account = native.then(|| "default".into());
        let (account, row) = super::super::project(&m.entry, "fixture", "Studio", NOW);
        assert_eq!(account["title"], row["title"]);
        assert_eq!(row["service"], json!(m.entry.account.service));
        assert!(pin_allowed(&row));
        assert_eq!(row["windows"][0]["title"], window_name);
        let card = card(&m.entry, &row, NOW, 1, 1, &Beside::default());
        let card_name = if native { row["shortName"].as_str().unwrap().to_owned() } else { format!("{name} 1") };
        assert_eq!(card["name"], card_name);
    }
}
#[test]
pub(super) fn cursor_extras_are_from_the_newest_successful_read_and_ended_plan_hides_old_rings() {
    let cursor = |name: &str, facts: Facts, windows: Vec<Window>| {
        let mut given = member(name, windows, facts);
        given.entry.account.provider = "cursor".into();
        given.entry.account.service = Provider::Cursor;
        given
    };
    let extra = Extra::Spent {
        id: "on_demand".into(),
        name: "On-demand".into(),
        amount: 43.0,
        unit: Unit::Usd,
        resets_at: None,
    };
    let kept = cursor(
        "Studio",
        Facts {
            checked: Some(NOW - MINUTE),
            extras: vec![extra.clone()],
            ..Default::default()
        },
        vec![],
    );
    let empty = cursor(
        "Build",
        Facts {
            checked: Some(NOW),
            ..Default::default()
        },
        vec![],
    );
    assert!(
        merged_facts(&[kept.clone(), empty.clone()])
            .extras
            .is_empty()
    );
    let mut latest = empty.clone();
    latest.entry.facts.extras = vec![extra.clone()];
    assert_eq!(
        merged_facts(&[kept.clone(), latest]).extras,
        vec![extra.clone()]
    );
    let mut failed = empty.clone();
    failed.entry.facts.problem = Some(Problem::new(ProblemKind::Failed, "Unavailable"));
    assert_eq!(merged_facts(&[kept, failed]).extras, vec![extra]);
    let mut old = cursor(
        "Studio",
        Facts {
            checked: Some(NOW - MINUTE),
            problem: Some(Problem::new(ProblemKind::RateLimited, "Held")),
            ..Default::default()
        },
        vec![window(
            "total",
            43200,
            0.3,
            NOW - MINUTE,
            Some(NOW + MINUTE),
        )],
    );
    let ended = cursor(
        "Build",
        Facts {
            checked: Some(NOW),
            problem: Some(Problem::new(
                ProblemKind::Ended,
                "Its Grok Build plan isn't active now.",
            )),
            ..Default::default()
        },
        vec![],
    );
    old.entry.facts = merged_facts(&[old.clone(), ended]);
    let (_, row) = super::super::project(&old.entry, "studio", "Studio", NOW);
    assert_eq!(row["ended"], true);
    assert_eq!(row["windows"], json!([]));
    assert_eq!(row["rings"], json!({}));
    assert!(row.get("level").is_none());
    assert!(
        crate::usage::plan_tool_words::describe("Studio", &json!([row]), NOW, None)
            .contains("its plan has ended")
    );
}

fn rail(rows: &[Value]) -> Vec<Value> {
    super::rail(rows, &serde_json::Map::new())
}

fn railed_row(id: &str, name: &str, left: f64, ringed: bool) -> Value {
    let rings = if ringed {
        json!({"short":{"used":1.0-left}})
    } else {
        json!({})
    };
    let mut row = json!({"id":id,"agent":"claude","windows":[{"id":"five_hour"}],"boxes":[{"here":true}],"rings":rings,"card":{"title":format!("Claude · {name}"),"name":name}});
    if ringed {
        row["card"]["tone"] = json!("calm");
        row["card"]["left"] = json!(left);
    } else {
        row["card"]["tone"] = json!("unknown");
    }
    row
}

#[test]
pub(super) fn an_agent_with_two_or_more_accounts_shares_one_ring_led_by_the_closest_to_its_limit() {
    let one = rail(&[railed_row("a", "Work", 0.6, true)]);
    assert_eq!(one.len(), 1);
    assert_eq!(one[0]["rows"], json!(["a"]));
    assert_eq!(one[0]["title"], "Claude · Work");
    assert!(one[0].get("count").is_none() && one[0].get("strip").is_none());

    for ids in [
        vec!["a", "b"],
        vec!["a", "b", "c"],
        vec!["a", "b", "c", "d"],
    ] {
        let rows = ids
            .iter()
            .enumerate()
            .map(|(n, id)| railed_row(id, &format!("Account {n}"), [0.6, 0.1, 0.4, 0.5][n], true))
            .collect::<Vec<_>>();
        let items = rail(&rows);
        assert_eq!(items.len(), 1, "{} accounts share one ring", ids.len());
        let item = &items[0];
        assert_eq!(item["title"], "Claude");
        assert_eq!(item["count"], ids.len());
        assert_eq!(
            item["ring"], "b",
            "the ring is the account closest to its limit"
        );
        assert_eq!(item["selected"], "b");
        let strip = item["strip"].as_array().unwrap();
        assert_eq!(strip.len(), ids.len(), "the card lists every account");
        assert_eq!(strip[0]["row"], "b");
        assert_eq!(item["rows"].as_array().unwrap().len(), ids.len());
    }

    let unread = rail(&[
        railed_row("a", "Work", 0.1, false),
        railed_row("b", "Home", 0.5, true),
    ]);
    assert_eq!(
        unread[0]["ring"], "b",
        "an account with no ring yet doesn't lead it"
    );
    assert_eq!(unread[0]["strip"][1]["row"], "a");
    assert_eq!(unread[0]["summary"], "1 of 2 fine");
}

#[test]
fn a_reading_older_than_its_window_does_not_create_a_current_ring() {
    let m = member(
        "Studio",
        vec![window(
            "five",
            300,
            0.99,
            NOW - 301 * MINUTE,
            Some(NOW + MINUTE),
        )],
        Facts::default(),
    );
    let (_, row) = super::super::project(&m.entry, "fixture", "Studio", NOW);
    assert!(row["rings"].as_object().unwrap().is_empty(), "{row}");
}

#[test]
fn a_card_and_its_lines_use_the_existing_as_of_threshold() {
    let member = member(
        "Studio",
        vec![window("five", 300, 0.6, NOW, None)],
        Facts::default(),
    );
    for (elapsed, stale) in [(CURRENT - 1, false), (CURRENT, true)] {
        let at = NOW + elapsed;
        let card = reading_card(&member, at);
        assert_eq!(card.get("stale"), stale.then(|| &Value::Bool(true)));
        assert_eq!(
            card["lines"][0].get("stale"),
            stale.then(|| &Value::Bool(true))
        );
        assert_eq!(card.get("asOf").is_some(), stale);
        // (Its numbers say when they were read, beside the card's ↻, current or old: an old
        // line says how old itself, and released clients still read `asOf`.)
        assert_eq!(
            card.get("updated"),
            Some(&json!([{ "text": "Updated ", "at": NOW, "as": "ago", "tone": "faint" }]))
        );
    }
}

#[test]
fn card_as_of_uses_the_newest_valid_reading_not_the_expired_window() {
    let m = member(
        "Studio",
        vec![
            window("five", 300, 1., NOW - MINUTE, Some(NOW)),
            window(
                "weekly",
                10080,
                0.18,
                NOW - 60 * MINUTE,
                Some(NOW + 60 * MINUTE),
            ),
        ],
        Facts::default(),
    );
    let card = reading_card(&m, NOW);
    assert_eq!(
        card["asOf"],
        json!([{
            "text":"as of ", "at":NOW - 60 * MINUTE, "as":"time", "tone":"faint"
        }])
    );
    assert_eq!(card["stale"], true);
    assert_eq!(card["line"], "weekly");
}

#[test]
fn menu_rings_reuse_the_card_for_here_and_peer_accounts() {
    let menu = crate::limits_menu::MenuLimits::default();
    let mut rows = vec![];
    for (key, name, here) in [("studio", "Studio", true), ("build", "Build", false)] {
        let m = member(
            name,
            vec![
                window("five", 300, 0.8, NOW, Some(NOW + MINUTE)),
                window("weekly", 10080, 1., NOW, Some(NOW + 60 * MINUTE)),
            ],
            Facts::default(),
        );
        let (_, mut row) = super::super::project(&m.entry, key, name, NOW);
        row["boxes"][0]["here"] = json!(here);
        row["usage"] = usage(&m, NOW);
        row["card"] = card(&m.entry, &row, NOW, 1, 1, &Beside::default());
        rows.push(row);
    }
    menu.publish(&rows, NOW);
    let rings = menu.rings();
    for (key, here, row) in [("studio", true, &rows[0]), ("build", false, &rows[1])] {
        let shown = rings.iter().find(|r| r.on(key, here)).unwrap();
        let actual = serde_json::to_value(&shown.rings).unwrap();
        assert_eq!(actual["tone"], row["card"]["tone"]);
        assert_eq!(actual["short"]["level"], "near");
        assert_eq!(actual["short"]["tone"], "calm");
        assert_eq!(actual["long"]["tone"], "danger");
        for (span, reset) in [("short", NOW + MINUTE), ("long", NOW + 60 * MINUTE)] {
            let zone = jiff::tz::TimeZone::system();
            let now = jiff::Timestamp::from_millisecond(NOW as i64)
                .unwrap()
                .to_zoned(zone.clone());
            let reset = jiff::Timestamp::from_millisecond(reset as i64)
                .unwrap()
                .to_zoned(zone);
            let expected = reset
                .strftime(if reset.date() == now.date() {
                    "%H:%M"
                } else {
                    "%a %H:%M"
                })
                .to_string();
            assert_eq!(actual[span]["reset"], expected);
        }
        assert_eq!(actual["reset"], actual["long"]["reset"]);
    }
}

#[test]
fn menu_does_not_borrow_another_windows_reset() {
    let m = member(
        "Studio",
        vec![
            window("five", 300, 0.95, NOW, None),
            window("weekly", 10080, 0.2, NOW, Some(NOW + 60 * MINUTE)),
        ],
        Facts::default(),
    );
    let (_, mut row) = super::super::project(&m.entry, "studio", "Studio", NOW);
    row["usage"] = usage(&m, NOW);
    row["card"] = card(&m.entry, &row, NOW, 1, 1, &Beside::default());
    let menu = crate::limits_menu::MenuLimits::default();
    menu.publish(&[row], NOW);
    let rows = menu.rings();
    let actual = serde_json::to_value(&rows[0].rings).unwrap();
    assert_eq!(actual["short"]["tone"], "warning");
    assert!(actual["short"].get("reset").is_none());
    assert!(actual["long"]["reset"].is_string());
    assert!(actual.get("reset").is_none());
}

/// A window read four times ten minutes apart, `used` at each, its last now: a pace the card can
/// estimate from.
fn paced(id: &str, minutes: u32, used: [f64; 4], reset: u64) -> Trail {
    let mut trail =
        Trail::new(window(id, minutes, used[0], NOW - 30 * MINUTE, Some(reset))).unwrap();
    for (step, used) in used.into_iter().enumerate().skip(1) {
        let read = NOW - (30 - 10 * step as u64) * MINUTE;
        trail
            .observe_visible(window(id, minutes, used, read, Some(reset)), None)
            .unwrap();
    }
    trail
}

fn card_of(m: &Member, boxes: Value) -> Value {
    let (_, mut row) = super::super::project(&m.entry, "fixture", "Studio", NOW);
    row["boxes"] = boxes;
    if !m.entry.trails.is_empty() {
        row["usage"] = usage(m, NOW);
    }
    card(&m.entry, &row, NOW, 1, 1, &Beside::default())
}

#[test]
fn a_card_names_what_needs_you_at_its_foot_most_pressing_first_and_at_most_two() {
    let hour = 60 * MINUTE;
    let mut m = member(
        "Studio",
        vec![
            window("five", 300, 0.2, NOW, Some(NOW + 2 * hour)),
            window("sonnet", 300, 0.2, NOW, Some(NOW + 2 * hour)),
            window("opus", 10080, 1.0, NOW, Some(NOW + 3 * hour)),
            window("monthly", 43200, 0.3, NOW, Some(NOW + 20 * DAY)),
        ],
        Facts::default(),
    );
    // Fast use alone should leave the foot clear for the exhausted window.
    m.entry.trails.insert(
        "five".into(),
        paced("five", 300, [0.5, 0.6, 0.7, 0.8], NOW + 2 * hour),
    );
    let mut sonnet = paced("sonnet", 300, [0.4, 0.5, 0.6, 0.7], NOW + 2 * hour);
    sonnet.current.model = Some("Sonnet".into());
    m.entry.trails.insert("sonnet".into(), sonnet);
    m.entry.trails.get_mut("opus").unwrap().current.model = Some("Opus".into());
    let card = card_of(&m, json!([]));
    let insights = card["insights"].as_array().unwrap();
    assert_eq!(insights.len(), 1, "{card}");
    assert_eq!(insights[0]["window"], "opus", "used up comes first: {card}");
    assert_eq!(
        insights[0]["words"],
        json!([{"text":"Opus · Weekly used up · ","tone":"muted"},{"text":"back at ","at":NOW+3*hour,"as":"time","tone":"danger"}])
    );
    // A closed row shows the most pressing.
    assert_eq!(card["line"], "opus");

    // A fresh weekly reading leaves the account's room unknown while the 5-hour reading is old.
    let calm = member(
        "Studio",
        vec![
            window("five", 300, 0.9, NOW - CURRENT - MINUTE, Some(NOW + hour)),
            window("weekly", 10080, 0.6, NOW, Some(NOW + 4 * DAY)),
            window("monthly", 43200, 0.2, NOW, Some(NOW + 20 * DAY)),
        ],
        Facts::default(),
    );
    let card = card_of(&calm, json!([]));
    assert!(card.get("insights").is_none(), "{card}");
    assert!(card.get("line").is_none(), "{card}");
    assert_eq!(card["tone"], "unknown");
    assert_eq!(card["freshness"][0]["header"], "2 of 3 limits current");

    // An old reading predicts nothing, so names nothing.
    let mut old = member(
        "Studio",
        vec![window(
            "opus",
            10080,
            1.0,
            NOW - CURRENT - MINUTE,
            Some(NOW + hour),
        )],
        Facts::default(),
    );
    old.entry.trails.get_mut("opus").unwrap().current.model = Some("Opus".into());
    assert!(card_of(&old, json!([])).get("insights").is_none());
}

#[test]
fn each_window_says_when_it_resets_short_for_a_rows_last_column() {
    let hour = 60 * MINUTE;
    let m = member(
        "Studio",
        vec![
            window("five", 300, 0.2, NOW, Some(NOW + 2 * hour + 10 * MINUTE)),
            window("weekly", 10080, 0.3, NOW, Some(NOW + 4 * DAY)),
            window("monthly", 43200, 0.4, NOW, Some(NOW + 12 * DAY)),
            window("credits", 43200, 0.1, NOW, None),
        ],
        Facts::default(),
    );
    let mut credits = window("credits", 43200, 0.1, NOW, None);
    credits.name = Some("Credits".into());
    let mut m = m;
    m.entry.trails.get_mut("credits").unwrap().current = credits;
    let card = card_of(&m, json!([]));
    let resets = |window: &str| {
        card["lines"]
            .as_array()
            .unwrap()
            .iter()
            .find(|line| line["window"] == window)
            .unwrap()
            .get("resets")
            .cloned()
    };
    // How long until then, the same short way for every window ("2h 10m", "4d", "12d"): the
    // client writes each in its own time.
    assert_eq!(
        resets("five"),
        Some(json!({"text":"","at":NOW+2*hour+10*MINUTE,"as":"in","tone":"muted"}))
    );
    assert_eq!(
        resets("weekly"),
        Some(json!({"text":"","at":NOW+4*DAY,"as":"in","tone":"muted"}))
    );
    assert_eq!(
        resets("monthly"),
        Some(json!({"text":"","at":NOW+12*DAY,"as":"in","tone":"muted"}))
    );
    assert_eq!(resets("credits"), None, "no reset known, nothing said");
}

#[test]
fn every_drawn_moment_is_said_whole_and_says_when_it_reads_otherwise() {
    // NOW is Tuesday, 12:00 UTC.
    let hour = 60 * MINUTE;
    let mut drawn = json!([
        {"words":[
            {"text":"15% left"},
            {"text":"back at ","at":NOW+3*hour,"as":"time","tone":"danger"},
            {"text":"~","at":NOW+4*DAY,"as":"time"}
        ]},
        {"resets":{"words":[{"text":"next expires ","at":NOW+12*DAY,"as":"date"}]}},
        {"updated":[{"text":"Updated ","at":NOW-3*MINUTE,"as":"ago"}]},
        {"resets":{"text":"","at":NOW+2*hour+10*MINUTE+30_000,"as":"in"}},
        {"words":[{"text":"soon ","at":NOW+hour,"as":"a later kind"}]}
    ]);
    let before = drawn.clone();
    let first = word(&mut drawn, NOW, &jiff::tz::TimeZone::UTC);
    assert_eq!(first, Some((NOW + 30_001) as i64), "the first of them all");
    let said = |piece: &Value| (piece["words"].as_str().map(str::to_owned), piece["wordsChangeAt"].as_u64());
    let is = |words: &str, at: u64| (Some(words.to_owned()), Some(at));
    assert_eq!(said(&drawn[0]["words"][0]), (None, None), "no moment in it, nothing to add");
    assert_eq!(said(&drawn[0]["words"][1]), is("back at 15:00", NOW + 12 * hour));
    assert_eq!(said(&drawn[0]["words"][2]), is("~Sat 12:00", NOW + 3 * DAY + 12 * hour));
    assert_eq!(said(&drawn[1]["resets"]["words"][0]).0.as_deref(), Some("next expires Nov 29"));
    assert_eq!(said(&drawn[2]["updated"][0]), is("Updated 3m ago", NOW + MINUTE));
    assert_eq!(said(&drawn[3]["resets"]), is("2h 10m", NOW + 30_001));
    assert_eq!(drawn[4], before[4], "a kind this box doesn't know is left as it is");
    // An older client reads the same pieces as before.
    let piece = &drawn[0]["words"][1];
    assert_eq!((&piece["text"], &piece["at"], &piece["as"]), (&json!("back at "), &json!(NOW + 3 * hour), &json!("time")));
    assert_eq!(word(&mut json!({"words":[{"text":"Used up"}]}), NOW, &jiff::tz::TimeZone::UTC), None);
}

#[test]
fn a_rows_tooltip_names_its_computers_and_window_and_a_signed_out_account_offers_sign_in() {
    let m = member(
        "Studio",
        vec![window("weekly", 10080, 0.33, NOW, Some(NOW + 4 * DAY))],
        Facts::default(),
    );
    let boxes = json!([{"name":"Studio","here":true},{"name":"mini-local"},{"name":"Studio"}]);
    let card = card_of(&m, boxes.clone());
    assert_eq!(
        card["tip"],
        json!([{"text":"Studio, mini-local"},{"text":" · ","tone":"faint"},{"text":"Weekly"}])
    );
    assert!(card.get("action").is_none());

    // Old numbers: when they're from, after.
    let old = member(
        "Studio",
        vec![window(
            "weekly",
            10080,
            0.33,
            NOW - CURRENT - MINUTE,
            Some(NOW + 4 * DAY),
        )],
        Facts::default(),
    );
    let card = card_of(&old, boxes.clone());
    assert_eq!(
        card["tip"].as_array().unwrap().last().unwrap()["at"],
        NOW - CURRENT - MINUTE,
        "{card}"
    );

    // Signed out: Sign In, and the tooltip says why no window shows.
    let signed_out = member(
        "Studio",
        vec![],
        Facts {
            checked: Some(NOW),
            problem: Some(Problem::new(ProblemKind::Expired, "PRIVATE_ERROR")),
            ..Default::default()
        },
    );
    let card = card_of(&signed_out, boxes);
    assert_eq!(card["action"], json!({"id":"sign-in","label":"Sign In","words":"Signed out"}));
    assert_eq!(
        card["tip"][2]["text"],
        "Sign-in expired. Sign in again under Accounts."
    );
    assert!(!card.to_string().contains("PRIVATE_ERROR"));
    let failed = member(
        "Studio",
        vec![],
        Facts {
            checked: Some(NOW),
            problem: Some(Problem::new(ProblemKind::Failed, "x")),
            ..Default::default()
        },
    );
    assert!(card_of(&failed, json!([])).get("action").is_none());
}

#[test]
fn two_accounts_share_one_ring_with_their_shown_windows_and_whats_pressing_named() {
    let row = |id: &str, name: &str, left: f64, line: &str, insights: Value| {
        let mut row = railed_row(id, name, left, true);
        row["card"]["line"] = json!(line);
        if !insights.is_null() {
            row["card"]["insights"] = insights;
        }
        row
    };
    let used_up = json!({"window":"five_hour","words":[{"text":"5-hour used up · ","tone":"muted"},{"text":"back at ","at":NOW+MINUTE,"as":"time","tone":"danger"}]});
    let items = rail(&[
        row(
            "a",
            "Team",
            0.9,
            "weekly",
            Value::Null,
        ),
        row(
            "b",
            "Max",
            0.3,
            "five_hour",
            json!([used_up]),
        ),
    ]);
    assert_eq!(items.len(), 1, "two accounts are one ring: {items:?}");
    let item = &items[0];
    assert_eq!(item["count"], 2);
    assert_eq!(item["rows"], json!(["b", "a"]));
    assert_eq!(
        item["strip"]
            .as_array()
            .unwrap()
            .iter()
            .map(|mark| (&mark["row"], &mark["line"]))
            .collect::<Vec<_>>(),
        vec![
            (&json!("b"), &json!("five_hour")),
            (&json!("a"), &json!("weekly"))
        ]
    );
    let insights = item["insights"].as_array().unwrap();
    assert_eq!(insights.len(), 1);
    assert_eq!(
        (&insights[0]["row"], &insights[0]["window"]),
        (&json!("b"), &json!("five_hour"))
    );
    assert_eq!(
        insights[0]["words"][0],
        json!({"text":"Max · ","tone":"muted"})
    );
    let calm = rail(&[
        row("a", "Team", 0.9, "weekly", Value::Null),
        row("b", "Max", 0.3, "weekly", Value::Null),
    ]);
    assert!(calm[0].get("insights").is_none());
}

/// #5785: Antigravity's "Claude and GPT · 5-hour" and "Claude and GPT · Weekly" were cut alike to
/// "Claude and GP…". A card says each line's lead and span, and puts lines that share a lead under
/// one heading of it, each then its span alone; a line alone with its lead keeps both.
#[test]
fn limit_names_that_share_a_lead_go_under_its_heading_and_keep_their_span() {
    let named = |id: &str, minutes: u32, name: &str| {
        let mut w = window(id, minutes, 0.2, NOW, Some(NOW + DAY));
        w.name = Some(name.into());
        w
    };
    let mut m = member(
        "Studio",
        vec![
            named("gemini-5h", 300, "Gemini · 5-hour"),
            named("gemini-weekly", 10080, "Gemini · Weekly"),
            named("argon-weekly", 10080, "Gemini 4 Argon · Weekly"),
            named("3p-5h", 300, "Claude and GPT · 5-hour"),
            named("3p-weekly", 10080, "Claude and GPT · Weekly"),
            window("plain", 43200, 0.1, NOW, Some(NOW + 2 * DAY)),
        ],
        Facts::default(),
    );
    m.entry.account.service = Provider::Antigravity;
    m.entry.account.provider = "antigravity".into();
    let card = card_of(&m, json!([]));
    let line = |id: &str| {
        card["lines"]
            .as_array()
            .unwrap()
            .iter()
            .find(|line| line["window"] == id)
            .cloned()
            .unwrap()
    };
    for (id, lead, span, grouped) in [
        ("gemini-5h", "Gemini", "5-hour", true),
        ("gemini-weekly", "Gemini", "Weekly", true),
        ("argon-weekly", "Gemini 4 Argon", "Weekly", false),
        ("3p-5h", "Claude and GPT", "5-hour", true),
        ("3p-weekly", "Claude and GPT", "Weekly", true),
    ] {
        let line = line(id);
        assert_eq!(line["lead"], lead, "{id}");
        assert_eq!(line["span"], span, "{id}");
        assert_eq!(line["grouped"].as_bool().unwrap_or(false), grouped, "{id}");
        assert_eq!(line["title"], format!("{lead} · {span}"), "{id}: whole, for a client before");
    }
    // (Together, where the first of each was: the card sorts them by span before.)
    let order = card["lines"].as_array().unwrap().iter().map(|line| line["window"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
    assert_eq!(order, ["plain", "gemini-5h", "gemini-weekly", "3p-5h", "3p-weekly", "argon-weekly"]);
    let plain = line("plain");
    assert_eq!(plain["title"], "Monthly");
    assert!(plain.get("lead").is_none() && plain.get("span").is_none() && plain.get("grouped").is_none());
}

#[test]
fn account_titles_follow_the_plan_and_distinguish_the_login() {
    let mut m = member("Studio", vec![], Facts {
        checked: Some(NOW), plan: Some("Max".into()), ..Default::default()
    });
    m.entry.account.login = Some("one@example.test".into());
    let (_, row) = super::super::project(&m.entry, "studio", "Studio", NOW);
    assert_eq!(row["title"], "Claude Code · Max · one@example.test");
    assert_eq!(row["shortName"], "Max · one@example.test");
    m.entry.facts.plan = Some("Ultra".into());
    let (_, row) = super::super::project(&m.entry, "studio", "Studio", NOW);
    assert_eq!(row["title"], "Claude Code · Ultra · one@example.test");
    assert_eq!(row["shortName"], "Ultra · one@example.test");
    let (_, row) = super::super::project(&m.entry, "studio", "Studio", NOW + 60 * MINUTE);
    assert_eq!(row["title"], "Claude Code · Plan not checked · one@example.test");
    assert_eq!(row["shortName"], "Plan not checked · one@example.test");
    m.entry.account.login = None;
    let (_, row) = super::super::project(&m.entry, "studio", "Studio", NOW + 60 * MINUTE);
    assert_eq!(row["account"], "default");
    assert!(row.get("currentPlan").is_none());
    let (_, current) = super::super::project(&m.entry, "studio", "Studio", NOW);
    assert_eq!(current["shortName"], current["currentPlan"]);
    assert_ne!(row["shortName"], current["shortName"]);
}

fn max_account(
    login: &str,
    used_five_hour: f64,
    used_week: f64,
    resets_week: u64,
    read_week: u64,
) -> Value {
    let mut m = member(
        login,
        vec![
            window("five_hour", 300, used_five_hour, NOW, Some(NOW + 60 * MINUTE)),
            window("seven_day", 10080, used_week, read_week, Some(resets_week)),
        ],
        Facts {
            plan: Some("Max".into()),
            checked: Some(NOW),
            ..Default::default()
        },
    );
    m.entry.account.login = Some(login.into());
    let (_, mut row) = super::super::project(&m.entry, login, login, NOW);
    row["id"] = json!(login);
    row["usage"] = usage(&m, NOW);
    row["card"] = card(&m.entry, &row, NOW, 2, 1, &Beside::default());
    row
}

#[test]
fn claudes_shared_ring_shows_the_max_account_with_twelve_percent_of_its_week_left() {
    let reset = NOW + 2 * DAY;
    let blocked = max_account("mini-local", 0., 1., reset, NOW);
    let available = max_account("Serhat", 0., 0.88, reset, NOW);
    let items = rail(&[blocked, available]);
    let item = &items[0];
    assert_eq!(items.len(), 1);
    assert_eq!(item["ring"], "Serhat");
    assert_eq!(item["meter"]["window"], "seven_day");
    assert_eq!((item["meter"]["left"].as_f64().unwrap() * 100.).round(), 12.);
    assert_eq!(item["meter"]["tone"], "calm");
    assert_eq!(item["strip"][0]["row"], "mini-local");
    assert_eq!(item["strip"][0]["line"], "seven_day");
    assert_eq!(item["strip"][0]["left"], 0.);
    assert_eq!(item["strip"][0]["tone"], "danger");
    assert_eq!(item["insights"][0]["row"], "mini-local");
    assert_eq!(item["insights"][0]["window"], "seven_day");
    assert_eq!(
        item["insights"][0]["words"],
        json!([
            {"text":"Max · mini-local · ","tone":"muted"},
            {"text":"Weekly used up · ","tone":"muted"},
            {"text":"back at ","at":reset,"as":"time","tone":"danger"}
        ])
    );
}

#[test]
fn when_all_max_accounts_are_used_up_the_ring_shows_the_one_back_first() {
    let later = max_account("mini-local", 1., 1., NOW + 3 * DAY, NOW);
    let sooner = max_account("Serhat", 0., 1., NOW + 2 * DAY, NOW);
    assert_eq!(later["card"]["line"], "seven_day");
    assert_eq!(later["card"]["insights"][0]["words"][1]["at"], NOW + 3 * DAY);
    let items = rail(&[later, sooner]);
    let item = &items[0];
    assert_eq!(items.len(), 1);
    assert_eq!(item["ring"], "Serhat");
    assert_eq!(item["meter"], json!({"window":"seven_day","left":0.,"tone":"danger","freshUntil":NOW+CURRENT}));
    assert_eq!(item["insights"][0]["row"], "Serhat");
    assert_eq!(item["insights"][0]["words"][2]["at"], NOW + 2 * DAY);
}

#[test]
fn a_single_max_account_with_an_untouched_five_hour_window_shows_its_used_up_week() {
    let reset = NOW + 2 * DAY;
    let row = max_account("mini-local", 0., 1., reset, NOW);
    let items = rail(std::slice::from_ref(&row));
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["ring"], "mini-local");
    assert_eq!(items[0]["meter"], json!({"window":"seven_day","left":0.,"tone":"danger","freshUntil":NOW+CURRENT}));
    assert_eq!(row["card"]["line"], "seven_day");
    assert_eq!(row["card"]["insights"][0]["window"], "seven_day");
    assert_eq!(row["card"]["insights"][0]["words"][1]["at"], reset);
}

#[test]
fn a_week_waiting_for_a_reading_does_not_count_as_room() {
    let reset = NOW + 2 * DAY;
    let blocked = max_account("mini-local", 0., 1., reset, NOW);
    for (read, reset) in [(NOW - CURRENT, reset), (NOW, NOW)] {
        let unknown = max_account("Serhat", 0., 0.99, reset, read);
        let items = rail(std::slice::from_ref(&unknown));
        assert_eq!(items[0]["meter"], json!({"tone":"unknown"}));
        assert!(unknown["card"].get("left").is_none(), "{unknown}");
        let items = rail(&[unknown, blocked.clone()]);
        assert_eq!(items[0]["ring"], "mini-local");
        assert_eq!(items[0]["summary"], "0 of 2 fine");
    }
}

#[test]
fn a_started_over_five_hour_window_leaves_the_ring_on_its_current_week() {
    let reset = NOW + 2 * DAY;
    let mut fable = window("seven_day_fable", 10080, 0., NOW - 2 * MINUTE, Some(reset));
    fable.model = Some("Fable".into());
    let m = member(
        "Studio",
        vec![
            window("five_hour", 300, 0.42, NOW - 10 * MINUTE, Some(NOW - MINUTE)),
            window("seven_day", 10080, 0.43, NOW - 2 * MINUTE, Some(reset)),
            fable,
        ],
        Facts {
            plan: Some("Max".into()),
            checked: Some(NOW),
            ..Default::default()
        },
    );
    let (_, mut row) = super::super::project(&m.entry, "fixture", "Studio", NOW);
    row["usage"] = usage(&m, NOW);
    row["card"] = card(&m.entry, &row, NOW, 1, 1, &Beside::default());
    assert_eq!(row["card"]["tone"], "calm");
    assert_eq!(row["card"]["line"], "seven_day");
    assert_eq!((row["card"]["left"].as_f64().unwrap() * 100.).round(), 57.);
    assert_eq!(row["card"]["freshness"][0]["header"], "2 of 3 limits current");
    let lines = row["card"]["lines"].as_array().unwrap();
    let five = lines.iter().find(|line| line["window"] == "five_hour").unwrap();
    assert_eq!(five["stale"], true);
    assert_eq!(five["words"][0]["text"], "Started over, not read since");
    let model_week = lines.iter().find(|line| line["window"] == "seven_day_fable").unwrap();
    assert_eq!(model_week["lead"], "Fable");
    assert_eq!(model_week["span"], "Weekly");
    assert_eq!(model_week["title"], "Fable · Weekly");
    let expected = row["id"].clone();
    let items = rail(std::slice::from_ref(&row));
    assert_eq!(items[0]["ring"], expected);
    assert_eq!(items[0]["meter"]["window"], "seven_day");
    assert_eq!(items[0]["meter"]["tone"], "calm");
    assert_eq!((items[0]["meter"]["left"].as_f64().unwrap() * 100.).round(), 57.);
}

#[test]
fn the_account_figure_follows_the_tightest_window_even_if_another_might_run_out_soon() {
    let mut m = member(
        "Studio",
        vec![
            window("five", 300, 0.8, NOW, Some(NOW + 120 * MINUTE)),
            window("weekly", 10080, 0.88, NOW, Some(NOW + 3 * DAY)),
        ],
        Facts::default(),
    );
    m.entry.trails.insert(
        "five".into(),
        paced("five", 300, [0.5, 0.6, 0.7, 0.8], NOW + 120 * MINUTE),
    );
    let card = card_of(&m, json!([]));
    assert_eq!(card["line"], "weekly");
    assert_eq!((card["left"].as_f64().unwrap() * 100.).round(), 12.);
    assert_eq!(card["tone"], "calm");
    assert!(card["insights"].as_array().is_none_or(Vec::is_empty));
}


#[test]
fn a_pin_keeps_an_unread_or_stale_account_on_the_rail_without_guessing_its_room() {
    let reset = NOW + 2 * DAY;
    let available = max_account("mini-local", 0., 0.65, reset, NOW);
    let stale = max_account("Serhat", 0., 0.99, reset, NOW - CURRENT);
    let m = member("Serhat", vec![], Facts::default());
    let (_, mut unread) = super::super::project(&m.entry, "Serhat", "Serhat", NOW);
    unread["id"] = json!("Serhat");
    unread["card"] = card(&m.entry, &unread, NOW, 2, 1, &Beside::default());
    let pins = serde_json::Map::from_iter([("claude".into(), json!("Serhat"))]);
    for unknown in [stale, unread] {
        assert!(pin_allowed(&unknown));
        let mut available = available.clone();
        available["card"]["ringPin"] = pin_control(&available, Some(&pins));
        let mut unknown = unknown;
        unknown["card"]["ringPin"] = pin_control(&unknown, Some(&pins));
        let choices = super::rail(&[available.clone(), unknown.clone()], &Default::default());
        assert_eq!(choices[0]["rows"], json!(["mini-local", "Serhat"]));
        assert_eq!(choices[0]["ring"], "mini-local");
        if !super::railed(&unknown) {
            assert!(choices[0].get("count").is_none());
            assert_eq!(choices[0]["meter"], super::rail_meter(&available));
            let second = max_account("office", 0., 0.5, reset, NOW);
            let mut ended = unknown.clone();
            ended["ended"] = json!(true);
            ended["id"] = json!("ended");
            let several = super::rail(&[available.clone(), second, unknown.clone(), ended], &Default::default());
            assert_eq!(several[0]["count"], 2);
            assert_eq!(several[0]["strip"].as_array().unwrap().len(), 3);
        }
        let items = super::rail(&[available, unknown], &pins);
        assert_eq!(items[0]["rows"], choices[0]["rows"]);
        assert_eq!(items[0]["pinned"], "Serhat");
        assert_eq!(items[0]["ring"], "Serhat");
        assert_eq!(items[0]["pinOptions"], json!(["mini-local", "Serhat"]));
        assert_eq!(items[0]["meter"], json!({"tone":"unknown"}));
    }
}

/// 12-21: Claude's and Codex's circles came seconds after OpenCode's, moving it.
#[test]
fn an_account_has_its_circle_before_its_first_reading_and_after_its_windows_ran_out() {
    let circle = |windows: Vec<Window>, facts: Facts| {
        let m = member("Studio", windows, facts);
        let (_, mut row) = super::super::project(&m.entry, "Studio", "Studio", NOW);
        row["card"] = card(&m.entry, &row, NOW, 1, 1, &Beside::default());
        rail(&[row])
    };
    let old = || window("five_hour", 300, 0.6, NOW - DAY, Some(NOW - DAY + 60 * MINUTE));
    let read = || Facts { checked: Some(NOW - DAY), ..Default::default() };
    for (circles, why) in [
        (circle(vec![], Facts::default()), "never read"),
        (circle(vec![old()], read()), "started over since"),
    ] {
        assert_eq!(circles.len(), 1, "{why}");
        assert_eq!(circles[0]["meter"], json!({"tone":"unknown"}), "{why}: empty, not full");
    }
    // Answered, with no limits: no plan to draw.
    assert!(circle(vec![], read()).is_empty());
    assert!(circle(vec![], Facts { no_allowance: Some(true), ..Default::default() }).is_empty());
}

/// The limits other accounts have are drawn, unread, only on an account that has a circle anyway.
#[test]
fn another_accounts_limits_give_no_circle() {
    let known = [window("five_hour", 300, 0.5, NOW, None)];
    let drawn = |agent: bool, facts: Facts| {
        let mut m = member("Studio", vec![], facts);
        if !agent {
            m.entry.account.account = None;
        }
        let (_, mut row) = super::super::project(&m.entry, "Studio", "Studio", NOW);
        row["card"] = card(&m.entry, &row, NOW, 1, 1, &Beside { known: &known, ..Default::default() });
        (rail(std::slice::from_ref(&row)).len(), rows_of(&row["card"], "unread").len())
    };
    assert_eq!(drawn(true, Facts::default()), (1, 1), "an agent's sign-in, never read");
    assert_eq!(drawn(false, Facts::default()), (0, 0), "a key, which may have no limits");
    assert_eq!(drawn(true, Facts { checked: Some(NOW), ..Default::default() }), (0, 0), "answered, with none");
    assert_eq!(drawn(true, Facts { no_allowance: Some(true), ..Default::default() }), (0, 0), "known to have none");
}

#[test]
fn one_account_offers_no_account_to_pick() {
    let reset = NOW + 2 * DAY;
    let mut only = max_account("mini-local", 0., 0.65, reset, NOW);
    let mut second = max_account("office", 0., 0.5, reset, NOW);
    for row in [&mut only, &mut second] {
        let control = pin_control(row, Some(&Default::default()));
        row["card"]["ringPin"] = control;
        assert!(pin_allowed(row));
    }
    let pins = serde_json::Map::from_iter([("claude".into(), json!("mini-local"))]);
    for pins in [Default::default(), pins] {
        let items = super::rail(std::slice::from_ref(&only), &pins);
        assert_eq!(items.len(), 1);
        assert!(items[0].get("strip").is_none());
        assert_eq!(items[0]["pinOptions"], json!([]), "nothing to pick from one account");
    }
    let items = super::rail(&[only, second], &Default::default());
    assert_eq!(items[0]["pinOptions"], json!(["mini-local", "office"]), "two accounts: each may be picked");
}

fn reading_card(m: &Member, at: u64) -> Value {
    let (_, mut row) = super::super::project(&m.entry, "fixture", "Studio", at);
    row["usage"] = usage(m, at);
    card(&m.entry, &row, at, 1, 1, &Beside::default())
}

#[test]
fn a_partial_read_dates_only_the_one_limit_confirmed() {
    let m = member("Studio", vec![
        window("gemini", 300, 0., NOW - 40 * MINUTE, None),
        window("gemini-week", 10080, 0.98, NOW - 52 * MINUTE, None),
        window("other", 300, 0., NOW - 40 * MINUTE, None),
        window("other-week", 10080, 0.1, NOW, None),
    ], Facts::default());
    let card = reading_card(&m, NOW);
    // (The head says when the newest was read; each old line says how old it is. The count is
    // for released clients, and no line is labelled "Current".)
    assert_eq!(card["updated"][0]["at"], NOW);
    assert_eq!(card["freshness"][0]["header"], "1 of 4 limits current");
    assert!(card["freshness"].as_array().unwrap().iter().all(|words| words.get("current").is_none()), "{card}");
    assert!(card["note"].is_null());
    for line in card["lines"].as_array().unwrap() {
        let w = &m.entry.trails[line["window"].as_str().unwrap()].current;
        assert_eq!(line["age"], json!({"at":w.read,"text":" old","as":"age"}));
        assert_eq!(line.get("freshUntil").is_some(), w.read == NOW);
    }
    let old = reading_card(&m, NOW + 40 * MINUTE);
    assert_eq!(old["freshness"][0]["header"], "No current readings");
    assert_eq!(old["lines"][3]["age"]["at"], NOW);
}

#[test]
fn a_current_card_provides_the_words_for_waking_without_a_new_answer() {
    let m = member("Studio", vec![
        window("five", 300, 0., NOW - MINUTE, None),
        window("week", 10080, 0.1, NOW, None),
    ], Facts::default());
    let card = reading_card(&m, NOW);
    assert_eq!(card["updated"][0]["at"], NOW);
    assert_eq!(card["freshness"], json!([
        {"at":NOW + CURRENT - MINUTE,"header":"1 of 2 limits current"},
        {"at":NOW + CURRENT,"header":"No current readings"}
    ]));
}

#[test]
fn a_late_computers_reading_is_never_current_while_away() {
    let empty = reading_card(&member("Mini", vec![], Facts::default()), NOW);
    assert!(empty["updated"].is_null() && empty["freshness"].is_null());
    let mut m = member("Mini", vec![window("week", 10080, 0.1, NOW - MINUTE, None)], Facts::default());
    m.away = true;
    let offline = reading_card(&m, NOW);
    assert_eq!(offline["freshness"][0]["header"], "No current readings");
    assert_eq!(offline["lines"][0]["stale"], true, "its line says it's old");
    assert!(offline["lines"][0]["freshUntil"].is_null());
    assert_eq!(offline["updated"][0]["at"], NOW - MINUTE, "when it was read, never more");
}

/// "1 of 2 limits current" was all a card said of a limit read longer ago than its whole window
/// (#6321): it's a line of its own after the rest (`unread`), named, saying it started over, with
/// no figure; the head says when the newest was read. Released clients keep their count, and
/// never get it among `lines`, where they'd draw it as 0%.
#[test]
fn a_limit_older_than_its_window_is_a_line_that_says_it_started_over() {
    let m = member("Studio", vec![
        window("primary", 300, 0.4, NOW - 6 * 60 * MINUTE, None),
        window("monthly", 43200, 0.0, NOW - MINUTE, Some(NOW + 29 * DAY)),
    ], Facts::default());
    let card = reading_card(&m, NOW);
    let windows = |lines: &Value| lines.as_array().into_iter().flatten().map(|line| line["window"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
    assert_eq!(windows(&card["lines"]), ["monthly"], "{card}");
    assert_eq!(windows(&card["unread"]), ["primary"], "{card}");
    let five = &card["unread"][0];
    assert_eq!((five["title"].as_str(), five["stale"].as_bool()), (Some("5-hour"), Some(true)));
    assert_eq!(five["words"][0]["text"], "Started over, not read since");
    assert!(five.get("resets").is_none() && five.get("age").is_none(), "no figure, no reset: {five}");
    assert_eq!(card["updated"][0]["at"], NOW - MINUTE);
    assert_eq!(card["freshness"][0]["header"], "1 of 2 limits current", "for released clients");
    assert!(card["note"].is_null(), "its line says it: {card}");
    // (The month's reset, as every window's: how long until then.)
    assert_eq!(card["lines"][0]["resets"]["as"], "in");
}

/// What `words` say, whole, without the times a client writes in: "resets in {in}".
fn said(words: &Value) -> String {
    words.as_array().into_iter().flatten()
        .map(|word| format!("{}{}", word["text"].as_str().unwrap_or_default(), word["as"].as_str().map_or(String::new(), |format| format!("{{{format}}}"))))
        .collect()
}
/// A card drawn from `m` alone, beside what the rest of the account's setup says.
fn beside_card(m: &Member, beside: &Beside) -> Value {
    let (_, mut row) = super::super::project(&m.entry, "studio", "Studio", NOW);
    row["usage"] = usage(m, NOW);
    card(&m.entry, &row, NOW, 1, 1, beside)
}
/// Each line as its row says it: name and words.
fn rows_of(card: &Value, part: &str) -> Vec<(String, String)> {
    card[part].as_array().into_iter().flatten().map(|line| (line["name"].as_str().unwrap_or_default().to_owned(), said(&line["says"]))).collect()
}
fn pairs(rows: &[(&str, &str)]) -> Vec<(String, String)> {
    rows.iter().map(|(name, words)| ((*name).to_owned(), (*words).to_owned())).collect()
}

/// #6550: a limit is named once, in words, by the computer: the clients draw it as it is.
#[test]
fn a_limits_row_has_its_whole_name_and_when_it_resets() {
    let mut fable = window("seven_day_fable", 10080, 0.1, NOW, Some(NOW + DAY));
    fable.model = Some("Fable".into());
    let mut pool = window("3p-5h", 300, 0.1, NOW, Some(NOW + MINUTE));
    pool.name = Some("Claude and GPT · 5-hour".into());
    let card = beside_card(&member("Studio", vec![
        window("five_hour", 300, 0.5, NOW, Some(NOW + 60 * MINUTE)),
        window("seven_day", 10080, 0.4, NOW, Some(NOW + DAY)),
        window("monthly", 43200, 0.3, NOW, None),
        pool, fable,
    ], Facts { checked: Some(NOW), ..Default::default() }), &Beside::default());
    assert_eq!(rows_of(&card, "lines"), pairs(&[
        ("5 hours", "resets in {in}"), ("Week", "resets in {in}"), ("Month", ""),
        ("Claude and GPT · 5 hours", "resets in {in}"), ("Fable · Week", "resets in {in}"),
    ]));
    assert_eq!(card["lines"][0]["title"], "5-hour", "released apps keep the title they know");
}

/// One age for the card. Only a limit read before the newest says its own.
#[test]
fn a_card_has_one_age_and_an_older_limit_its_own() {
    let limits = |week_read: u64| member("Studio", vec![
        window("five_hour", 300, 0.5, NOW - MINUTE, Some(NOW + 60 * MINUTE)),
        window("seven_day", 10080, 0.4, week_read, Some(NOW + DAY)),
    ], Facts { checked: Some(NOW - MINUTE), ..Default::default() });
    let same = beside_card(&limits(NOW - MINUTE), &Beside::default());
    assert_eq!(said(&same["foot"]["words"]), "Updated {ago}");
    assert_eq!(same["foot"]["words"][0]["at"], json!(NOW - MINUTE));
    assert!(same["foot"].get("old").is_none() && same["foot"].get("warn").is_none());
    assert_eq!(rows_of(&same, "lines")[1].1, "resets in {in}");
    let older = beside_card(&limits(NOW - 40 * MINUTE), &Beside::default());
    assert_eq!(rows_of(&older, "lines"), pairs(&[("5 hours", "resets in {in}"), ("Week", "resets in {in}, read {ago}")]));
    assert!(older["foot"].get("old").is_none(), "one of them is current");
}

/// The foot says why a card is old, or that the last try failed; its rows stay as last read.
#[test]
fn an_old_cards_foot_says_why() {
    let read = NOW - 60 * MINUTE;
    let old = |service: Provider, problem: Option<Problem>| {
        let mut m = member("Studio", vec![window("five_hour", 300, 0.5, read, Some(NOW + 60 * MINUTE))], Facts { checked: Some(NOW), problem, ..Default::default() });
        m.entry.account.provider = service.name().into();
        m.entry.account.service = service;
        m.entry.refusals = 2;
        beside_card(&m, &Beside::default())
    };
    let quiet = old(Provider::Antigravity, Some(Problem::failed(ProblemReason::NoSource, "Antigravity’s usage is read only while it runs")));
    assert_eq!(said(&quiet["foot"]["words"]), "Updated {ago}, when it last ran");
    assert_eq!(quiet["foot"]["old"], true);
    assert!(quiet.get("note").is_none() && quiet.get("about").is_none(), "said once, at the foot");
    let failed = old(Provider::Claude, Some(Problem::failed(ProblemReason::Connection, "Couldn’t connect")));
    assert_eq!(said(&failed["foot"]["words"]), "Couldn’t read, last updated {ago}");
    assert_eq!((&failed["foot"]["warn"], &failed["foot"]["words"][0]["at"]), (&json!(true), &json!(read)));
    assert!(failed["foot"]["why"].is_string() && failed.get("about").is_none(), "why, once");
    assert_eq!(rows_of(&failed, "lines"), pairs(&[("5 hours", "resets in {in}")]));
    let plain = old(Provider::Claude, None);
    assert_eq!((said(&plain["foot"]["words"]), &plain["foot"]["old"]), ("Updated {ago}".to_owned(), &json!(true)));
}

/// An account that hasn't been read has the limits its agent's accounts have, with no figure.
#[test]
fn limits_never_read_are_rows_without_a_figure() {
    let known = [window("five_hour", 300, 0.5, NOW, None), window("seven_day", 10080, 0.4, NOW, None)];
    let m = member("Studio", vec![], Facts::default());
    let card = beside_card(&m, &Beside { known: &known, ..Default::default() });
    assert_eq!(card["lines"], json!([]), "released apps would draw one as 0%");
    assert_eq!(rows_of(&card, "unread"), pairs(&[("5 hours", "not read yet"), ("Week", "not read yet")]));
    assert!(card["unread"].as_array().unwrap().iter().all(|line| line["unread"] == true && line.get("pause").is_none()));
    assert_eq!(said(&card["foot"]["words"]), "Read when a session first runs");
    assert!(beside_card(&m, &Beside::default()).get("unread").is_none(), "none is made up");
    // One that started over since it was read has no figure either.
    let over = beside_card(&member("Studio", vec![window("five_hour", 300, 0.5, NOW - 60 * MINUTE, Some(NOW - MINUTE))], Facts::default()), &Beside { pauses: [(300, 80), (10080, 0)], ..Default::default() });
    assert_eq!(rows_of(&over, "lines"), pairs(&[("5 hours", "reset since last read")]));
    assert!(over["lines"][0]["unread"] == true && over["lines"][0].get("pause").is_none());
}

/// The computer says which limits take a pause, what it's set to, and whether it holds turns now.
#[test]
fn a_pause_is_said_on_the_limit_it_holds() {
    let mut fable = window("seven_day_fable", 10080, 0.1, NOW, Some(NOW + DAY));
    fable.model = Some("Fable".into());
    let limits = |used: f64| vec![
        window("five_hour", 300, used, NOW, Some(NOW + 60 * MINUTE)),
        window("seven_day", 10080, 0.4, NOW, Some(NOW + DAY)),
        window("monthly", 43200, 0.4, NOW, None),
    ];
    let pauses = [(300, 80), (10080, 0)];
    let drawn = |used: f64, service: Provider| {
        let mut windows = limits(used);
        windows.push(fable.clone());
        let mut m = member("Studio", windows, Facts { checked: Some(NOW), ..Default::default() });
        m.entry.account.provider = service.name().into();
        m.entry.account.service = service;
        beside_card(&m, &Beside { pauses, ..Default::default() })
    };
    let handles = |card: &Value| card["lines"].as_array().unwrap().iter().map(|line| line["pause"]["percent"].as_u64()).collect::<Vec<_>>();
    let held = drawn(0.8, Provider::Claude);
    assert_eq!(handles(&held), [Some(80), Some(0), None, None], "the plan's own 5 hours and week; not a month, not a model's week");
    assert_eq!((&held["lines"][0]["paused"], rows_of(&held, "lines")[0].1.as_str()), (&json!(true), "paused, resets in {in}"));
    assert!(held["lines"][1].get("paused").is_none(), "none is set on the week");
    let under = drawn(0.79, Provider::Claude);
    assert!(under["lines"][0].get("paused").is_none());
    assert_eq!(rows_of(&under, "lines")[0].1, "resets in {in}");
    let spent = drawn(1., Provider::Claude);
    assert!(spent["lines"][0].get("paused").is_none(), "used up says so itself");
    assert!(handles(&drawn(0.5, Provider::Antigravity)).iter().all(Option::is_none));
}

/// What's spent of a ceiling is a limit; a balance with none is for Insights.
#[test]
fn credits_with_a_ceiling_are_a_row() {
    let with = |limit: Option<f64>| beside_card(&member("Studio", vec![window("cycle", 43200, 0.34, NOW, Some(NOW + DAY))], Facts {
        checked: Some(NOW),
        balance: Some(Balance { left: 7.6, limit, unit: Unit::Usd }),
        ..Default::default()
    }), &Beside::default());
    let card = with(Some(20.));
    assert_eq!(rows_of(&card, "lines"), pairs(&[("Month", "resets in {in}"), ("Credits", "$12.40 of $20")]));
    assert_eq!((card["lines"][1]["left"].as_f64().unwrap() * 100.).round(), 38.);
    assert_eq!(card["line"], "cycle", "the ring stays the plan's");
    assert_eq!(rows_of(&with(None), "lines").len(), 1);
}

/// Accounts of one agent are listed by what tells them apart, never by the plan they share.
#[test]
fn accounts_are_named_by_what_tells_them_apart() {
    let row = |id: &str, short: &str, label: Option<&str>, on: &[&str], lines: Value| {
        let mut row = json!({"id":id, "agent":"claude", "shortName":short, "boxes":on.iter().map(|name| json!({"name":name})).collect::<Vec<_>>(), "card":{"name":"Max", "lines":lines}});
        if let Some(label) = label { row["label"] = json!(label); }
        row
    };
    let mut rows = vec![
        row("a", "Max · sam@example.com", None, &["Studio"], json!([{"left":0.6,"tone":"calm"},{"left":0.08,"tone":"warning"}])),
        row("b", "Max", Some("Work"), &["Studio"], json!([{"left":0.3,"tone":"calm","stale":true}])),
        row("c", "Max", None, &["Studio", "devbox"], json!([{"left":1.,"tone":"unknown","unread":true}])),
        row("d", "Max · lee@example.com", None, &["Studio"], json!([])),
        row("e", "Max · lee@example.com", None, &["devbox"], json!([])),
    ];
    rows[3]["card"]["action"] = json!({"id":"sign-in"});
    tell_apart(&mut rows);
    let said = rows.iter().map(|row| (row["card"]["who"].as_str().unwrap(), row["card"]["fullest"]["text"].as_str().unwrap(), row["card"]["fullest"]["tone"].as_str())).collect::<Vec<_>>();
    assert_eq!(said, [
        ("sam@example.com", "92%", Some("warning")),
        ("Work", "70%", Some("muted")),
        ("Studio, devbox", "–", Some("muted")),
        ("lee@example.com · Studio", "Signed out", Some("warning")),
        ("lee@example.com · devbox", "–", Some("muted")),
    ]);
}

#[test]
fn a_signed_out_account_says_where() {
    let m = member("Studio", vec![], Facts { checked: Some(NOW), problem: Some(Problem::new(ProblemKind::Expired, "Sign-in expired")), ..Default::default() });
    let (_, mut row) = super::super::project(&m.entry, "studio", "Studio", NOW);
    row["boxes"] = json!([{"name":"Studio"},{"name":"devbox"}]);
    let action = |on: Vec<&str>| card(&m.entry, &row, NOW, 1, 1, &Beside { signed_out: on, ..Default::default() })["action"].clone();
    assert_eq!(action(vec!["Studio", "devbox"])["words"], "Signed out on every computer");
    assert_eq!(action(vec!["devbox"])["words"], "Signed out on devbox");
    assert_eq!(action(vec![])["label"], "Sign In");
}
