use super::{Allowance, ConfigLocation, Decision, Effect, Policy, Rule, check, read_blocks, shell, turn};
use crate::session::PermissionAsk;
use std::{fs, path::PathBuf};

fn ask(action: &str, name: impl Into<String>) -> PermissionAsk {
    PermissionAsk {
        id: "fixture".into(),
        tool_call_id: None,
        action: action.into(),
        resources: vec![name.into()],
        save: Vec::new(),
        message: None,
        metadata: Default::default(),
        already_weighed: false,
        unclassified: false,
    }
}

fn has(line: &str, command: &str) -> bool {
    shell::split(line)
        .parts()
        .iter()
        .any(|part| part == command)
}

#[test]
fn each_command_counts_in_groups_compounds_and_substitutions() {
    assert_eq!(
        shell::split("a && b || c").parts(),
        ["a && b || c", "a", "b", "c"]
    );
    for (line, command) in [
        ("true & git push", "git push"),
        ("if true; then git push; fi", "git push"),
        ("{ git push; }", "git push"),
        ("! git push", "git push"),
        ("time git push", "git push"),
        ("for r in o; do git push $r; done", "git push $r"),
        ("(cd x && git push)", "git push"),
        ("echo \"$(git push)\"", "git push"),
        ("echo `git push`", "git push"),
        ("diff <(git show HEAD:a) a", "git show HEAD:a"),
    ] {
        assert!(has(line, command), "{line}");
    }
}

#[test]
fn a_rule_for_a_file_holds_by_whichever_name_an_agent_asks_with() {
    let root = std::env::temp_dir().join("kuvo-names");
    let project = root.join("project");
    let full = |name: &str| project.join(name).to_string_lossy().replace('\\', "/");
    for rule in [full("keys/*"), "keys/*".into(), "~/project/keys/*".into(), "*.pem".into()] {
        for action in ["read", "edit"] {
            let mut policy = Policy::new(project.clone(), Some(vec![Rule::new(action, &rule, Effect::Deny)]));
            policy.person_home = Some(root.clone());
            for name in [full("keys/a.pem"), "keys/a.pem".into(), "./keys/a.pem".into(), "src/../keys/a.pem".into(), "~/project/keys/a.pem".into()] {
                assert_eq!(check(&policy, &ask(action, name.as_str()), false, |_| false), Some(Decision::Deny), "{rule} {action} {name}");
            }
            for name in [full("src/a.rs"), "src/a.rs".into(), "keys.txt".into()] {
                assert_eq!(check(&policy, &ask(action, name.as_str()), false, |_| false), None, "{rule} {action} {name}");
            }
        }
    }
    // The last rule for it decides, whichever name each has it by.
    let policy = Policy::new(project.clone(), Some(vec![Rule::new("read", "keys/*", Effect::Deny), Rule::new("read", full("keys/open.txt"), Effect::Allow)]));
    assert_eq!(check(&policy, &ask("read", "keys/open.txt"), false, |_| false), None);
    assert_eq!(check(&policy, &ask("read", full("keys/shut.txt")), false, |_| false), Some(Decision::Deny));
}

#[test]
fn blocks_apply_to_prefixed_commands_and_shell_commands_inside_commands() {
    let policy = Policy::new(
        PathBuf::from("project"),
        Some(vec![Rule::new("shell", "git push *", Effect::Deny)]),
    );
    for line in [
        "# now let's push\ngit push origin main",
        "git commit -m \"$(cat <<'EOF'\nIt's a fix (really)\nEOF\n)\" && git push origin main",
        "cat <<EOF && git push origin main\nbody\nEOF",
        "git \\\npush",
        "VAR=1 git push",
        "2>/dev/null git push",
        "sudo -u me git push",
        "env FOO=1 nohup git push &",
        "git -C ../other push origin",
        "bash -c 'cd x && git push'",
        "sh -lc \"git push\"",
        "echo 'oops; git push",
        "git add -A && git commit -m x && git push origin main",
        "cd /tmp/project; git push",
        "ls | git push",
    ] {
        assert_eq!(
            check(&policy, &ask("shell", line), false, |_| false),
            Some(Decision::Deny),
            "{line}"
        );
    }
    for line in [
        "ls",
        "git status",
        "git commit -m \"wip; git push later\"",
        "cat <<'EOF' > notes.md\ngit push\nEOF",
        "echo done # git push later",
    ] {
        assert_eq!(
            check(&policy, &ask("shell", line), false, |_| false),
            None,
            "{line}"
        );
    }
}

#[test]
fn commands_under_wrappers_and_programs_are_checked_without_assuming_dynamic_arguments() {
    for line in [
        "echo a\\ #; rm -rf /",
        "cat <<< \"x\"\nrm -rf /\nx",
        "(( n << 2 ))\nrm -rf /\n2",
        "sudo -n rm -rf /",
        "command -p rm -rf /",
        "caffeinate -u rm -rf /",
        "time -p rm -rf /",
        "timeout 5 rm -rf /",
        "/bin/rm -rf /",
        "\\rm -rf /",
        "\"rm\" -rf /",
        "eval \"rm -rf /\"",
        "env -S \"rm -rf /\" ls",
        "bash <<EOF\nrm -rf /\nEOF",
    ] {
        assert!(has(line, "rm -rf /"), "{line}");
    }
    for (line, command) in [
        ("sudo -u bob ls", "ls"),
        ("git \"push\" origin", "git push origin"),
        ("echo / | xargs -n 1 rm -rf", "rm -rf"),
        ("find . -name x -exec rm -rf {} \\;", "rm -rf '{}'"),
    ] {
        assert!(has(line, command), "{line}");
    }
    for (line, known) in [
        ("bash <<EOF\nrm -rf /\nEOF", false),
        ("curl -s x | sh", false),
        ("bash scripts/build.sh 2>&1", true),
        ("cd app && npm run build 2>&1 | tail -5", true),
        ("echo $((1 << 2))", true),
        ("X=rm; $X -rf /", false),
    ] {
        assert_eq!(shell::commands(line).known, known, "{line}");
    }
    let policy = Policy::new(
        PathBuf::from("project"),
        Some(vec![Rule::new("shell", "git push *", Effect::Deny)]),
    );
    assert_eq!(
        check(&policy, &ask("shell", "echo words | sh"), false, |_| false),
        Some(Decision::Ask)
    );
}

#[test]
fn quoting_redirection_and_heredoc_data_stay_in_their_command() {
    for line in [
        "git commit -m \"wip; git push later\"",
        "git commit -m 'docs (git push) flow'",
    ] {
        assert_eq!(shell::split(line).parts(), [line]);
    }
    assert_eq!(
        &shell::split("ls 2>&1 | grep x").parts()[1..],
        ["ls 2>&1", "grep x"]
    );
    assert_eq!(
        &shell::split("make &> log; echo done").parts()[1..],
        ["make &> log", "echo done"]
    );
    let line = "cat > notes <<'EOF'\ngit push\nEOF\necho hi";
    assert!(!has(line, "git push"));
    assert!(has(line, "echo hi"));
}

#[test]
fn missing_blocks_ask_about_changes_and_auto_tracks_the_sandbox() {
    let temp = tempfile::tempdir().unwrap();
    let mut policy = Policy::new(temp.path().to_owned(), None);
    let shell = ask("shell", "git push");
    let read = ask("read", "notes.txt");
    assert_eq!(
        check(&policy, &shell, false, |_| false),
        Some(Decision::Ask)
    );
    assert_eq!(check(&policy, &read, false, |_| false), None);

    policy.blocks = Some(Vec::new());
    policy.auto_without_sandbox = true;
    assert_eq!(
        check(&policy, &shell, false, |_| false),
        Some(Decision::Ask)
    );
    assert_eq!(
        check(&policy, &ask("edit", "notes.txt"), false, |_| false),
        None
    );
    policy.auto_without_sandbox = false;
    assert_eq!(check(&policy, &shell, false, |_| false), None);
    policy.auto_without_sandbox = true;
    assert_eq!(
        check(&policy, &shell, false, |_| false),
        Some(Decision::Ask)
    );
}

#[test]
fn project_and_owned_paths_follow_native_plan_and_dotenv_defaults() {
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("project");
    let owned = temp.path().join("adapter-plans");
    let mut policy = Policy::new(folder.clone(), Some(Vec::new()));
    let owns = |file: &std::path::Path| file.starts_with(&owned);
    assert_eq!(
        check(&policy, &ask("edit", "notes.txt"), true, owns),
        Some(Decision::Deny)
    );
    assert_eq!(
        check(
            &policy,
            &ask("edit", owned.join("plan.txt").to_string_lossy()),
            false,
            owns
        ),
        None
    );
    assert_eq!(
        check(&policy, &ask("read", ".env"), false, owns),
        Some(Decision::Ask)
    );
    assert_eq!(
        check(&policy, &ask("read", ".env.example"), false, owns),
        None
    );
    assert_eq!(
        check(&policy, &ask("read", "../another/private.txt"), false, owns),
        Some(Decision::Ask)
    );
    let other = temp.path().join("another/private.txt");
    let name = other.to_string_lossy().replace('\\', "/");
    policy.blocks = Some(vec![Rule::new("external_directory", name, Effect::Deny)]);
    assert_eq!(
        check(&policy, &ask("read", "../another/private.txt"), false, owns),
        Some(Decision::Deny)
    );
    policy.attachments.insert(other);
    assert_eq!(
        check(&policy, &ask("read", "../another/private.txt"), false, owns),
        None
    );
}

#[test]
fn a_bot_reads_its_own_skills_unasked_and_only_those() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let (project, bot) = (root.join("project"), root.join("bots/bot_ada"));
    fs::create_dir_all(&project).unwrap();
    fs::create_dir_all(bot.join("skills/notes")).unwrap();
    let skill = bot.join("skills/notes/SKILL.md");
    let private = root.join("private.txt");
    fs::write(&skill, "Sort notes.").unwrap();
    fs::write(&private, "secret").unwrap();
    let mut policy = Policy::new(project, Some(Vec::new()));
    // Ask before everything, looks too.
    policy.session_rules = ["read", "edit", "shell", "external_directory"].map(|action| Rule::new(action, "*", Effect::Ask)).into();
    let decided = |policy: &Policy, action: &str, path: &std::path::Path| {
        let mut policy = policy.clone();
        let ask = ask(action, path.display().to_string());
        policy.observe_paths(&ask);
        check(&policy, &ask, false, |_| false)
    };
    assert_eq!(decided(&policy, "read", &skill), Some(Decision::Ask), "it isn't known as the bot's");
    policy.own_skills = Some(bot.join("skills"));
    assert_eq!(decided(&policy, "read", &skill), None);
    assert_eq!(decided(&policy, "read", &bot.join("skills")), Some(Decision::Ask), "a search may look further than its folder");
    assert_eq!(decided(&policy, "edit", &skill), Some(Decision::Ask), "changing one is another matter");
    assert_eq!(decided(&policy, "read", &bot.join("skills/../../../private.txt")), Some(Decision::Ask));
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&private, bot.join("skills/notes/linked.txt")).unwrap();
        assert_eq!(decided(&policy, "read", &bot.join("skills/notes/linked.txt")), Some(Decision::Ask));
        // The system goes up from where a link leads, whatever the path looks like.
        fs::create_dir_all(root.join("private/sub")).unwrap();
        fs::write(root.join("private/x.txt"), "secret").unwrap();
        fs::write(bot.join("skills/x.txt"), "A decoy.").unwrap();
        std::os::unix::fs::symlink(root.join("private/sub"), bot.join("skills/d")).unwrap();
        assert_eq!(decided(&policy, "read", &bot.join("skills/d/../x.txt")), Some(Decision::Ask));
        let linked = root.join("bots/bot_ben/skills");
        fs::create_dir_all(linked.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&root, &linked).unwrap();
        let ben = Policy { own_skills: Some(linked), ..policy.clone() };
        assert_eq!(decided(&ben, "read", &private), Some(Decision::Ask), "a linked folder isn't the bot's");
    }
    policy.blocks = Some(vec![Rule::new("read", "*/SKILL.md", Effect::Deny)]);
    assert_eq!(decided(&policy, "read", &skill), Some(Decision::Deny), "what the person never allows still holds");
}

#[test]
fn always_covers_only_its_commands_and_live_blocks_still_win() {
    let mut policy = Policy::new(PathBuf::from("project"), Some(Vec::new()));
    policy
        .session_rules
        .push(Rule::new("shell", "*", Effect::Ask));
    policy.allowed.push(Allowance {
        action: "shell".into(),
        patterns: vec!["git status *".into()],
    });
    for line in ["git status", "cd elsewhere; git status -sb"] {
        assert_eq!(check(&policy, &ask("shell", line), false, |_| false), None);
    }
    assert_eq!(
        check(
            &policy,
            &ask("shell", "git status && git push"),
            false,
            |_| false
        ),
        Some(Decision::Ask)
    );
    policy.blocks = Some(vec![Rule::new("shell", "git status *", Effect::Deny)]);
    assert_eq!(
        check(&policy, &ask("shell", "git status"), false, |_| false),
        Some(Decision::Deny)
    );
}

/// A rule for a command holds in a longer line too, once every command in it has one.
#[test]
fn a_rule_that_never_asks_holds_for_each_command_of_a_line() {
    let rule = |resource: &str, effect| Rule::new("shell", resource, effect);
    let mut policy = Policy::new(PathBuf::from("project"), Some(Vec::new()));
    policy.session_rules = vec![Rule::new("*", "*", Effect::Ask), rule("npm test *", Effect::Allow), rule("git status *", Effect::Allow), rule("*--force*", Effect::Ask)];
    let decided = |policy: &Policy, line: &str| check(policy, &ask("shell", line), false, |_| false);
    for line in ["npm test", "cd site && npm test -- --watch", "npm test && git status", "cd site; npm test | npm test"] {
        assert_eq!(decided(&policy, line), None, "{line}");
    }
    for line in [
        "npm test && git push", "cd site", "cd site && rm -rf .", "sudo npm test", "PATH=. npm test", "npm test $(git push)", "bash -c 'npm test; git push'",
        "npm test --force", "npm test && git status --force", "cd site && npm test 'unfinished", "echo x | xargs npm test",
    ] {
        assert_eq!(decided(&policy, line), Some(Decision::Ask), "{line}");
    }
    policy.session_rules.push(rule("cd *", Effect::Ask));
    assert_eq!(decided(&policy, "cd site && npm test"), Some(Decision::Ask), "one of yours for it");
    policy.session_rules.push(rule("git push *", Effect::Deny));
    assert_eq!(decided(&policy, "npm test && git push"), Some(Decision::Deny));
}

#[tokio::test]
async fn reads_existing_block_settings_in_order_and_leaves_the_files_in_place() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let old = root.join("keys/settings.json");
    fs::create_dir_all(old.parent().unwrap()).unwrap();
    fs::write(
        &old,
        br#"{"policies":[{"action":"tool.use","resource":"shell:git push *","effect":"deny"}]}"#,
    )
    .unwrap();
    let repo = root.join("project.jsonc");
    let project = br#"{
      // Local overrides.
      "website": "https://example.invalid/a",
      "policies": [
        {"action":"tool.use","resource":"shell:git push safe","effect":"allow"},
        {"action":"tool.use","resource":"edit:","effect":"next-engine-block"},
        {"action":"mcp.use","resource":"*","effect":"deny"},
      ],
    }"#;
    fs::write(&repo, project).unwrap();
    let blocks = read_blocks(root, ConfigLocation::Machine, vec![repo.clone()])
        .await
        .unwrap();
    let policy = Policy::new(root.to_owned(), Some(blocks));
    assert_eq!(
        check(&policy, &ask("shell", "git push safe"), false, |_| false),
        None
    );
    assert_eq!(
        check(&policy, &ask("shell", "git push other"), false, |_| false),
        Some(Decision::Deny)
    );
    assert_eq!(
        check(&policy, &ask("edit", "a.txt"), false, |_| false),
        Some(Decision::Deny)
    );
    assert_eq!(fs::read(&repo).unwrap(), project);
}

#[test]
fn a_rule_saved_for_kuvos_tools_by_their_old_name_still_holds_for_them() {
    let mut policy = Policy::new(PathBuf::from("project"), Some(Vec::new()));
    policy.session_rules = vec![
        Rule::new("kuvo-browser_browser_upload", "*", Effect::Deny),
        Rule::new("kuvo-browser_watch_for_change", "*", Effect::Ask),
    ];
    assert_eq!(check(&policy, &ask("kuvo_browser_upload", "*"), false, |_| false), Some(Decision::Deny));
    assert_eq!(check(&policy, &ask("kuvo-browser_browser_upload", "*"), false, |_| false), Some(Decision::Deny));
    assert_eq!(check(&policy, &ask("kuvo_watch_for_change", "*"), false, |_| false), Some(Decision::Ask));
    assert_eq!(check(&policy, &ask("other_browser_upload", "*"), false, |_| false), None);
}

#[test]
fn a_skill_denied_for_every_project_and_allowed_in_this_one_is_not_off() {
    let rule = |name: &str, effect| Rule::new("skill", name, effect);
    let mut policy = Policy::new("/work".into(), Some(vec![rule("notes", Effect::Deny), rule("deploy", Effect::Deny), rule("notes", Effect::Allow)]));
    policy.session_rules = vec![rule("review", Effect::Deny), rule("*", Effect::Allow), rule("draft", Effect::Deny)];
    let held = turn::held(&policy).into_iter().map(|rule| (rule.resource, rule.effect)).collect::<Vec<_>>();
    let is = |name: &str, effect| (name.to_owned(), effect);
    assert_eq!(held, [is("notes", Effect::Ask), is("deploy", Effect::Deny), is("review", Effect::Ask), is("draft", Effect::Deny)]);
}

#[test]
fn what_you_hold_back_from_now_on_holds_in_a_session_that_is_kept_without_it() {
    let rule = |line: &str, effect| Rule::new("shell", line, effect);
    let (all, git, status) = (rule("*", Effect::Ask), rule("git *", Effect::Allow), rule("git status *", Effect::Ask));
    let (push, own) = (rule("git push *", Effect::Deny), rule("rm *", Effect::Deny));
    let kept = vec![all.clone(), git.clone(), own.clone()];
    // (What it's kept with already is as it was.)
    assert_eq!(turn::holding(kept.clone(), vec![git.clone(), own.clone()]), kept);
    // What's allowed from now on isn't there, and what was allowed beside is.
    let now = vec![status.clone(), git.clone(), rule("rm *", Effect::Allow), push.clone()];
    let mut policy = Policy::new("/work".into(), Some(Vec::new()));
    policy.session_rules = turn::holding(kept, now);
    let says = |line: &str| check(&policy, &ask("shell", line), false, |_| false);
    assert_eq!(says("git push"), Some(Decision::Deny));
    assert_eq!(says("rm a"), Some(Decision::Deny));
    assert_eq!(says("git log"), None);
    assert_eq!(says("touch a"), Some(Decision::Ask));
}

/// An agent told that it's never allowed would refuse what a later rule allows of it.
#[test]
fn what_a_later_block_allows_some_of_is_for_the_box_to_say() {
    let rule = |line: &str, effect| Rule::new("shell", line, effect);
    let policy = Policy::new("/work".into(), Some(vec![rule("*", Effect::Deny), rule("git status *", Effect::Allow), rule("rm *", Effect::Deny)]));
    let held = turn::held(&policy).into_iter().map(|rule| (rule.resource, rule.effect)).collect::<Vec<_>>();
    assert_eq!(held, [("shell".to_owned(), Effect::Ask), ("*".to_owned(), Effect::Ask), ("rm *".to_owned(), Effect::Deny)]);
}

#[test]
fn what_you_said_to_ask_about_is_asked_wherever_it_stands_in_a_command() {
    let own = [("shell", "git push *", "allow"), ("shell", "*--force*", "ask"), ("shell", "npm *", "ask"), ("shell", "npm test *", "allow")];
    let mut policy = Policy::new("/work".into(), Some(vec![]));
    policy.session_rules = vec![Rule::new("shell", "*", Effect::Ask)];
    policy.session_rules.extend(kuvo_store::agent_rules::held(own, None).into_iter().map(|rule| {
        let effect = match rule.effect.as_str() { "allow" => Effect::Allow, "ask" => Effect::Ask, _ => Effect::Deny };
        Rule::new(rule.action, rule.resource, effect)
    }));
    let says = |policy: &Policy, line: &str| check(policy, &ask("shell", line), false, |_| false);
    for line in ["git push origin main", "npm test -- --watch", "cd site && npm test && git push"] {
        assert_eq!(says(&policy, line), None, "{line}");
    }
    for line in ["git push --force", "npm test && git push origin --force", "npm install", "npm test && npm install", "make"] {
        assert_eq!(says(&policy, line), Some(Decision::Ask), "{line}");
        // An agent that's told only what's held back asks about it itself, too.
        assert!(turn::held(&policy).iter().any(|rule| rule.effect == Effect::Ask && super::matches_glob(&rule.resource, line)), "{line}");
    }
    // Always, on the card, is a yes to that very command.
    policy.allowed.push(Allowance { action: "shell".into(), patterns: vec!["git push --force *".into()] });
    assert_eq!(says(&policy, "git push --force"), None);
}
