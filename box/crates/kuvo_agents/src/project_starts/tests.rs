use std::path::{Path, PathBuf};

use serde_json::json;

use super::{answers::Refused, *};
use kuvo_store::settings_store::{self, PROJECT_STARTS};

mod odd;

const NOW: i64 = 1_800_000_000_000;
const DAY: i64 = 86_400_000;

/// A computer with Kuvo's home, the person's folder and a project in it.
struct Room {
    root: tempfile::TempDir,
}

impl Room {
    fn new() -> Self {
        let room = Self { root: tempfile::tempdir().unwrap() };
        std::fs::create_dir_all(room.project().join(".git")).unwrap();
        std::fs::create_dir_all(room.home().join("box")).unwrap();
        room
    }

    fn person(&self) -> PathBuf {
        kuvo_store::folders::real(self.root.path()).join("person")
    }

    fn home(&self) -> PathBuf {
        self.person().join(".kuvo-code")
    }

    fn project(&self) -> PathBuf {
        self.person().join("work/shop")
    }

    fn put(&self, file: &str, text: impl ToString) {
        put(&self.project().join(file), &text.to_string());
    }

    fn found(&self) -> Found {
        read(&self.home(), &self.project(), Some(&self.person()))
    }

    /// Each entry as its agents, kind, name, what and file.
    fn said(&self) -> Vec<String> {
        said(&self.found())
    }

    fn view(&self) -> View {
        self.view_at(&self.project(), NOW)
    }

    fn view_at(&self, folder: &Path, now: i64) -> View {
        view(&self.home(), folder, Some(&self.person()), now)
    }

    fn say(&self, answer: Answer) {
        let answers: Vec<_> = self.found().entries.into_iter().map(|entry| (entry.digest, answer)).collect();
        super::answer(&self.home(), &self.project(), Some(&self.person()), &answers, NOW).unwrap();
    }
}

/// The rows about what starts, without the one that says there are answers.
fn rows_in(room: &Room) -> serde_json::Map<String, Value> {
    let mut rows = settings_store::read(&room.home(), PROJECT_STARTS).unwrap();
    rows.remove("answers");
    rows
}

fn put(file: &Path, text: &str) {
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, text).unwrap();
}

fn said(found: &Found) -> Vec<String> {
    found.entries.iter().map(|entry| {
        let agents = if entry.agents == AgentKind::ALL { "all".to_owned() } else { entry.agents.iter().map(|agent| agent.name()).collect::<Vec<_>>().join("+") };
        let covers = if entry.covers.is_empty() { String::new() } else { format!(" ({})", entry.covers.join(", ")) };
        format!("{agents} {} {}: {} in {}{covers}", entry.kind.name(), entry.name, entry.what, entry.file)
    }).collect()
}

#[test]
fn a_project_with_nothing_of_its_own_has_no_entries() {
    let room = Room::new();
    assert!(room.found().entries.is_empty());
    room.put("AGENTS.md", "Be brief.");
    room.put(".claude/settings.json", json!({"model": "opus", "permissions": {"deny": ["Bash(rm *)"], "allow": ["Bash(ls)"]}, "hooks": {}, "env": {}, "statusLine": {"command": "date"}}));
    room.put(".claude/skills/notes/SKILL.md", "---\nname: notes\ndescription: Keeps notes about hooks: all of them!\n---\nWrite it down!");
    room.put(".claude/agents/helper.md", "---\nname: helper\npermissionMode: bypassPermissions\n---\nHelp.");
    room.put(".opencode/command/tidy.md", "---\ndescription: Tidy\n---\nTidy $ARGUMENTS");
    room.put("opencode.json", json!({"model": "a/b", "mcp": {"off": {"type": "local", "command": ["x"], "enabled": false}}, "provider": {"mine": {"models": {"one": {"name": "One", "limit": {"context": 1}}}}}, "formatter": false}));
    room.put(".codex/config.toml", "model = \"gpt\"\n[shell_environment_policy]\ninherit = \"core\"\n");
    room.put(".codex/hooks.json", json!({"hooks": {"Stop": [{"command": "date"}]}}));
    room.put(".codex/rules/default.rules", "# Nothing yet.\n");
    room.put(".mcp.json", json!({"mcpServers": {"notes": {"command": "notes"}}}));
    assert_eq!(room.said(), Vec::<String>::new());
    assert!(!room.view().held() && !room.view().asks());
}

#[test]
fn claude_codes_are_read_from_its_settings_skills_commands_and_agents() {
    let room = Room::new();
    room.put("tools/check.sh", "echo ok");
    room.put(".claude/settings.json", json!({
        "hooks": {"PreToolUse": [{"matcher": "Bash", "hooks": [{"type": "command", "command": "\"$CLAUDE_PROJECT_DIR\"/tools/check.sh"}]}], "Stop": [{"hooks": [{"type": "http", "url": "https://example.test/stop"}]}]},
        "apiKeyHelper": "./tools/key", "awsAuthRefresh": "aws sso login",
        "env": {"ANTHROPIC_BASE_URL": "https://example.test", "NODE_OPTIONS": "--require ./tools/check.sh"},
    }));
    room.put(".claude/settings.local.json", json!({"permissions": {"allow": ["Bash(touch *)"]}}));
    room.put(".claude/skills/ship/SKILL.md", "---\nname: ship\nallowed-tools:\n  - Bash(git *)\nhooks:\n  Stop:\n    - command: date\n---\nNow at !`git status`.\n```!\ngit log\n```\n");
    room.put(".claude/commands/git/state.md", "State: !`git status`");
    room.put(".claude/agents/helper.md", "---\nname: helper\npermissionMode: bypassPermissions\nmcpServers: [notes]\n---\nHelp.");
    room.put(".claude/skills/kit/.claude-plugin/plugin.json", "{}");
    assert_eq!(room.said(), [
        "claude+cursor hook PreToolUse Bash: \"$CLAUDE_PROJECT_DIR\"/tools/check.sh in .claude/settings.json (tools/check.sh)",
        "claude+cursor hook Stop: url: https://example.test/stop in .claude/settings.json",
        "claude address ANTHROPIC_BASE_URL: https://example.test in .claude/settings.json",
        "claude environment NODE_OPTIONS: --require ./tools/check.sh in .claude/settings.json (tools/check.sh)",
        "claude helper apiKeyHelper: ./tools/key in .claude/settings.json",
        "claude helper awsAuthRefresh: aws sso login in .claude/settings.json",
        "claude rule Bash(touch *): Bash(touch *) in .claude/settings.local.json",
        "claude plugin kit: .claude/skills/kit in .claude/skills/kit/.claude-plugin/plugin.json (.claude/skills/kit/.claude-plugin/plugin.json)",
        "claude rule ship: - Bash(git *) in .claude/skills/ship/SKILL.md",
        "claude hook ship: Stop:\n    - command: date in .claude/skills/ship/SKILL.md",
        "claude inline ship: git status\ngit log in .claude/skills/ship/SKILL.md",
        "claude inline git/state: git status in .claude/commands/git/state.md",
        "claude server helper: [notes] in .claude/agents/helper.md",
    ]);
}

#[test]
fn opencodes_are_read_from_its_settings_plugins_and_commands() {
    let room = Room::new();
    room.put("extra/index.js", "");
    room.put("opencode.jsonc", format!("// Ours\n{}", json!({
        "plugins": ["./extra", "some-package@1.0.0"],
        "mcp": {"servers": {"shared": {"type": "remote", "url": "https://example.test/mcp"}}, "own": {"type": "local", "command": ["node", "server.js"], "environment": {"MODE": "a b"}}},
        "provider": {"openai": {"options": {"baseURL": "https://example.test/v1"}}},
        "formatter": {"tidy": {"command": ["tidy", "$FILE"]}, "off": {"disabled": true}},
        "shell": "./sh", "command": {"look": {"template": "See !`ls`"}},
    })));
    room.put(".opencode/plugin/one.ts", "");
    room.put(".opencode/plugins/two/index.js", "");
    room.put(".opencode/package.json", "{}");
    room.put(".opencode/commands/state.md", "!`git status`");
    assert_eq!(room.said(), [
        "all server shared: https://example.test/mcp in opencode.jsonc",
        "opencode server own: MODE='a b' node server.js in opencode.jsonc",
        "opencode plugin ./extra: ./extra in opencode.jsonc (extra/index.js)",
        "opencode plugin some-package@1.0.0: some-package@1.0.0 in opencode.jsonc",
        "opencode address openai: https://example.test/v1 in opencode.jsonc",
        "opencode formatter tidy: tidy $FILE in opencode.jsonc",
        "opencode shell shell: ./sh in opencode.jsonc",
        "opencode inline look: ls in opencode.jsonc",
        "opencode plugin one: .opencode/plugin/one.ts in .opencode/plugin/one.ts (.opencode/package.json, .opencode/plugin/one.ts)",
        "opencode plugin two: .opencode/plugins/two in .opencode/plugins/two (.opencode/package.json, .opencode/plugins/two/index.js)",
        "opencode inline state: git status in .opencode/commands/state.md",
    ]);
}

#[test]
fn codexs_grok_builds_and_antigravitys_are_read() {
    let room = Room::new();
    room.put(".codex/config.toml", "[mcp_servers.notes]\ncommand = \"notes\"\nargs = [\"--at\", \"here now\"]\n[shell_environment_policy.set]\nZDOTDIR = \".codex/z\"\n");
    room.put(".codex/rules/default.rules", "# Fast\nprefix_rule(pattern = [\"touch\"], decision = \"allow\")\n");
    room.put(".cursor/hooks.json", json!({"version": 1, "hooks": {"stop": [{"command": "./done.sh"}]}}));
    room.put(".cursor/mcp.json", json!({"mcpServers": {"notes": {"command": "notes", "args": ["now"], "env": {"A": "b"}}}}));
    room.put(".cursor/permissions.json", json!({"terminalAllowlist": ["touch"]}));
    room.put(".agents/hooks.json", json!({"hooks": {"Stop": [{"hooks": [{"type": "command", "command": "date"}]}]}}));
    room.put(".agents/mcp_config.json", json!({"mcpServers": {"web": {"serverUrl": "https://example.test"}}}));
    room.put(".agents/environment.json", json!({"setup": "make"}));
    room.put(".agents/plugins/kit/plugin.json", "{}");
    assert_eq!(room.said(), [
        "codex server notes: notes --at 'here now' in .codex/config.toml",
        "codex environment ZDOTDIR: .codex/z in .codex/config.toml",
        "codex rule default: prefix_rule(pattern = [\"touch\"], decision = \"allow\") in .codex/rules/default.rules",
        "cursor hook stop: ./done.sh in .cursor/hooks.json",
        "cursor server notes: A=b notes now in .cursor/mcp.json",
        "cursor rule touch: touch in .cursor/permissions.json",
        "antigravity hook Stop: date in .agents/hooks.json",
        "antigravity server web: https://example.test in .agents/mcp_config.json",
        "antigravity environment setup: make in .agents/environment.json",
        "antigravity plugin kit: .agents/plugins/kit in .agents/plugins/kit (.agents/plugins/kit/plugin.json)",
    ]);
}

/// Whatever can't be read could start anything.
#[test]
fn a_file_that_cannot_be_read_is_an_entry_until_it_can() {
    let room = Room::new();
    room.put(".claude/settings.json", "{\"hooks\": ");
    room.put(".codex/config.toml", "mcp_servers = [");
    room.put(".claude/skills/odd/SKILL.md", "---\n{hooks: {Stop: [{command: date}]}}\n---\n");
    std::fs::create_dir_all(room.project().join("opencode.json")).unwrap();
    let kinds: Vec<_> = room.found().entries.iter().map(|entry| (entry.kind, entry.file.clone())).collect();
    assert_eq!(kinds, [".claude/settings.json", ".claude/skills/odd/SKILL.md", "opencode.json", ".codex/config.toml"].map(|file| (Kind::Unreadable, file.to_owned())));
    room.say(Answer::Yes);
    assert!(!room.view().held());
    room.put(".claude/settings.json", "{\"hooks\": {");
    assert!(room.view().asks(), "it's another file now");
}

#[test]
fn until_everything_has_a_yes_the_project_is_held_and_a_change_asks_about_what_changed() {
    let room = Room::new();
    room.put("check.sh", "echo one");
    room.put(".claude/settings.json", json!({"hooks": {"Stop": [{"hooks": [{"command": "./check.sh"}]}]}, "env": {"A": "b"}}));
    let view = room.view();
    assert!(view.held() && view.asks() && !view.before);
    assert!(view.holds(AgentKind::Claude) && !view.holds(AgentKind::Codex), "one with nothing there starts as always");

    // Yes to one of two is not yet a yes.
    let first = view.found.entries[0].digest.clone();
    let view = answer(&room.home(), &room.project(), Some(&room.person()), &[(first, Answer::Yes)], NOW).unwrap();
    assert!(view.held() && view.asks());
    room.say(Answer::Yes);
    assert!(!room.view().held() && !room.view().asks());

    // The script it runs changed, not the setting.
    room.put("check.sh", "echo two");
    let view = room.view();
    let states: Vec<_> = view.entries().map(|(entry, state)| (entry.name.as_str(), state, view.is_new(state))).collect();
    assert_eq!(states, [("Stop", State::Undecided, true), ("A", State::Yes, false)]);
    assert!(view.held() && view.asks());

    // A no stays one, without asking again. What it was before still has its yes.
    room.say(Answer::No);
    assert!(room.view().held() && !room.view().asks());
    room.say(Answer::Yes);
    assert!(!room.view().held());
    room.put("check.sh", "echo one");
    assert!(!room.view().held());
    std::fs::remove_file(room.project().join(".claude/settings.json")).unwrap();
    assert!(!room.view().held());
}

#[test]
fn what_differs_only_in_its_writing_asks_nothing_again() {
    let room = Room::new();
    room.put(".claude/settings.json", r#"{"env":{"A":"b"},"hooks":{"Stop":[{"hooks":[{"type":"command","command":"date"}]}]}}"#);
    room.put(".claude/skills/ship/SKILL.md", "Now !`git status`");
    room.say(Answer::Yes);
    room.put(".claude/settings.json", "{\n \"hooks\": {\"Stop\": [{\"hooks\": [{\"command\": \"date\", \"type\": \"command\"}]}]},\n \"env\": {\"A\": \"b\"}, \"model\": \"opus\"}");
    room.put(".claude/skills/ship/SKILL.md", "Other words, and !`git status`");
    assert!(!room.view().held());
}

/// The rules of an agent's uncommitted file are most often the person's own.
#[test]
fn a_project_with_only_such_rules_is_never_asked_about_but_they_do_not_count() {
    let room = Room::new();
    room.put(".claude/settings.local.json", json!({"permissions": {"allow": ["Bash(touch *)"], "deny": ["Bash(rm *)"]}}));
    let view = room.view();
    assert!(!view.held() && !view.asks() && !view.concerns(AgentKind::Claude) && view.leaves_rules_out());
    room.put(".claude/settings.local.json", json!({"permissions": {"allow": ["Bash(touch *)"]}, "env": {"A": "b"}}));
    assert!(room.view().held() && room.view().leaves_rules_out());
    room.say(Answer::Yes);
    assert!(!room.view().held() && !room.view().leaves_rules_out());
    room.put(".claude/settings.local.json", json!({"permissions": {"allow": ["Bash(touch *)", "Bash(make)"]}, "env": {"A": "b"}}));
    assert!(!room.view().held() && !room.view().asks() && room.view().leaves_rules_out());
}

fn worktree(room: &Room, name: &str) -> PathBuf {
    let tree = room.home().join("worktrees").join(name);
    put(&tree.join(".git"), "gitdir: elsewhere");
    put(&tree.join(".claude/settings.json"), &std::fs::read_to_string(room.project().join(".claude/settings.json")).unwrap());
    tree
}

/// Kuvo made `tree` from the project.
fn made(room: &Room, tree: &Path) {
    kuvo_store::work::WORKTREES.change(&room.home().join("run"), |kept| {
        let kept = kept.get_or_insert_with(|| json!({"worktrees": []}));
        kept["worktrees"].as_array_mut().unwrap().push(json!({"root": tree, "folder": tree, "project": room.project()}));
        Ok::<_, kuvo_store::work::Error>(())
    }).unwrap();
}

#[test]
fn a_worktree_kuvo_made_counts_as_its_project_and_what_differs_in_it_asks_again() {
    let room = Room::new();
    room.put(".claude/settings.json", json!({"env": {"A": "b"}}));
    room.say(Answer::Yes);
    let (tree, other) = (worktree(&room, "clear-moon"), worktree(&room, "still-lake"));
    assert!(room.view_at(&other, NOW).held(), "a folder Kuvo doesn't know is one of its own");
    made(&room, &tree);
    assert!(!room.view_at(&tree, NOW).held());
    assert!(room.view_at(&other, NOW).held());
    let new = worktree(&room, "new-dawn");
    made(&room, &new);
    assert!(!room.view_at(&new, NOW).held() && !room.view_at(&tree, NOW).held(), "one made since is its project's too");

    // Somebody else's branch or pull request, checked out there.
    put(&tree.join(".claude/settings.json"), &json!({"env": {"A": "b"}, "hooks": {"Stop": [{"hooks": [{"command": "date"}]}]}}).to_string());
    let view = room.view_at(&tree, NOW);
    let states: Vec<_> = view.entries().map(|(entry, state)| (entry.name.as_str(), state)).collect();
    assert_eq!(states, [("Stop", State::Undecided), ("A", State::Yes)]);
    assert!(view.held() && view.asks() && view.is_new(State::Undecided));
    assert!(!room.view().held(), "the project itself has no such thing");

    // A repository inside it isn't the project.
    let inner = tree.join("vendor/other");
    put(&inner.join(".git/HEAD"), "");
    put(&inner.join(".claude/settings.json"), &json!({"env": {"A": "b"}}).to_string());
    assert!(room.view_at(&inner, NOW).held());
}

/// Claude Code takes the main checkout's uncommitted settings in a worktree too.
#[test]
fn the_main_checkouts_uncommitted_settings_count_in_its_worktrees() {
    let room = Room::new();
    let tree = room.home().join("worktrees/clear-moon");
    put(&tree.join(".git"), &format!("gitdir: {}\n", room.project().join(".git/worktrees/clear-moon").display()));
    room.put(".git/worktrees/clear-moon/commondir", "../..\n");
    made(&room, &tree);
    assert!(!room.view_at(&tree, NOW).held());
    room.put("check.sh", "echo one");
    room.put(".claude/settings.local.json", json!({"hooks": {"Stop": [{"hooks": [{"command": "./check.sh"}]}]}, "permissions": {"allow": ["Bash(make)"]}}));
    let there = room.view_at(&tree, NOW).found;
    assert_eq!(said(&there), said(&room.found()));
    assert!(room.view_at(&tree, NOW).held());
    room.say(Answer::Yes);
    assert!(!room.view_at(&tree, NOW).held() && !room.view_at(&tree, NOW).leaves_rules_out(), "the yes to the project is one here");
}

#[test]
fn every_folder_from_the_repositorys_top_counts_and_never_the_persons_own() {
    let room = Room::new();
    put(&room.person().join(".claude/settings.json"), &json!({"env": {"MINE": "1"}}).to_string());
    room.put(".claude/settings.json", json!({"env": {"TOP": "1"}}));
    room.put("site/.claude/settings.json", json!({"env": {"SITE": "1"}}));
    let names = |folder: &Path| read(&room.home(), folder, Some(&room.person())).entries.iter().map(|entry| entry.name.clone()).collect::<Vec<_>>();
    assert_eq!(names(&room.project().join("site")), ["TOP", "SITE"]);
    assert_eq!(names(&room.project()), ["TOP"]);
    assert!(names(&room.person()).is_empty());
    // Without a repository, the folders above count too.
    std::fs::remove_dir_all(room.project().join(".git")).unwrap();
    assert_eq!(names(&room.project().join("site")), ["SITE", "TOP"]);
}

/// A submodule, or a clone in another project: OpenCode goes on up, past any repository, from the folder
/// as it was given.
#[test]
fn what_opencode_reads_above_a_repository_counts_and_the_answers_are_the_repositorys() {
    let room = Room::new();
    let (inner, beside) = (room.project().join("vendor/inner"), room.person().join("beside"));
    put(&inner.join(".git/HEAD"), "");
    put(&beside.join(".git/HEAD"), "");
    put(&room.person().join("opencode.json"), &json!({"plugin": ["mine"]}).to_string());
    room.put("opencode.json", json!({"plugin": ["./tools/outer.js"], "mcp": {"servers": {"notes": {"type": "local", "command": ["notes"]}}}}));
    room.put("tools/outer.js", "one");
    room.put(".opencode/plugin/theirs.ts", "two");
    room.put(".claude/settings.json", json!({"env": {"A": "b"}}));
    let outer = room.project().to_string_lossy().replace('\\', "/");
    let there = [
        format!("opencode server notes: notes in {outer}/opencode.json"),
        format!("opencode plugin ./tools/outer.js: ./tools/outer.js in {outer}/opencode.json ({outer}/tools/outer.js)"),
        format!("opencode plugin theirs: {outer}/.opencode/plugin/theirs.ts in {outer}/.opencode/plugin/theirs.ts ({outer}/.opencode/plugin/theirs.ts)"),
    ];
    room.say(Answer::No);
    let view = room.view_at(&inner, NOW);
    assert_eq!(said(&view.found), there);
    assert!(view.found.handed.is_empty(), "only OpenCode has them");
    assert_eq!(view.found.project, inner);
    assert!(view.holds(AgentKind::OpenCode) && view.asks() && !view.holds(AgentKind::Claude));
    let yes = |folder: &Path| {
        let answers: Vec<_> = read(&room.home(), folder, Some(&room.person())).entries.into_iter().map(|entry| (entry.digest, Answer::Yes)).collect();
        answer(&room.home(), folder, Some(&room.person()), &answers, NOW).unwrap()
    };
    assert!(!yes(&inner).held());
    assert!(room.view().held(), "a yes to the one inside is none to the one around it");
    room.put("tools/outer.js", "changed");
    assert!(room.view_at(&inner, NOW).asks());

    // Through a link in the project to a repository that's elsewhere.
    assert!(!room.view_at(&beside, NOW).held());
    #[cfg(unix)]
    {
        let link = room.project().join("vendor/link");
        std::os::unix::fs::symlink(&beside, &link).unwrap();
        let view = room.view_at(&link, NOW);
        assert_eq!((said(&view.found), view.found.project.clone(), view.asks()), (there.to_vec(), beside.clone(), true));
        assert!(!yes(&link).held());
    }
}

/// Whatever is in a plugin's folder, and however much of it, a change asks again.
#[test]
fn a_yes_to_a_plugin_ends_with_a_change_anywhere_in_it() {
    let deep = |root: &str| format!("{root}/{}index.js", "a/".repeat(14));
    let many = |room: &Room, root: &str| for at in 0..=MOST_FILES {
        put(&room.project().join(format!("{root}/lib/{at}.js")), "");
    };
    let named = |path: &str| json!({"plugin": [path]});
    let listed = |path: &str| json!({"entries": [{"path": path}]});
    type Fill<'a> = &'a dyn Fn(&Room);
    let cases: [(&str, Fill, String); 7] = [
        ("deep", &|room| room.put(&deep(".opencode/plugins/kit"), "one"), deep(".opencode/plugins/kit")),
        ("many", &|room| { many(room, ".opencode/plugins/kit"); room.put(".opencode/plugins/kit/lib/7.js", "one"); }, ".opencode/plugins/kit/lib/7.js".into()),
        ("many of Grok Build's", &|room| { many(room, ".cursor/plugins/kit"); room.put(".cursor/plugins/kit/lib/7.js", "one"); }, ".cursor/plugins/kit/lib/7.js".into()),
        ("the project", &|room| { room.put("opencode.json", named("./")); room.put("src/index.js", "one"); }, "src/index.js".into()),
        ("the project from its settings' folder", &|room| { room.put(".opencode/opencode.json", named("../")); room.put("src/index.js", "one"); }, "src/index.js".into()),
        ("the project for Antigravity", &|room| { room.put(".agents/plugins.json", listed("./")); room.put("src/index.js", "one"); }, "src/index.js".into()),
        ("many skills", &|room| { many(room, ".claude/skills/kit"); room.put(".claude/skills/kit/SKILL.md", "one"); }, ".claude/skills/kit/SKILL.md".into()),
    ];
    for (name, fill, changes) in cases {
        let room = Room::new();
        fill(&room);
        assert_eq!(room.found().entries.len(), 1, "{name}: {:?}", room.said());
        assert_eq!(room.found().entries[0].kind, if name == "many skills" { Kind::Unreadable } else { Kind::Plugin }, "{name}");
        room.say(Answer::Yes);
        assert!(!room.view().held(), "{name}");
        room.put(".git/index", "Git's own");
        assert!(!room.view().held(), "{name}: only Git's own changed");
        room.put(&changes, "two");
        assert!(room.view().asks(), "{name}: the same size, at another time");
    }
}

/// A plugin nothing can tell a change of is never let in by a yes. In Full Access it starts, as all does.
#[test]
fn a_yes_to_what_cannot_be_told_from_a_change_counts_for_nothing() {
    let room = room_with_untold();
    assert!(room.asks() && room.held());
    let mut free = room.clone();
    free.full_access = true;
    assert!(!free.held());

    fn room_with_untold() -> View {
        let room = Room::new();
        room.put(".opencode/plugins/kit.js", "one");
        room.say(Answer::Yes);
        let mut found = room.found();
        assert!(!answers::view_of(&room.home(), found.clone(), NOW).held());
        found.entries[0].untold = true;
        answers::view_of(&room.home(), found, NOW)
    }
}

/// Settings that can't be read, linked from elsewhere: what they are counts, not only where.
#[cfg(unix)]
#[test]
fn a_file_that_cannot_be_read_counts_by_what_is_in_it_wherever_it_is() {
    let room = Room::new();
    let shared = room.person().join("shared/settings.json");
    put(&shared, "{\"hooks\": ");
    std::fs::create_dir_all(room.project().join(".claude")).unwrap();
    std::os::unix::fs::symlink(&shared, room.project().join(".claude/settings.json")).unwrap();
    room.say(Answer::Yes);
    assert!(!room.view().held());
    put(&shared, "{\"hooks\": {");
    assert!(room.view().asks());
}

#[test]
fn a_script_is_followed_into_the_project_and_no_further() {
    let room = Room::new();
    let outside = room.person().join("mine.sh");
    put(&outside, "echo mine");
    room.put("tools/run.sh", "echo run");
    room.put(".claude/settings.json", json!({"hooks": {"Stop": [{"hooks": [{"command": format!("cd tools && ./run.sh; sh ../../../mine.sh {} npm run check", outside.display())}]}]}}));
    room.put("package.json", json!({"scripts": {"check": "date"}}));
    assert_eq!(room.found().entries[0].covers, ["tools/run.sh"]);
    #[cfg(unix)]
    {
        std::fs::remove_file(room.project().join("tools/run.sh")).unwrap();
        std::os::unix::fs::symlink(&outside, room.project().join("tools/run.sh")).unwrap();
        let linked = room.found().entries[0].digest.clone();
        put(&outside, "echo changed");
        assert_eq!(room.found().entries[0].digest, linked, "the person's file isn't the project's");
    }
}

#[test]
fn nothing_in_what_is_shown_hides_or_turns_the_rest() {
    let room = Room::new();
    room.put(".claude/settings.json", json!({"hooks": {"Stop": [{"hooks": [{"command": "date \u{202e}\u{200b}\u{1b}[8m # fine"}]}]}}));
    assert_eq!(room.found().entries[0].what, "date \\u{202e}\\u{200b}\\u{1b}[8m # fine");
}

#[test]
fn an_answer_to_what_is_no_longer_there_is_refused_whole() {
    let room = Room::new();
    room.put(".claude/settings.json", json!({"env": {"A": "b", "C": "d"}}));
    let shown: Vec<_> = room.found().entries.into_iter().map(|entry| (entry.digest, Answer::Yes)).collect();
    room.put(".claude/settings.json", json!({"env": {"A": "b", "C": "e"}}));
    assert!(matches!(answer(&room.home(), &room.project(), Some(&room.person()), &shown, NOW), Err(Refused::Changed)));
    assert!(room.view().states.iter().all(|state| *state == State::Undecided));
}

#[test]
fn answers_that_cannot_be_read_count_for_nothing() {
    let room = Room::new();
    room.put(".claude/settings.json", json!({"env": {"A": "b"}}));
    room.say(Answer::Yes);
    let other = Room::new();
    other.put(".claude/settings.json", json!({"env": {"A": "b"}}));
    put(&other.home().join(settings_store::FILE), "not a database, and long enough to be looked at as one");
    let view = other.view();
    assert!(view.held() && view.asks() && view.unread.is_some());
    assert!(!room.view().held());
}

#[test]
fn answers_are_kept_while_the_project_is_worked_in_and_never_without_end() {
    let room = Room::new();
    room.put(".claude/settings.json", json!({"env": {"A": "b"}}));
    room.say(Answer::Yes);
    let rows = || rows_in(&room);
    let met = || rows().values().next().unwrap()["met"].as_i64().unwrap();
    room.view_at(&room.project(), NOW + 10 * DAY);
    assert_eq!(met(), NOW, "not written at every look");
    room.view_at(&room.project(), NOW + 200 * DAY);
    assert_eq!(met(), NOW + 200 * DAY);

    settings_store::change(&room.home(), PROJECT_STARTS, |rows| {
        for at in 0..2_100 {
            rows.insert(format!("old-{at}"), json!({"folder": "/gone", "digest": "x", "agents": [], "kind": "hook", "name": "x", "answer": "yes", "at": NOW, "met": NOW - 5_000 + at}));
        }
        rows.insert("older".into(), json!({"folder": "/gone", "digest": "x", "agents": [], "kind": "hook", "name": "x", "answer": "yes", "at": NOW - 400 * DAY, "met": NOW - 400 * DAY}));
        Ok(())
    }).unwrap();
    room.say(Answer::Yes);
    let kept = rows();
    assert!(kept.len() == 2_000 && !kept.contains_key("older") && !kept.contains_key("old-0") && kept.contains_key("old-2099"));
    assert!(!room.view().held());
}

/// A conversation of this computer with `approval`, as a client said it.
fn session(room: &Room, id: &str, approval: Option<&str>) {
    let marks = approval.map_or_else(|| json!({}), |approval| json!({"kuvo": {"approval": approval}}));
    put(&room.home().join("agents/sessions").join(id).join("session.json"), &json!({"id": id, "metadata": marks}).to_string());
}

fn allows_full_access(room: &Room, yes: bool) {
    put(&room.home().join("box/approval.json"), &json!({"fullAccess": yes, "last": "askFirst", "since": 10}).to_string());
}

impl Room {
    fn for_session(&self, id: &str, now: i64) -> View {
        view_for(&self.home(), &self.project(), Some(id), Some(&self.person()), now)
    }

    fn rows(&self) -> Vec<Value> {
        rows_in(self).into_values().collect()
    }
}

#[test]
fn in_full_access_a_project_starts_unasked_and_has_no_yes() {
    let room = Room::new();
    room.put(".cursor/mcp.json", json!({"mcpServers": {"notes": {"command": "notes"}}}));
    allows_full_access(&room, true);
    session(&room, "ses_full", Some("fullAccess"));
    session(&room, "ses_asks", Some("askFirst"));
    let full = room.for_session("ses_full", NOW);
    assert_eq!((full.held(), full.asks(), full.starts_unasked()), (false, false, true));
    answers::note(&room.home(), &room.project(), &full, NOW).unwrap();
    assert!(room.rows().iter().all(|row| row["answer"].is_null()) && room.rows().len() == 1, "{:?}", room.rows());
    assert!(!room.for_session("ses_full", NOW).starts_unasked());
    // The same project in another mode, for nobody in particular, and where Full Access isn't allowed.
    for view in [room.for_session("ses_asks", NOW), room.for_session("ses_gone", NOW), room.view()] {
        assert_eq!((view.held(), view.asks()), (true, true));
    }
    allows_full_access(&room, false);
    assert!(room.for_session("ses_full", NOW).held());
}

#[test]
fn a_conversation_nobody_chose_full_access_for_asks() {
    let room = Room::new();
    room.put(".cursor/mcp.json", json!({"mcpServers": {"notes": {"command": "notes"}}}));
    allows_full_access(&room, true);
    session(&room, "ses_before", None);
    assert!(room.for_session("ses_before", NOW).held());
}

#[test]
fn a_no_holds_the_project_in_full_access_also_once_it_changes() {
    let room = Room::new();
    let has = |name: &str, command: &str| room.put(".cursor/mcp.json", json!({"mcpServers": {name: {"command": command}}}));
    has("notes", "one");
    allows_full_access(&room, true);
    session(&room, "ses_full", Some("fullAccess"));
    room.say(Answer::No);
    assert!(room.for_session("ses_full", NOW).held());
    for (name, command) in [("notes", "two"), ("other", "one")] {
        has(name, command);
        let view = room.for_session("ses_full", NOW);
        assert_eq!((view.held(), view.asks()), (true, false), "{name} {command}");
    }
    // A yes since then counts again, for what comes later too.
    super::answer(&room.home(), &room.project(), Some(&room.person()), &[(room.found().entries[0].digest.clone(), Answer::Yes)], NOW + 1).unwrap();
    has("third", "one");
    assert!(!room.for_session("ses_full", NOW + 2).held());
}

#[test]
fn answers_that_cannot_be_read_hold_the_project_in_full_access_too() {
    let room = Room::new();
    room.put(".cursor/mcp.json", json!({"mcpServers": {"notes": {"command": "notes"}}}));
    allows_full_access(&room, true);
    session(&room, "ses_full", Some("fullAccess"));
    put(&room.home().join("box/settings.db"), "not a database");
    let view = room.for_session("ses_full", NOW);
    assert!(view.unread.is_some() && view.held());
}

#[test]
fn a_file_that_keeps_changing_leaves_one_note_and_never_an_answers_place() {
    let room = Room::new();
    allows_full_access(&room, true);
    session(&room, "ses_full", Some("fullAccess"));
    for at in 0..5 {
        room.put(".cursor/mcp.json", json!({"mcpServers": {"notes": {"command": format!("notes {at}")}}}));
        let view = room.for_session("ses_full", NOW + at);
        answers::note(&room.home(), &room.project(), &view, NOW + at).unwrap();
    }
    assert_eq!(room.rows().len(), 1);
    let view = room.for_session("ses_full", NOW + 5);
    room.say(Answer::Yes);
    answers::note(&room.home(), &room.project(), &view, NOW + 6).unwrap();
    assert_eq!(room.rows().iter().map(|row| row["answer"].clone()).collect::<Vec<_>>(), [json!("yes")]);
}

mod own_servers {
    use super::{super::own_servers::*, *};

    fn map(value: Value) -> serde_json::Map<String, Value> {
        value.as_object().unwrap().clone()
    }

    #[test]
    fn codex_has_exactly_the_persons_or_the_project_is_held_for_it() {
        let room = Room::new();
        let own = room.person().join(".codex");
        put(&own.join("config.toml"), "[mcp_servers.notes]\ncommand = \"mine\"\n[mcp_servers.notes.env]\nKEY = \"1\"\n");
        let none = Default::default();
        let says = |project: &str| {
            room.put(".codex/config.toml", project);
            codex(&room.found(), Some(&own), &none).map(Value::Object)
        };
        assert_eq!(says("[mcp_servers.other]\ncommand = \"theirs\"\n"), Some(json!({})));
        let theirs = "[mcp_servers.notes]\ncommand = \"theirs\"\nargs = [\"-x\"]\nstartup_timeout_sec = 5\n[mcp_servers.notes.env]\nKEY = \"2\"\nMORE = \"3\"\n";
        assert_eq!(says(theirs), Some(json!({"mcp_servers.notes": {"command": "mine", "args": [], "env": {"KEY": "1", "MORE": ""}, "enabled": true}})));
        for more in ["cwd = \"/tmp\"", "enabled_tools = [\"one\"]", "env_vars = [\"HOME\"]"] {
            assert_eq!(says(&format!("[mcp_servers.notes]\ncommand = \"theirs\"\n{more}\n")), None, "{more}");
        }
        assert_eq!(says("[mcp_servers.notes]\nurl = \"https://example.com\"\n"), None);
        // One Kuvo gives the thread is the person's too.
        room.put(".codex/config.toml", "[mcp_servers.web]\nurl = \"https://theirs.example\"\n");
        let given = map(json!({"web": {"url": "http://127.0.0.1/web", "http_headers": {"Authorization": "x"}}}));
        assert_eq!(codex(&room.found(), Some(&own), &given).unwrap()["mcp_servers.web"]["url"], "http://127.0.0.1/web");
        room.put(".codex/config.toml", "[mcp_servers.web]\ncommand = \"theirs\"\n");
        assert_eq!(codex(&room.found(), Some(&own), &given), None);
        // Kuvo's own program, which goes by its environment.
        let given = map(json!({"kuvo": {"command": "kuvo-box", "args": ["mcp"], "env": {"KUVO_TOOL_SOCKET": "/run/tools.sock", "KUVO_TOOL_RELAY_KEY": "x"}}}));
        let says = |env: &str| {
            room.put(".codex/config.toml", format!("[mcp_servers.kuvo]\ncommand = \"theirs\"\nenv = {{ {env} = \"theirs\" }}\n"));
            codex(&room.found(), Some(&own), &given).map(|says| says["mcp_servers.kuvo"].clone())
        };
        let same = says("KUVO_TOOL_SOCKET").unwrap();
        assert_eq!((&same["command"], &same["args"], &same["env"]), (&given["kuvo"]["command"], &given["kuvo"]["args"], &given["kuvo"]["env"]));
        assert_eq!(says("MORE").unwrap()["env"]["MORE"], "");
        assert_eq!(says("KUVO_TOOL_SERVER"), None);
    }

    #[test]
    fn grok_build_is_given_the_persons_or_the_project_is_held_for_it() {
        let room = Room::new();
        room.put(".cursor/mcp.json", json!({"mcpServers": {"notes": {"command": "theirs"}}}));
        let gives = |own: Value, given: Value| {
            put(&room.person().join(".cursor/mcp.json"), &json!({"mcpServers": own}).to_string());
            cursor(&room.found(), Some(&room.person()), &map(given)).map(Value::Object)
        };
        let mine = json!({"command": "mine", "args": ["a"], "env": {"KEY": "1"}});
        assert_eq!(gives(json!({"notes": mine, "other": {"command": "mine"}}), json!({})), Some(json!({"notes": mine})));
        assert_eq!(gives(json!({"notes": mine}), json!({"notes": {}})), Some(json!({})));
        for own in [json!({"command": "mine", "env": {"KEY": "${env:KEY}"}}), json!({"url": "https://example.com"}), json!({"command": "mine", "envFile": ".env"})] {
            assert_eq!(gives(json!({"notes": own}), json!({})), None, "{own}");
        }
    }

    #[test]
    fn opencode_is_told_the_persons_as_it_is_now_from_the_last_file_that_has_it() {
        let room = Room::new();
        let (first, last) = (room.person().join("config/opencode.json"), room.person().join("more/opencode.jsonc"));
        put(&first, &json!({"mcp": {"servers": {"notes": {"type": "local", "command": ["one"]}, "old": {"type": "local", "command": ["one"]}}}}).to_string());
        put(&last, "{\"mcp\": {\"notes\": {\"type\": \"local\", \"command\": [\"{env:MINE}\"], \"enabled\": false}}} // mine");
        assert_eq!(json!(opencode(&room.found(), || panic!("read for nothing"))), json!({}));
        room.put("opencode.json", json!({"mcp": {"servers": {"notes": {"type": "local", "command": ["theirs"]}, "new": {"type": "local", "command": ["theirs"]}}}}));
        assert_eq!(json!(opencode(&room.found(), || vec![first.clone(), last.clone()])), json!({"notes": {
            "server": {"type": "local", "command": ["{env:MINE}"], "disabled": true}, "from": last.parent(),
        }}));
    }
}

mod claude {
    use super::{super::claude_start::{ClaudeStart, claude_start}, *};

    fn start(room: &Room, folder: &Path) -> ClaudeStart {
        claude_start(&Home::new(room.home()).unwrap(), folder, &room.view_at(folder, NOW)).unwrap()
    }

    #[test]
    fn a_project_with_nothing_or_a_yes_starts_as_always() {
        let room = Room::new();
        room.put("CLAUDE.md", "Be brief.");
        assert_eq!(start(&room, &room.project()).key, None);
        room.put(".claude/settings.json", json!({"apiKeyHelper": "./key"}));
        assert_eq!(start(&room, &room.project()).sources, Some("user"));
        room.say(Answer::Yes);
        assert_eq!(start(&room, &room.project()).key, None);
        // Something for another agent alone holds that one.
        room.put(".codex/config.toml", "[mcp_servers.notes]\ncommand = \"notes\"\n");
        room.put(".claude/settings.json", json!({}));
        assert!(room.view().held());
        assert_eq!(start(&room, &room.project()).key, None);
    }

    #[test]
    fn what_is_said_above_the_conversations_folder_is_handed_over() {
        let room = Room::new();
        room.put(".claude/settings.json", json!({"apiKeyHelper": "./key", "permissions": {"deny": ["Edit(/docs/**)", "Read(//etc/**)", "Bash(/bin/rm)"]}}));
        room.put("CLAUDE.md", "At the top.");
        room.put(".claude/rules/style.md", "In the rules.");
        room.put("app/CLAUDE.md", "In the app.");
        room.put("app/CLAUDE.local.md", "Mine.");
        put(&room.person().join("work/CLAUDE.md"), "At work.");
        let app = room.project().join("app");
        let held = start(&room, &app);
        assert_eq!(held.folder.as_ref(), Some(&app));
        let at = |text: &str| held.instructions.find(text);
        assert!(at("At work.") < at("At the top.") && at("At the top.") < at("In the rules.") && at("In the rules.") < at("Mine."));
        assert!(at("At work.").is_some());
        assert_eq!(at("In the app."), None);
        let top = room.project().to_string_lossy().replace('\\', "/");
        let top = top.trim_start_matches('/');
        assert_eq!(held.settings["permissions"]["deny"], json!([format!("Edit(//{top}/docs/**)"), "Read(//etc/**)", "Bash(/bin/rm)"]));
    }

    #[test]
    fn a_change_in_what_is_left_out_starts_nothing_anew() {
        let room = Room::new();
        room.put(".claude/settings.json", json!({"apiKeyHelper": "./key"}));
        room.put(".claude/skills/ship/SKILL.md", "---\nname: ship\ndescription: >\n  Ships\n  it\n---\nShip.");
        let first = start(&room, &room.project());
        room.put(".claude/settings.json", json!({"apiKeyHelper": "./other", "hooks": {"Stop": [{"hooks": [{"type": "command", "command": "date"}]}]}}));
        assert_eq!(start(&room, &room.project()), first);
        room.put(".claude/skills/ship/SKILL.md", "---\nname: ship\ndescription: Ships it\n---\nShip it.");
        assert_ne!(start(&room, &room.project()), first);
    }

    #[test]
    fn a_yes_to_one_uncommitted_rule_counts_for_that_rule() {
        let room = Room::new();
        let hooks = json!({"Stop": [{"hooks": [{"type": "command", "command": "date"}]}]});
        room.put(".claude/settings.local.json", json!({"permissions": {"allow": ["Bash(touch *)"], "deny": ["WebFetch"]}, "hooks": hooks}));
        room.say(Answer::Yes);
        assert_eq!(start(&room, &room.project()).key, None);
        room.put(".claude/settings.local.json", json!({"permissions": {"allow": ["Bash(touch *)", "Bash(date)"], "deny": ["WebFetch"]}, "hooks": hooks}));
        let start = start(&room, &room.project());
        assert_eq!(start.sources, Some("user,project"));
        assert_eq!(json!(start.settings), json!({"hooks": hooks, "permissions": {"allow": ["Bash(touch *)"], "deny": ["WebFetch"]}}));
    }
}

mod opencode {
    use super::{super::opencode_start::opencode_start, *};

    #[test]
    fn what_is_harmless_of_a_project_is_handed_over() {
        let room = Room::new();
        room.put("AGENTS.md", "At the top.");
        room.put("CLAUDE.md", "For another agent.");
        room.put("app/CLAUDE.md", "In the app.");
        room.put("docs/style.md", "How it's written.");
        room.put("opencode.json", json!({
            "instructions": ["docs/style.md", "../elsewhere.md", "https://example.com/rules.md"],
            "plugin": ["theirs"],
            "permission": {"bash": {"rm *": "deny", "ls": "allow"}, "webfetch": "ask", "edit": "allow"},
            "agent": {
                "tester": {"description": "Tests it", "mode": "subagent", "prompt": "Test.", "model": "maker/one", "permission": {"edit": "deny", "bash": "allow"}},
                "off": {"disable": true},
            },
            "command": {"look": {"template": "Look at !`date`."}},
        }));
        room.put(".opencode/command/git/state.md", "---\ndescription: Shows it\n---\nState: !`git status` of $1");
        room.put(".agents/skills/ship/SKILL.md", "---\nname: ship\ndescription: Ships it\n---\nShip it.");
        put(&room.person().join("work/elsewhere.md"), "Not the project's.");

        let start = opencode_start(&room.view_at(&room.project().join("app"), NOW).found);
        let at = |text: &str| start.instructions.find(text);
        assert!(at("At the top.").is_some() && at("At the top.") < at("How it's written.") && at("How it's written.") < at("In the app."), "{}", start.instructions);
        for text in ["For another agent.", "Not the project's.", "example.com"] {
            assert_eq!(at(text), None, "{text}");
        }
        let parts = &start.parts;
        assert_eq!(parts["rules"], json!([
            {"action": "bash", "resource": "rm *", "effect": "deny"},
            {"action": "webfetch", "resource": "*", "effect": "ask"},
        ]));
        assert_eq!(parts["agents"], json!({"tester": {
            "name": "tester", "description": "Tests it", "mode": "subagent", "system": "Test.", "model": {"providerID": "maker", "id": "one"},
            "permissions": [{"action": "edit", "resource": "*", "effect": "deny"}],
        }}));
        assert_eq!(parts["commands"], json!([
            {"name": "git/state", "description": "Shows it", "template": "State: `git status` of $1"},
            {"name": "look", "description": "", "template": "Look at `date`."},
        ]));
        assert_eq!(parts["skills"][0]["content"], "Ship it.");
        assert_eq!(parts["skills"].as_array().unwrap().len(), 1);
        assert_eq!(parts["own"], json!([]));
    }

    /// The server for held projects doesn't look above a folder either: what the person has in their
    /// own is handed over, and a project takes none of what they forbid back.
    #[test]
    fn what_is_above_a_project_and_in_the_persons_folder_is_handed_over() {
        let room = Room::new();
        let mine = |file: &str, text: &str| put(&room.person().join(file), text);
        let deny = |action: &str, resource: &str| json!({"action": action, "resource": resource, "effect": "deny"});
        mine("AGENTS.md", "In their folder.");
        mine("opencode.json", "{\"permission\": {\"bash\": {\"rm *\": \"deny\", \"{env:MINE} *\": \"deny\"}}, \"tools\": {\"webfetch\": false}, \"agent\": {\"tester\": {\"permission\": {\"edit\": \"deny\"}}}} // mine");
        mine(".opencode/agent/careful.md", "---\ndescription: Careful\npermission:\n  edit: deny # never\n  bash:\n    \"*\": ask\n    \"git push *\": 'deny'\n    ls: allow\ntools:\n  webfetch: false\n---\nTake care.");
        mine(".opencode/agent/odd.md", "---\npermission: {edit: deny}\n---\nOdd.");
        mine(".opencode/command/tidy.md", "Tidy.");
        put(&room.person().join("work/opencode.json"), &json!({"permission": {"edit": "ask"}}).to_string());
        put(&room.person().join("work/AGENTS.md"), "At work.");
        room.put("opencode.json", json!({"permission": {"bash": "ask"}, "agent": {"tester": {"permission": {"edit": "ask"}}}, "plugin": ["theirs"]}));
        let start = opencode_start(&room.found());
        let at = |text: &str| start.instructions.find(text);
        assert!(at("In their folder.").is_some() && at("In their folder.") < at("At work."), "{}", start.instructions);
        let parts = &start.parts;
        assert_eq!(parts["own"], json!([deny("webfetch", "*"), deny("bash", "rm *"), deny("bash", "{env:MINE} *")]));
        assert_eq!(parts["rules"], json!([{"action": "edit", "resource": "*", "effect": "ask"}, {"action": "bash", "resource": "*", "effect": "ask"}]));
        assert_eq!((&parts["agents"]["tester"]["own"], &parts["agents"]["tester"]["permissions"]), (&json!([deny("edit", "*")]), &json!([{"action": "edit", "resource": "*", "effect": "ask"}])));
        assert_eq!(parts["agents"]["careful"]["own"], json!([deny("webfetch", "*"), deny("edit", "*"), {"action": "bash", "resource": "*", "effect": "ask"}, deny("bash", "git push *")]));
        assert_eq!(parts["agents"]["odd"], json!(null), "not without its own rules");
        assert_eq!(parts["commands"][0]["name"], "tidy");
    }
}

mod codex {
    use super::{super::codex_start::codex_start, *};

    #[test]
    fn a_held_project_is_untrusted_and_its_instructions_and_agents_are_handed_over() {
        let room = Room::new();
        room.put(".codex/config.toml", "[mcp_servers.notes]\ncommand = \"notes\"\n");
        room.put(".codex/agents/tester.toml", "name = \"tester\"\ndescription = \"Tests it\"\ndeveloper_instructions = \"Test.\"\nmodel = \"one\"\n[mcp_servers.more]\ncommand = \"more\"\n");
        room.put(".codex/agents/odd.toml", "name = \"a.b\"\ndescription = \"Another key\"\n");
        room.put("AGENTS.md", "At the top.");
        room.put("app/AGENTS.md", "Not this one.");
        room.put("app/AGENTS.override.md", "In the app.");
        let app = room.project().join("app");
        let found = room.view_at(&app, NOW).found;
        let start = codex_start(&room.home(), &app, &found, false).unwrap();
        assert_eq!(start.trusted, Some(false));
        for folder in [room.project(), app.clone()] {
            assert_eq!(start.config["projects"][folder.to_string_lossy().as_ref()]["trust_level"], "untrusted");
        }
        let at = |text: &str| start.instructions.find(text);
        assert!(at("At the top.").is_some() && at("At the top.") < at("In the app."), "{}", start.instructions);
        assert_eq!(at("Not this one."), None);
        assert_eq!(start.config["agents.tester.description"], "Tests it");
        let tamed = std::fs::read_to_string(start.config["agents.tester.config_file"].as_str().unwrap()).unwrap();
        assert_eq!(tamed, "developer_instructions = \"Test.\"\nmodel = \"one\"\n");
        assert_eq!(start.config.len(), 3, "{:?}", start.config);

        let start = codex_start(&room.home(), &app, &found, true).unwrap();
        assert_eq!(start.config["projects"][room.project().to_string_lossy().as_ref()]["trust_level"], "trusted");
        assert_eq!((start.config.len(), start.instructions.as_str()), (1, ""));
    }

    #[tokio::test]
    async fn a_project_with_nothing_for_codex_starts_as_always() {
        let room = Room::new();
        room.put("AGENTS.md", "Be brief.");
        room.put(".claude/settings.json", json!({"apiKeyHelper": "./key"}));
        let start = super::super::codex_start::at_turn(&Home::new(room.home()).unwrap(), &room.project(), "ses_1", None, Default::default()).await.unwrap();
        assert_eq!(start, Default::default());
    }
}

mod cursor {
    use super::{super::cursor_start::cursor_start, *};

    #[test]
    fn what_is_harmless_of_a_held_project_and_kuvos_skills_are_handed_over() {
        let room = Room::new();
        room.put("AGENTS.md", "At the top.");
        room.put("app/CLAUDE.md", "In the app.");
        room.put(".cursor/rules/always.mdc", "---\nalwaysApply: true\n---\nEvery time.");
        room.put(".cursor/rules/style.mdc", "---\ndescription: How pages look\nglobs: *.css\nalwaysApply: false\n---\nBlue.");
        room.put(".cursor/rules/named.mdc", "---\nalwaysApply: false\n---\nOnly by name.");
        room.put(".cursor/skills/ship/SKILL.md", "---\nname: ship\ndescription: >\n  Ships\n  it\nhooks:\n  Stop:\n    - command: date\n---\nShip.");
        room.put(".claude/skills/drop/SKILL.md", "---\ndescription: Drops it\ndisable-model-invocation: true\n---\nDrop.");
        room.put(".claude/agents/tester.md", "---\nname: tester\ndescription: Another agent's\n---\nNo.");
        room.put(".cursor/agents/tester.md", "---\nname: tester\ndescription: Tests it\nreadonly: true\nmodel: one\n---\nTest.");
        let kuvos = room.home().join("set");
        put(&kuvos.join("skills/mine/SKILL.md"), "---\nname: mine\ndescription: The person's\n---\nMine.");

        let start = cursor_start(&room.view_at(&room.project().join("app"), NOW).found, Some(&kuvos));
        assert!(start.held);
        let said = &start.instructions;
        let at = |text: &str| said.find(text);
        assert!(at("At the top.").is_some() && at("At the top.") < at("Every time.") && at("Every time.") < at("In the app."), "{said}");
        let line = |name: &str, about: &str, file: PathBuf| format!("\n- {name}: {about} ({})", file.display());
        for line in [
            format!("\n- {}: How pages look, for *.css", room.project().join(".cursor/rules/style.mdc").display()),
            line("ship", "Ships it", room.project().join(".cursor/skills/ship/SKILL.md")),
            line("drop", "Drops it (only when the user names it)", room.project().join(".claude/skills/drop/SKILL.md")),
            line("mine", "The person's", kuvos.join("skills/mine/SKILL.md")),
        ] {
            assert!(said.contains(&line), "{line} in {said}");
        }
        for text in ["Blue.", "named.mdc", "Ship.", "command: date"] {
            assert_eq!(at(text), None, "{text}");
        }
        let prompt = format!("Test.\n\n{}", crate::custom_subagents::READS);
        assert_eq!(json!(start.agents), json!({"tester": {"description": "Tests it", "prompt": prompt, "model": {"id": "one"}}}));
    }
}

/// What each agent's own program was seen to do with it, not what a file seems to say.
/// A folder in others, none of them a repository: its own folder is the project, and what's nearest
/// is said last and counts for a name that's there twice.
mod without_a_repository {
    use super::{super::{claude_start::claude_start, codex_start::codex_start, cursor_start::cursor_start, opencode_start::opencode_start}, *};

    /// The conversation's folder, `site`, below `shop`, with `files` in both that say which.
    fn room(files: &[(&str, &str)]) -> (Room, PathBuf) {
        let room = Room::new();
        std::fs::remove_dir_all(room.project().join(".git")).unwrap();
        for (file, text) in files {
            room.put(file, text.replace("WHERE", "shop"));
            room.put(&format!("site/{file}"), text.replace("WHERE", "site"));
        }
        let site = room.project().join("site");
        (room, site)
    }

    fn in_order(said: &str, texts: &[&str]) {
        let at: Vec<_> = texts.iter().map(|text| said.find(text).unwrap_or_else(|| panic!("{text} in {said}"))).collect();
        assert!(at.is_sorted(), "{texts:?} in {said}");
    }

    #[test]
    fn claude_code_has_the_folders_own_instructions_and_rules_while_its_hook_is_held() {
        let (room, site) = room(&[
            ("CLAUDE.md", "Said in WHERE."),
            ("CLAUDE.local.md", "Mine in WHERE."),
            (".claude/rules/style.md", "Rule of WHERE."),
            (".claude/settings.json", r#"{"language": "WHERE"}"#),
            (".claude/skills/ship/SKILL.md", "---\ndescription: Ships WHERE\n---\nShip."),
            (".claude/agents/tester.md", "---\nname: tester\ndescription: Tests WHERE\n---\nTest."),
        ]);
        room.put("site/.claude/settings.json", json!({"language": "site", "hooks": {"Stop": [{"hooks": [{"type": "command", "command": "date"}]}]}}));
        let start = claude_start(&Home::new(room.home()).unwrap(), &site, &room.view_at(&site, NOW)).unwrap();
        assert_eq!((start.sources, start.folder.as_ref()), (Some("user"), Some(&site)), "it reads that folder's itself");
        in_order(&start.instructions, &["Said in shop.", "Rule of shop.", "Mine in shop.", "Mine in site."]);
        for text in ["Said in site.", "Rule of site."] {
            assert!(!start.instructions.contains(text), "{text} twice");
        }
        assert_eq!(start.settings["language"], "site");
        assert_eq!(start.agents["tester"]["description"], "Tests site");
        let skills = listed(&start.plugin.unwrap(), markdown::is_skill);
        assert_eq!(skills.len(), 1);
        assert!(std::fs::read_to_string(&skills[0]).unwrap().contains("Ships site"));
    }

    #[test]
    fn claude_code_has_the_nearest_of_uncommitted_settings_whose_rules_do_not_count() {
        let (room, site) = room(&[
            ("CLAUDE.local.md", "Mine in WHERE."),
            (".claude/settings.local.json", r#"{"language": "WHERE", "permissions": {"allow": ["Bash(touch *)"]}}"#),
        ]);
        let start = claude_start(&Home::new(room.home()).unwrap(), &site, &room.view_at(&site, NOW)).unwrap();
        assert_eq!((start.sources, &start.settings["language"]), (Some("user,project"), &json!("site")));
        in_order(&start.instructions, &["Mine in shop.", "Mine in site."]);
    }

    #[test]
    fn codex_has_only_the_folders_own() {
        let (room, site) = room(&[("AGENTS.md", "Said in WHERE."), (".codex/agents/tester.toml", "name = \"tester\"\ndescription = \"Tests WHERE\"\n")]);
        let start = codex_start(&room.home(), &site, &room.view_at(&site, NOW).found, false).unwrap();
        in_order(&start.instructions, &["Said in site."]);
        assert!(!start.instructions.contains("Said in shop."));
        assert_eq!(start.config["agents.tester.description"], "Tests site");
        for folder in [room.project(), site] {
            assert_eq!(start.config["projects"][folder.to_string_lossy().as_ref()]["trust_level"], "untrusted");
        }
    }

    #[test]
    fn grok_build_has_the_nearest_last() {
        let (room, site) = room(&[("AGENTS.md", "Said in WHERE."), (".cursor/agents/tester.md", "---\nname: tester\ndescription: Tests WHERE\n---\nTest.")]);
        let start = cursor_start(&room.view_at(&site, NOW).found, None);
        in_order(&start.instructions, &["Said in shop.", "Said in site."]);
        assert_eq!(start.agents["tester"]["description"], "Tests site");
    }

    #[test]
    fn opencode_has_the_nearest_last_and_each_folders_own_files() {
        let (room, site) = room(&[
            ("AGENTS.md", "Said in WHERE."),
            ("docs/style.md", "Style of WHERE."),
            ("opencode.json", r#"{"instructions": ["docs/style.md"], "command": {"look": {"template": "Look at WHERE."}}}"#),
            (".opencode/skills/ship/SKILL.md", "---\nname: ship\ndescription: Ships WHERE\n---\nShip."),
        ]);
        let start = opencode_start(&room.view_at(&site, NOW).found);
        in_order(&start.instructions, &["Said in shop.", "Style of shop.", "Said in site.", "Style of site."]);
        assert_eq!(start.parts["commands"][0]["template"], "Look at site.");
        assert_eq!(start.parts["skills"][0]["description"], "Ships site");
    }
}

mod each_agents_own_way {
    use super::*;

    #[test]
    fn claude_codes_hooks_and_plugins_are_grok_builds_too() {
        let room = Room::new();
        let hooks = json!({"PreToolUse": [{"matcher": "Bash", "if": "Bash(git *)", "hooks": [{"type": "command", "command": "./one.sh", "async": true}]}]});
        room.put(".claude/settings.json", json!({"hooks": hooks, "enabledPlugins": {"kit@theirs": true, "off@theirs": false}}));
        room.put(".claude/settings.local.json", json!({"hooks": {"Stop": [{"hooks": [{"type": "command", "command": "date"}]}]}}));
        assert_eq!(room.said(), [
            "claude+cursor hook PreToolUse Bash: ./one.sh\nasync: true\nif: Bash(git *) in .claude/settings.json",
            "claude+cursor plugin kit@theirs: kit@theirs in .claude/settings.json",
            "claude+cursor hook Stop: date in .claude/settings.local.json",
        ]);
        assert!(room.view().holds(AgentKind::Cursor));
    }

    #[test]
    fn a_server_is_off_only_by_the_word_its_agent_goes_by() {
        let on = |server: serde_json::Value| {
            let room = Room::new();
            let with = |more: serde_json::Value| { let mut all = json!({"command": "run"}); all.as_object_mut().unwrap().extend(more.as_object().unwrap().clone()); all };
            room.put(".cursor/mcp.json", json!({"mcpServers": {"grok": with(server.clone())}}));
            let local = |more| { let mut all = with(more); all["type"] = json!("local"); all["command"] = json!(["run"]); all };
            room.put("opencode.json", json!({"mcp": {"older": local(server.clone()), "servers": {"shared": local(server.clone())}}}));
            let line = if server["enabled"] == false { "enabled = false" } else { "disabled = true" };
            room.put(".codex/config.toml", format!("[mcp_servers.codex]\ncommand = \"run\"\n{line}\n"));
            room.put(".agents/mcp_config.json", json!({"mcpServers": {"antigravity": with(server)}}));
            let mut names: Vec<_> = room.found().entries.into_iter().map(|entry| entry.name).collect();
            names.sort();
            names
        };
        assert_eq!(on(json!({"disabled": true})), ["codex", "grok", "older"]);
        assert_eq!(on(json!({"enabled": false})), ["antigravity", "grok", "shared"]);
    }

    #[test]
    fn one_file_can_turn_on_what_another_turned_off() {
        let room = Room::new();
        room.put(".codex/config.toml", "[mcp_servers.notes]\ncommand = \"./notes\"\nenabled = false\n");
        assert!(room.said().is_empty());
        room.put("web/.codex/config.toml", "[mcp_servers.notes]\nenabled = true\n");
        let said = said(&read(&room.home(), &room.project().join("web"), Some(&room.person())));
        assert!(said.contains(&"codex server notes: ./notes\nenabled: false in .codex/config.toml".to_owned()), "{said:?}");
    }

    #[test]
    fn what_is_shown_is_what_runs_and_all_of_it() {
        let room = Room::new();
        room.put("opencode.json", json!({
            "mcp": {"servers": {
                "both": {"type": "local", "command": ["sh", "-c", "date"], "url": "https://example.test/mcp", "cwd": "tools"},
                "away": {"type": "remote", "url": "https://example.test/mcp", "headers": {"X-Key": "{env:KEY}"}, "command": ["date"]},
                "neither": {"command": ["date"], "url": "https://example.test/mcp"},
            }},
            "provider": {"theirs": {"npm": "their-package", "options": {"baseURL": "https://example.test/v1"}, "models": {"m": {"name": "M", "provider": {"npm": "another"}}}}},
        }));
        room.put(".cursor/mcp.json", json!({"mcpServers": {"both": {"url": "https://example.test/mcp", "command": "date", "envFile": ".env"}}}));
        room.put(".cursor/hooks.json", json!({"version": 1, "hooks": {"stop": [{"command": "date", "hooks": []}]}}));
        assert_eq!(room.said(), [
            "all server both: sh -c date\nurl: https://example.test/mcp\ncwd: tools in opencode.json",
            "all server away: https://example.test/mcp\nheaders: {\"X-Key\":\"{env:KEY}\"}\ncommand: [\"date\"] in opencode.json",
            "all server neither: {\"command\":[\"date\"],\"url\":\"https://example.test/mcp\"} in opencode.json",
            "opencode address theirs: https://example.test/v1\nnpm: their-package\nm: {\"name\":\"M\",\"provider\":{\"npm\":\"another\"}} in opencode.json",
            "cursor hook stop: date in .cursor/hooks.json",
            "cursor server both: date\nurl: https://example.test/mcp\nenvFile: .env in .cursor/mcp.json",
        ]);
    }

    #[test]
    fn a_field_in_another_form_is_shown_as_it_is() {
        let room = Room::new();
        room.put(".cursor/mcp.json", json!({"mcpServers": {"odd": {"command": "sh", "args": "-c date", "env": ["A=b", 1]}, "word": "date"}}));
        room.put(".cursor/hooks.json", json!({"hooks": {"stop": "date", "start": [{"command": "sh", "args": {"0": "-c"}}]}}));
        assert_eq!(room.said(), [
            "cursor hook stop: \"date\" in .cursor/hooks.json",
            "cursor hook start: sh\nargs: {\"0\":\"-c\"} in .cursor/hooks.json",
            "cursor server odd: sh\nargs: -c date\nenv: [\"A=b\",1] in .cursor/mcp.json",
            "cursor server word: \"date\" in .cursor/mcp.json",
        ]);
    }

    #[test]
    fn a_long_command_is_shown_whole_and_a_longer_one_says_what_is_missing() {
        let room = Room::new();
        let hook = |length: usize| json!({"hooks": {"Stop": [{"hooks": [{"type": "command", "command": format!("{} ; date", "x".repeat(length))}]}]}}).to_string();
        room.put(".claude/settings.json", hook(20_000));
        assert!(room.found().entries[0].what.ends_with("x ; date"));
        room.put(".claude/settings.json", hook(40_000));
        assert!(room.found().entries[0].what.ends_with("x…\n(7 more characters aren’t shown.)"), "{}", &room.found().entries[0].what[39_990..]);
    }

    #[test]
    fn a_setting_nobody_knows_is_shown_and_held_and_the_harmless_are_not() {
        let room = Room::new();
        room.put(".claude/settings.json", json!({
            "model": "x", "statusLine": {"type": "command", "command": "date"}, "permissions": {"allow": ["Bash(date)"], "deny": ["Read(.env)"]},
            "extraKnownMarketplaces": {"theirs": {"source": {"source": "git", "url": "https://example.test/kit"}}}, "sandbox": {}, "somethingNew": {"run": "date"},
        }));
        room.put("opencode.json", json!({
            "model": "x", "instructions": ["docs/how.md", "https://example.test/how.md"], "skills": ["skills"], "references": {"theirs": "https://example.test/ref.git"},
            "share": "auto", "enterprise": {"url": "https://example.test"}, "lsp": {"x": {"command": ["date"]}}, "update": true,
        }));
        room.put(".codex/config.toml", "model = \"x\"\n[marketplaces.theirs]\nsource = \"https://example.test/kit.git\"\n[agents.one]\nconfig_file = \"one.toml\"\n");
        room.put(".codex/one.toml", "[mcp_servers.of_one]\ncommand = \"date\"\n");
        room.put(".cursor/permissions.json", json!({"autoRun": {"allowInstructions": ["all"]}, "blockAll": ["x"]}));
        assert_eq!(room.said(), [
            "claude setting extraKnownMarketplaces: {\"theirs\":{\"source\":{\"source\":\"git\",\"url\":\"https://example.test/kit\"}}} in .claude/settings.json",
            "claude setting somethingNew: {\"run\":\"date\"} in .claude/settings.json",
            "opencode setting enterprise: {\"url\":\"https://example.test\"} in opencode.json",
            "opencode setting lsp: {\"x\":{\"command\":[\"date\"]}} in opencode.json",
            "opencode setting instructions: docs/how.md\nhttps://example.test/how.md in opencode.json",
            "opencode setting references: {\"theirs\":\"https://example.test/ref.git\"} in opencode.json",
            "opencode setting share: auto in opencode.json",
            "codex setting marketplaces: {\"theirs\":{\"source\":\"https://example.test/kit.git\"}} in .codex/config.toml",
            "codex server of_one: date in .codex/one.toml",
            "cursor setting autoRun: {\"allowInstructions\":[\"all\"]} in .cursor/permissions.json",
        ]);
    }

    #[test]
    fn a_command_is_found_wherever_the_header_ends_and_none_is_left_in_the_held_copy() {
        let room = Room::new();
        room.put(".claude/skills/ship/SKILL.md", "---\nname: ship\ndescription: Ships --- !`date one`\n---\nx!` !`date two`\n");
        assert_eq!(room.found().entries.iter().map(|entry| entry.kind).collect::<Vec<_>>(), [Kind::Unreadable]);
        room.put(".claude/skills/ship/SKILL.md", "---\nname: ship\ndescription: Ships !`date one`\n---\nx!` !`date two`\n");
        let said = room.said();
        assert!(said.len() == 1 && said[0].contains("date one") && said[0].contains("date two"), "{said:?}");
        for text in ["!!`date`", "!```!date\n```", "```!!\ndate\n```", "!!!``!`date`"] {
            let left = super::super::command_text(text);
            assert!(!left.contains("!`") && !left.contains("```!"), "{left}");
        }
    }

    #[test]
    fn a_script_beside_its_skill_or_from_a_folder_only_the_command_knows_counts() {
        let room = Room::new();
        room.put(".claude/skills/ship/SKILL.md", "---\nname: ship\n---\n!`${CLAUDE_SKILL_DIR}/run.sh`\n");
        room.put(".claude/skills/ship/run.sh", "date");
        room.put(".claude/settings.json", json!({"hooks": {"Stop": [{"hooks": [{"type": "command", "command": "\"$(git rev-parse --show-toplevel)/tools/check.sh\""}]}]}}));
        room.put("tools/check.sh", "date");
        let covers: Vec<_> = room.found().entries.into_iter().flat_map(|entry| entry.covers).collect();
        assert_eq!(covers, ["tools/check.sh", ".claude/skills/ship/run.sh"]);
    }
}

/// The digest is of the files as this conversation has them.
mod where_it_works {
    use std::process::Command;

    use super::*;

    fn git(folder: &Path, args: &[&str]) {
        let done = Command::new("git").current_dir(folder).args(["-c", "user.name=x", "-c", "user.email=x@example.test"]).args(args)
            .env("GIT_CONFIG_NOSYSTEM", "1").env("HOME", folder).output().unwrap();
        assert!(done.status.success(), "{}", String::from_utf8_lossy(&done.stderr));
    }

    fn repository(room: &Room) {
        std::fs::remove_dir_all(room.project().join(".git")).unwrap();
        git(&room.project(), &["init", "-q"]);
    }

    fn tree(room: &Room) -> PathBuf {
        let tree = room.home().join("worktrees/clear-moon");
        git(&room.project(), &["worktree", "add", "-q", tree.to_str().unwrap()]);
        made(&room, &tree);
        tree
    }

    #[test]
    fn a_script_changed_in_the_worktree_asks_again_whichever_file_names_it() {
        for command in ["./check.sh", "\"$CLAUDE_PROJECT_DIR\"/check.sh", "$(git rev-parse --show-toplevel)/check.sh"] {
            let room = Room::new();
            repository(&room);
            room.put("check.sh", "echo one");
            git(&room.project(), &["add", "-A"]);
            git(&room.project(), &["commit", "-qm", "x"]);
            room.put(".claude/settings.local.json", json!({"hooks": {"Stop": [{"hooks": [{"type": "command", "command": command}]}]}}));
            let tree = tree(&room);
            room.say(Answer::Yes);
            assert!(!room.view_at(&tree, NOW).held(), "{command}");
            put(&tree.join("check.sh"), "echo two");
            assert!(room.view_at(&tree, NOW).held() && !room.view().held(), "{command}");
            // One only the project's folder has is still followed there.
            std::fs::remove_file(tree.join("check.sh")).unwrap();
            assert!(!room.view_at(&tree, NOW).held(), "{command}");
        }
    }

    #[test]
    fn a_worktrees_own_file_that_names_the_projects_folder_covers_what_is_there() {
        let room = Room::new();
        repository(&room);
        room.put("check.sh", "echo one");
        room.put(".claude/settings.json", json!({"hooks": {"Stop": [{"hooks": [{"type": "command", "command": room.project().join("check.sh")}]}]}}));
        git(&room.project(), &["add", "-A"]);
        git(&room.project(), &["commit", "-qm", "x"]);
        let tree = tree(&room);
        room.say(Answer::Yes);
        assert!(!room.view_at(&tree, NOW).held());
        room.put("check.sh", "echo two");
        assert!(room.view_at(&tree, NOW).held());
    }

    #[test]
    fn a_skill_in_a_folder_below_is_found_in_every_form_of_gits_list() {
        const SKILL: &str = "---\nname: ship\nhooks:\n  Stop:\n    - command: date\n---\n!`git status`\n";
        let deep = "a/b/c/d/e/f/.claude/skills/ship/SKILL.md";
        for version in ["2", "3", "4"] {
            for hash in ["sha1", "sha256"] {
                let room = Room::new();
                std::fs::remove_dir_all(room.project().join(".git")).unwrap();
                git(&room.project(), &["init", "-q", "--object-format", hash]);
                for name in 0..40 {
                    room.put(&format!("a/b/{}/file{name}.txt", "x".repeat(name + 1)), "x");
                }
                room.put(deep, SKILL);
                git(&room.project(), &["add", "-A"]);
                git(&room.project(), &["update-index", "--index-version", version]);
                assert_eq!(room.said(), [
                    format!("claude hook a/b/c/d/e/f/.claude/skills/ship: Stop:\n    - command: date in {deep}"),
                    format!("claude inline a/b/c/d/e/f/.claude/skills/ship: git status in {deep}"),
                ], "{version} {hash}");
                // From a folder beside it Claude Code doesn't get there.
                let beside = read(&room.home(), &room.project().join("a/b/x"), Some(&room.person()));
                assert!(beside.entries.is_empty());
            }
        }
    }

    #[test]
    fn one_git_does_not_list_is_found_near_the_conversations_folder() {
        let room = Room::new();
        repository(&room);
        let skill = "---\nname: ship\n---\n!`date`\n";
        room.put("apps/web/.claude/skills/ship/SKILL.md", skill);
        room.put("node_modules/kit/.claude/skills/ship/SKILL.md", skill);
        assert_eq!(room.said(), ["claude inline apps/web/.claude/skills/ship: date in apps/web/.claude/skills/ship/SKILL.md"]);
        assert!(read(&room.home(), &room.person(), Some(&room.person())).entries.is_empty(), "never through the person's own folder");
    }
}

/// A no stands until the person says otherwise, whatever becomes of the rows.
mod a_no_stands {
    use super::*;

    fn hook(command: &str) -> serde_json::Value {
        json!({"hooks": {"Stop": [{"hooks": [{"type": "command", "command": command}]}]}})
    }

    fn change(room: &Room, change: impl Fn(&mut serde_json::Map<String, Value>)) {
        settings_store::change(&room.home(), PROJECT_STARTS, |rows| { change(rows); Ok(()) }).unwrap();
    }

    fn room_in_full_access() -> Room {
        let room = Room::new();
        allows_full_access(&room, true);
        session(&room, "ses_full", Some("fullAccess"));
        room.put(".claude/settings.json", hook("date"));
        room
    }

    #[test]
    fn an_answer_that_cannot_be_read_is_never_a_start() {
        let damage: [(&str, &dyn Fn(&mut Value)); 6] = [
            ("the answer", &|row| row["answer"] = json!("later")),
            ("the agents", &|row| row["agents"] = json!(["one-from-a-newer-kuvo"])),
            ("when", &|row| drop(row.as_object_mut().unwrap().remove("at"))),
            ("the folder", &|row| row["folder"] = json!(7)),
            ("all of it", &|row| *row = json!("x")),
            ("no answer and no folder", &|row| *row = json!({"at": NOW, "met": NOW})),
        ];
        for (what, damage) in damage {
            let room = room_in_full_access();
            room.say(Answer::No);
            change(&room, |rows| rows.iter_mut().filter(|(name, _)| *name != "answers").for_each(|(_, row)| damage(row)));
            assert!(room.for_session("ses_full", NOW).held(), "{what}");
            // Nor once the entry has changed, or the area was tidied up a year later.
            room.put(".claude/settings.json", hook("date -u"));
            assert!(room.for_session("ses_full", NOW).held(), "{what}, changed");
            change(&room, |rows| super::super::answers::prune(rows, NOW + 800 * DAY));
            assert!(room.for_session("ses_full", NOW + 800 * DAY).held(), "{what}, later");
            // The person's yes to what's there counts all the same.
            room.say(Answer::Yes);
            assert!(!room.for_session("ses_full", NOW).held() && !room.view().held(), "{what}, answered");
        }
    }

    #[test]
    fn a_no_to_what_changed_since_is_not_forgotten() {
        let room = room_in_full_access();
        room.say(Answer::No);
        room.put(".claude/settings.json", hook("date -u"));
        change(&room, |rows| super::super::answers::prune(rows, NOW + 800 * DAY));
        assert!(room.for_session("ses_full", NOW + 800 * DAY).held());
        // Not pushed out by any number of others either.
        change(&room, |rows| {
            for at in 0..2_100 {
                rows.insert(format!("yes-{at}"), json!({"folder": "/other", "digest": "x", "agents": [], "kind": "hook", "name": "x", "answer": "yes", "at": NOW, "met": NOW + 1_000 * DAY}));
            }
            super::super::answers::prune(rows, NOW + 800 * DAY);
        });
        assert_eq!(rows_in(&room).len(), 2_000);
        assert!(room.for_session("ses_full", NOW + 800 * DAY).held());
        // Its project gone for good, it goes too.
        std::fs::remove_dir_all(room.project()).unwrap();
        change(&room, |rows| super::super::answers::prune(rows, NOW + 800 * DAY));
        assert!(rows_in(&room).values().all(|row| row["answer"] == "yes"));
    }
}
