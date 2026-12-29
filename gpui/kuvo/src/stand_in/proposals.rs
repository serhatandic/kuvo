//! What agents propose, as the box says it (`kuvo_services::proposals`): the open card among a
//! conversation's asks, the answer to it, and the record its conversation keeps. The sample is a
//! skill for a team's releases, in a chat of its own.

use super::{Followed, StandIn, State, user};
use serde_json::{Value, json};

pub const RELEASE: &str = "Go through these before you say a release is ready. Stop at the first one that fails and say which.\n\n## Before the build\n\n1. Read `CHANGELOG.md` from the last tag on. Every line should say what someone would notice.\n2. Run `npm test` and `npm run build`. Both have to pass on a clean checkout.\n3. Check that the version in `package.json` is the new one.\n\n## After the build\n\n1. Open the preview and sign up with a new email.\n2. Compare the bundle's size with the last release. Say so if it grew by more than 5%.\n3. Write the release notes in three lines, in plain words.";
const USED: &str = "Someone asks for a release, or says one is ready to go out.";

/// How the sample proposal stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Proposal {
    New,
    Change,
    /// A change to a skill someone else makes.
    Theirs,
    /// A change to a skill that has changed since.
    Since,
    /// The person's own skill, to fix by hand.
    ByHand,
    /// Something that isn't a skill: a setting.
    Setting,
    /// One that deletes, with nothing to set.
    SettingDelete,
    /// One that can't be done any more.
    SettingGone,
    /// One of another computer's, which can't be reached now.
    SettingAway,
    /// The same, changed there since it was asked.
    SettingSince,
    /// A conversation to move to another computer.
    Move,
    /// The same, while that computer can't be reached.
    MoveAway,
    /// A report to the Kuvo team, with lines of the log.
    Report,
    /// The same, without them.
    ReportPlain,
    /// A new bot.
    Bot,
    /// The same one proposed again, after the person asked for something else.
    BotChanged,
    /// While its agent reads what they wrote.
    BotHeld,
    /// Said yes to, and cut short.
    BotCutShort,
    /// A bot to delete.
    BotDelete,
    /// Three bots at once.
    BotTeam,
    /// The same, once one of them couldn't be made.
    BotTeamPart,
    /// Another job in place of the one a bot has.
    BotJob,
    /// A skill someone else makes, with a script.
    SkillFrom,
    /// Several from one repository.
    SkillsFrom,
    SkillUpdate,
    /// One of the person's that's off.
    SkillTurnOn,
    /// One of theirs in Recently Deleted.
    SkillRestore,
    /// A service with a sign-in, not added yet.
    ServiceConnect,
    /// One that's added, and isn't signed in on this computer.
    ServiceSignIn,
    /// One Kuvo doesn't know, with a key.
    ServiceKey,
    /// One Kuvo doesn't know, without a sign-in.
    ServiceOpen,
    /// An MCP server that runs as a command.
    ServiceCommand,
    /// The same, for a computer that's off.
    ServiceAway,
    ServiceTurnOn,
    /// One with a sign-in, which stays.
    ServiceTurnOff,
    ServiceRemove,
}

pub const DIGEST: &str = "Read what was merged in storefront, api and mobile-app since the last summary, and sum it up in ten lines or fewer. What changed for customers comes first.\nThen fixes, then everything else in one line.\nName who to ask about each change.\nSay so in one line when nothing changed.\nNever comment on or change anything in the repositories.";
const DIGEST_WAKE: &str = "Sum up what was merged in the three repositories since the last summary, as your job says. Post it here.";

/// What the box says of a move (`kuvo/moves/places`).
const MOVES: &str = "Its conversation and wake-ups move with it. New messages and wake-ups wait during the move. A copy of the coding agent’s conversation stays on MacBook until a week after it first runs on studio-mini. Sessions it started stay on MacBook. It can still reach them from studio-mini. Vault items, integrations and browser sign-ins stay on MacBook. The original goes to the Trash on MacBook.";

const REPORT: &str = "Checkout tests stopped with “Codex isn’t signed in on MacBook”, though Settings › Accounts shows Codex as signed in.\n\nWhat I did: signed in again at 09:12 and sent a message.\nWhat I expected: the session goes on.\nWhat came instead: the same line, each time.";
const REPORT_LOG: &str = "Kuvo could not start coding-agent session ses_…: the sign-in was refused (401)\nCodex sign-in read from ~/.codex/auth.json: access_token=…\nCould not refresh the account of codex-cli: connection closed before the answer";

fn fact(key: &str, about: &str, now: &str) -> Value {
    json!({ "key": key, "title": "", "style": "line", "now": now, "fact": about, "editable": false })
}

/// The card for a new bot, as `which` stands.
fn bot_card(which: Proposal, base: Value) -> Value {
    let (changed, cut) = (which == Proposal::BotChanged, which == Proposal::BotCutShort);
    let day = if changed { "every Friday at 16:00" } else { "every Monday at 09:00" };
    let job = if changed { DIGEST.replace("ten lines", "five lines") } else { DIGEST.to_owned() };
    let mut card = base;
    let mut changes = vec![
        json!({ "key": "name", "title": "Name", "style": "title", "now": "Digest", "editable": !cut }),
        json!({ "key": "job", "title": "Job", "style": "markdown", "now": job, "editable": !cut, "first": 2 }),
        fact("when", "time", &format!("Starts now, then {day}")),
        fact("model", "model:claude-code", "Uses your Claude account with Opus 5.6"),
        fact("personality", "personality", "Personality: Straight Shooter"),
        fact("computer", "computer", "Runs on studio-mini"),
        json!({ "key": "wake:0", "title": "Told each time", "style": "text", "now": DIGEST_WAKE, "editable": false, "first": 2 }),
    ];
    for more in &mut changes[4..6] { more["more"] = json!(true); }
    if changed { for at in [1, 2] { changes[at]["changed"] = json!(true); } }
    card["proposal"]["kind"] = json!("bot");
    card["proposal"]["look"] = json!({ "color": "sky", "shape": "pebble", "face": "calm" });
    card["proposal"]["changes"] = json!(changes);
    card["proposal"]["version"] = json!(if changed { "2.a" } else { "1.a" });
    if cut { card["proposal"]["note"] = json!("Creating it was cut short. Create finishes it."); }
    if which == Proposal::BotHeld { card["proposal"]["holds"] = json!("Chief is reading your message"); }
    // (Said yes to, it can't be changed any more: only finished.)
    card["shown"] = if cut { json!({}) } else { json!({ "note": if changed { "Changed what it does and when." } else { "To change something, say so below or edit it here." } }) };
    card
}

/// Three new bots on one card; `part`: two of them made.
fn team_card(part: bool, base: Value) -> Value {
    let failed = "Dependency Watch couldn’t be made: studio-mini didn’t answer.";
    let bots = [
        ("bot_digest", "Digest", json!({ "color": "sky", "shape": "pebble", "face": "calm" }), DIGEST, "Starts now, then every Monday at 09:00", DIGEST_WAKE),
        ("bot_review", "Review Buddy", json!({ "color": "violet", "shape": "round", "face": "calm" }), "Read each new pull request and draft comments for me to send.\nNever post one yourself.", "Starts now, then weekdays at 08:30", "Look for pull requests opened since yesterday, and draft comments as your job says."),
        ("bot_deps", "Dependency Watch", json!({ "color": "amber", "shape": "gem", "face": "calm" }), "Find outdated packages worth updating, and say what each update would change for us.", "Starts now, then every Wednesday at 07:00", "Look for packages that have a newer version, as your job says."),
    ];
    let rows: Vec<Value> = bots.iter().enumerate().map(|(at, (id, name, look, job, when, wake))| {
        let made = part && at < 2;
        let mut row = json!({ "id": id, "title": name, "look": look, "words": job.lines().next(), "small": when, "changes": [
            { "key": "name", "title": "Name", "style": "title", "now": name, "editable": !made },
            { "key": "job", "title": "Job", "style": "markdown", "now": job, "editable": !made, "first": 2 },
            fact("when", "time", when), fact("model", "model:claude-code", "Uses your Claude account with Opus 5.6"), fact("computer", "computer", "Runs on studio-mini"),
            { "key": "wake:0", "title": "Told each time", "style": "text", "now": wake, "editable": false, "first": 2 },
        ] });
        if made { row["made"] = json!(true); row["open"] = json!(format!("bot:{id}")); } else { row["picked"] = json!(true); }
        if part && !made { row["failed"] = json!("studio-mini didn’t answer."); }
        row
    }).collect();
    let mut card = base;
    card["proposal"]["kind"] = json!("bot");
    card["proposal"]["accepts"] = if part { json!(["Try Again"]) } else { json!(["Create 1 Bot", "Create 2 Bots", "Create 3 Bots"]) };
    card["proposal"]["changes"] = json!(bots.iter().map(|(id, name, _, job, ..)| json!({ "key": id, "title": name, "style": "text", "now": job, "editable": false })).collect::<Vec<_>>());
    card["proposal"]["rows"] = json!(rows);
    card["shown"] = json!({ "note": "Press one to read or change all of it." });
    if part { card["proposal"]["version"] = json!("1.b"); card["proposal"]["note"] = json!(failed); }
    card
}

/// The card for a skill or a service of Marketplace's.
fn market_card(which: Proposal, base: &dyn Fn(&str, &str, &str, Vec<Value>) -> Value) -> Value {
    let read = |key: &str, title: &str, style: &str, now: &str| json!({ "key": key, "title": title, "style": style, "now": now, "editable": false });
    let folded = |mut field: Value, lines: u32, more: bool| { field["first"] = json!(lines); if more { field["more"] = json!(true); } field };
    const WRITES: &str = "Someone asks for release notes, or a version is about to go out.";
    const TEXT: &str = "Write the notes for the people who use the product.\n\n1. Run `scripts/collect.sh` for what was merged since the last tag.\n2. Leave out what nobody would notice.\n3. One line each, what changed for them first.";
    let skill = |lead: &str| vec![
        read("description", "Used when", "text", lead), folded(read("file:SKILL.md", "Instructions", "markdown", TEXT), 12, false),
        folded(read("file:scripts/collect.sh", "scripts/collect.sh", "text", "#!/bin/sh\ngit log --merges --format='%s' \"$(git describe --tags --abbrev=0)\"..HEAD"), 12, true),
    ];
    let every = "Every agent on your computers can use it.";
    let (sign, key) = ("You sign in from Marketplace. It’s kept in your Vault, never in this chat.", "You enter the key in Marketplace. It’s kept in your Vault, never in this chat.");
    let service = |title: &str, line: &str, accept: &str, changes: Vec<Value>, note: Option<&str>| {
        let mut card = base(title.split_once(' ').map_or(title, |(_, name)| name.trim_end_matches('?').trim_start_matches("in to ").trim_start_matches("on ").trim_start_matches("off ")), line, accept, changes);
        card["proposal"]["kind"] = json!("service");
        card["shown"] = json!({ "title": title, "line": line });
        if let Some(note) = note { card["shown"]["note"] = json!(note); }
        card
    };
    let unknown = "A service Kuvo doesn’t know";
    let command = |away: bool| {
        let mut card = service("Add postgres?", if away { "Runs as a command on Studio" } else { "Runs as a command on this Mac" }, "Add", vec![read("command", "Command", "text", "npx -y @example/postgres-mcp --read-only")], None);
        card["proposal"]["warning"] = json!("It runs with your rights on that computer, each time an agent uses it.");
        if away { card["proposal"]["holds"] = json!("Studio can’t be reached now"); }
        card
    };
    match which {
        Proposal::SkillFrom => {
            let mut card = base("Release notes", "by rivertown, from rivertown/skills", "Add Skill", skill(WRITES));
            card["proposal"]["warning"] = json!("1 file in it is a script an agent can run.");
            card["shown"] = json!({ "note": every });
            card
        }
        Proposal::SkillsFrom => {
            let mut card = base("3 skills", "by rivertown, from rivertown/skills", "Add Skills", vec![]);
            let rows = [("release-notes", "Release notes", WRITES), ("bug-report", "Bug report", "Someone describes something broken, before anyone looks for the cause."), ("ui-review", "UI review", "A screen is done and should be looked at before it’s merged.")];
            card["proposal"]["accepts"] = json!(["Add 1 Skill", "Add 2 Skills", "Add 3 Skills"]);
            card["proposal"]["rows"] = json!(rows.iter().map(|(id, title, used)| json!({ "id": id, "title": title, "words": used, "picked": true, "changes": skill(used) })).collect::<Vec<_>>());
            card["proposal"]["warning"] = json!("3 files in them are scripts an agent can run.");
            card["shown"] = json!({ "note": "Every agent on your computers can use them." });
            card
        }
        Proposal::SkillUpdate => {
            let now = TEXT.replace("2. Leave out what nobody would notice.", "2. Leave out what nobody would notice, and what was undone again.");
            let mut card = base("Release notes", "New version by rivertown", "Update", vec![{
                let mut change = changed("file:SKILL.md", "SKILL.md", TEXT, &now, "@@ -3,3 +3,3 @@\n 1. Run `scripts/collect.sh` for what was merged since the last tag.\n-2. Leave out what nobody would notice.\n+2. Leave out what nobody would notice, and what was undone again.\n 3. One line each, what changed for them first.\n");
                change["editable"] = json!(false);
                change
            }]);
            card["shown"] = json!({ "note": "Every agent uses the new version from its next message." });
            card
        }
        Proposal::SkillTurnOn | Proposal::SkillRestore => {
            let on = which == Proposal::SkillTurnOn;
            let mut card = base("Release notes", if on { "It’s off now" } else { "From Recently Deleted" }, if on { "Turn On" } else { "Restore" }, vec![read("description", "Used when", "text", WRITES)]);
            card["shown"] = json!({ "note": if on { "Every agent on this Mac can use it again." } else { "Every agent on your computers can use it again." } });
            card
        }
        Proposal::ServiceConnect | Proposal::ServiceSignIn => {
            let had = which == Proposal::ServiceSignIn;
            let mut card = service(if had { "Sign in to Linear?" } else { "Connect Linear?" }, "mcp.linear.app", if had { "Sign In" } else { "Connect" }, vec![], Some(sign));
            card["proposal"]["goes"] = json!(if had { "sign-in::linear" } else { "service:linear" });
            card
        }
        Proposal::ServiceKey => {
            let mut card = service("Add search.example.com?", unknown, "Enter Key", vec![read("address", "Address", "line", "https://search.example.com/mcp")], Some(key));
            card["proposal"]["goes"] = json!("add-service:https://search.example.com/mcp");
            card
        }
        Proposal::ServiceOpen => service("Add Tide Tables?", unknown, "Add", vec![read("address", "Address", "line", "https://tides.example.com/mcp")], Some(every)),
        Proposal::ServiceTurnOn => service("Turn on Linear?", "It’s off now", "Turn On", vec![], Some("Agents on this Mac can use it again.")),
        Proposal::ServiceTurnOff => {
            let mut card = service("Turn off Linear?", "Turns it off on this Mac. It stays signed in.", "Turn Off", vec![], None);
            card["proposal"]["reject"] = json!("Keep");
            card
        }
        Proposal::ServiceRemove => {
            let mut card = service("Remove Linear?", "Removes it from all your computers", "Remove", vec![], None);
            card["proposal"]["destructive"] = json!(true);
            card["proposal"]["reject"] = json!("Keep");
            card["proposal"]["warning"] = json!("Its sign-in is deleted. To use it again, you sign in again.");
            card
        }
        _ => command(which == Proposal::ServiceAway),
    }
}

fn field(key: &str, title: &str, style: &str, now: &str) -> Value {
    json!({ "key": key, "title": title, "style": style, "now": now, "editable": true })
}

fn changed(key: &str, title: &str, was: &str, now: &str, patch: &str) -> Value {
    let count = |sign: char| patch.lines().filter(|line| line.starts_with(sign)).count();
    json!({ "key": key, "title": title, "style": "diff", "editable": true, "was": was, "now": now, "patch": patch, "additions": count('+'), "deletions": count('-') })
}

fn same(mut field: Value) -> Value {
    field["same"] = json!(true);
    field
}

/// The card for `which`, as one of `session`'s asks.
pub fn ask(which: Proposal, session: &str) -> Value {
    let base = |title: &str, line: &str, accept: &str, changes: Vec<Value>| json!({
        "id": "prp_release", "session": session, "kind": "other", "posted": true, "dismiss": true, "title": title,
        "message": format!("{line}\n\nTo answer this, open the conversation in an up-to-date Kuvo."),
        "proposal": { "kind": "skill", "version": "1.a", "line": line, "accept": accept, "reject": "Not Now", "destructive": false, "changes": changes }
    });
    let smaller = RELEASE.replace("more than 5%", "more than 2%").replace("in three lines, in plain words.", "in three lines, in plain words.\n4. Ask before you tag. Never push a tag yourself.");
    let patch = "@@ -12,3 +12,4 @@\n 1. Open the preview and sign up with a new email.\n-2. Compare the bundle's size with the last release. Say so if it grew by more than 5%.\n+2. Compare the bundle's size with the last release. Say so if it grew by more than 2%.\n 3. Write the release notes in three lines, in plain words.\n+4. Ask before you tag. Never push a tag yourself.\n";
    let texts = || vec![field("name", "Name", "title", "Release checklist"), field("description", "Used when", "text", USED), field("instructions", "Instructions", "markdown", RELEASE)];
    match which {
        Proposal::Bot | Proposal::BotChanged | Proposal::BotHeld | Proposal::BotCutShort => bot_card(which, base("Digest", "New bot", "Create", vec![])),
        Proposal::BotTeam => team_card(false, base("3 new bots", "All use your Claude account, on studio-mini", "Create 3 Bots", vec![])),
        Proposal::BotTeamPart => team_card(true, base("2 of 3 bots created", "All use your Claude account, on studio-mini", "Try Again", vec![])),
        Proposal::SkillFrom | Proposal::SkillsFrom | Proposal::SkillUpdate | Proposal::SkillTurnOn | Proposal::SkillRestore | Proposal::ServiceConnect | Proposal::ServiceSignIn | Proposal::ServiceKey | Proposal::ServiceOpen
            | Proposal::ServiceCommand | Proposal::ServiceAway | Proposal::ServiceTurnOn | Proposal::ServiceTurnOff | Proposal::ServiceRemove => market_card(which, &base),
        Proposal::New => {
            let mut card = base("Release checklist", "New skill", "Add Skill", texts());
            card["proposal"]["edit"] = json!("Edit Text");
            card["shown"] = json!({ "note": "Every agent on your computers can use it." });
            card
        }
        Proposal::Change | Proposal::Since => {
            let mut card = base("Release checklist", "What changes", "Save", vec![
                same(field("name", "Name", "title", "Release checklist")), same(field("description", "Used when", "text", USED)),
                changed("instructions", "Instructions", RELEASE, &smaller, patch),
            ]);
            card["proposal"]["edit"] = json!("Edit Text");
            if which == Proposal::Since {
                card["proposal"]["version"] = json!("1.b");
                card["proposal"]["note"] = json!("The skill has changed since. This is what would change now.");
            }
            card
        }
        Proposal::Theirs => {
            let was = "Use this whenever you build a screen, a page or a component.\n\n- Pick one typeface with character, and one plain one.\n- One accent color, used only for what can be pressed.\n- Motion only where something changes.";
            let now = was.replace("- One accent color, used only for what can be pressed.", "- Use the colors in `theme.css`. Never add one.");
            let mut card = base("Frontend design", "What changes", "Save", vec![
                same(field("name", "Name", "title", "Frontend design")), same(field("description", "Used when", "text", "Building or reshaping a user interface.")),
                changed("instructions", "Instructions", was, &now, "@@ -3,3 +3,3 @@\n - Pick one typeface with character, and one plain one.\n-- One accent color, used only for what can be pressed.\n+- Use the colors in `theme.css`. Never add one.\n - Motion only where something changes.\n"),
            ]);
            card["proposal"]["edit"] = json!("Edit Text");
            card["proposal"]["warning"] = json!("Saves as your own copy. Updates by anthropics stop.");
            card
        }
        Proposal::ByHand => {
            by_hand(session, "Release checklist", None, texts())
        }
        Proposal::Setting => {
            let mut card = base("Permissions", "Setting on Studio", "Change", vec![
                json!({ "key": "value", "title": "New sessions start in", "style": "line", "was": "Ask First", "now": "Accept Edits", "editable": false }),
            ]);
            card["proposal"]["kind"] = json!("setting");
            card["proposal"]["reason"] = json!("You asked to stop being asked about every edit.");
            card
        }
        Proposal::Move | Proposal::MoveAway => {
            let mut card = base("Move “Checkout tests” to studio-mini", "From MacBook to studio-mini", "Move", vec![]);
            card["proposal"]["kind"] = json!("move");
            card["proposal"]["reason"] = json!("The full test run takes about an hour, and studio-mini stays on.");
            if which == Proposal::MoveAway {
                card["proposal"].as_object_mut().expect("a proposal").remove("accept");
                card["proposal"]["note"] = json!("studio-mini isn’t connected. Connect to it, then try again.");
            } else {
                card["proposal"]["changes"] = json!([{ "key": "goes", "title": "What moves and what stays", "style": "text", "now": MOVES, "editable": false }]);
                card["shown"] = json!({ "title": "Move “Checkout tests” to studio-mini?", "line": "From MacBook" });
            }
            card
        }
        Proposal::Report | Proposal::ReportPlain => {
            let log = which != Proposal::ReportPlain;
            let mut changes = vec![field("what", "What happened", "text", REPORT)];
            if log { changes.push(field("log", "From Kuvo’s log", "text", REPORT_LOG)); }
            if log { changes.push(field("reply", "Your email, for an answer", "line", "ada@example.com")); }
            changes.push(json!({ "key": "with", "title": "Sent along", "style": "line", "now": "Kuvo 0.8.0 on macOS, and a random ID for this computer", "editable": false }));
            let mut card = base("Send a report to the Kuvo team", "Goes privately to the Kuvo team", "Send Report", changes);
            card["proposal"]["kind"] = json!("report");
            card["shown"] = json!({ "title": "Send this report?", "line": "It goes privately to the Kuvo team.",
                "note": if log { "Only what you see here is sent. Edit it here, or clear the log lines to leave them out." } else { "Only what you see here is sent. Edit it here." } });
            card
        }
        Proposal::BotDelete => {
            let mut card = base("Scout", "Delete bot", "Delete", vec![
                json!({ "key": "deletes", "title": "What goes", "style": "text", "now": "Its conversation is deleted.\nIts folder, with its memory and what it made there, goes to the Trash on this Mac.\nIts 2 wake-ups are cancelled.\nThe sessions it started stay.", "editable": false }),
            ]);
            card["proposal"]["kind"] = json!("bot");
            card["proposal"]["look"] = json!({ "color": "amber", "shape": "gem", "face": "calm" });
            card["proposal"]["destructive"] = json!(true);
            card["proposal"]["reject"] = json!("Keep");
            card["shown"] = json!({ "title": "Delete Scout?", "line": "This can’t be undone." });
            card
        }
        Proposal::BotJob => {
            let job = |key: &str, title: &str, now: &str, first: u32| json!({ "key": key, "title": title, "style": "markdown", "now": now, "editable": false, "first": first });
            let mut card = base("Scout", "Another job", "Change Job", vec![
                job("job", "New job", "Check the nightly build at 07:00 and open an item in the Work Queue for each test that failed twice.", 6),
                job("was", "In place of", "Check the nightly build and post what failed.", 2),
            ]);
            card["proposal"]["kind"] = json!("bot");
            card["proposal"]["look"] = json!({ "color": "amber", "shape": "gem", "face": "calm" });
            card["proposal"]["reject"] = json!("Keep Its Job");
            card["shown"] = json!({ "title": "Give Scout another job?", "line": "It takes the place of the one it has." });
            card
        }
        Proposal::SettingAway | Proposal::SettingSince => {
            let since = which == Proposal::SettingSince;
            let mut card = base("Storage", "Setting on Lab", "Change", vec![
                json!({ "key": "value", "title": "New worktrees go in", "style": "line", "was": if since { "~/work/trees" } else { "~/worktrees" }, "now": "/data/worktrees", "editable": false }),
            ]);
            card["proposal"]["kind"] = json!("setting");
            card["proposal"]["reason"] = json!("The disk its worktrees are on now is almost full. /data has 900 GB free.");
            if since { card["proposal"]["version"] = json!("1.b"); } else { card["proposal"]["holds"] = json!("Lab can’t be reached now"); }
            card
        }
        Proposal::SettingDelete | Proposal::SettingGone => {
            let mut card = base("Storage › 14 archived sessions › Delete", "Delete 14 archived sessions? · Studio", "Delete Sessions", vec![]);
            card["proposal"]["kind"] = json!("setting");
            if matches!(which, Proposal::SettingGone) {
                card["proposal"].as_object_mut().expect("a proposal").remove("accept");
                card["proposal"]["line"] = json!("Setting on Studio");
                card["proposal"]["note"] = json!("There are no archived sessions left to delete.");
                card["shown"] = json!({ "title": "Delete 14 archived sessions?", "line": "On Studio" });
            } else {
                card["proposal"]["destructive"] = json!(true);
                card["shown"] = json!({ "title": "Delete 14 archived sessions?", "line": "On Studio" });
                card["proposal"]["warning"] = json!("Their conversations are deleted from Studio. This can’t be undone.");
            }
            card
        }
    }
}

/// `ask`'s proposal as its conversation keeps it once it's answered.
pub fn record(ask: &Value, added: bool, edited: &Value, picked: &Value) -> Value {
    let proposal = &ask["proposal"];
    let new = proposal["line"] == "New skill";
    let mut title = ask["title"].clone();
    let changes: Vec<Value> = proposal["changes"].as_array().into_iter().flatten().filter(|change| change["same"] != true).map(|change| {
        let mut change = change.clone();
        if let Some(text) = change["key"].as_str().and_then(|key| edited.get(key)).cloned() {
            if change["style"] == "title" { title = text.clone(); }
            change["now"] = text;
        }
        change
    }).collect();
    let mut kept = json!({ "id": ask["id"], "kind": proposal["kind"], "title": title, "line": proposal["line"], "changes": changes });
    if proposal["look"].is_object() { kept["look"] = proposal["look"].clone(); }
    if added && proposal["kind"] == "service" {
        let (words, open) = match proposal["accept"].as_str() {
            Some("Remove") => ("Removed", None),
            Some("Connect" | "Sign In" | "Enter Key") => ("Connected. Every agent can use it from its next message.", Some("service:linear")),
            Some("Turn On") => ("Turned on. Agents can use it from their next message.", Some("service:linear")),
            _ => ("Added. Every agent can use it from its next message.", Some("service:linear")),
        };
        match proposal["accept"].as_str() {
            Some("Remove") => kept["line"] = json!("From all your computers"),
            Some("Turn On") => kept["line"] = json!("On this Mac"),
            _ => {}
        }
        kept["words"] = json!(words);
        if let Some(open) = open { kept["open"] = json!(open); }
    } else if added && proposal["kind"] == "skill" && proposal["rows"].is_array() {
        let made: Vec<Value> = proposal["rows"].as_array().into_iter().flatten().filter(|row| picked.as_array().is_none_or(|picked| picked.contains(&row["id"]))).map(|row| json!({
            "id": row["id"], "title": row["title"], "made": true, "open": format!("skill:{}", row["id"].as_str().unwrap_or_default()),
        })).collect();
        kept["words"] = json!(format!("{} added. Every agent uses them from its next message.", made.len()));
        kept["rows"] = json!(made);
    } else if added && proposal["rows"].is_array() {
        let made: Vec<Value> = proposal["rows"].as_array().into_iter().flatten().filter(|row| picked.as_array().is_none_or(|picked| row["made"] == true || picked.contains(&row["id"]))).map(|row| {
            let id = row["id"].as_str().unwrap_or_default();
            json!({ "id": id, "title": edited.get(format!("{id}/name")).unwrap_or(&row["title"]), "look": row["look"], "words": "Created. It’s starting on its job.", "small": row["small"].as_str().and_then(|when| when.split_once("then ")).map(|(_, when)| when[..1].to_uppercase() + &when[1..]), "made": true, "open": format!("bot:{id}") })
        }).collect();
        kept["title"] = json!(format!("{} bots created", made.len()));
        kept["changes"] = json!([]);
        kept["words"] = json!("Created. They’re starting on their jobs.");
        kept["rows"] = json!(made);
    } else if added && proposal["accept"] == "Change Job" {
        // (As its box keeps it: asked in the card's own words, with both jobs.)
        for part in ["title", "line"] { kept[part] = ask["shown"][part].clone(); }
        kept["words"] = json!("Job changed");
        kept["open"] = json!("bot:bot_scout");
    } else if added && proposal["kind"] == "bot" {
        kept["changes"] = json!([]);
        kept["line"] = json!("Every Monday at 09:00, on studio-mini");
        kept["words"] = json!("Created.");
        kept["open"] = json!("bot:bot_digest");
    } else if added {
        kept["words"] = json!(format!("{}. Every agent uses it from its next message.", match proposal["accept"].as_str() { Some("Turn On") => "Turned on", Some("Restore") => "Restored", _ if new => "Added", _ => "Saved" }));
        kept["open"] = json!("skill:release-checklist");
    } else {
        kept["words"] = json!(if proposal["accept"] == "Remove" { "Kept" } else if proposal["accept"] == "Turn On" { "Stays off" } else if proposal["accept"] == "Restore" { "Not restored" } else if proposal["kind"] == "service" { "Not added" } else if proposal["destructive"] == true { "Not deleted" } else if proposal["kind"] == "bot" { "Not created" } else if new { "Not added" } else { "Not saved" });
        kept["again"] = json!("Show Again");
    }
    kept
}

/// A skill of the person's to fix by hand: what `texts` say, as it is now.
fn by_hand(session: &str, title: &str, from: Option<&str>, texts: Vec<Value>) -> Value {
    let line = from.map_or_else(|| "Your skill".to_owned(), |from| format!("Skill by {from}"));
    let mut card = json!({
        "id": "prp_release", "session": session, "kind": "other", "posted": true, "dismiss": true, "title": title,
        "message": format!("{line}\n\nTo answer this, open the conversation in an up-to-date Kuvo."),
        "proposal": { "kind": "skill", "version": "1.a", "line": line, "accept": "Save", "destructive": false, "changes": texts, "byHand": "Changed by you" }
    });
    if let Some(from) = from {
        card["proposal"]["warning"] = json!(format!("Saves as your own copy. Updates by {from} stop."));
    }
    card
}

impl State {
    /// New Skill's chat, or `skill`'s to change: `{draft, session?}`, its card waiting there.
    pub(super) fn skill_chat(&mut self, skill: Option<&str>) -> (u16, Value) {
        let Some(skill) = skill else { return (200, json!({ "draft": "Write a skill for " })) };
        let Some((title, used, instructions, from)) = self.marketplace.skill_written(skill) else {
            return (409, json!({ "message": format!("There’s no skill {skill} here any more.") }));
        };
        let session = self.id("ses_new");
        let now = super::now_ms();
        self.sessions.insert(session.clone(), json!({ "kind": "chat", "title": format!("Change {title}"), "directory": format!("{}/.kuvo-code/chats", super::HOME), "created": now, "updated": now }));
        self.models.insert(session.clone(), json!({ "providerID": "anthropic", "id": "claude-opus-5-5", "variant": "high" }));
        self.messages.insert(session.clone(), Vec::new());
        let card = by_hand(&session, &title, from.as_deref(), vec![field("name", "Name", "title", &title), field("description", "Used when", "text", &used), field("instructions", "Instructions", "markdown", &instructions)]);
        self.asks.insert(session.clone(), vec![super::shown::complete(&session, 0, card)]);
        self.list_changed();
        (200, json!({ "draft": format!("Change the skill {skill} so that "), "session": session, "title": title, "chat": format!("Change {title}") }))
    }

    /// The answer to a proposal's card, as its box takes it; none: `ask` isn't one.
    pub(super) fn proposal_answered(&mut self, session: &str, ask: &str, body: &Value) -> Option<(u16, Value)> {
        let open = self.asks.get(session).and_then(|asks| asks.iter().position(|each| each["id"] == ask && each["proposal"].is_object()));
        if body["answer"] == "again" {
            let card = self.proposals_kept.remove(ask)?;
            self.asks.entry(session.to_owned()).or_default().push(card);
            self.told(session, Followed::Asks);
            return Some((200, json!({})));
        }
        if ask == SUGGESTION {
            return Some(self.suggestion_pressed(session, &body["answer"]));
        }
        if body["answer"] == "undo" {
            return Some(self.taken_back(session, ask));
        }
        let at = open?;
        if let Some((status, words, field)) = self.proposal_refused.take() {
            let mut why = json!({ "message": words });
            if let Some(field) = field { why["field"] = json!(field); }
            return Some((status, why));
        }
        let card = self.asks.get_mut(session).expect("its asks").remove(at);
        let kept = record(&card, body["answer"] == "once", &body["edited"], &body["picked"]);
        self.proposals_kept.insert(ask.to_owned(), card);
        let id = self.id("msg");
        let mut message = user(&id, super::now_ms(), "[The user answered]");
        message["metadata"]["kuvo"] = json!({ "note": { "from": "Your answer", "line": kept["words"] }, "answer": { "ask": ask, "asked": 0 }, "proposal": kept });
        self.messages.entry(session.to_owned()).or_default().push(message);
        self.told(session, Followed::Asks);
        Some((200, json!({})))
    }

    /// A suggested bot is put on its card, or the person says no to it, or takes that back.
    fn suggestion_pressed(&mut self, session: &str, answer: &Value) -> (u16, Value) {
        let undos = self.undos.entry(session.to_owned()).or_default();
        let Some(at) = undos.iter().position(|undo| undo["id"] == SUGGESTION) else {
            return (404, json!({ "message": "It isn’t here any more." }));
        };
        if answer == "show" {
            undos.remove(at);
            let card = super::shown::complete(session, 0, ask(Proposal::Bot, session));
            self.asks.entry(session.to_owned()).or_default().push(card);
        } else {
            undos[at] = if answer == "restore" { json!({ "id": SUGGESTION }) } else { json!({ "id": SUGGESTION, "past": "Kuvo won’t suggest this again", "undo": "Undo" }) };
        }
        self.told(session, Followed::Asks);
        (200, json!({}))
    }

    /// A bot's job taken back: its chat keeps that it was, and nobody is woken by it.
    fn job_taken_back(&mut self, session: &str, ask: &str, bot: &str, was: &str) -> (u16, Value) {
        self.bots.set_job(bot, was);
        let id = self.id("msg");
        self.messages.entry(session.to_owned()).or_default().push(json!({ "type": "synthetic", "id": id, "time": { "created": super::now_ms() }, "text": "You undid the change to Mira’s job.",
            "metadata": { "kuvo": { "notice": true, "proposal": { "id": ask, "kind": "bot", "title": "Mira", "words": "Job is as it was", "undone": true, "open": format!("bot:{bot}"), "changes": [] } } } }));
        // (What came before it stands as it stood then.)
        for undo in self.undos.get_mut(session).into_iter().flatten() {
            if self.jobs_before.contains_key(undo["id"].as_str().unwrap_or_default()) { undo.as_object_mut().expect("one").remove("past"); }
        }
        self.told(session, Followed::Asks);
        (200, json!({}))
    }

    /// An agent's change taken back: it's as it was, and its conversation says so.
    fn taken_back(&mut self, session: &str, ask: &str) -> (u16, Value) {
        let undos = self.undos.entry(session.to_owned()).or_default();
        let Some(at) = undos.iter().position(|undo| undo["id"] == ask) else {
            return (404, json!({ "message": "This was undone already, or it’s too long ago." }));
        };
        if undos[at].get("past").is_some() {
            return (409, json!({ "message": "It was changed again since, so it can’t be undone here." }));
        }
        undos.remove(at);
        if let Some((bot, was)) = self.jobs_before.remove(ask) {
            return self.job_taken_back(session, ask, &bot, &was);
        }
        let line = change_lines().into_iter().find(|line| line["id"] == ask).expect("its line");
        let words = match ask { "prp_model" => "Uses Opus 5.6 again", _ => "No longer paused" };
        let kept = json!({ "id": ask, "kind": "bot", "title": line["title"], "look": line["look"], "words": words, "undone": true, "open": line["open"], "changes": [] });
        let id = self.id("msg");
        let mut message = user(&id, super::now_ms(), "[The user answered]");
        message["metadata"]["kuvo"] = json!({ "note": { "from": "Your answer", "line": words }, "answer": { "ask": ask, "asked": 0 }, "proposal": kept });
        self.messages.entry(session.to_owned()).or_default().push(message);
        self.told(session, Followed::Asks);
        (200, json!({}))
    }
}

/// A change of a bot's job as its box marks it: a line as it is, or what of it went and what came.
pub type JobLine = (&'static str, &'static str, &'static str, &'static str);

/// A bot's changed job as its step carries it: what in a few words, and the job with that marked.
pub fn job_line(id: &str, bot: (&str, &str), words: &str, says: Option<&str>, at: f64, lines: &[JobLine]) -> Value {
    let marked: Vec<Value> = lines.iter().map(|(before, went, came, after)| if went.is_empty() && came.is_empty() { json!({ "kind": "same", "text": before }) } else {
        let runs: Vec<Value> = [(" ", before), ("-", went), ("+", came), (" ", after)].iter().filter(|(_, text)| !text.is_empty()).map(|(mark, text)| json!({ "t": mark, "text": text })).collect();
        json!({ "kind": "changed", "runs": runs })
    }).collect();
    let mut line = json!({ "id": id, "kind": "bot", "title": bot.1, "look": { "color": "sky", "shape": "round", "face": "calm" }, "words": words, "undo": "Undo", "at": at, "open": format!("bot:{}", bot.0),
        "changes": [{ "key": "job", "title": "Job", "style": "diff", "patch": "", "marked": marked }] });
    if let Some(says) = says { line["line"] = json!(says); }
    line
}

/// The job before such a change (`before`), or after it.
pub fn job_text(lines: &[JobLine], before: bool) -> String {
    lines.iter().map(|(start, went, came, after)| format!("{start}{}{after}", if before { went } else { came })).collect::<Vec<_>>().join("\n")
}

const LINES: [JobLine; 2] = [
    ("Go through the new messages every morning.", "", "", ""),
    ("Sum up each one in a ", "paragraph", "line", "."),
];

/// What an agent changed at once about two bots, as its steps carry it.
pub fn change_lines() -> Vec<Value> {
    let mira = json!({ "color": "sky", "shape": "round", "face": "calm" });
    let scout = json!({ "color": "amber", "shape": "gem", "face": "calm" });
    let line = |id: &str, title: &str, look: &Value, words: &str, undo: &str, changes: Value| json!({
        "id": id, "kind": "bot", "title": title, "look": look, "words": words, "undo": undo, "open": format!("bot:bot_{}", title.to_lowercase()), "changes": changes,
    });
    vec![
        line("prp_model", "Mira", &mira, "Now uses Sonnet 5.6", "Undo", json!([])),
        job_line("prp_job", ("bot_mira", "Mira"), "Mira’s job changed", Some("A line for each message"), 0., &LINES),
        line("prp_pause", "Scout", &scout, "Paused. It won’t start by itself.", "Resume", json!([])),
    ]
}

const SUGGESTION: &str = "prp_suggest";

impl StandIn {
    /// `session` as a chat whose agent answered, and suggests a bot in a line under that.
    pub fn suggested_bot(&self, session: &str, now: f64) {
        let line = json!({
            "id": SUGGESTION, "kind": "bot", "title": "A bot could do this", "look": { "color": "sky", "shape": "pebble", "face": "calm" },
            "words": "You’ve asked this three Mondays in a row. It could be ready at 9:00.", "undo": "No, Thanks", "show": "Show Me", "changes": [],
        });
        let mut state = self.state();
        state.undos.insert(session.to_owned(), vec![json!({ "id": SUGGESTION })]);
        state.messages.insert(session.to_owned(), vec![
            user("msg_suggest_u", now - 90_000., "What changed in our repositories last week?"),
            json!({ "type": "assistant", "id": "msg_suggest_a", "time": { "created": now - 88_000., "completed": now - 30_000. }, "agent": "build", "finish": "stop", "content": [
                { "type": "text", "text": "Customers can now pay with a saved card, and two checkout errors are fixed. The search page loads twice as fast." },
                { "type": "tool", "id": "call_suggest", "name": "kuvo_bot_propose", "state": { "status": "completed", "input": {}, "content": [] }, "changed": [line] },
            ] }),
            json!({ "type": "idle", "id": "msg_suggest_i", "time": { "created": now - 30_000. }, "outcome": "succeeded" }),
        ]);
        state.asks.remove(session);
        state.told(session, Followed::Asks);
    }

    /// The open proposal of `session` ends by itself, as its box ends one left for three days, and the
    /// chat goes on.
    pub fn offer_left(&self, session: &str, now: f64) {
        let mut state = self.state();
        let card = state.asks.get_mut(session).expect("its asks").remove(0);
        let mut kept = record(&card, false, &Value::Null, &Value::Null);
        kept["words"] = json!("Not added: no answer in 3 days");
        state.proposals_kept.insert(card["id"].as_str().expect("its id").to_owned(), card);
        state.messages.entry(session.to_owned()).or_default().push(json!({ "type": "synthetic", "id": "msg_skill_left", "time": { "created": now - 20_000. },
            "text": "Release checklist: not added, no answer in 3 days.", "metadata": { "kuvo": { "notice": true, "proposal": kept } } }));
        state.told(session, Followed::Asks);
    }

    /// The bot its card made is there, with how its first work goes (`words`, `state`, `result`).
    pub fn digest_works(&self, first: Value, now: f64) {
        let mut state = self.state();
        let look = json!({ "color": "sky", "shape": "pebble", "face": "calm" });
        state.bots.bots.retain(|bot| bot["id"] != "bot_digest");
        let mut bot = super::bot_import::made_bot("bot_digest", "Digest", look, DIGEST, now);
        bot["first"] = first;
        state.bots.bots.push(bot);
        state.sync_bots();
    }

    /// The three bots of a team are there, on their first work.
    pub fn team_works(&self, now: f64) {
        let firsts = [
            json!({ "state": "done", "words": "Its first work is done.", "result": "Customers can now pay with a saved card, and two checkout errors are fixed." }),
            json!({ "state": "working", "words": "Created. It’s on its first work." }),
            json!({ "state": "stopped", "words": "Created, but its first work stopped. Its chat says why." }),
        ];
        let card = ask(Proposal::BotTeam, "");
        let mut state = self.state();
        for (row, first) in card["proposal"]["rows"].as_array().expect("its rows").iter().zip(firsts) {
            let mut bot = super::bot_import::made_bot(row["id"].as_str().expect("its id"), row["title"].as_str().expect("its name"), row["look"].clone(), row["words"].as_str().expect("its job"), now);
            bot["first"] = first;
            state.bots.bots.push(bot);
        }
        state.sync_bots();
    }

    /// `session` as a chat in which its agent proposed `which`, and it waits.
    pub fn proposing(&self, session: &str, which: Proposal, now: f64) {
        let (asked, said) = match which {
            Proposal::New => ("Every release I tell you the same five things. Make a skill of it, so I don't have to.", "I went through our last three releases and wrote down what you asked for each time. The first list is for before the build, the second for after it."),
            Proposal::Change | Proposal::Since => ("Last time you pushed the tag yourself. And 5% is too much, make it 2.", "Both are in the skill now, once you save it."),
            Proposal::Theirs => ("The design skill keeps inventing colors. Ours are in theme.css.", "It tells agents to pick an accent color. I'd have it use yours instead."),
            Proposal::ByHand => ("I want to fix a line in the release skill myself.", "Here it is."),
            Proposal::Setting => ("Stop asking me about every edit in new sessions.", "That's one setting."),
            Proposal::Bot | Proposal::BotCutShort => ("Every Monday morning, tell me what changed in our repositories", "None of your bots does this yet, so I'd make a new one."),
            Proposal::BotHeld => ("Make it Fridays at 16:00, and shorter", "None of your bots does this yet, so I'd make a new one."),
            Proposal::BotChanged => ("Make it Fridays at 16:00, and shorter", "Fridays at 16:00, five lines at most."),
            Proposal::BotTeam | Proposal::BotTeamPart => ("Make me a team that looks after our repositories", "Three would cover it: one for what changed, one for reviews and one for packages."),
            Proposal::BotJob => ("I keep missing failed tests in Scout’s posts.", "Scout could put them in your Work Queue instead."),
            Proposal::BotDelete => ("Delete Scout", "You can also pause it, and it stays."),
            Proposal::SkillFrom => ("Add the release notes skill from rivertown/skills", "It’s one skill with a small script. Have a look at it first."),
            Proposal::SkillsFrom => ("Add the skills from rivertown/skills", "There are three. Leave out what you don’t want."),
            Proposal::SkillUpdate => ("Update my release notes skill", "The new version changes one line."),
            Proposal::SkillTurnOn => ("Turn the release notes skill on again", "It’s off on this Mac."),
            Proposal::SkillRestore => ("I deleted my release notes skill by mistake", "It’s still in Recently Deleted."),
            Proposal::ServiceConnect => ("Connect Linear", "It’s in Kuvo’s list, so you only sign in."),
            Proposal::ServiceSignIn => ("Which issues are assigned to me in Linear?", "Linear isn’t signed in on this Mac yet."),
            Proposal::ServiceKey => ("Add the MCP server at search.example.com/mcp", "It wants a key."),
            Proposal::ServiceOpen => ("Add the MCP server at tides.example.com/mcp", "It answers, and needs no sign-in."),
            Proposal::ServiceCommand | Proposal::ServiceAway => ("Add the postgres MCP server from its README", "The README runs it with npx, read only."),
            Proposal::ServiceTurnOn => ("Turn Linear on again", "You decide that one."),
            Proposal::ServiceTurnOff => ("Don’t use Linear on this Mac for now", "It stays signed in, so you can turn it on again any time."),
            Proposal::ServiceRemove => ("Remove Linear", "You can also only turn it off here."),
            Proposal::Move | Proposal::MoveAway => ("Move the checkout tests session to the studio-mini, I'm closing this laptop.", "It can go now. Nothing runs in it."),
            Proposal::SettingAway | Proposal::SettingSince => ("Lab’s disk is almost full. Can its worktrees go somewhere else?", "Its second disk has room. You decide that one."),
            Proposal::Report | Proposal::ReportPlain => ("Checkout tests keeps saying Codex isn’t signed in. Send them a bug report with the logs.", "I wrote down what happened."),
            Proposal::SettingDelete | Proposal::SettingGone => ("The disk is almost full. What can go?", "Your archived sessions take 4.2 GB."),
        };
        let mut state = self.state();
        state.messages.insert(session.to_owned(), vec![
            user("msg_skill_u", now - 90_000., asked),
            json!({ "type": "assistant", "id": "msg_skill_a", "time": { "created": now - 88_000., "completed": now - 30_000. }, "agent": "build", "finish": "stop", "content": [{ "type": "text", "text": said }] }),
            json!({ "type": "idle", "id": "msg_skill_i", "time": { "created": now - 30_000. }, "outcome": "succeeded" }),
        ]);
        state.asks.insert(session.to_owned(), vec![super::shown::complete(session, 0, ask(which, session))]);
        state.told(session, Followed::Asks);
    }

    /// `session` as a chat whose agent changed two of the bots at once, a line each. `past`: the job
    /// was changed again since.
    pub fn changed_bots(&self, session: &str, past: bool, now: f64) {
        let lines = change_lines();
        let step = |id: &str, lines: &[Value]| json!({ "type": "tool", "id": id, "name": "kuvo_bot_change", "state": { "status": "completed", "input": {}, "content": [] }, "changed": lines });
        let mut state = self.state();
        state.jobs_before.insert("prp_job".into(), ("bot_mira".into(), job_text(&LINES, true)));
        state.bots.set_job("bot_mira", &if past { "Something else.".to_owned() } else { job_text(&LINES, false) });
        state.undos.insert(session.to_owned(), lines.iter().map(|line| {
            let mut undo = json!({ "id": line["id"] });
            if past && line["id"] == "prp_job" { undo["past"] = json!("Job was changed again since"); }
            undo
        }).collect());
        state.messages.insert(session.to_owned(), vec![
            user("msg_change_u", now - 90_000., "Mira can use Sonnet, and a line per message is enough. Scout can rest until January."),
            json!({ "type": "assistant", "id": "msg_change_a", "time": { "created": now - 88_000., "completed": now - 30_000. }, "agent": "build", "finish": "stop", "content": [
                step("call_mira", &lines[..2]), step("call_scout", &lines[2..]),
                { "type": "text", "text": "Both are done. Scout’s Monday wake-up waits until you resume it." },
            ] }),
            json!({ "type": "idle", "id": "msg_change_i", "time": { "created": now - 30_000. }, "outcome": "succeeded" }),
        ]);
        state.asks.remove(session);
        state.told(session, Followed::Asks);
    }

    /// `bot` changed its own job, in a step after what's said in its chat: the change before it can't
    /// be undone any more.
    pub fn changed_job(&self, session: &str, bot: (&str, &str), id: &str, says: Option<&str>, lines: &[JobLine], at: f64) {
        self.changed_job_in_steps(session, bot, &[(id, says, lines)], at);
    }

    /// The same several times in one turn, a step each.
    pub fn changed_job_in_steps(&self, session: &str, bot: (&str, &str), changes: &[(&str, Option<&str>, &[JobLine])], at: f64) {
        let mut state = self.state();
        let mut content = Vec::new();
        for (id, says, lines) in changes {
            state.jobs_before.insert((*id).to_owned(), (bot.0.to_owned(), job_text(lines, true)));
            state.bots.set_job(bot.0, &job_text(lines, false));
            let undos = state.undos.entry(session.to_owned()).or_default();
            for undo in undos.iter_mut() { undo["past"] = json!("Job was changed again since"); }
            undos.push(json!({ "id": id }));
            content.push(json!({ "type": "tool", "id": format!("call_{id}"), "name": "kuvo_set_job", "state": { "status": "completed", "input": {}, "content": [] }, "changed": [job_line(id, bot, "Job changed", *says, at, lines)] }));
        }
        content.push(json!({ "type": "text", "text": "From now on I keep to that." }));
        let id = changes[0].0;
        state.messages.entry(session.to_owned()).or_default().extend([
            json!({ "type": "assistant", "id": format!("msg_{id}_a"), "time": { "created": at, "completed": at + 1. }, "agent": "build", "finish": "stop", "content": content }),
            json!({ "type": "idle", "id": format!("msg_{id}_i"), "time": { "created": at + 2. }, "outcome": "succeeded" }),
        ]);
        state.told(session, Followed::Asks);
    }

    /// The person writes `bot`'s job themselves.
    pub fn write_job(&self, session: &str, bot: &str, job: &str) {
        let mut state = self.state();
        state.bots.set_job(bot, job);
        for undo in state.undos.get_mut(session).into_iter().flatten() { undo["past"] = json!("Job was changed again since"); }
        state.told(session, Followed::Asks);
    }

    /// `session` as a chat whose agent turned a skill and a service off and deleted another skill,
    /// each done at once.
    pub fn changed_market(&self, session: &str, now: f64) {
        let line = |id: &str, kind: &str, title: &str, words: &str, open: Option<&str>| {
            let mut line = json!({ "id": id, "kind": kind, "title": title, "words": words, "undo": "Undo", "changes": [] });
            if let Some(open) = open { line["open"] = json!(open); }
            line
        };
        let lines = [
            line("prp_off", "skill", "Release notes", "Turned off on this Mac", Some("skill:release-notes")),
            line("prp_gone", "skill", "Old checklist", "Deleted. You can restore it for 30 days.", None),
            line("prp_service", "service", "Tide Tables", "Turned off on this Mac", Some("service:tides")),
        ];
        let step = |id: &str, tool: &str, lines: &[Value]| json!({ "type": "tool", "id": id, "name": format!("kuvo_{tool}"), "state": { "status": "completed", "input": {}, "content": [] }, "changed": lines });
        let mut state = self.state();
        state.undos.insert(session.to_owned(), lines.iter().map(|line| json!({ "id": line["id"] })).collect());
        state.messages.insert(session.to_owned(), vec![
            user("msg_market_u", now - 90_000., "Clean up a bit: no release notes skill and no tides here, and delete the old checklist."),
            json!({ "type": "assistant", "id": "msg_market_a", "time": { "created": now - 88_000., "completed": now - 30_000. }, "agent": "build", "finish": "stop", "content": [
                step("call_skill", "skill_change", &lines[..2]), step("call_service", "service_change", &lines[2..]),
                { "type": "text", "text": "Done. The other two are off only on this Mac." },
            ] }),
            json!({ "type": "idle", "id": "msg_market_i", "time": { "created": now - 30_000. }, "outcome": "succeeded" }),
        ]);
        state.asks.remove(session);
        state.told(session, Followed::Asks);
    }

    /// `session` as a chat whose agent changed the app's look here and a setting of another
    /// computer after one request: a call each, one after another.
    pub fn changed_settings(&self, session: &str, now: f64) {
        let line = |id: &str, title: &str, words: &str| json!({ "id": id, "kind": "setting", "title": title, "words": words, "undo": "Undo", "changes": [] });
        let lines = [
            line("prp_look", "General › Light or dark", "Changed to Dark on MacBook Pro"),
            line("prp_sound", "Notifications › Play a sound", "Turned off on MacBook Pro"),
            line("prp_awake", "Overview › Stay awake while agents work", "Turned on on Lab"),
        ];
        let mut state = self.state();
        state.undos.insert(session.to_owned(), lines.iter().map(|line| json!({ "id": line["id"] })).collect());
        let mut content: Vec<Value> = vec![json!({ "type": "tool", "id": "call_read", "name": "kuvo_settings_read", "state": { "status": "completed", "input": { "page": "app" }, "content": [] } })];
        content.extend(lines.iter().map(|line| json!({ "type": "tool", "id": format!("call_{}", line["id"].as_str().unwrap_or_default()), "name": "kuvo_settings_change", "title": "Changed Kuvo's settings", "state": { "status": "completed", "input": {}, "content": [] }, "changed": [line] })));
        content.push(json!({ "type": "text", "text": "It’s dark and quiet here now, and Lab stays awake while its agents work." }));
        state.messages.insert(session.to_owned(), vec![
            user("msg_settings_u", now - 90_000., "Dark and no sounds here please, and keep Lab awake while agents work there."),
            json!({ "type": "assistant", "id": "msg_settings_a", "time": { "created": now - 88_000., "completed": now - 30_000. }, "agent": "build", "finish": "stop", "content": content }),
            json!({ "type": "idle", "id": "msg_settings_i", "time": { "created": now - 30_000. }, "outcome": "succeeded" }),
        ]);
        state.asks.remove(session);
        state.told(session, Followed::Asks);
    }

    /// The next answer to a proposal is turned down in these words, said of one of its texts
    /// where there's a `field`.
    pub fn refuse_proposal(&self, status: u16, words: &str, field: Option<&str>) {
        self.state().proposal_refused = Some((status, words.to_owned(), field.map(str::to_owned)));
    }
}
