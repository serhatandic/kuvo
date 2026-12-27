use std::fs;

use serde_json::json;

use super::*;

fn rule(action: &str, resource: &str, effect: &str) -> Rule {
    Rule::new(action, resource, effect)
}

fn machine(settings: Option<serde_json::Value>) -> (tempfile::TempDir, Approvals) {
    let home = tempfile::tempdir().expect("home");
    fs::create_dir_all(home.path().join("box")).expect("box");
    if let Some(settings) = settings {
        fs::write(home.path().join("box/opencode.json"), settings.to_string()).expect("settings");
    }
    let approvals = Approvals::new(home.path(), false);
    (home, approvals)
}

#[test]
fn ask_first_asks_before_everything_and_keeps_settings_and_its_folders() {
    let settings = [
        rule("shell", "git status*", "allow"),
        rule("shell", "rm -rf*", "deny"),
        rule("external_directory", "/work/*", "allow"),
    ];
    let current = [
        rule("shell", "*", "ask"),
        rule("external_directory", "/bots/bot_a/*", "allow"),
        rule("external_directory", "/work/*", "allow"),
    ];
    let made = refreshed_rules(&current, &settings);
    let asks: Vec<_> = made
        .iter()
        .take(7)
        .map(|rule| rule.action.as_str())
        .collect();
    assert_eq!(
        asks,
        [
            "edit",
            "write",
            "patch",
            "shell",
            "webfetch",
            "kuvo_browser_save_pdf",
            "kuvo_browser_upload",
        ],
        "outside folders aren't asked about where Settings doesn't allow them everywhere"
    );
    assert_eq!(
        made[7..],
        [
            rule("external_directory", "/bots/bot_a/*", "allow"),
            rule("external_directory", "/work/**", "allow"),
            rule("shell", "git status*", "allow"),
            rule("shell", "rm -rf*", "deny"),
        ],
        "a folder Settings names is Settings' to say"
    );
}

#[test]
fn a_folder_no_longer_allowed_in_settings_isnt_allowed_in_a_session_that_was_there() {
    let settings = |folders: &[&str]| {
        let rules: Vec<_> = folders.iter().map(|folder| json!({ "action": "external_directory", "resource": folder, "effect": "allow" })).collect();
        Some(json!({ "permissions": rules }))
    };
    let (home, approvals) = machine(settings(&["/work", "/srv/data", "/letters*"]));
    let change = |folders: &[&str]| {
        kuvo_store::settings::save(home.path(), settings(folders).unwrap().as_object().unwrap()).unwrap();
    };
    let says = |made: &[Rule], name: &str| {
        made.iter().rev().find(|rule| rule.action == "external_directory" && rule.resource != "*" && kuvo_store::skills::matches_glob(&rule.resource, name)).map(|rule| rule.effect.clone())
    };
    let own = [rule("external_directory", "/bots/bot_a/*", "allow"), rule("external_directory", "/srv/data/*", "allow")];
    for mode in [Approval::AskFirst, Approval::AcceptEdits, Approval::FullAccess] {
        change(&["/work", "/letters*"]);
        let made = approvals.rules(mode, &own, &[]);
        for name in ["/bots/bot_a/*", "/srv/data/*", "/work/shop/*", "/letters-2026/*"] {
            assert_eq!(says(&made, name).as_deref(), Some("allow"), "{mode:?} {name}");
        }
        // Out of Settings, it's out of the session; the session's own folders stay.
        change(&[]);
        let made = approvals.rules(mode, &made, &[]);
        for (name, effect) in [("/work/shop/*", None), ("/letters-2026/*", None), ("/bots/bot_a/*", Some("allow")), ("/srv/data/*", Some("allow"))] {
            assert_eq!(says(&made, name).as_deref(), effect, "{mode:?} {name}");
        }
        assert_eq!(approvals.rules(mode, &made, &[]), made, "{mode:?}");
    }
    // As an earlier version kept them, all spelled alike: Settings' go as soon as it's told apart.
    change(&["/work"]);
    let before = [rule("shell", "*", "ask"), own[0].clone(), rule("external_directory", "/work/*", "allow")];
    let made = approvals.rules(Approval::AskFirst, &before, &[]);
    assert_eq!(says(&made, "/work/shop/*").as_deref(), Some("allow"));
    change(&[]);
    let made = approvals.rules(Approval::AskFirst, &made, &[]);
    assert_eq!(says(&made, "/work/shop/*"), None);
    assert_eq!(says(&made, "/bots/bot_a/*").as_deref(), Some("allow"));
}

#[test]
fn your_own_rules_hold_in_every_mode() {
    let settings = json!({ "permissions": [
        { "action": "shell", "resource": "npm publish *", "effect": "ask" },
        { "action": "shell", "resource": "npm *", "effect": "allow" },
        { "action": "shell", "resource": "*--force*", "effect": "ask" },
        { "action": "edit", "resource": "*", "effect": "ask" },
        { "action": "webfetch", "resource": "*", "effect": "deny" },
    ] });
    let (_home, approvals) = machine(Some(settings));
    for mode in [Approval::AskFirst, Approval::AcceptEdits, Approval::FullAccess] {
        let made = approvals.rules(mode, &[], &[]);
        let says = |action: &str, name: &str| made.iter().rev().find(|rule| rule.action == action && kuvo_store::skills::matches_glob(&rule.resource, name)).map(|rule| rule.effect.as_str());
        assert_eq!(says("shell", "npm publish --tag next"), Some("ask"), "{mode:?}");
        assert_eq!(says("shell", "npm test"), Some("allow"), "{mode:?}");
        assert_eq!(says("shell", "npm install --force"), Some("ask"), "{mode:?}");
        assert_eq!(says("write", "src/a.rs"), Some("ask"), "{mode:?}");
        assert_eq!(says("webfetch", "https://example.com"), Some("deny"), "{mode:?}");
        // And the mode is still told by its own rules.
        let notes = json!({ "kuvo": { "approval": mode, "applied": mode } });
        assert!(approvals.of(&json!({ "permissions": made, "metadata": notes }), false, &approvals.here()).stored, "{mode:?}");
        // Made again from what's there, they're the same: a rule taken out of Settings leaves nothing.
        assert_eq!(approvals.rules(mode, &made, &[]), made, "{mode:?}");
    }
}

#[test]
fn turning_full_access_off_here_leaves_how_the_others_start() {
    let (home, approvals) = machine(None);
    kuvo_store::new_sessions::change_start(home.path(), |start| start.everywhere = Some("fullAccess".into())).unwrap();
    assert_eq!(approvals.default_approval(), Approval::FullAccess);
    approvals.change_access(Some(false), None).unwrap();
    assert_eq!(approvals.default_approval(), Approval::AskFirst);
    let start = approvals.start().unwrap();
    assert_eq!((start.everywhere.as_deref(), start.own.as_deref()), (Some("fullAccess"), Some("askFirst")));
}

#[test]
fn a_computer_nobody_chose_on_waits_for_the_setups_choice() {
    let (_home, approvals) = machine(None);
    approvals.since().unwrap();
    assert_eq!(approvals.start().unwrap(), Start::default());
}

#[test]
fn a_new_bot_has_full_access_and_your_own_sessions_start_as_before() {
    let kept = |home: &tempfile::TempDir| kuvo_store::new_sessions::read_approvals(home.path()).unwrap();
    // What the person chose here before, as an earlier version kept it.
    let chosen = |mode: &str| {
        let (home, approvals) = machine(None);
        kuvo_store::new_sessions::change_approvals(home.path(), |kept| kept.extend([("last".to_owned(), json!(mode)), ("since".to_owned(), json!(1))])).unwrap();
        (home, approvals)
    };
    // Nobody chose yet: making one confirms it here, and a session of yours still asks first.
    let (home, approvals) = machine(None);
    approvals.since().unwrap();
    assert!(!approvals.full_access_allowed(), "only looked at");
    assert_eq!(approvals.for_new_bot().unwrap(), Approval::FullAccess);
    assert_eq!(approvals.effective(Approval::FullAccess).0, Approval::FullAccess);
    assert_eq!((approvals.default_approval(), approvals.start().unwrap()), (Approval::AskFirst, Start::default()));
    assert_eq!(kept(&home).get("last"), None, "the setup's choice still counts, once it has one");
    // (A mode left there from when it was on doesn't come back with it.)
    let (_home, approvals) = chosen("fullAccess");
    let before = approvals.start().unwrap().here().to_owned();
    approvals.for_new_bot().unwrap();
    assert_eq!((approvals.start().unwrap().here(), approvals.default_approval()), (before.as_str(), Approval::AskFirst));
    // Turned off here, it stays off, also for a bot that has it.
    let (_home, approvals) = chosen("acceptEdits");
    approvals.for_new_bot().unwrap();
    assert_eq!((approvals.default_approval(), approvals.start().unwrap().here()), (Approval::AcceptEdits, "acceptEdits"), "your own sessions start as you chose");
    approvals.change_access(Some(false), None).unwrap();
    assert_eq!(approvals.for_new_bot().unwrap(), Approval::AcceptEdits);
    assert_eq!(approvals.effective(Approval::FullAccess).0, Approval::AskFirst);
}

#[test]
fn an_unkept_bot_gets_this_computers_default_and_auto_asks_first_without_the_sandbox() {
    let (_home, approvals) = machine(Some(json!({})));
    let rules = [rule("external_directory", "/bots/bot_a/*", "allow")];
    let kept = approvals.of_bot(&rules, None);
    assert!(!kept.stored);
    assert_eq!(kept.approval, Approval::AskFirst);
    assert_eq!(kept.effective, Approval::AskFirst);
    let made = approvals.rules(kept.effective, &rules, &[]);
    assert_eq!(made[0], rule("edit", "*", "ask"));
    assert_eq!(made.last(), Some(&rules[0]));
}

#[test]
fn full_access_is_had_only_once_confirmed_and_never_holds_env_reads() {
    let (_home, approvals) = machine(None);
    assert_eq!(
        approvals.effective(Approval::FullAccess).0,
        Approval::AskFirst
    );
    approvals.change_access(Some(true), None).unwrap();
    approvals.start_here(Some("fullAccess")).unwrap();
    assert_eq!(approvals.default_approval(), Approval::FullAccess);
    assert_eq!(
        approvals.effective(Approval::FullAccess).0,
        Approval::FullAccess
    );
    // (A machine whose settings aren't its own yet runs with the Don't Allows it has.)
    assert_eq!(approvals.permissions_here(), None);
    let made = approvals.rules(Approval::FullAccess, &[rule("bash", "x", "deny")], &[]);
    assert_eq!(
        &made[..4],
        [
            rule("read", "*.env", "allow"),
            rule("read", "*.env.*", "allow"),
            rule("doom_loop", "*", "allow"),
            rule("external_directory", "*", "allow"),
        ]
    );
    assert_eq!(made[4], rule("bash", "x", "deny"));
}

#[test]
fn a_kept_approval_holds_while_its_rules_are_those_made_for_it() {
    let (_home, approvals) = machine(Some(json!({})));
    let rules = [rule("shell", "*", "ask")];
    let notes = json!({"kuvo": {"approval": "acceptEdits", "applied": "acceptEdits"}});
    let kept = approvals.of_bot(&rules, Some(&notes));
    assert!(kept.stored);
    assert_eq!(kept.effective, Approval::AcceptEdits);
    // (Changed by a client since: as its rules say.)
    let kept = approvals.of_bot(&[], Some(&notes));
    assert!(!kept.stored);
}

/// The update's first start: a conversation from before approvals, a bot's too, goes on as it ran, one from another
/// computer starts as a new one here, and nothing is written into any of them.
#[test]
fn older_conversations_are_told_without_a_note_in_them() {
    let (home, approvals) = machine(Some(json!({})));
    kuvo_store::new_sessions::change_approvals(home.path(), |kept| kept.insert("since".into(), json!(1000))).unwrap();
    fs::create_dir_all(home.path().join("run/moves")).unwrap();
    fs::write(home.path().join("run/moves/moved.json"), json!([{"session": "ses_came", "key": "k", "at": 1, "arrived": true}]).to_string()).unwrap();
    let kept = |id: &str, created: u64, bot: bool| {
        let shown = approvals.of(&json!({"id": id, "time": {"created": created}, "metadata": {"kuvoAgent": "codex"}}), bot, &approvals.here());
        (shown.approval, shown.effective, shown.stored, shown.pending)
    };
    assert_eq!(kept("ses_here", 5, false), (Approval::FullAccess, Approval::FullAccess, false, false));
    assert_eq!(kept("ses_came", 5, false), (Approval::AskFirst, Approval::AskFirst, false, true));
    assert_eq!(kept("ses_new", 2000, false), (Approval::AskFirst, Approval::AskFirst, false, true));
    assert_eq!(kept("ses_bot", 5, true), (Approval::FullAccess, Approval::FullAccess, false, false));
    // Turned off, it says why.
    approvals.change_access(Some(false), None).unwrap();
    let shown = approvals.of(&json!({"id": "ses_here", "time": {"created": 5}}), false, &approvals.here());
    assert_eq!((shown.approval, shown.effective, shown.held.map(|held| held.reason)), (Approval::FullAccess, Approval::AskFirst, Some("fullAccessOff")));
}

/// Telling thousands of older ones apart: once for all of them.
#[test]
fn ten_thousand_older_conversations_are_told_in_moments() {
    let (home, approvals) = machine(Some(json!({})));
    kuvo_store::new_sessions::change_approvals(home.path(), |kept| kept.insert("since".into(), json!(1000))).unwrap();
    fs::create_dir_all(home.path().join("run/moves")).unwrap();
    let moved: Vec<_> = (0..10_000).step_by(2).map(|at| json!({"session": format!("ses_old{at}"), "key": "k", "at": 1, "arrived": true})).collect();
    fs::write(home.path().join("run/moves/moved.json"), json!(moved).to_string()).unwrap();
    let from = std::time::Instant::now();
    approvals.since().unwrap();
    let here = approvals.here();
    let free = (0..10_000).filter(|at| approvals.of(&json!({"id": format!("ses_old{at}"), "time": {"created": 5}}), false, &here).effective == Approval::FullAccess).count();
    assert_eq!(free, 5_000);
    println!("10,000 older conversations told in {:?}", from.elapsed());
}

#[test]
fn former_asks_go_unless_settings_has_them() {
    let rules = [
        rule("shell", "sudo *", "ask"),
        rule("shell", "git push*", "ask"),
        rule("shell", "make", "allow"),
    ];
    assert_eq!(
        without_former_asks(&rules, &[rule("shell", "git push*", "ask")]),
        [
            rule("shell", "git push*", "ask"),
            rule("shell", "make", "allow")
        ]
    );
    assert!(has_former_asks(&rules, &[]));
    assert!(!has_former_asks(&rules[2..], &[]));
}

/// A conversation whose rules nobody made yet has a mode chosen, or is taken over with the one it has.
#[test]
fn what_a_session_holds_back_of_its_own_stays_when_a_mode_is_chosen() {
    let (_home, approvals) = machine(Some(json!({"permissions": [{"action": "shell", "resource": "rm *", "effect": "deny"}]})));
    let own = [rule("read", "*", "ask"), rule("shell", "dd *", "deny")];
    let mut data = json!({"id": "ses_a", "time": {"created": 1}, "permissions": own, "metadata": {"kuvo": {}}});
    for wanted in [Approval::AcceptEdits, Approval::AskFirst] {
        let change = service::change_for(&approvals, &data, wanted).expect("a change");
        let kept = json!(change.permissions.expect("rules"));
        for rule in &own {
            assert!(kept.as_array().unwrap().contains(&json!(rule)), "{wanted:?}: {rule:?} in {kept}");
        }
        data["permissions"] = kept;
        for (key, value) in change.kuvo {
            data["metadata"]["kuvo"][key] = value.expect("a note");
        }
        assert!(service::change_for(&approvals, &data, wanted).is_none(), "nothing more to change");
        // (Its rules made anew at a turn have them too.)
        let now = kuvo_store::session_rules::now(&data, &approvals.here());
        assert!(own.iter().all(|rule| now.contains(rule)), "{now:?}");
    }
}

/// Auto can't be had on any computer in 0.8: Windows says it's coming there, and nowhere else does.
#[test]
fn auto_says_windows_only_on_windows() {
    let (_home, approvals) = machine(None);
    let not = approvals.unavailable(Approval::Auto).expect("Auto can't be had");
    if cfg!(windows) {
        assert_eq!((not.reason, not.why), ("windows", "Coming soon on Windows."));
    } else {
        assert_eq!((not.reason, not.why), ("sandbox", "Auto isn't available in this version."));
    }
}
