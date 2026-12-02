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
pub(super) fn overdue_reset_keeps_historical_meter_but_clears_the_sidebar_ring() {
    let m = member(
        "Studio",
        vec![window("five", 300, 0.425, NOW - MINUTE, Some(NOW))],
        Facts::default(),
    );
    assert_eq!(usage(&m, NOW - 1)["meters"][0]["freshForMs"], 1);
    let meter = &usage(&m, NOW)["meters"][0];
    assert_eq!(meter["value"], "43%");
    assert_eq!(meter["freshForMs"], 0);
    let (_, row) = super::super::project(&m.entry, "fixture", "Studio", NOW);
    assert_eq!(row["windows"][0]["used"], 0.0);
    assert_eq!(row["windows"][0]["expired"], true);
    assert_eq!(row["windows"][0]["title"], "Session");
    assert!(row["rings"].get("short").is_none());
}

#[test]
pub(super) fn stale_away_or_failed_meter_uses_its_own_freshness() {
    for minutes in [29, 30, 31] {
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
            if minutes == 29 { MINUTE } else { 0 }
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
    m.entry.facts.problem = Some(Problem::new(ProblemKind::Failed, "PRIVATE_ERROR"));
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
            "Sign-in expired. Sign in again under Accounts.",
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
        (Provider::Cursor, true, "Cursor", "Monthly", 43200),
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
        assert_eq!(account["title"], name);
        assert_eq!(row["title"], name);
        assert_eq!(row["windows"][0]["title"], window_name);
        let card = card(&m.entry, &row, NOW, 1, 1);
        assert_eq!(card["name"], format!("{name} 1"));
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
                "Its Cursor plan isn't active now.",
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

fn railed_row(id: &str, name: &str, left: f64, ringed: bool) -> Value {
    let rings = if ringed {
        json!({"short":{"used":1.0-left}})
    } else {
        json!({})
    };
    json!({"id":id,"agent":"claude","windows":[{"id":"five_hour"}],"boxes":[{"here":true}],"rings":rings,"card":{"title":format!("Claude · {name}"),"name":name,"tone":"calm","left":left}})
}

#[test]
pub(super) fn an_agent_with_three_or_more_accounts_shares_one_ring_led_by_the_closest_to_its_limit()
{
    let one = rail(&[railed_row("a", "Work", 0.6, true)]);
    assert_eq!(one.len(), 1);
    assert_eq!(one[0]["rows"], json!(["a"]));
    assert_eq!(one[0]["title"], "Claude · Work");
    assert!(one[0].get("count").is_none() && one[0].get("strip").is_none());

    let two = rail(&[
        railed_row("a", "Work", 0.6, true),
        railed_row("b", "Home", 0.1, true),
    ]);
    assert_eq!(two.len(), 2);
    assert_eq!(two[0]["rows"], json!(["a"]));
    assert_eq!(two[1]["rows"], json!(["b"]));
    for ids in [vec!["a", "b", "c"], vec!["a", "b", "c", "d"]] {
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
        railed_row("c", "Third", 0.6, true),
    ]);
    assert_eq!(
        unread[0]["ring"], "b",
        "an account with no ring yet doesn't lead it"
    );
    assert_eq!(unread[0]["strip"][0]["row"], "a");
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
    for (elapsed, stale) in [(CURRENT, false), (CURRENT + 1, true)] {
        let at = NOW + elapsed;
        let (_, row) = super::super::project(&member.entry, "studio", "Studio", at);
        let card = card(&member.entry, &row, at, 1, 1);
        assert_eq!(card.get("stale"), stale.then(|| &Value::Bool(true)));
        assert_eq!(
            card["lines"][0].get("stale"),
            stale.then(|| &Value::Bool(true))
        );
        assert_eq!(card.get("asOf").is_some(), stale);
    }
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
        row["card"] = card(&m.entry, &row, NOW, 1, 1);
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
            let now = jiff::Timestamp::from_millisecond(NOW as i64).unwrap().to_zoned(zone.clone());
            let reset = jiff::Timestamp::from_millisecond(reset as i64).unwrap().to_zoned(zone);
            let expected = reset.strftime(if reset.date() == now.date() { "%H:%M" } else { "%a %H:%M" }).to_string();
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
    row["card"] = card(&m.entry, &row, NOW, 1, 1);
    let menu = crate::limits_menu::MenuLimits::default();
    menu.publish(&[row], NOW);
    let rows = menu.rings();
    let actual = serde_json::to_value(&rows[0].rings).unwrap();
    assert_eq!(actual["short"]["tone"], "warning");
    assert!(actual["short"].get("reset").is_none());
    assert!(actual["long"]["reset"].is_string());
    assert!(actual.get("reset").is_none());
}
