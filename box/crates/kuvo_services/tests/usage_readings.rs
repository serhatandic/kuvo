// Accepted readings are the source for both rings and warnings. No provider or wall clock.
use kuvo_services::usage::readings::{Milestone, Source, Trail, Window};
use std::collections::BTreeSet;
const MIN: u64 = 60_000;
const START: u64 = 1_000_000_000;
const RESET: u64 = START + 300 * MIN;
fn reading(at: u64, used: f64, reset: u64) -> Window {
    Window {
        id: "primary".into(),
        used,
        minutes: Some(300),
        resets_at: Some(reset),
        model: None,
        name: None,
        amount: None,
        read: at,
        source: Source::Usage,
    }
}
fn toggles() -> BTreeSet<Milestone> {
    [
        Milestone::UnderTenPercent,
        Milestone::HealthyToClose,
        Milestone::CloseToRunningOut,
    ]
    .into()
}
#[test]
fn a_go_rolling_read_reanchors_even_if_this_computer_missed_the_idle_window() {
    let first = Window { id: "rolling".into(), ..reading(START, 0.22, START + 60 * MIN) };
    let mut trail = Trail::new(first.clone()).unwrap();
    let next = Window { used: 0.12, read: START + MIN,
        resets_at: Some(START + 300 * MIN), ..first };
    assert_eq!(trail.observe(next.clone(), &toggles()), Some(vec![]));
    assert_eq!(trail.current, next);
    let reset = next.resets_at.unwrap();
    let nearing = Window { used: 0.89, read: START + 2 * MIN, ..next };
    assert_eq!(trail.observe(nearing.clone(), &toggles()), Some(vec![]));
    let crossing = Window { used: 0.91, read: START + 3 * MIN,
        resets_at: Some(reset - 1_000), ..nearing };
    assert!(trail.observe(crossing, &toggles()).unwrap().contains(&Milestone::UnderTenPercent));
    assert_eq!(trail.current.resets_at, Some(reset));
}

#[test]
fn a_new_read_of_an_old_window_and_a_single_fake_refill_do_not_replace_the_reading() {
    let mut trail = Trail::new(reading(START + 120 * MIN, 0.8, RESET)).unwrap();
    assert_eq!(
        trail.observe(
            reading(START + 121 * MIN, 0.99, RESET - 60 * MIN),
            &toggles()
        ),
        None
    );
    assert_eq!(
        trail.observe(
            reading(START + 122 * MIN, 0.0, RESET + 122 * MIN),
            &toggles()
        ),
        None
    );
    assert_eq!(trail.current.used, 0.8);
    assert_eq!(trail.current.resets_at, Some(RESET));
    assert_eq!(
        trail.observe(reading(START + 123 * MIN, 0.81, RESET), &toggles()),
        Some(vec![])
    );
    assert_eq!(trail.current.used, 0.81);
}
#[test]
fn noisy_readings_do_not_rearm_the_warning_in_the_same_window() {
    let mut trail = Trail::new(reading(START + 160 * MIN, 0.88, RESET)).unwrap();
    assert_eq!(
        trail.observe(reading(START + 161 * MIN, 0.92, RESET), &toggles()),
        Some(vec![Milestone::UnderTenPercent])
    );
    assert_eq!(
        trail.observe(reading(START + 162 * MIN, 0.90, RESET + MIN), &toggles()),
        Some(vec![])
    );
    assert_eq!(
        trail.observe(reading(START + 163 * MIN, 0.93, RESET + MIN), &toggles()),
        Some(vec![])
    );
    assert_eq!(trail.current.resets_at, Some(RESET));
}
#[test]
fn new_window_has_no_projection_from_old_samples() {
    let mut trail = Trail::new(reading(START + 240 * MIN, 0.7, RESET)).unwrap();
    trail.observe(reading(START + 250 * MIN, 0.8, RESET), &toggles());
    trail.observe(reading(START + 260 * MIN, 0.9, RESET), &toggles());
    assert!(trail.runs_out());
    assert_eq!(
        trail.observe(reading(RESET + MIN, 0.01, RESET + 300 * MIN), &toggles()),
        Some(vec![])
    );
    assert!(!trail.projected());
    assert_eq!(trail.current.used, 0.01);
}
#[test]
fn a_corroborated_recovery_rearms_a_real_crossing_without_accepting_old_peer_state() {
    let mut trail = Trail::new(reading(START + 160 * MIN, 0.88, RESET)).unwrap();
    let milestone = Milestone::UnderTenPercent;
    assert_eq!(
        trail.observe(reading(START + 161 * MIN, 0.92, RESET), &toggles()),
        Some(vec![milestone])
    );
    let old = trail.clone();
    assert_eq!(trail.occurrence(milestone), 1);
    assert_eq!(
        trail.observe(reading(START + 162 * MIN, 0.84, RESET), &toggles()),
        None
    );
    assert_eq!(
        trail.observe(reading(START + 163 * MIN, 0.84, RESET), &toggles()),
        Some(vec![])
    );
    trail.merge_fired(&old);
    assert_eq!(
        trail.observe(reading(START + 164 * MIN, 0.91, RESET), &toggles()),
        Some(vec![milestone])
    );
    assert_eq!(trail.occurrence(milestone), 2);
}
#[test]
fn an_off_toggle_does_not_consume_an_unannounced_crossing() {
    let mut trail = Trail::new(reading(START + 160 * MIN, 0.89, RESET)).unwrap();
    assert_eq!(
        trail.observe(reading(START + 161 * MIN, 0.91, RESET), &BTreeSet::new()),
        Some(vec![])
    );
    assert_eq!(
        trail.observe(reading(START + 162 * MIN, 0.92, RESET), &toggles()),
        Some(vec![Milestone::UnderTenPercent])
    );
}

#[test]
fn projected_crossings_only_follow_accepted_samples_in_the_same_window() {
    let mut trail = Trail::new(reading(START + 120 * MIN, 0.1, RESET)).unwrap();
    let all = toggles();
    for (minute, used) in [(130, 0.12), (140, 0.14)] {
        assert_eq!(
            trail.observe(reading(START + minute * MIN, used, RESET), &all),
            Some(vec![])
        );
    }
    assert_eq!(
        trail.observe(reading(START + 160 * MIN, 0.285, RESET), &all),
        Some(vec![Milestone::HealthyToClose])
    );
    assert_eq!(
        trail.observe(reading(START + 170 * MIN, 0.4, RESET), &all),
        Some(vec![Milestone::CloseToRunningOut])
    );
    assert_eq!(
        trail.observe(reading(START + 180 * MIN, 0.5, RESET), &all),
        Some(vec![])
    );
    assert_eq!(
        trail.observe(reading(START + 181 * MIN, 0.99, RESET - 60 * MIN), &all),
        None
    );
    assert_eq!(trail.occurrence(Milestone::HealthyToClose), 1);
    assert_eq!(trail.occurrence(Milestone::CloseToRunningOut), 1);
}

#[test]
fn disabling_one_projection_warning_does_not_disable_the_other_warnings() {
    use Milestone::{CloseToRunningOut, HealthyToClose, UnderTenPercent};
    for enabled in [
        BTreeSet::new(),
        BTreeSet::from([HealthyToClose]),
        BTreeSet::from([CloseToRunningOut, UnderTenPercent]),
        toggles(),
    ] {
        let mut trail = Trail::new(reading(START + 120 * MIN, 0.1, RESET)).unwrap();
        for (minute, used, expected) in [
            (130, 0.12, None),
            (140, 0.14, None),
            (160, 0.285, Some(HealthyToClose)),
            (170, 0.4, Some(CloseToRunningOut)),
            (180, 0.92, Some(UnderTenPercent)),
            (181, 0.93, None),
        ] {
            let expected = expected
                .filter(|m| enabled.contains(m))
                .into_iter()
                .collect::<Vec<_>>();
            assert_eq!(
                trail.observe(reading(START + minute * MIN, used, RESET), &enabled),
                Some(expected),
                "enabled {enabled:?}, observation {minute}"
            );
        }
    }
}

#[test]
fn hidden_metrics_reprime_after_restart_but_keep_occurrence_ids() {
    let mut trail = Trail::new(reading(START + 160 * MIN, 0.89, RESET)).unwrap();
    let all = toggles();
    let almost = Milestone::UnderTenPercent;
    assert_eq!(
        trail.observe_visible(reading(START + 161 * MIN, 0.91, RESET), Some(&all)),
        Some(vec![almost])
    );
    // Two consistent recoveries while hidden, then the first visible reading
    // is a baseline rather than a replay of the old warning.
    trail.observe_visible(reading(START + 162 * MIN, 0.82, RESET), None);
    trail.observe_visible(reading(START + 163 * MIN, 0.82, RESET), None);
    assert!(!trail.notice_state().primed);
    let mut trail: Trail = serde_json::from_slice(&serde_json::to_vec(&trail).unwrap()).unwrap();
    assert_eq!(
        trail.observe_visible(reading(START + 164 * MIN, 0.82, RESET), Some(&all)),
        Some(vec![])
    );
    assert_eq!(trail.occurrence(almost), 1);
    assert_eq!(
        trail.observe_visible(reading(START + 165 * MIN, 0.92, RESET), Some(&all)),
        Some(vec![almost])
    );
    assert_eq!(trail.occurrence(almost), 2);
}

#[test]
fn cold_start_and_unknown_cadence_do_not_invent_a_projection() {
    let all = toggles();
    let mut first = reading(START + 160 * MIN, 0.95, RESET);
    first.minutes = None;
    first.resets_at = None;
    let mut trail = Trail::new(first.clone()).unwrap();
    assert_eq!(trail.occurrence(Milestone::UnderTenPercent), 0);
    first.read += MIN;
    first.used = 0.98;
    assert_eq!(trail.observe(first, &all), Some(vec![]));
    assert!(!trail.projected());
    assert!(!trail.runs_out());
}

#[test]
fn a_direct_jump_to_running_out_does_not_also_fire_the_close_warning() {
    let all = toggles();
    let mut trail = Trail::new(reading(START + 120 * MIN, 0.1, RESET)).unwrap();
    for (minute, used) in [(130, 0.12), (140, 0.14)] {
        assert_eq!(
            trail.observe(reading(START + minute * MIN, used, RESET), &all),
            Some(vec![])
        );
    }
    assert_eq!(
        trail.observe(reading(START + 160 * MIN, 0.4, RESET), &all),
        Some(vec![Milestone::CloseToRunningOut])
    );
    assert_eq!(trail.occurrence(Milestone::HealthyToClose), 0);
}

#[test]
fn an_unknown_period_has_only_the_level_warning_and_exact_ten_percent_is_not_under() {
    let all = toggles();
    let mut first = reading(START + 160 * MIN, 0.8, RESET);
    first.minutes = None;
    first.resets_at = None;
    let mut trail = Trail::new(first.clone()).unwrap();
    first.read += MIN;
    first.used = 0.90;
    assert_eq!(trail.observe(first.clone(), &all), Some(vec![]));
    first.read += MIN;
    first.used = 0.92;
    assert_eq!(
        trail.observe(first.clone(), &all),
        Some(vec![Milestone::UnderTenPercent])
    );
    first.read += MIN;
    first.used = 0.95;
    assert_eq!(trail.observe(first, &all), Some(vec![]));
}

#[test]
fn real_new_window_rearms_level_warning_but_small_reset_jitter_does_not() {
    let all = toggles();
    let almost = Milestone::UnderTenPercent;
    let mut trail = Trail::new(reading(START + 160 * MIN, 0.89, RESET)).unwrap();
    assert_eq!(
        trail.observe(reading(START + 161 * MIN, 0.91, RESET), &all),
        Some(vec![almost])
    );
    assert_eq!(
        trail.observe(reading(START + 162 * MIN, 0.92, RESET + 90), &all),
        Some(vec![])
    );
    let reset = RESET + 300 * MIN;
    assert_eq!(
        trail.observe(reading(RESET + MIN, 0.5, reset), &all),
        Some(vec![])
    );
    assert_eq!(
        trail.observe(reading(RESET + 2 * MIN, 0.91, reset), &all),
        Some(vec![almost])
    );
    assert_eq!(trail.occurrence(almost), 1);
}

#[test]
fn a_missing_or_invalid_read_preserves_the_previous_notice_signal() {
    let all = toggles();
    let mut trail = Trail::new(reading(START + 160 * MIN, 0.89, RESET)).unwrap();
    assert_eq!(
        trail.observe(reading(START + 161 * MIN, f64::NAN, RESET), &all),
        None
    );
    assert_eq!(trail.current.used, 0.89);
    assert_eq!(
        trail.observe(reading(START + 162 * MIN, 0.91, RESET), &all),
        Some(vec![Milestone::UnderTenPercent])
    );
}

#[test]
fn weekly_forecasts_keep_dense_samples_through_restart_and_reset_jitter() {
    use kuvo_services::usage::readings::CardPrediction;
    let week = 7 * 24 * 60 * MIN;
    let weekly = |at, used, reset| Window {
        id: "secondary".into(),
        minutes: Some(10080),
        ..reading(at, used, reset)
    };
    let reset = START + week;
    let mut trail = Trail::new(weekly(START, 0.42, reset)).unwrap();
    assert_eq!(trail.card_prediction(START), None);
    for minute in 1..=480 {
        assert!(
            trail
                .observe(weekly(START + minute * MIN, 0.42, reset), &toggles())
                .is_some()
        );
    }
    let now = START + 480 * MIN;
    assert_eq!(trail.card_prediction(now), Some(CardPrediction::Lasts));
    let saved = serde_json::to_vec(&trail).unwrap();
    // Dense observations are folded by time bucket, not an ever-growing log.
    assert!(saved.len() < 10_000);
    let mut restarted: Trail = serde_json::from_slice(&saved).unwrap();
    assert_eq!(restarted.card_prediction(now), Some(CardPrediction::Lasts));
    // A six-minute forward jump is not a new quota period without a refill.
    // Reject it without discarding the established forecast.
    assert!(
        restarted
            .observe(weekly(now + MIN, 0.42, reset + 6 * MIN), &toggles())
            .is_none()
    );
    assert_eq!(
        restarted.card_prediction(now + MIN),
        Some(CardPrediction::Lasts)
    );
    assert_eq!(restarted.current.resets_at, Some(reset));
    assert!(
        restarted
            .observe(weekly(now + 2 * MIN, 0.42, reset), &toggles())
            .is_some()
    );
    assert_eq!(
        restarted.card_prediction(now + 2 * MIN),
        Some(CardPrediction::Lasts)
    );
    assert!(
        restarted
            .observe(weekly(reset + MIN, 0.03, reset + week), &toggles())
            .is_some()
    );
    assert_eq!(restarted.card_prediction(reset + MIN), None);
    for hour in [2, 4, 7] {
        assert!(
            restarted
                .observe(
                    weekly(reset + hour * 60 * MIN, 0.03, reset + week),
                    &toggles()
                )
                .is_some()
        );
    }
    assert_eq!(
        restarted.card_prediction(reset + 7 * 60 * MIN),
        Some(CardPrediction::Lasts)
    );
}
#[test]
fn once_the_old_window_has_reset_its_next_is_taken_even_without_a_drop() {
    // Hardly used before its reset: the next window reads about the same.
    let mut trail = Trail::new(reading(START + 120 * MIN, 0.01, RESET)).unwrap();
    assert_eq!(
        trail.observe(reading(RESET + MIN, 0.0, RESET + 300 * MIN), &toggles()),
        Some(vec![])
    );
    assert_eq!(trail.current.resets_at, Some(RESET + 300 * MIN));
    assert_eq!(trail.current.used, 0.0);
    // Last read early, and the next window used more by its first read.
    let mut trail = Trail::new(reading(START + 10 * MIN, 0.4, RESET)).unwrap();
    assert_eq!(
        trail.observe(
            reading(RESET + 200 * MIN, 0.45, RESET + 300 * MIN),
            &toggles()
        ),
        Some(vec![])
    );
    assert_eq!(trail.current.resets_at, Some(RESET + 300 * MIN));
    assert_eq!(trail.current.used, 0.45);
    // Before the old reset, a later reset without a drop is still no new window.
    let mut trail = Trail::new(reading(START + 120 * MIN, 0.5, RESET)).unwrap();
    assert_eq!(
        trail.observe(
            reading(START + 130 * MIN, 0.5, RESET + 130 * MIN),
            &toggles()
        ),
        None
    );
    assert_eq!(trail.current.resets_at, Some(RESET));
}
#[test]
fn a_run_out_notice_and_the_card_tell_the_same_forecast() {
    use kuvo_services::usage::readings::CardPrediction;
    // At this pace it runs out half a minute before the reset.
    let mut trail = Trail::new(reading(RESET - 60 * MIN, 0.405, RESET)).unwrap();
    assert_eq!(
        trail.observe(reading(RESET - 45 * MIN, 0.555, RESET), &toggles()),
        Some(vec![])
    );
    assert_eq!(
        trail.observe(reading(RESET - 30 * MIN, 0.705, RESET), &toggles()),
        Some(vec![Milestone::CloseToRunningOut])
    );
    assert!(
        matches!(
            trail.card_prediction(RESET - 30 * MIN),
            Some(CardPrediction::RunsOut { at, reset }) if reset == RESET && at < RESET && at >= RESET - 5 * MIN
        ),
        "{:?}",
        trail.card_prediction(RESET - 30 * MIN)
    );
}
#[test]
fn a_pause_in_steady_use_does_not_warn_of_running_out_again() {
    // Steep use, a pause, then steep again within the hour the pace is judged over: one warning.
    let mut used = 0.10;
    let mut trail = Trail::new(reading(RESET - 200 * MIN, used, RESET)).unwrap();
    let mut warned = 0;
    for step in 1..=20 {
        let at = RESET - 200 * MIN + step * 5 * MIN;
        if at <= RESET - 170 * MIN || at > RESET - 130 * MIN {
            used += 0.05;
        }
        let fired = trail.observe(reading(at, used, RESET), &toggles()).unwrap();
        warned += fired
            .iter()
            .filter(|m| **m == Milestone::CloseToRunningOut)
            .count();
    }
    assert!(used > 0.7 && used < 0.9, "{used}");
    assert_eq!(warned, 1);
}
#[test]
fn an_older_window_read_first_gives_way_to_two_matching_readings_of_the_current_one() {
    // A weekly limit read once from a sign-in still on the window before a reset was used (99%
    // used, resetting tomorrow), then the account's current window (41% used, resetting in four
    // days, begun before that first reading) read twice: the current one is taken, not refused
    // until the older window's reset.
    let week = 7 * 24 * 60 * MIN;
    let weekly = |at, used, reset| Window {
        minutes: Some(10080),
        ..reading(at, used, reset)
    };
    let older = START + week;
    let current = older + 3 * 24 * 60 * MIN;
    let first = START + 6 * 24 * 60 * MIN;
    let mut trail = Trail::new(weekly(first, 0.99, older)).unwrap();
    assert_eq!(
        trail.observe(weekly(first + MIN / 2, 0.41, current), &toggles()),
        None
    );
    assert_eq!(trail.current.used, 0.99);
    assert_eq!(
        trail.observe(weekly(first + 5 * MIN, 0.41, current), &toggles()),
        Some(vec![])
    );
    assert_eq!(trail.current.used, 0.41);
    assert_eq!(trail.current.resets_at, Some(current));
    // The older window's reading comes again: it never takes the place of the current one.
    assert_eq!(
        trail.observe(weekly(first + 6 * MIN, 0.99, older), &toggles()),
        None
    );
    assert_eq!(trail.current.used, 0.41);
    // Once the older window's reset has passed, a later window is taken at its first reading.
    let mut trail = Trail::new(weekly(first, 0.99, older)).unwrap();
    assert_eq!(
        trail.observe(weekly(older + MIN, 0.45, current), &toggles()),
        Some(vec![])
    );
    assert_eq!(trail.current.used, 0.45);
}

#[tokio::test]
async fn a_new_team_quota_answer_withdraws_an_old_personal_grok_ring_on_another_computer() {
    use kuvo_services::usage::{
        limits::{Account, Provider, Service},
        limits_peers::Reading,
        plan_facts::{Facts, Problem, ProblemReason},
        settings,
    };
    use std::collections::BTreeMap;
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
    let account = Account {
        provider: "grok-cli".into(),
        service: Provider::Grok,
        account: Some("default".into()),
        label: None,
        identity: Some("abcdefabcdefabcd".into()),
        sign_in: "fixture".into(),
        login: None,
        notice_card: None,
    };
    let at = START + 2 * MIN;
    let older = reading(at - MIN, 0.3, RESET);
    service.confirm_standalone_accounts(
        std::slice::from_ref(&account),
        &Default::default(),
        at - MIN,
    );
    service.peer_roster(
        &BTreeMap::from([("laptop".into(), "Laptop".into())]),
        None,
        at,
    );
    let mail = serde_json::json!({"at":at,"accounts":[{
        "provider":"grok-cli","service":"grok","agent":"grok","account":"default",
        "identity":"abcdefabcdefabcd","checked":at-MIN,"plan":"SuperGrok","windows":[older]
    }]});
    service.take_peer(
        "laptop",
        "Laptop",
        Reading::from(&mail, at, None).unwrap(),
        at,
    );
    assert_eq!(
        service.answer(at)["data"]["rows"][0]["windows"][0]["used"],
        0.3
    );
    service
        .observe_confirmed_facts(
            account,
            vec![],
            Facts {
                no_allowance: Some(true),
                checked: Some(at),
                values_read: Some(at),
                problem: Some(Problem::failed(
                    ProblemReason::NoSource,
                    "Grok team accounts have no personal quota.",
                )),
                ..Default::default()
            },
            at,
            at,
        )
        .unwrap();
    assert_eq!(service.answer(at)["data"]["rows"], serde_json::json!([]));
}

/// A usage service on a scratch home, as a computer named Mini runs it.
async fn mini_service(
    home: &std::path::Path,
) -> (kuvo_services::usage::limits::Service, kuvo_setup::SetupRuntime) {
    use kuvo_services::usage::{limits::Service, settings};
    let setup = kuvo_setup::SetupRuntime::prepare(home, "Fixture".into(), false, None)
        .await
        .unwrap()
        .start(None)
        .unwrap();
    let service = Service::new(
        home.to_owned(),
        settings::Service::new(home.to_owned(), setup.handle()),
        Default::default(),
        "Mini".into(),
        "mini".into(),
    );
    (service, setup)
}

fn antigravity_window(id: &str, name: &str, minutes: u32, used: f64, at: u64) -> Window {
    Window {
        id: id.into(),
        name: Some(name.into()),
        minutes: Some(minutes),
        resets_at: Some(at + 3 * 24 * 60 * MIN),
        ..reading(at, used, RESET)
    }
}

/// #5770: Antigravity is read from agy's own local server, which runs only while agy works. A
/// reading it took stays current for thirty minutes, in its level's colour, even once the reader
/// finds nothing to read; then it greys, saying why, and never "isn't readable" beside a current one.
#[tokio::test]
async fn a_reading_taken_while_antigravity_ran_stays_current_for_its_thirty_minutes() {
    use kuvo_services::usage::{
        limits::{Account, Provider},
        plan_facts::{Facts, Problem, ProblemReason},
    };
    let home = tempfile::tempdir().unwrap();
    let (service, _setup) = mini_service(home.path()).await;
    let account = Account {
        provider: "antigravity".into(),
        service: Provider::Antigravity,
        account: Some("default".into()),
        label: None,
        identity: None,
        sign_in: "fixture".into(),
        login: None,
        notice_card: None,
    };
    let read = START + 2 * MIN;
    service.confirm_standalone_accounts(std::slice::from_ref(&account), &Default::default(), read);
    service
        .observe_confirmed_facts(
            account.clone(),
            vec![
                antigravity_window("gemini-weekly", "Gemini · Weekly", 10080, 0.9, read),
                antigravity_window("3p-weekly", "Claude and GPT · Weekly", 10080, 0.1, read),
            ],
            Facts { checked: Some(read), ..Default::default() },
            read,
            read,
        )
        .unwrap();
    // Five minutes on, agy has stopped: the reader has nothing to ask.
    let after = read + 5 * MIN;
    service
        .observe_confirmed_facts(
            account,
            vec![],
            Facts {
                checked: Some(after),
                problem: Some(Problem::failed(
                    ProblemReason::NoSource,
                    "Antigravity's usage is read only while it runs.",
                )),
                ..Default::default()
            },
            after,
            after,
        )
        .unwrap();
    let row = |at: u64| {
        let answer = service.answer(at);
        answer["data"]["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["provider"] == "antigravity")
            .cloned()
            .unwrap_or_else(|| panic!("no Antigravity row: {answer}"))
    };
    let current = row(read + 29 * MIN);
    let card = &current["card"];
    assert!(card.get("stale").is_none(), "{card}");
    assert!(card.get("asOf").is_none(), "{card}");
    assert!(card.get("note").is_none(), "{card}");
    assert_eq!(card["updated"][0]["at"], read, "{card}");
    assert!(card["lines"].as_array().unwrap().iter().all(|l| l.get("stale").is_none()), "{card}");
    assert!(
        current["usage"]["meters"].as_array().unwrap().iter().all(|m| m["state"] == "fresh"),
        "{}",
        current["usage"]
    );
    let gemini = current["usage"]["meters"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["window"] == "gemini-weekly")
        .unwrap();
    assert_eq!(gemini["level"], "over");
    assert_eq!(gemini["freshUntil"], read + 30 * MIN);
    for ring in current["rings"].as_object().unwrap().values() {
        assert_eq!(ring["state"], "fresh", "{ring}");
    }
    assert!(!current.to_string().contains("isn't readable"));
    // (What an agent's plan_limits tool says: when it was read, and why it isn't read again now.)
    let words = service.describe_at(Some("UTC"), read + 29 * MIN);
    assert!(words.contains("Gemini · Weekly: 90% used"), "{words}");
    assert!(words.contains("as of 29m ago"), "{words}");
    assert!(words.contains("  - Antigravity's usage is read only while it runs."), "{words}");
    assert!(!words.contains("Not read just now"), "{words}");

    let old = row(read + 30 * MIN);
    let card = &old["card"];
    assert_eq!(card["stale"], true, "{card}");
    assert_eq!(card["asOf"][0]["at"], read, "{card}");
    assert_eq!(card["note"], "Antigravity's usage is read only while it runs.", "{card}");
    assert!(old["usage"]["meters"].as_array().unwrap().iter().all(|m| m["state"] == "stale"));
}

/// A turn's own reading isn't the reader's: a reader that failed after it doesn't age it.
#[tokio::test]
async fn a_turns_reading_stays_current_when_the_reader_fails_after_it() {
    use kuvo_services::usage::{
        limits::{Account, Provider},
        plan_facts::{Facts, Problem, ProblemReason},
    };
    let home = tempfile::tempdir().unwrap();
    let (service, _setup) = mini_service(home.path()).await;
    let account = Account {
        provider: "grok-cli".into(),
        service: Provider::Grok,
        account: Some("default".into()),
        label: None,
        identity: Some("abcdefabcdefabcd".into()),
        sign_in: "fixture".into(),
        login: None,
        notice_card: None,
    };
    let read = START + 2 * MIN;
    service.confirm_standalone_accounts(std::slice::from_ref(&account), &Default::default(), read);
    service
        .observe(
            account.clone(),
            vec![Window { source: Source::Turn, ..reading(read, 0.75, RESET) }],
            read,
        )
        .unwrap();
    let after = read + MIN;
    service
        .observe_confirmed_facts(
            account,
            vec![],
            Facts {
                checked: Some(after),
                problem: Some(Problem::failed(
                    ProblemReason::Connection,
                    "Couldn't reach Grok's usage reader.",
                )),
                ..Default::default()
            },
            after,
            after,
        )
        .unwrap();
    let answer = service.answer(read + 29 * MIN);
    let row = &answer["data"]["rows"][0];
    assert_eq!(row["usage"]["meters"][0]["state"], "fresh", "{row}");
    assert_eq!(row["usage"]["meters"][0]["freshUntil"], read + 30 * MIN);
    assert!(row["card"].get("stale").is_none(), "{row}");
    let answer = service.answer(read + 30 * MIN);
    assert_eq!(answer["data"]["rows"][0]["usage"]["meters"][0]["state"], "stale");
}
