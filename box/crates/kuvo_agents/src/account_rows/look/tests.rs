//! What a line says of what's known, by its tone, its action and what it counts from. The words
//! themselves are drawn in the app's gallery.

use super::*;

const LISTED: u64 = 1_000;
const STARTED: u64 = 5_000;
const ENDED: u64 = 6_000;

fn version(installed: &str, latest: Option<&str>) -> Option<Maintenance> {
    Some(Maintenance { installed: Some(installed.into()), latest: latest.map(Into::into), ..Maintenance::default() })
}

fn looked(answered: bool) -> Option<Looked> {
    Some(Looked { started: STARTED, at: Some(ENDED), answered, updated_to: None })
}

/// Claude Code on its newest version, asked, with nothing new.
fn facts() -> Facts {
    Facts {
        kind: Some(AgentKind::Claude),
        provider: "claude-code".into(),
        looked: looked(true),
        listed_at: Some(LISTED),
        program: true,
        maintenance: version("1.0.0", Some("1.0.0")),
        check: Some(Check::Checked { at: ENDED }),
        can_update: true,
        ..Facts::default()
    }
}

fn codex() -> Facts {
    Facts { kind: Some(AgentKind::Codex), provider: "codex-cli".into(), ..facts() }
}

fn outdated(facts: Facts) -> Facts {
    Facts { maintenance: version("1.0.0", Some("2.0.0")), ..facts }
}

fn arrived(name: &str, at: u64) -> Arrival {
    Arrival { id: name.to_lowercase(), name: name.into(), at }
}

fn news(facts: &Facts) -> Line {
    facts.lines().news.expect("news")
}

fn act(line: &Line) -> Option<(&'static str, Vec<&str>)> {
    line.action.as_ref().map(|action| (action.id, action.providers.iter().map(String::as_str).collect()))
}

#[test]
fn at_rest_a_line_counts_from_its_agents_last_list_and_claims_nothing() {
    let rest = Facts { looked: None, ..outdated(facts()) }.lines();
    assert_eq!((rest.news, rest.rest.tone, rest.rest.since), (None, Tone::Quiet, Some(LISTED)));
    let never = Facts { looked: None, listed_at: None, ..facts() }.lines();
    assert_eq!(never.rest.since, None);
}

#[test]
fn nothing_new_takes_an_answer_about_the_models_and_the_version() {
    let line = news(&facts());
    assert_eq!((line.tone, line.since, line.detail.is_none()), (Tone::Quiet, Some(ENDED), true));
    assert!(line.short.is_some() && line.action.is_none(), "nothing to act on: said in short");
    // The version couldn't be read, or wasn't: only the models are spoken for.
    for check in [None, Some(Check::Failed { at: ENDED })] {
        let line = news(&Facts { check, ..facts() });
        assert_eq!((line.tone, line.detail.is_some(), line.short), (Tone::Plain, true, None), "{check:?}");
        assert_eq!(act(&line), Some(("look", vec!["claude-code"])), "{check:?}");
    }
    // Its installer never says which version is newest.
    let unknown = news(&Facts { maintenance: version("1.0.0", None), ..facts() });
    assert_ne!(unknown.title, news(&facts()).title);
    // Cursor has no version of its own.
    assert_eq!(news(&Facts { program: false, maintenance: None, check: None, ..facts() }), news(&facts()));
}

#[test]
fn an_agent_that_couldnt_be_asked_says_so_with_the_time_of_the_list_it_has() {
    let line = news(&Facts { looked: looked(false), ..facts() });
    assert_eq!((line.tone, line.since, act(&line)), (Tone::Warning, Some(LISTED), Some(("look", vec!["claude-code"]))));
    // The version was read all the same: it's the way forward.
    let line = news(&Facts { looked: looked(false), ..outdated(facts()) });
    assert_eq!((line.tone, act(&line)), (Tone::Warning, Some(("update", vec!["claude-code"]))));
}

#[test]
fn only_what_the_last_look_brought_is_its_news() {
    let old = arrived("Opus 5.5", STARTED - 1);
    let new = arrived("Opus 5.6", STARTED + 1);
    let line = news(&Facts { arrivals: vec![old.clone(), new.clone()], ..facts() });
    assert!(line.tone == Tone::Plain && line.title.contains("Opus 5.6") && !line.title.contains("5.5"));
    assert_eq!(news(&Facts { arrivals: vec![old], ..facts() }), news(&facts()));
    // With a newer version out as well, both are said.
    let both = news(&Facts { arrivals: vec![new], ..outdated(facts()) });
    assert!(both.title == line.title && act(&both).is_some());
}

#[test]
fn a_newer_version_is_offered_only_where_kuvo_can_update_it() {
    assert_eq!(act(&news(&outdated(facts()))).unwrap().0, "update");
    let theirs = news(&Facts { can_update: false, ..outdated(facts()) });
    assert_eq!(theirs.action, None);
    assert_ne!(theirs.title, news(&facts()).title, "it isn't the newest");
    let working = news(&Facts { working: true, ..outdated(facts()) });
    assert_ne!(working.detail, news(&outdated(facts())).detail);
}

#[test]
fn an_update_is_under_way_until_its_agent_was_asked_what_it_brought() {
    let updating = Facts { update: Some(ProgramUpdate::Updating { at: 7_000 }), ..outdated(facts()) };
    assert_eq!(news(&updating).tone, Tone::Busy);
    assert_eq!(updating.lines().news_at, None);
    let asked = |at, answered| Some(Looked { started: 8_000, at, answered, updated_to: Some("2.0.0".into()) });
    let asking = Facts { looked: asked(None, false), ..facts() };
    assert_eq!(news(&asking), news(&updating));
    let done = news(&Facts { looked: asked(Some(9_000), true), ..facts() });
    assert!(done.tone == Tone::Plain && done.title.contains("2.0.0") && done.action.is_none());
    let silent = news(&Facts { looked: asked(Some(9_000), false), ..facts() });
    assert!(silent.tone == Tone::Warning && silent.title.contains("2.0.0"));
}

#[test]
fn a_failed_update_stays_until_a_later_look() {
    let failed = |reason: Option<&str>, at| Some(ProgramUpdate::Failed { message: "secret output".into(), reason: reason.map(Into::into), version: None, at });
    let after = Facts { update: failed(Some("No room"), ENDED + 1), ..outdated(facts()) };
    let line = news(&after);
    assert_eq!((line.tone, line.detail.as_deref(), act(&line).unwrap().0), (Tone::Warning, Some("No room"), "update"));
    assert_eq!(after.lines().news_at, None, "it still needs the person");
    // What the program printed is never in it.
    let unexplained = news(&Facts { update: failed(None, ENDED + 1), ..facts() });
    assert!(!unexplained.detail.unwrap().contains("secret"));
    assert_eq!(news(&Facts { update: failed(Some("No room"), STARTED - 1), ..outdated(facts()) }), news(&outdated(facts())));
}

fn all(facts: &[Facts]) -> Line {
    together(facts).unwrap().news.expect("news")
}

#[test]
fn together_nothing_new_takes_every_agents_answer() {
    assert!(together(&[]).is_none());
    assert_eq!(all(&[facts(), codex()]).tone, Tone::Quiet);
    let silent = all(&[facts(), Facts { looked: looked(false), ..codex() }]);
    assert!(silent.tone == Tone::Warning && silent.title.contains("Codex"));
    assert_eq!(act(&silent), Some(("look", vec!["codex-cli"])));
    let unasked = all(&[facts(), Facts { check: Some(Check::Failed { at: ENDED }), ..codex() }]);
    assert!(unasked.tone == Tone::Plain && unasked.detail.unwrap().contains("Codex"));
    let asking = Looked { started: STARTED, at: None, answered: false, updated_to: None };
    assert_eq!(all(&[facts(), Facts { looked: Some(asking), ..codex() }]).tone, Tone::Busy);
    // New models from one never hide that another couldn't be asked.
    let mixed = all(&[Facts { arrivals: vec![arrived("Opus 5.6", STARTED + 1)], ..facts() }, Facts { looked: looked(false), ..codex() }]);
    assert!(mixed.title.contains("Opus 5.6") && mixed.detail.unwrap().contains("Codex"));
}

#[test]
fn together_a_list_is_as_old_as_its_oldest_agents() {
    let quiet = |listed_at, facts: Facts| Facts { looked: None, listed_at, ..facts };
    let rest = |one, two| together(&[quiet(one, facts()), quiet(two, codex())]).unwrap().rest;
    assert_eq!(rest(Some(9_000), Some(2_000)).since, Some(2_000));
    assert_eq!(rest(Some(9_000), None).since, None);
}

#[test]
fn together_each_program_is_updated_once() {
    let work = Facts { provider: "claude-code@work".into(), ..outdated(facts()) };
    let one = all(&[outdated(facts()), work.clone(), codex()]);
    assert_eq!(act(&one), Some(("update", vec!["claude-code"])));
    let both = all(&[outdated(facts()), work, outdated(codex())]);
    assert_eq!(act(&both), Some(("updateAll", vec!["claude-code", "codex-cli"])));
}

#[test]
fn an_early_version_is_offered_only_where_its_the_only_newer_one() {
    let early = |installed: &str, latest: &str| {
        let maintenance = Maintenance { early: Some("2.0.0-alpha.1".into()), ..version(installed, Some(latest)).unwrap() };
        Facts { maintenance: Some(maintenance), ..codex() }
    };
    let line = news(&early("1.0.0", "1.0.0"));
    assert_eq!((line.tone, act(&line)), (Tone::Plain, Some(("getEarly", vec!["codex-cli"]))));
    assert_eq!(act(&news(&early("1.0.0", "1.1.0"))), Some(("update", vec!["codex-cli"])));
    assert_eq!(act(&news(&early("2.0.0-alpha.1", "1.0.0"))), None);
    assert_eq!(act(&news(&early("2.0.0", "2.0.0"))), None);
    // Kuvo downloads it: it doesn't matter how the computer's own is updated.
    let by_hand = Facts { can_update: false, ..early("1.0.0", "1.0.0") };
    assert_eq!(act(&news(&by_hand)), Some(("getEarly", vec!["codex-cli"])));
    // One that didn't finish is tried again as itself.
    let failed = ProgramUpdate::Failed { message: String::new(), reason: None, version: None, at: ENDED + 1 };
    assert_eq!(act(&news(&Facts { update: Some(failed.clone()), ..early("1.0.0", "1.0.0") })), Some(("getEarly", vec!["codex-cli"])));
    assert_eq!(act(&news(&Facts { update: Some(failed), ..early("1.0.0", "1.1.0") })), Some(("update", vec!["codex-cli"])));
    // What the look brought comes first.
    let both = news(&Facts { arrivals: vec![arrived("GPT-6.1", STARTED + 1)], ..early("1.0.0", "1.0.0") });
    assert!(both.title.contains("GPT-6.1"));
}
