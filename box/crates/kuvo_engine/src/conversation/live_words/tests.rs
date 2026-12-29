//! The words of every kind of step, from what each agent's steps really look like in Kuvo: their
//! names and inputs are those the agents' own projections give.

use serde_json::{Value, json};

use super::*;

fn said(name: &str, input: Value) -> String {
    let words = words(name, &input);
    format!("{} {}", words.verb, words.object).trim().to_owned()
}

fn ran(command: &str) -> String {
    said("shell", json!({ "command": command }))
}

fn check(rows: &[(&str, &str)]) {
    for (command, doing) in rows {
        assert_eq!(ran(command), *doing, "{command}");
    }
}

const PLAIN: &str = "Running a command";

#[test]
fn a_command_whose_form_is_known_is_said_by_what_it_does() {
    check(&[
        ("npm test", "Running the tests"),
        ("cd web && npm run build", "Building the project"),
        ("cargo test -p kuvo_engine --lib", "Running the tests"),
        ("node --test protocol/thin-client.test.mjs", "Running the tests"),
        ("CI=1 timeout 60 npx vitest run", "Running the tests"),
        ("npx tsc --noEmit", "Checking the code"),
        ("sed -n '1,80p' src/activity/pace.rs", "Reading pace.rs"),
        ("cat src/activity/mod.rs src/a.rs", "Reading a.rs and mod.rs"),
        ("head -5 a.rs && tail -n 5 b.rs && cat c.rs", "Reading a.rs and 2 more"),
        ("rg -n 'fn working_line' gpui", "Searching the code"),
        ("grep -rn ERROR /var/log", "Searching the files"),
        ("git add -A && git commit -m \"$(cat <<'EOF'\nFix the (thing\nEOF\n)\"", "Committing the changes"),
        ("git push -u origin main", "Pushing the changes"),
        ("git status --short && git diff --stat", "Looking at the changes"),
        ("git log --oneline -3 && ls src", "Looking through the files"),
        ("cat a.rs && rg -n foo src && ls", "Searching the code"),
        ("npm install react react-dom", "Installing react and react-dom"),
        ("python3 - <<'EOF'\nprint(1)\nEOF", "Running a small script"),
        ("cat > notes/plan.md <<'EOF'\nrm -rf / && git push\nEOF", "Writing plan.md"),
        ("cat a.rs > b.rs", "Writing b.rs"),
        ("cat a.rs 2> errors.txt", "Reading a.rs"),
        ("npm test > test.log 2>&1", "Running the tests"),
        ("npm run build:docs", "Running the script build:docs"),
        ("rm *.log", "Deleting files"),
        ("cd web && git grep -n x", "Searching the code"),
        ("curl -s https://api.example.com/v1/users?page=2", "Checking api.example.com"),
        ("sleep 30", "Waiting 30 s"),
        ("bash -lc 'pytest -q'", "Running the tests"),
        ("rm -rf target/tmp", "Deleting tmp"),
        ("./scripts/heavy.sh lane 5", "Running heavy.sh"),
        ("npm run docs:build", "Running the script docs:build"),
    ]);
}

#[test]
fn anything_else_is_only_a_command() {
    for command in [
        "", "$TOOL --go", "frobnicate now", "deploy hunter", "git frobnicate", "npm run", "npm publish", "./frobnicate", "sed 's/a/b/w out' a.rs", "echo 'git push'",
        "tidy src", "uv pip frobnicate", "exit 0; npm test", "&& &&", "| |", "cd web; export A=b; mkdir -p x", "for f in *; do frobnicate $f; done", "echo 'never closed && npm test",
    ] {
        assert_eq!(ran(command), PLAIN, "{command}");
    }
}

/// A value after an option is nobody's name: a code, a password.
#[test]
fn a_value_after_an_option_is_never_said() {
    check(&[
        ("npm install foo --otp 123456", "Installing packages"),
        ("npm install --otp=123456 foo", "Installing packages"),
        ("pip install -r requirements.txt", "Installing packages"),
        ("rg -e hunter src", "Searching the code"),
        ("cargo test --test hunter -p hunter", "Running the tests"),
        ("cat --password hunter", "Reading files"),
        ("rm --what hunter", "Deleting files"),
        ("curl -u sam:hunter https://example.com", "Checking a web address"),
        ("make -X hunter", "Running make"),
        ("sed --what hunter a.rs", "Reading files"),
    ]);
}

/// Of several commands in one, the most telling is said: what lasts before what's over at once.
#[test]
fn of_several_commands_the_most_telling_is_said() {
    check(&[
        ("npm test && git push", "Running the tests"),
        ("npm run build; npm test", "Running the tests"),
        ("cargo clippy && cargo build", "Building the project"),
        ("npm install && npx tsc", "Checking the code"),
        ("git add -A && git commit -m x && git push", "Pushing the changes"),
        ("git add a.rs; git status", "Staging the changes"),
        ("sleep 30; tail -5 build.log", "Waiting 30 s"),
        ("sleep 1; echo start; npm test", "Running the tests"),
        ("rm -rf out && ./scripts/shots.sh", "Running shots.sh"),
        ("cat > /tmp/t.py <<'EOF'\nprint(1)\nEOF\npython3 /tmp/t.py", "Running t.py"),
        ("sed -i '' 's/a/b/' a.rs && python3 -c 'print(1)'", "Editing a.rs"),
        // (Only read as words: nothing here waits.)
        ("npm run dev & sleep 2; curl localhost:3000", "Running a local server"),
        // Two reads are one, and a part it doesn't know is left out.
        ("cat a.rs; sed -n 1,5p b.rs", "Reading a.rs and b.rs"),
        ("frobnicate --all && cargo test", "Running the tests"),
        ("rg -n foo src; frobnicate", "Searching the code"),
        // What may never run is said only where nothing else is known.
        ("rg -n foo src || npm test", "Searching the code"),
        ("test -f a.lock || git push", "Pushing the changes"),
        ("git diff > /tmp/a.diff", "Looking at the changes"),
        ("git diff > a.diff", "Writing a.diff"),
    ]);
}

#[test]
fn loops_conditions_brackets_and_functions_are_read_too() {
    check(&[
        ("for f in a b; do sed -n 1,5p $f; done", "Reading files"),
        ("for f in $(rg -l foo); do rm \"$f\"; done", "Deleting files"),
        ("for ((i=0; i<3; i++)); do npm test; done", "Running the tests"),
        ("if [ -d x ]; then git push; else ls; fi; ls", "Pushing the changes"),
        ("if ! npx tsc; then exit 1; fi; npm test", "Running the tests"),
        ("[[ -f x && -f y ]] && cargo build", "Building the project"),
        ("while ! test -f done; do sleep 1; done", "Waiting"),
        ("until curl -s localhost:3000; do sleep 1; done; npm test", "Running the tests"),
        ("cat a.txt | while read -r l; do echo $l; done", "Reading a.txt"),
        ("(cd a && npm test)", "Running the tests"),
        ("(cd a && npm test) 2>&1 | tail -5", "Running the tests"),
        ("{ cat a.rs; cat b.rs; } > /tmp/x", "Reading a.rs and b.rs"),
        ("tidy() { cargo fmt; }; tidy", "Tidying the code"),
        ("function tidy {\n  cargo fmt\n}\ntidy", "Tidying the code"),
        ("case $1 in a|b) npm test;; *) ls;; esac", "Running the tests"),
        ("case \"$1\" in\n  a) ls ;;\n  *) cargo build ;;\nesac\ncat a.rs", "Building the project"),
        ("a=(1 2 3); ls ${a[@]}", "Looking through the files"),
        ("x=$(git log -1); echo \"$x\"", "Looking at the history"),
        ("echo `git push`", "Pushing the changes"),
        ("bash -lc 'cd a && pytest -q'; echo done", "Running the tests"),
        ("diff <(cat a.rs) b.rs", "Comparing files"),
        ("npm test |", "Running the tests"),
        ("cat a.rs; echo 'never closed", "Reading a.rs"),
    ]);
    // Of a very long one, its first lines.
    assert_eq!(ran(&format!("npm test\n{}", "echo a line of its own\n".repeat(2_000))), "Running the tests");
    assert_eq!(ran(&format!("python3 - <<'EOF'\n{}EOF", "print(1)\n".repeat(2_000))), "Running a small script");
}

#[test]
fn what_agents_run_most_is_known() {
    check(&[
        ("git push origin :old", "Deleting a branch"),
        ("git push --dry-run", "Looking at the changes"),
        ("git checkout -- a.rs", "Restoring files"),
        ("git checkout main", "Switching branches"),
        ("git reset --hard HEAD~1", "Undoing changes"),
        ("git stash push -u -m x", "Setting aside the changes"),
        ("git stash list", "Looking at the repository"),
        ("git worktree add ../x main", "Making a working copy"),
        ("git -C a cherry-pick abc", "Merging changes"),
        ("git tag -l", "Looking at the versions"),
        ("git config user.name", "Looking at the repository"),
        ("git branch --contains abc", "Looking at the branches"),
        ("cargo test --no-run", "Building the project"),
        ("nl -ba a.rs | sed -n 1,20p", "Reading a.rs"),
        ("env -u HOME CI=1 npm test", "Running the tests"),
        ("sudo -u sam ls", "Looking through the files"),
        ("sed 's/a/b/' a.rs", "Reading a.rs"),
        ("sed -n '/fn a/,/^}/p' a.rs | head", "Reading a.rs"),
        ("awk -F: '{print $1}' a.txt", "Reading a.txt"),
        ("cut -d, -f2 a.csv | sort | uniq -c", "Reading a.csv"),
        ("strings a.bin | rg foo", "Reading a.bin"),
        ("rg -l foo | xargs rm", "Deleting files"),
        ("rg -l foo | xargs -n1 sed -i '' 's/a/b/'", "Editing files"),
        ("git ls-files | xargs cat | wc -l", "Reading files"),
        ("find . -name '*.o' -delete", "Deleting files"),
        ("find . -name '*.rs' -exec grep -n foo {} +", "Searching the code"),
        ("chmod +x a.sh", "Setting permissions"),
        ("python3 -u scripts/count.py", "Running count.py"),
        ("python3 -m json.tool a.json", "Reading a.json"),
        ("node --import tsx --test a.test.ts", "Running the tests"),
        ("node --input-type=module -e 'x'", "Running a small script"),
        ("bun run build", "Building the project"),
        ("bun a.ts", "Running a.ts"),
        ("kill 123", "Stopping a process"),
        ("kill -0 123", "Checking what’s running"),
        ("sips -g pixelWidth a.png", "Looking at an image"),
        ("sips -Z 800 a.png", "Converting an image"),
        ("sqlite3 a.db 'select 1'", "Reading a database"),
        ("sqlite3 a.db 'delete from a'", "Changing a database"),
        ("tar xzf a.tgz", "Unpacking files"),
        ("tar -tzf a.tgz", "Looking into an archive"),
        ("ln -s a b", "Linking files"),
        ("curl -d a=b https://example.com", "Calling example.com"),
        ("curl -so a.zip https://example.com/a.zip", "Downloading a file"),
        ("xcrun swiftc a.swift", "Building a program"),
        ("xcrun simctl list", "Using the simulator"),
        ("swift a.swift", "Running a.swift"),
        ("gh pr view 3 --json title", "Checking GitHub"),
        ("gh pr merge 3", "Changing something on GitHub"),
        ("gh api repos/a/b", "Checking GitHub"),
        ("npx tsc --help", "Reading a program’s help"),
        ("node --version", "Checking this computer"),
        ("open https://example.com/reset?code=1234", "Opening example.com"),
        ("make docs", "Running make"),
    ]);
}

#[test]
fn what_goes_on_in_the_background_is_only_started() {
    for (input, doing) in [
        (json!({ "command": "npm run dev", "background": true }), "Starting a local server"),
        (json!({ "command": "./scripts/watch.sh", "run_in_background": true }), "Starting watch.sh"),
        (json!({ "command": "frobnicate", "run_in_background": true }), "Starting a command"),
        (json!({ "command": "nohup npm run dev > dev.log 2>&1 &" }), "Starting a local server"),
    ] {
        assert_eq!(said("bash", input.clone()), doing, "{input}");
    }
}

#[test]
fn an_agents_own_description_is_said_only_in_plain_words() {
    let described = |said: &str| self::said("bash", json!({ "command": "true && x", "description": said }));
    assert_eq!(described("Run the settings tests"), "Running the settings tests");
    assert_eq!(described("Fix the login test"), "Fixing the login test");
    assert_eq!(described("Show the last 20 lines"), "Showing the last 20 lines");
    assert_eq!(described("Compare pace.rs with live_words.rs for #12"), "Comparing pace.rs with live_words.rs for #12");
    for not_plain in [
        "Run docker login -u sam -p hunter2", "Run docker login -u sam -p hunter", "Read /Users/sam/.ssh/config", "Read ~/.ssh/config", "Connect to sam@host.example.com", "Run npm_config_x=y", "Log in with the password hunter",
        "Use the key abcd", "Enter code 123", "Open https://example.com/abc", "Look at C:\\Users\\Sam", "All tests pass", "Quick check", "Build", "Run the tests and push the changes", "Run the tests, then commit", "Run `npm test`",
    ] {
        assert_eq!(described(not_plain), PLAIN, "{not_plain}");
    }
    // Up to 48 letters, and never cut: a longer one gives way to our own words.
    assert_eq!(described("Compare this week’s totals with those of last week"), PLAIN);
    assert_eq!(described("Compare this week’s totals with the last week’s"), "Comparing this week’s totals with the last week’s");
    assert_eq!(said("bash", json!({ "command": "npm test", "description": "Run the settings tests and all those of the pages around them" })), "Running the tests");
}

/// A path is said by its file alone, whichever computer wrote it.
#[test]
fn a_path_is_only_its_files_name() {
    check(&[
        (r"cat C:\Users\Sam\src\main.rs", "Reading main.rs"),
        (r#"cat "C:\Users\Sam\main.rs""#, "Reading main.rs"),
        (r"cat /Users/sam/My\ Notes.md", "Reading My Notes.md"),
        ("cat /Users/sam/.ssh/config", "Reading config"),
        ("ls /Users/sam", "Looking through the files"),
    ]);
    assert_eq!(said("read", json!({ "filePath": r"C:\Users\Sam\src\main.rs" })), "Reading main.rs");
}

/// Whatever is written, it ends, and soon.
#[test]
fn no_command_goes_round_in_circles() {
    assert_eq!(ran("uv run uv pip list"), PLAIN);
    assert_eq!(ran(&"uv run ".repeat(20_000)), PLAIN);
    // One too long to be read line by line isn't read.
    for long in ["npx ".repeat(20_000) + "npm test", "npm test && ".repeat(20_000) + "npm test", format!("npm test # {}", "x".repeat(10_000))] {
        assert_eq!(ran(&long), PLAIN);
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
        let doing = ran(&command);
        assert!(!doing.is_empty() && doing.chars().count() <= WHOLE, "{command:?}");
    }
    for deep in ["$(", "(", "\"$(", "bash -c '", "<<EOF\n", "a | ", "a && "] {
        ran(&deep.repeat(5_000));
    }
}

#[test]
fn every_agents_kind_of_step_has_words() {
    use Kind::{Reading, Searching, Waiting, Web, Working};
    let rows = [
        // Claude Code
        ("Read", json!({ "file_path": "/w/src/pace.rs" }), "Reading pace.rs", Reading),
        ("Edit", json!({ "file_path": "/w/src/pace.rs", "old_string": "a" }), "Editing pace.rs", Working),
        ("Task", json!({ "description": "Audit the relay", "prompt": "…" }), "Waiting for a subagent", Waiting),
        ("Agent", json!({ "description": "Audit the relay", "run_in_background": true }), "Starting a subagent", Working),
        ("BashOutput", json!({}), "Working", Working),
        ("TaskOutput", json!({}), "Reading a background task's output", Reading),
        ("ToolSearch", json!({}), "Looking up tools", Searching),
        ("mcp__linear__save_issue", json!({}), "Using Linear", Working),
        ("mcp__linear__get_issue", json!({}), "Using Linear", Reading),
        ("mcp__linear__list_issues", json!({}), "Using Linear", Reading),
        ("mcp__linear__search_issues", json!({}), "Using Linear", Searching),
        // Codex
        ("patch", json!({ "files": ["/w/a.rs", "/w/b.rs", "/w/c.rs"] }), "Editing a.rs and 2 more", Working),
        ("functions.wait", json!({}), "Waiting for code to finish", Waiting),
        ("websearch", json!({ "query": "gpui reduce motion" }), "Searching the web", Web),
        ("wait", json!({ "description": "Waiting for its subagents" }), "Waiting for subagents", Waiting),
        ("generate_image", json!({ "prompt": "a cat" }), "Making an image", Working),
        ("shell", json!({ "command": ["bash", "-lc", "npm test"] }), "Running the tests", Working),
        // OpenCode
        ("read", json!({ "filePath": "/w/shots/one.png" }), "Looking at one.png", Reading),
        ("write", json!({ "filePath": "/w/index.html", "content": "x" }), "Writing index.html", Working),
        ("glob", json!({ "pattern": "**/*.rs" }), "Searching the files", Searching),
        ("grep", json!({ "pattern": "WorkingLine" }), "Searching the code", Searching),
        ("webfetch", json!({ "url": "https://docs.rs/gpui?x=1" }), "Reading docs.rs", Reading),
        ("execute", json!({ "code": "return 1" }), "Running a small script", Working),
        ("apply_patch", json!({ "patchText": "*** Begin Patch\n*** Update File: src/pace.rs\n@@" }), "Editing pace.rs", Working),
        ("skill", json!({ "name": "bugfix" }), "Reading the skill bugfix", Reading),
        ("task", json!({}), "Waiting for a subagent", Waiting),
        // Grok Build
        ("lints", json!({ "paths": [] }), "Checking the code", Working),
        ("record_screen", json!({}), "Recording the screen", Working),
        ("edit", json!({ "path": "a/b.ts" }), "Editing b.ts", Working),
        // Others
        ("tool_search", json!({ "query": "x" }), "Looking up tools", Searching),
        // Antigravity, whose own summary is a description
        ("shell", json!({ "command": "ls", "description": "Listing the folder" }), "Listing the folder", Searching),
        ("read", json!({ "path": "C:\\w\\src\\pace.rs", "description": "Read pace" }), "Reading pace.rs", Reading),
        // What a command does, as far as that's known
        ("shell", json!({ "command": "sed -n 1,80p a.rs" }), "Reading a.rs", Reading),
        ("shell", json!({ "command": "rg -n foo src" }), "Searching the code", Searching),
        ("shell", json!({ "command": "git diff" }), "Looking at the changes", Reading),
        ("shell", json!({ "command": "sleep 30" }), "Waiting 30 s", Waiting),
        // Kuvo's own, by each name, and through the tool that runs the others
        ("mcp__kuvo__queue_update", json!({ "item": "#243" }), "Updating Work Queue item #243", Working),
        ("kuvo_send_message", json!({ "to": "@Mira", "text": "x" }), "Writing to Mira", Working),
        ("kuvo_send_message", json!({ "to": "ses_1ac77df1a001YU3jx6", "text": "x" }), "Writing to a session", Working),
        ("kuvo_read_conversation", json!({ "of": "@Mira" }), "Reading Mira’s conversation", Reading),
        ("kuvo_browser_navigate", json!({ "url": "https://example.com/a?b=c" }), "Opening example.com", Reading),
        ("kuvo_browser_type", json!({ "text": "x" }), "Typing on the page", Working),
        ("mcp__kuvo__call_tool", json!({ "name": "browser_screenshot", "arguments": {} }), "Taking a screenshot", Reading),
        ("kuvo_call_tool", json!({ "name": "vault_run", "arguments": { "command": "deploy --key x" } }), "Running a command with vault values", Working),
        ("kuvo_integration_mcp-linear-app__save", json!({}), "Using Linear", Working),
        ("kuvo_group_pass", json!({}), "Passing the turn", Working),
        // One nobody has heard of
        ("acme_frobnicate", json!({}), "Working", Working),
        ("", json!(null), "Working", Working),
        // A name too long to be read at a glance is never cut
        ("grep", json!({ "path": "a-folder-with-quite-a-long-name-of-its-own", "glob": "*.rs" }), "Searching the files", Searching),
    ];
    for (name, input, doing, kind) in rows {
        assert_eq!((said(name, input.clone()).as_str(), words(name, &input).kind), (doing, kind), "{name} {input}");
    }
}

/// Whatever an agent calls its plan, it thinks.
#[test]
fn a_plan_is_no_step_to_name() {
    for name in ["todowrite", "TodoWrite", "update_plan", "think"] {
        assert!(is_plan(name, &json!({})), "{name}");
    }
    assert!(!is_plan("write", &json!({})));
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
            let doing = ran(&command);
            assert!(!doing.contains(secret), "{command}: {doing}");
        }
        if !words_of_a_person.contains(&secret) {
            assert!(!said("read", json!({ "filePath": format!("/w/{secret}") })).contains(secret), "{secret}");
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
            let doing = said(name, input.clone());
            assert!(!doing.contains(secret), "{name} {input}: {doing}");
        }
    }
    // Nobody's name at a computer, and nothing of an address but its host.
    assert_eq!(said("bash", json!({ "command": "ssh sam@host", "description": "Connect to sam@host.example.com" })), "Working on another computer");
    assert_eq!(ran("curl 'https://example.com/reset?code=1234'"), "Checking example.com");
}

#[test]
fn a_search_pattern_is_never_a_file_name() {
    for what in ["Bearer sk-live-abcdef", "Anna Schmidt", "working_line"] {
        assert!(!ran(&format!("rg -r '{what}' x src")).contains(what));
        assert!(!said("grep", json!({"pattern":what, "path":"src"})).contains(what));
    }
}

#[test]
fn a_private_line_keeps_names_and_descriptions_unless_they_contain_credentials() {
    for text in ["Bearer bluebird", "sk-live-abcdef", "key=abcdefghijklmnop", "ghp_abcdef", "token:abcdef", "token bluebird"] {
        let input = json!({"command":"npm test","description":format!("Check {text}")});
        assert_eq!(said("bash", input), "Running the tests", "{text}");
        assert!(!said("task", json!({"description":format!("Review {text}")})).contains(text));
    }
    assert_eq!(said("read", json!({"filePath":"private/Anna.md"})), "Reading Anna.md");
    assert_eq!(said("shell", json!({"command":"rg Anna", "description":"Check Anna notes"})), "Checking Anna notes");
    assert_eq!(ran("npm run sk-live-abcdef"), "Running a script");
}

/// Kuvo's own words hold nothing of a command: what's in it never takes them away.
#[test]
fn what_a_command_does_is_said_whatever_else_is_in_it() {
    check(&[
        ("OUT=/Users/someone/a/long/path/of/its/own npm test", "Running the tests"),
        ("git log --format=%h%x09%an%x09%s -20", "Looking at the history"),
        ("rg -n token src", "Searching the code"),
        ("cat src/tokens.rs", "Reading tokens.rs"),
        ("cargo test password_reset", "Running the tests"),
        ("git show 9fceb02d0ae598e95dc970b74767f19372d61af8", "Looking at the changes"),
        ("cat /tmp/9f8b7a6c-1234-4321-aaaa-bbbbccccdddd/a.rs", "Reading a.rs"),
        ("ls ses_2c1e662d2000eW6wpWKJe90gQe", "Looking through the files"),
        ("API_KEY=swordfish npm test", "Running the tests"),
        ("test -f a.lock", "Looking through the files"),
        ("[[ -f x && -f y ]]", "Looking through the files"),
        ("cd web && date", "Checking the time"),
        ("date; npm test; date", "Running the tests"),
    ]);
    assert_eq!(said("bash", json!({ "command": "cat src/tokens.rs", "description": "Read how names are kept" })), "Reading how names are kept");
}

/// What's named by a command is shown only where it's plain by itself: else it's said by its kind.
#[test]
fn a_name_that_is_not_plain_is_said_by_its_kind() {
    const ID: &str = "9f8b7a6c-1234-4321-aaaa-bbbbccccdddd";
    check(&[
        (&format!("cat {ID}.txt"), "Reading a file"),
        (&format!("cat {ID}.txt a.rs"), "Reading a.rs and 1 more"),
        (&format!("sed -i '' 's/a/b/' {ID}.txt"), "Editing a file"),
        (&format!("echo a > {ID}.txt"), "Writing a file"),
        (&format!("rm {ID}.txt"), "Deleting files"),
        (&format!("bash {ID}.sh"), "Running a script"),
        (&format!("npm run {ID}"), "Running a script"),
        (&format!("npm install {ID}"), "Installing packages"),
        (&format!("curl https://{ID}.example.com"), "Checking a web address"),
        (&format!("open https://{ID}.example.com"), "Opening a page"),
    ]);
}

/// Wherever a command carries a credential, only Kuvo's own words are said of it: no name in it, and
/// not what the agent says of it.
#[test]
fn nothing_of_a_command_that_holds_a_credential_is_shown() {
    let rows = [
        ("API_KEY=swordfish cat swordfish.rs", "Reading a file"),
        ("cat swordfish.rs --token swordfish", "Reading files"),
        ("curl -H 'Authorization: Bearer swordfish' https://swordfish.example.com", "Checking a web address"),
        ("curl -H 'X-Api-Key: swordfish' -o a.txt https://swordfish.example.com", "Downloading a file"),
        ("curl https://sam:swordfish@swordfish.example.com", "Checking a web address"),
        ("open https://sam:swordfish@swordfish.example.com", "Opening a page"),
        ("cat > swordfish.env <<'EOF'\nPASSWORD=swordfish\nEOF", "Writing a file"),
        ("python3 - <<EOF\nsecret=\"swordfish\"\nEOF", "Running a small script"),
        ("echo ghp_swordfish1 > swordfish.txt", "Writing a file"),
        ("echo ghp_swordfish1 | python3 swordfish.py", "Running a script"),
        ("curl https://swordfish.example.com/a?key=swordfish", "Checking a web address"),
        ("bash swordfish.sh --password=swordfish", "Running a script"),
        ("npm run swordfish -- --password swordfish", "Running a script"),
        ("npm install swordfish --token=swordfish", "Installing packages"),
        ("export TOKEN=swordfish\nsed -i '' 's/a/b/' swordfish.rs", "Editing files"),
        ("SECRET=swordfish sleep 30", "Waiting"),
        ("rm swordfish.txt && echo TOKEN=swordfish", "Deleting files"),
        ("docker login -u sam -p swordfish && cp swordfish.txt b", "Copying files"),
    ];
    for (command, doing) in rows {
        assert_eq!(ran(command), doing, "{command}");
        let own = said("bash", json!({ "command": command, "description": "Use swordfish to sign in" }));
        assert_eq!(own, doing, "{command}");
    }
}
