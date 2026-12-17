//! The published list and the code agree, and each kind of value holds only what it says.

use std::path::PathBuf;

use kuvo_telemetry::{
    catalog::{self, Agent, EVENTS, Event, Setting, TurnFinished},
    values::{Domain, Kind, List, Model, Ms, Tokens, Usd, Word},
};
use serde_json::json;

fn section<'a>(text: &'a str, name: &str) -> (&'a str, &'a str, &'a str) {
    let start = format!("<!-- {name}:start -->\n");
    let end = format!("<!-- {name}:end -->");
    let (head, rest) = text.split_at(text.find(&start).expect("start marker") + start.len());
    let (body, tail) = rest.split_at(rest.find(&end).expect("end marker"));
    (head, body, tail)
}

#[test]
fn the_published_page_lists_exactly_the_events_in_the_code() {
    let docs = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../docs");
    let path = docs.join("telemetry.md");
    let text = std::fs::read_to_string(&path).expect("docs/telemetry.md");
    let app = catalog::Spec::find("app_started").unwrap();
    assert_eq!(app.surface, catalog::Surface::Desktop);
    assert_eq!(app.properties.iter().map(|p| p.name).collect::<Vec<_>>(), ["window_ms", "first_list_ms", "opened_area"]);
    let notice = catalog::Spec::find("notification_sent").unwrap();
    assert_eq!(notice.surface, catalog::Surface::Desktop);
    assert_eq!(notice.properties.iter().map(|p| p.name).collect::<Vec<_>>(), ["kind", "result", "permission", "foreground"]);
    assert!(catalog::Spec::find("computer_disconnected").is_some());
    assert!(catalog::Spec::find("relay_capacity").is_none());
    let architecture = std::fs::read_to_string(docs.join("architecture/telemetry.md")).unwrap();
    let (_, retention, _) = section(&architecture, "retention");
    let (head, _, rest) = section(&text, "retention");
    let (middle, _, tail) = section(rest, "events");
    let wanted = format!("{head}{retention}{middle}{}{tail}", catalog::render());
    if text != wanted {
        if std::env::var_os("KUVO_TEST_WRITE_TELEMETRY_DOC").is_some() {
            std::fs::write(&path, wanted).unwrap();
            return;
        }
        panic!("docs/telemetry.md has stale events or retention text. Rerun with KUVO_TEST_WRITE_TELEMETRY_DOC=1");
    }
}

#[test]
fn names_are_unique_and_plain() {
    let mut names: Vec<_> = EVENTS.iter().map(|s| s.name).collect();
    let count = names.len();
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), count);
    for spec in EVENTS {
        assert!(spec.name.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'), "{}", spec.name);
        for p in spec.properties {
            assert!(catalog::COMMON.iter().all(|c| c.name != p.name), "{}.{}", spec.name, p.name);
        }
    }
}

#[test]
fn an_event_is_checked_against_the_list() {
    let event: Event = TurnFinished {
        agent: Some(Agent::Codex),
        model: Some(Model::priced("GPT-6-Luna")),
        duration_ms: Ms::new(1200),
        tokens_input: Tokens::new(10),
        cost_usd: Usd::new(0.25),
        ..Default::default()
    }
    .into();
    let properties = event.properties();
    assert_eq!(properties["model"], "gpt-6-luna");
    assert!(!properties.contains_key("tokens_output"), "unknown is left out, never 0");
    catalog::check(event.name(), &properties).unwrap();

    let mut extra = properties.clone();
    extra.insert("prompt".into(), json!("hello"));
    assert!(catalog::check("turn_finished", &extra).is_err());
    assert!(catalog::check("made_up", &properties).is_err());
    let mut wrong = properties;
    wrong.insert("agent".into(), json!("my-own-agent"));
    assert!(catalog::check("turn_finished", &wrong).is_err());
}

#[test]
fn numbers_must_be_plausible() {
    assert!(Usd::new(f64::NAN).is_none());
    assert!(Usd::new(f64::INFINITY).is_none());
    assert!(Usd::new(-1.0).is_none());
    assert!(Ms::new(Ms::MAX + 1).is_none());
    let kind = Kind::Number { unit: "x", max: 10.0 };
    assert!(kind.check(&json!(3)) && !kind.check(&json!(-3)) && !kind.check(&json!(11)));
    assert!(!kind.check(&json!("3")));
}

#[test]
fn a_site_goes_as_its_registrable_domain_only() {
    let of = |url: &str| Domain::of_url(url).map(|d| kuvo_telemetry::values::Prop::json(&d));
    assert_eq!(of("https://docs.github.com/en/x?q=secret#y"), Some(json!("github.com")));
    assert_eq!(of("https://user:pw@www.bbc.co.uk:8443/news"), Some(json!("bbc.co.uk")));
    assert_eq!(of("http://localhost:3000/a"), None);
    assert_eq!(of("http://192.168.1.4/a"), None);
    assert_eq!(of("file:///Users/me/secret.txt"), None);
    assert_eq!(of("https://printer.local/"), None);
    assert!(Kind::Domain.check(&json!("github.com")));
    assert!(!Kind::Domain.check(&json!("docs.github.com")));
    assert!(!Kind::Domain.check(&json!("github.com/x")));
}

#[test]
fn word_lists_are_sorted_and_listed() {
    let words = List(vec![Setting::UsageDisplay, Setting::Git, Setting::UsageDisplay]);
    let value = kuvo_telemetry::values::Prop::json(&words);
    assert_eq!(value, json!("git,usage_display"));
    let kind = <List<Setting> as kuvo_telemetry::values::Prop>::KIND;
    assert!(kind.check(&value) && kind.check(&json!("")));
    assert!(!kind.check(&json!("usage_display,git")) && !kind.check(&json!("usage_display,my_secret")));
}

#[test]
fn other_kinds_hold_only_their_shape() {
    assert!(Kind::Version.check(&json!("0.8.0-beta.2")) && !Kind::Version.check(&json!("0.8")));
    assert!(Kind::Commit.check(&json!("45240f21b")) && !Kind::Commit.check(&json!("main")));
    assert!(Kind::Id.check(&json!("0123456789abcdef0123456789abcdef")));
    assert!(!Kind::Id.check(&json!("someone@example.com")));
    assert!(Kind::Frames.check(&json!("kuvo_agents::session_runs::begin,kuvo_box::main")));
    assert!(!Kind::Frames.check(&json!("/Users/me/project/src/main.rs")));
    assert!(!Kind::Frames.check(&json!("std::panicking::begin_panic")));
    assert_eq!(Model::priced("My Model!"), Model::other());
    for kind in [
        catalog::Spec::find("update_step").unwrap(),
        catalog::Spec::find("system_stalled").unwrap(),
        catalog::Spec::find("system_crashed").unwrap(),
        catalog::Spec::find("system_unclean_exit").unwrap(),
        catalog::Spec::find("computer_disconnected").unwrap(),
        catalog::Spec::find("notification_sent").unwrap(),
    ] {
        for property in kind.properties {
            match property.name {
                "code" => assert!(!Kind::Word(catalog::UpdateCode::ALL).check(&json!("secret"))),
                "area" => assert!(!Kind::Word(catalog::StallArea::ALL).check(&json!("secret"))),
                "phase" => assert!(!Kind::Word(catalog::CrashPhase::ALL).check(&json!("secret"))),
                "reason" => assert!(!Kind::Word(catalog::DisconnectReason::ALL).check(&json!("secret"))),
                "permission" => assert!(!Kind::Word(catalog::NotificationPermission::ALL).check(&json!("secret"))),
                _ => {}
            }
        }
    }
}

/// A notice's category in the list's words: asks as asks, what needs you as needs you, the rest
/// as `other`; the box puts the word in the notice for the app (`data.analyticsKind`).
#[test]
fn a_notice_is_named_by_its_category() {
    use kuvo_telemetry::{catalog::NotificationKind as Kind, classify::notification};
    let named: Vec<Kind> = ["finished", "permission", "blocked", "question", "ask", "usage", "report", "message", "failed", "update", "anything new"].map(notification).to_vec();
    assert_eq!(named, [Kind::TurnDone, Kind::NeedsYou, Kind::NeedsYou, Kind::Ask, Kind::Ask, Kind::Limit, Kind::Bot, Kind::Other, Kind::Other, Kind::Other, Kind::Other]);
}
