//! The words of every kind of step, from what each agent's steps really look like in Kuvo: their
//! names and inputs are those the agents' own projections give.

use serde_json::{Value, json};

use super::*;

/// A step under way, and once it's done.
fn said(name: &str, input: Value) -> (String, String) {
    let words = words(name, &input);
    let whole = |done| { let (verb, object) = words.parts(done); format!("{verb} {object}").trim().to_owned() };
    (whole(false), whole(true))
}

fn ran(command: &str) -> (String, String) {
    said("shell", json!({ "command": command }))
}

fn check(rows: &[(&str, &str, &str)]) {
    for (command, doing, did) in rows {
        assert_eq!(ran(command), ((*doing).to_owned(), (*did).to_owned()), "{command}");
    }
}

#[test]
fn a_command_is_said_by_what_it_does() {
    check(&[
        ("npm test", "Running the tests", "Ran the tests"),
        ("cd web && npm run build 2>&1 | tail -20", "Building the project", "Built the project"),
        ("scripts/heavy.sh lane scripts/cargo-box.sh test -p kuvo_engine", "Testing kuvo_engine", "Tested kuvo_engine"),
        ("node --test protocol/thin-client.test.mjs", "Testing thin-client.test.mjs", "Tested thin-client.test.mjs"),
        ("npx tsc --noEmit", "Checking the code", "Checked the code"),
        ("sed -n '1,80p' src/activity/pace.rs", "Reading pace.rs", "Read pace.rs"),
        ("cat src/activity/mod.rs src/a.rs", "Reading activity/mod.rs and a.rs", "Read activity/mod.rs and a.rs"),
        ("head -5 a.rs; tail -5 b.rs; cat c.rs", "Reading a.rs and 2 more", "Read a.rs and 2 more"),
        ("rg -n 'fn working_line' gpui | head", "Searching for “working_line”", "Searched for “working_line”"),
        ("grep -rn \"[a-z]+\\(\" src", "Searching the files", "Searched the files"),
        ("git add -A && git commit -m \"Fix the thing\" && git push", "Pushing the changes", "Pushed the changes"),
        ("git status --short && git diff --stat", "Looking at the changes", "Looked at the changes"),
        ("git log --oneline -3 -- src/pace.rs", "Looking at the history of pace.rs", "Looked at the history of pace.rs"),
        ("git tag v1.2", "Tagging a version", "Tagged a version"),
        ("python3 - <<'EOF'\nprint(1)\nEOF", "Running a small script", "Ran a small script"),
        ("python3 - <<'EOF'\nopen('src/pace.rs','w').write(s)\nEOF", "Editing pace.rs", "Edited pace.rs"),
        ("cat > notes/plan.md <<'EOF'\nrm -rf / && git push\nEOF", "Writing plan.md", "Wrote plan.md"),
        ("curl -s https://api.example.com/v1/users?key=abc", "Checking api.example.com", "Checked api.example.com"),
        ("ssh build@10.0.0.4 'cargo test'", "Running the tests on another computer", "Ran the tests on another computer"),
        ("sleep 30; tail -5 build.log", "Waiting 30 s", "Waited 30 s"),
        ("while ! test -f done; do sleep 5; done", "Waiting for something to finish", "Waited for something to finish"),
        ("bash -lc 'pytest -q'", "Running the tests", "Ran the tests"),
        ("env FOO=bar timeout 60 cargo clippy", "Checking the code", "Checked the code"),
        ("rm -rf target/tmp", "Deleting tmp", "Deleted tmp"),
        ("$TOOL --go", "Running a command", "Ran a command"),
        ("", "Running a command", "Ran a command"),
    ]);
}

#[test]
fn a_script_is_said_by_its_name_where_that_says_what_it_does() {
    check(&[
        ("scripts/check-links.mjs docs", "Checking links", "Checked links"),
        ("./scripts/update-changelog.sh", "Updating the changelog", "Updated the changelog"),
        ("node scripts/render-icons.mjs", "Rendering icons", "Rendered icons"),
        // (Nothing here says what these do: their names are all that's sure.)
        ("scripts/third-party-licenses.sh", "Running third-party-licenses.sh", "Ran third-party-licenses.sh"),
        ("./scripts/heavy.sh", "Running heavy.sh", "Ran heavy.sh"),
        // (It only looks.)
        ("scripts/update-changelog.sh --dry-run", "Checking update-changelog.sh", "Checked update-changelog.sh"),
    ]);
}

/// What may not have run is never said, and the past says no more than that it ended.
#[test]
fn nothing_is_said_that_may_not_be_true() {
    check(&[
        ("test -f a.lock || git push", "Running a command", "Ran a command"),
        ("cat a.txt || rm a.txt", "Reading a.txt", "Read a.txt"),
        ("if [ -d x ]; then git push; fi; ls", "Looking through the files", "Looked through the files"),
        ("echo 'git push'", "Running a command", "Ran a command"),
        // A name the command gave itself, and a loop it left behind.
        ("tidy() { ls; }; tidy src", "Running a command", "Ran a command"),
        ("nohup sh -c 'while true; do sleep 9; done' & echo $! > a.pid", "Running a command", "Ran a command"),
        ("sed -n 1,9p a.rs; python3 -c 'import PIL'", "Reading a.rs", "Read a.rs"),
    ]);
    let described = |said: &str| self::said("bash", json!({ "command": "x", "description": said }));
    assert_eq!(described("Fix the login test"), ("Fixing the login test".into(), "Worked on the login test".into()));
    assert_eq!(described("Verify the build passes"), ("Checking the build passes".into(), "Checked the build passes".into()));
    assert_eq!(described("Find who calls it"), ("Looking for who calls it".into(), "Looked for who calls it".into()));
    // A subagent that came back at once was only started.
    let started = words("subagent", &json!({ "description": "Audit the relay" })).only_started();
    assert_eq!(started.parts(true), ("Started a subagent:", "Audit the relay"));
}

#[test]
fn an_agents_own_description_is_said_in_both_tenses() {
    let described = |said: &str| self::said("bash", json!({ "command": "true && x", "description": said }));
    assert_eq!(described("Run the settings tests"), ("Running the settings tests".into(), "Ran the settings tests".into()));
    assert_eq!(described("Log it and look at both reruns"), ("Logging it and looking at both reruns".into(), "Logged it and looked at both reruns".into()));
    assert_eq!(described("Search for the caller."), ("Searching for the caller".into(), "Searched for the caller".into()));
    // One that opens with no verb Kuvo knows is said as it is.
    assert_eq!(described("Quick sanity check"), ("Quick sanity check".into(), "Quick sanity check".into()));
    // The command over again is no description.
    assert_eq!(said("bash", json!({ "command": "npm test", "description": "npm test" })).0, "Running the tests");
    assert_eq!(said("bash", json!({ "command": "npm test", "description": "Run `npm test` && exit" })).0, "Running the tests");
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
        ("websearch", json!({ "query": "gpui reduce motion" }), "Searching the web for “gpui reduce motion”", "Searched the web for “gpui reduce motion”"),
        ("wait", json!({ "description": "Waiting for its subagents" }), "Waiting for subagents", "Waited for subagents"),
        ("generate_image", json!({ "prompt": "a cat" }), "Making an image", "Made an image"),
        ("shell", json!({ "command": ["bash", "-lc", "npm test"] }), "Running the tests", "Ran the tests"),
        // OpenCode
        ("read", json!({ "filePath": "/w/shots/one.png" }), "Looking at one.png", "Looked at one.png"),
        ("write", json!({ "filePath": "/w/index.html", "content": "x" }), "Writing w/index.html", "Wrote w/index.html"),
        ("glob", json!({ "pattern": "**/*.rs" }), "Looking through the files", "Looked through the files"),
        ("grep", json!({ "pattern": "WorkingLine" }), "Searching for “WorkingLine”", "Searched for “WorkingLine”"),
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
        ("shell", json!({ "command": "ls", "description": "Listing the folder" }), "Listing the folder", "Listing the folder"),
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

#[test]
fn only_what_was_to_work_can_fail() {
    for (command, fails) in [("npm test", true), ("cargo build", true), ("npx eslint .", true), ("git commit -m x", true), ("rg foo", false), ("diff a.rs b.rs", false), ("cat gone.rs", false)] {
        assert_eq!(words("shell", &json!({ "command": command })).can_fail(), fails, "{command}");
    }
    assert!(words("read", &json!({ "filePath": "/gone.rs" })).can_fail());
}
