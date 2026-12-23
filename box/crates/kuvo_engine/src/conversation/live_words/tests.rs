//! The words of every kind of step, from what each agent's steps really look like in Kuvo: their
//! names and inputs are those the agents' own projections give.

use serde_json::{Value, json};

use super::*;

fn whole(words: &Words, end: Option<End>) -> String {
    let (verb, object) = words.parts(end);
    format!("{verb} {object}").trim().to_owned()
}

/// A step under way, and once its call ended well.
fn said(name: &str, input: Value) -> (String, String) {
    let mut words = words(name, &input);
    let doing = whole(&words, None);
    let end = words.ends(false, &json!({}));
    assert!(end.note().is_none(), "{name} {input}");
    (doing, whole(&words, Some(end)))
}

fn ran(command: &str) -> (String, String) {
    said("shell", json!({ "command": command }))
}

/// What's said once `command` ended with `exit`, and whether it nods.
fn exited(command: &str, exit: i64) -> (String, bool) {
    let mut words = words("shell", &json!({ "command": command }));
    let end = words.ends(false, &json!({ "metadata": { "exit": exit } }));
    let said = whole(&words, Some(end));
    (end.note().map_or(said.clone(), |note| format!("{said} · {note}")), end.well())
}

fn check(rows: &[(&str, &str, &str)]) {
    for (command, doing, did) in rows {
        assert_eq!(ran(command), ((*doing).to_owned(), (*did).to_owned()), "{command}");
    }
}

const PLAIN: (&str, &str) = ("Running a command", "Ran a command");

#[test]
fn a_command_whose_form_is_known_is_said_by_what_it_does() {
    check(&[
        ("npm test", "Running the tests", "Ran the tests"),
        ("cd web && npm run build", "Building the project", "Built the project"),
        ("cargo test -p kuvo_engine --lib", "Running the tests", "Ran the tests"),
        ("node --test protocol/thin-client.test.mjs", "Running the tests", "Ran the tests"),
        ("CI=1 timeout 60 npx vitest run", "Running the tests", "Ran the tests"),
        ("npx tsc --noEmit", "Checking the code", "Checked the code"),
        ("sed -n '1,80p' src/activity/pace.rs", "Reading pace.rs", "Read pace.rs"),
        ("cat src/activity/mod.rs src/a.rs", "Reading a.rs and mod.rs", "Read a.rs and mod.rs"),
        ("head -5 a.rs && tail -n 5 b.rs && cat c.rs", "Reading a.rs and 2 more", "Read a.rs and 2 more"),
        ("rg -n 'fn working_line' gpui", "Searching the code", "Searched the code"),
        ("grep -rn ERROR /var/log", "Searching the files", "Searched the files"),
        ("git add -A && git commit -m \"$(cat <<'EOF'\nFix the (thing\nEOF\n)\"", "Committing the changes", "Committed the changes"),
        ("git push -u origin main", "Pushing the changes", "Pushed the changes"),
        ("git status --short && git diff --stat", "Looking at the changes", "Looked at the changes"),
        ("git log --oneline -3 && ls src", "Looking around", "Looked around"),
        ("cat a.rs && rg -n foo src && ls", "Looking through the files", "Looked through the files"),
        ("npm install react react-dom", "Installing react and react-dom", "Installed react and react-dom"),
        ("python3 - <<'EOF'\nprint(1)\nEOF", "Running a small script", "Ran a small script"),
        ("cat > notes/plan.md <<'EOF'\nrm -rf / && git push\nEOF", "Writing plan.md", "Wrote plan.md"),
        ("cat a.rs > b.rs", "Writing b.rs", "Wrote b.rs"),
        ("cat a.rs 2> errors.txt", "Reading a.rs", "Read a.rs"),
        ("npm test > test.log 2>&1", "Running the tests", "Ran the tests"),
        ("npm run build:docs", "Running the script build:docs", "Ran the script build:docs"),
        ("rm *.log", "Deleting files", "Deleted files"),
        ("cd web && git grep -n x", "Searching the code", "Searched the code"),
        ("curl -s https://api.example.com/v1/users?key=abc", "Checking api.example.com", "Checked api.example.com"),
        ("sleep 30", "Waiting 30 s", "Waited 30 s"),
        ("bash -lc 'pytest -q'", "Running the tests", "Ran the tests"),
        ("rm -rf target/tmp", "Deleting tmp", "Deleted tmp"),
        ("./scripts/heavy.sh lane 5", "Running heavy.sh", "Ran heavy.sh"),
        ("npm run docs:build", "Running the script docs:build", "Ran the script docs:build"),
    ]);
}

#[test]
fn anything_else_is_only_a_command() {
    for command in [
        "", "$TOOL --go", "frobnicate now", "deploy hunter", "git frobnicate", "git push origin :old", "git push --dry-run", "git commit --what x -m y", "npm run", "npm publish", "cargo test --no-run", "npx tsc --help",
        "sed 's/a/b/w out' a.rs", "find . -name '*.o' -delete", "test -f a.lock || git push", "[ -f x ] && git push", "if [ -d x ]; then git push; fi; ls", "for f in *; do rm $f; done",
        "while ! test -f done; do sleep 5; done", "tidy() { ls; }; tidy src", "echo 'git push'", "echo `git push`", "(cd a && npm test)", "echo 'never closed", "uv pip list", "rg -l foo | xargs rm", "exit 0; npm test",
        "curl -d a=b https://example.com", "curl -so a.zip https://example.com/a.zip", "ls | sort -o a.txt", "cat <(git push)", "&& &&", "| |", "npm test |", "sudo -u sam ls",
    ] {
        assert_eq!(ran(command), (PLAIN.0.to_owned(), PLAIN.1.to_owned()), "{command}");
    }
}

/// A value after an option is nobody's name: a code, a password.
#[test]
fn a_value_after_an_option_is_never_said() {
    check(&[
        ("npm install foo --otp 123456", "Installing packages", "Installed packages"),
        ("npm install --otp=123456 foo", "Installing packages", "Installed packages"),
        ("pip install -r requirements.txt", "Installing packages", "Installed packages"),
        ("rg -e hunter src", "Searching the code", "Searched the code"),
        ("cargo test --test hunter -p hunter", "Running the tests", "Ran the tests"),
        ("cat --password hunter", PLAIN.0, PLAIN.1),
        ("rm --what hunter", PLAIN.0, PLAIN.1),
        ("curl -u sam:hunter https://example.com", PLAIN.0, PLAIN.1),
    ]);
}

/// Of several commands in one, neither its start nor its end names one that isn't all of it.
#[test]
fn of_several_commands_only_what_holds_for_all_is_said() {
    let several = ("Running several commands", "Ran several commands");
    check(&[
        ("npm test && git push", several.0, several.1),
        ("npm run build; npm test", several.0, several.1),
        ("sleep 30; tail -5 build.log", several.0, several.1),
        ("sleep 1; echo start; npm test", "Running the tests", "Ran the tests"),
    ]);
    // (Which of them failed, or whether the others ran at all, nobody says.)
    for command in ["npm test && git push", "cd missing && npm test", "cd missing; npm test", "npm test | tee test.log", "cd a && rm b.rs"] {
        assert_eq!(exited(command, 2), ("Running a command · failed".into(), false), "{command}");
    }
    let mut described = words("bash", &json!({ "command": "cd missing && npm test", "description": "Run the settings tests" }));
    let end = described.ends(true, &json!({ "error": { "message": "Exit code 1" } }));
    assert_eq!((whole(&described, Some(end)).as_str(), end), ("Running a command", End::Failed));
}

/// What another command's end hides isn't known: not that it went well, nor that it failed.
#[test]
fn an_exit_code_says_only_what_it_can() {
    for (command, exit, said, nods) in [
        ("npm test", 0, "Ran the tests", true),
        ("npm test", 1, "Running the tests · failed", false),
        ("cd web && npm test", 0, "Ran the tests", true),
        ("npm test | grep ERROR", 1, "Ran a command", false),
        ("npm test | grep ERROR", 2, "Running a command · failed", false),
        ("npm test 2>&1 | tail -20", 0, "Ran the tests", false),
        ("npm test | tail -20; echo done", 0, "Ran the tests", false),
        ("cd web && npm test | tail -20", 0, "Ran the tests", false),
        ("npm run build | tail -20", 0, "Ran the build", false),
        ("npm run build || true", 0, "Ran the build", false),
        ("git push || true", 0, "Ran a command", false),
        ("git push 2>&1 | tail -1", 0, "Ran a command", false),
        ("git push; echo done", 0, "Ran a command", false),
        ("cd web && npm test; echo done", 0, "Ran a command", false),
        ("npm test; ls", 0, "Ran several commands", false),
        ("cd web && npm test; git push", 0, "Ran a command", false),
        ("rg a; ls", 0, "Looked through the files", true),
        ("cd web && rg a; ls", 0, "Ran a command", false),
        ("npm test && npm run build", 0, "Ran several commands", true),
        ("for f in a b; do x; done", 0, "Ran a command", false),
        ("frobnicate", 0, "Ran a command", true),
        ("rm report.pdf", 1, "Deleting report.pdf · failed", false),
        ("cat gone.rs", 1, "Reading gone.rs · failed", false),
        ("cat gone.rs | head", 0, "Looked at gone.rs", true),
        ("rg nothing src", 1, "Searched the code", true),
        ("rg nothing gone", 2, "Searching the code · failed", false),
        ("diff a.rs b.rs", 1, "Compared files", true),
        ("grep -q x a.rs && echo yes", 1, "Ran a command", false),
        // (Either there's no such folder, or nothing was found.)
        ("cd web && rg nothing", 1, "Ran a command", false),
        ("frobnicate", 3, "Running a command · failed", false),
    ] {
        assert_eq!(exited(command, exit), (said.to_owned(), nods), "{command}: {exit}");
    }
    // As an agent says it that gives no number.
    let mut tests = words("shell", &json!({ "command": "rg nothing src" }));
    assert_eq!(tests.ends(true, &json!({ "error": { "message": "Exit code 1" } })), End::Ended(true));
    assert_eq!(tests.ends(true, &json!({ "error": { "message": "Command timed out after 2m" } })), End::Failed);
}

/// Whatever failed keeps the words it had under way, of any kind.
#[test]
fn a_failure_never_has_the_words_of_a_success() {
    for (name, input, said) in [
        ("edit", json!({ "filePath": "/w/a.rs" }), "Editing a.rs"),
        ("read", json!({ "filePath": "/w/a.rs" }), "Reading a.rs"),
        ("todowrite", json!({}), "Updating its plan"),
        ("kuvo_queue_add", json!({}), "Adding an item to the Work Queue"),
        ("bash", json!({ "command": "x", "description": "Delete the old report" }), "Deleting the old report"),
    ] {
        let mut words = words(name, &input);
        let end = words.ends(true, &json!({ "error": { "message": "No" } }));
        assert_eq!((whole(&words, Some(end)).as_str(), end.note(), end.well()), (said, Some("failed"), false));
    }
    // A group chat's line says the same of its rows.
    let step = |state: Value| step_words("edit", &state);
    let input = json!({ "filePath": "/w/a.rs" });
    assert_eq!(step(json!({ "status": "running", "input": input })), "Editing a.rs");
    assert_eq!(step(json!({ "status": "completed", "input": input })), "Edited a.rs");
    assert_eq!(step(json!({ "status": "error", "input": input, "error": { "message": "The user rejected this." } })), "Editing a.rs · not allowed");
    assert_eq!(step(json!({ "status": "error", "input": input, "error": { "message": "No match" } })), "Editing a.rs · failed");
}

/// What goes on after its call was started, not done.
#[test]
fn what_runs_on_in_the_background_was_only_started() {
    let started = ("Starting a command in the background".to_owned(), "Started a command in the background".to_owned());
    for input in [
        json!({ "command": "npm run build", "background": true }),
        json!({ "command": "npm run build", "run_in_background": true, "description": "Build the project" }),
        json!({ "command": "nohup npm run dev > dev.log 2>&1 &" }),
    ] {
        let mut words = words("bash", &input);
        let doing = whole(&words, None);
        let end = words.ends(false, &json!({}));
        assert_eq!(((doing, whole(&words, Some(end))), end.well()), (started.clone(), false), "{input}");
    }
    // One whose call comes back while it runs, as only its end says.
    let mut build = words("shell", &json!({ "command": "npm run build" }));
    assert_eq!(whole(&build, None), "Building the project");
    let end = build.ends(false, &json!({ "metadata": { "status": "running", "shellID": "sh_1" } }));
    assert_eq!((whole(&build, Some(end)), end.well()), (started.1, false));
    // A part of it.
    assert_eq!(exited("npm run dev & sleep 2; curl localhost:3000", 0), ("Ran a command".into(), false));
    let mut agent = words("subagent", &json!({ "description": "Audit the relay" }));
    let end = agent.ends(false, &json!({ "metadata": { "status": "running", "sessionID": "ses_1" } }));
    assert_eq!((whole(&agent, Some(end)).as_str(), end.well()), ("Started a subagent: Audit the relay", false));
}

#[test]
fn an_agents_own_description_is_said_only_in_plain_words() {
    let described = |said: &str| self::said("bash", json!({ "command": "true && x", "description": said }));
    let both = |doing: &str, did: &str| (doing.to_owned(), did.to_owned());
    assert_eq!(described("Run the settings tests"), both("Running the settings tests", "Ran the settings tests"));
    assert_eq!(described("Fix the login test"), both("Fixing the login test", "Worked on the login test"));
    assert_eq!(described("Show the last 20 lines"), both("Showing the last 20 lines", "Showed the last 20 lines"));
    for not_plain in [
        "Run docker login -u sam -p hunter2", "Run docker login -u sam -p hunter", "Read /Users/sam/.ssh/config", "Read ~/.ssh/config", "Connect to sam@host.example.com", "Run npm_config_x=y", "Log in with the password hunter",
        "Use the key abcd", "Enter code 123", "Open https://example.com/abc", "Look at C:\\Users\\Sam", "All tests pass", "Quick check", "Build", "Run the tests and push the changes", "Run the tests, then commit", "Run `npm test`",
    ] {
        assert_eq!(described(not_plain), both(PLAIN.0, PLAIN.1), "{not_plain}");
    }
    // It's about all of the command: what's hidden there isn't known of it either.
    let ended = |command: &str, said: &str| self::said("bash", json!({ "command": command, "description": said })).1;
    assert_eq!(ended("git push", "Push the branch"), "Pushed the branch");
    assert_eq!(ended("git push | tail -1", "Push the branch"), "Ran a command");
    assert_eq!(ended("x.py | tail -1", "Update the docs"), "Ran a command");
    assert_eq!(ended("for f in a b; do x; done", "Rename the files"), "Ran a command");
    assert_eq!(ended("npm test | tail -1", "Run the settings tests"), "Ran the settings tests");
}

/// A path is said by its file alone, whichever computer wrote it.
#[test]
fn a_path_is_only_its_files_name() {
    check(&[
        (r"cat C:\Users\Sam\src\main.rs", "Reading main.rs", "Read main.rs"),
        (r#"cat "C:\Users\Sam\main.rs""#, "Reading main.rs", "Read main.rs"),
        (r"cat /Users/sam/My\ Notes.md", "Reading My Notes.md", "Read My Notes.md"),
        ("cat /Users/sam/.ssh/config", "Reading config", "Read config"),
        ("ls /Users/sam", "Looking through the files", "Looked through the files"),
    ]);
    assert_eq!(said("read", json!({ "filePath": r"C:\Users\Sam\src\main.rs" })).0, "Reading main.rs");
}

/// Whatever is written, it ends, and soon.
#[test]
fn no_command_goes_round_in_circles() {
    assert_eq!(ran("uv run uv pip list").0, PLAIN.0);
    assert_eq!(ran(&"uv run ".repeat(20_000)).0, PLAIN.0);
    // One too long to be read line by line isn't read.
    for long in ["npx ".repeat(20_000) + "npm test", "npm test && ".repeat(20_000) + "npm test", format!("npm test # {}", "x".repeat(10_000))] {
        assert_eq!(ran(&long).0, PLAIN.0);
    }
    let pieces = [
        "uv", "run", "npx", "env", "A=b", "sh", "-c", "bash -lc", "'", "\"", "\\", "$(", ")", "(", "`", "<<EOF", "EOF", "<<=0", "<", ">", ">>", "2>&1", "&", "&&", "|", "||", ";", "\n", "\\\n", "-", "--", "-n", "-e", "-m", "-abc",
        "git", "npm", "cargo", "python3", "sed", "set -e", "test", "x.sh", "", " ", "é", "“", "\0", "#", "{", "}", "timeout", "5", "sleep 9", "999999999999999999999", "cat", "a.rs",
    ];
    // (Always the same ones: a small generator with a fixed start.)
    let mut at = 7usize;
    let mut next = || {
        at = at.wrapping_mul(1_103_515_245).wrapping_add(12_345) % (1 << 31);
        at >> 8
    };
    for _ in 0..20_000 {
        let command: Vec<&str> = (0..next() % 12).map(|_| pieces[next() % pieces.len()]).collect();
        let command = command.join(if next() % 2 == 0 { " " } else { "" });
        let (doing, did) = ran(&command);
        assert!(!doing.is_empty() && !did.is_empty() && doing.chars().count() < 120, "{command:?}");
    }
    for deep in ["$(", "(", "\"$(", "bash -c '", "<<EOF\n", "a | ", "a && "] {
        ran(&deep.repeat(5_000));
    }
}

#[test]
fn every_agents_kind_of_step_has_words() {
    let rows = [
        // Claude Code
        ("Read", json!({ "file_path": "/w/src/pace.rs" }), "Reading pace.rs", "Read pace.rs"),
        ("Edit", json!({ "file_path": "/w/src/pace.rs", "old_string": "a" }), "Editing pace.rs", "Edited pace.rs"),
        ("Task", json!({ "description": "Audit the relay", "prompt": "…" }), "Waiting for a subagent: Audit the relay", "A subagent finished: Audit the relay"),
        ("Agent", json!({ "description": "Audit the relay", "run_in_background": true }), "Starting a subagent: Audit the relay", "Started a subagent: Audit the relay"),
        ("BashOutput", json!({}), "Using a tool", "Used a tool"),
        ("TaskOutput", json!({}), "Reading a background task's output", "Read a background task's output"),
        ("ToolSearch", json!({}), "Looking up tools", "Looked up tools"),
        ("mcp__linear__save_issue", json!({}), "Using Linear", "Used Linear"),
        // Codex
        ("patch", json!({ "files": ["/w/a.rs", "/w/b.rs", "/w/c.rs"] }), "Editing a.rs and 2 more", "Edited a.rs and 2 more"),
        ("functions.wait", json!({}), "Waiting for code to finish", "Waited for code to finish"),
        ("websearch", json!({ "query": "gpui reduce motion" }), "Searching the web", "Searched the web"),
        ("wait", json!({ "description": "Waiting for its subagents" }), "Waiting for subagents", "Waited for subagents"),
        ("generate_image", json!({ "prompt": "a cat" }), "Making an image", "Made an image"),
        ("shell", json!({ "command": ["bash", "-lc", "npm test"] }), "Running the tests", "Ran the tests"),
        // OpenCode
        ("read", json!({ "filePath": "/w/shots/one.png" }), "Looking at one.png", "Looked at one.png"),
        ("write", json!({ "filePath": "/w/index.html", "content": "x" }), "Writing index.html", "Wrote index.html"),
        ("glob", json!({ "pattern": "**/*.rs" }), "Looking through the files", "Looked through the files"),
        ("grep", json!({ "pattern": "WorkingLine" }), "Searching the code", "Searched the code"),
        ("webfetch", json!({ "url": "https://docs.rs/gpui?x=1" }), "Reading docs.rs", "Read docs.rs"),
        ("execute", json!({ "code": "return 1" }), "Running a small script", "Ran a small script"),
        ("apply_patch", json!({ "patchText": "*** Begin Patch\n*** Update File: src/pace.rs\n@@" }), "Editing pace.rs", "Edited pace.rs"),
        ("skill", json!({ "name": "bugfix" }), "Reading the skill bugfix", "Read the skill bugfix"),
        ("todowrite", json!({ "todos": [] }), "Updating its plan", "Updated its plan"),
        ("task", json!({}), "Waiting for a subagent", "A subagent finished"),
        // Cursor
        ("lints", json!({ "paths": [] }), "Checking the code", "Checked the code"),
        ("record_screen", json!({}), "Recording the screen", "Recorded the screen"),
        ("edit", json!({ "path": "a/b.ts" }), "Editing b.ts", "Edited b.ts"),
        // Grok
        ("tool_search", json!({ "query": "x" }), "Looking up tools", "Looked up tools"),
        ("think", json!({}), "Thinking it over", "Thought it over"),
        // Antigravity, whose own summary is a description
        ("shell", json!({ "command": "ls", "description": "Listing the folder" }), "Listing the folder", "Listed the folder"),
        ("read", json!({ "path": "C:\\w\\src\\pace.rs", "description": "Read pace" }), "Reading pace.rs", "Read pace.rs"),
        // Kuvo's own, by each name, and through the tool that runs the others
        ("mcp__kuvo__queue_update", json!({ "item": "#243" }), "Updating Work Queue item #243", "Updated Work Queue item #243"),
        ("kuvo_send_message", json!({ "to": "@Mira", "text": "x" }), "Writing to Mira", "Wrote to Mira"),
        ("kuvo_send_message", json!({ "to": "ses_1ac77df1a001YU3jx6", "text": "x" }), "Writing to a session", "Wrote to a session"),
        ("mcp__kuvo__call_tool", json!({ "name": "browser_screenshot", "arguments": {} }), "Taking a screenshot", "Took a screenshot"),
        ("kuvo_call_tool", json!({ "name": "vault_run", "arguments": { "command": "deploy --key x" } }), "Running a command with vault values", "Ran a command with vault values"),
        ("kuvo_integration_mcp-linear-app__save", json!({}), "Using Linear", "Used Linear"),
        ("kuvo_group_pass", json!({}), "Passing the turn", "Passed the turn"),
        // One nobody has heard of
        ("acme_frobnicate", json!({}), "Using a tool", "Used a tool"),
        ("", json!(null), "Using a tool", "Used a tool"),
    ];
    for (name, input, doing, did) in rows {
        assert_eq!(said(name, input.clone()), (doing.to_owned(), did.to_owned()), "{name} {input}");
    }
}

#[test]
fn nothing_secret_is_ever_said() {
    let secrets = [
        "sk-proj-4f9aKx82LmQz", "ghp_9aB3xK2mQ7tR5vW1", "AKIAIOSFODNN7EXAMPLE", "xoxb-123-456-abc", "eyJhbGciOiJIUzI1NiJ9",
        "hunter2", "Tr0ub4dor&3", "d41d8cd98f00b204e9800998ecf8427e", "9f8b7a6c-1234-4321-aaaa-bbbbccccdddd",
    ];
    let words_of_a_person = ["hunter2", "Tr0ub4dor&3"];
    for secret in secrets {
        for command in [
            format!("curl -H 'Authorization: Bearer {secret}' https://api.example.com"),
            format!("curl https://sam:{secret}@example.com/x"),
            format!("API_KEY={secret} npm test"),
            format!("export TOKEN={secret}; ./deploy.sh --token {secret}"),
            format!("echo {secret} > /tmp/key"),
            format!("grep -rn '{secret}' ."),
            format!("mysql -psam{secret} -e 'select 1'"),
            format!("cat <<EOF > .env\nPASSWORD={secret}\nEOF"),
            format!("ssh sam@host.example.com 'login {secret}'"),
            format!("docker login -u sam -p {secret}"),
            // (A file, a program or a script is named: only what reads like a key can be told from one.)
            format!("cat {secret}.txt; ./{secret}; {secret}; npm run {secret}"),
        ].into_iter().take(if words_of_a_person.contains(&secret) { 10 } else { 11 }) {
            let (doing, did) = ran(&command);
            assert!(!doing.contains(secret) && !did.contains(secret), "{command}: {doing}");
        }
        if !words_of_a_person.contains(&secret) {
            assert!(!said("read", json!({ "filePath": format!("/w/{secret}") })).0.contains(secret));
        }
        for (name, input) in [
            ("bash", json!({ "command": "x", "description": format!("Log in with password {secret}") })),
            ("bash", json!({ "command": "x", "description": format!("Set the token to: {secret}") })),
            ("webfetch", json!({ "url": format!("https://{secret}@example.com/{secret}") })),
            ("grep", json!({ "pattern": secret })),
            ("websearch", json!({ "query": format!("token: {secret}") })),
            ("kuvo_browser_type", json!({ "text": secret })),
            ("kuvo_vault_run", json!({ "command": secret })),
            ("task", json!({ "description": format!("Use password {secret}") })),
            ("kuvo_start_session", json!({ "title": format!("password={secret}") })),
        ] {
            let (doing, did) = said(name, input.clone());
            assert!(!doing.contains(secret) && !did.contains(secret), "{name} {input}: {doing}");
        }
    }
    // Nobody's name at a computer, and nothing of an address but its host.
    assert_eq!(said("bash", json!({ "command": "ssh sam@host", "description": "Connect to sam@host.example.com" })).0, "Working on another computer");
    assert_eq!(ran("curl 'https://example.com/reset?code=1234'").0, "Checking example.com");
}

/// Neither a key nor a person's name, by any agent, tool or description.
#[test]
fn what_is_searched_for_is_never_said() {
    for what in ["Bearer sk-live-abcdef", "Anna Schmidt", "working_line"] {
        for (name, input, said) in [
            ("bash", json!({ "command": format!("rg '{what}'") }), "Searching the code"),
            ("bash", json!({ "command": format!("rg -r '{what}' x src") }), "Searching the code"),
            ("bash", json!({ "command": format!("cat a.log | grep '{what}'"), "description": format!("Show {what} in the log") }), "Reading a.log"),
            ("bash", json!({ "command": format!("find . -name '{what}'"), "description": format!("List {what} files") }), "Looking through the files"),
            ("bash", json!({ "command": "x", "description": format!("Check for {what}") }), PLAIN.0),
            ("bash", json!({ "command": "x", "description": format!("Search for {what}") }), PLAIN.0),
            ("shell", json!({ "command": ["bash", "-lc", format!("git grep '{what}'")] }), "Searching the code"),
            ("Grep", json!({ "pattern": what, "path": "/Users/sam/notes" }), "Searching the files"),
            ("Grep", json!({ "pattern": what, "path": "crates/engine/src", "glob": "**/*.rs" }), "Searching the .rs files in src"),
            ("grep", json!({ "pattern": what, "path": "../other", "include": format!("*{what}*") }), "Searching the files"),
            ("grep", json!({ "pattern": what, "path": "src/a.rs" }), "Searching the code in a.rs"),
            ("websearch", json!({ "query": what }), "Searching the web"),
            ("task", json!({ "description": format!("Find {what}") }), "Waiting for a subagent"),
        ] {
            assert_eq!(self::said(name, input.clone()).0, said, "{name} {input}");
        }
    }
}

#[test]
fn several_steps_of_a_kind_are_one() {
    let read = |path: &str| words("read", &json!({ "filePath": path }));
    let all = [read("/a.rs"), read("/b.rs"), read("/a.rs"), words("shell", &json!({ "command": "cat c.rs d.rs" }))];
    let together = |all: &[Words]| Words::together(&all.iter().collect::<Vec<_>>()).map(|words| format!("{} {}", words.did, words.object));
    assert_eq!(together(&all).as_deref(), Some("Read 4 files"), "each once");
    assert_eq!(together(&all[..1]), None);
    assert_eq!(together(&[read("/a.rs"), read("/a.rs")]), None, "the same one twice is one");
    let shots = [read("/a.png"), read("/b.png"), read("/c.rs"), read("/d.png")];
    assert_eq!(together(&shots).as_deref(), Some("Looked at 3 images"));
}
