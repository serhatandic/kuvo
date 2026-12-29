//! A bot's own chat in each of its states (`bot-chat-<state>`), and the same stretch in a session
//! beside it (`bot-chat-session`).

use std::path::Path;
use std::time::{Duration, Instant};

use gpui::{AnyWindowHandle, AppContext as _, Context, HeadlessAppContext, px, size};
use kuvo::Workspace;
use kuvo::area::Area;
use kuvo::entries::Entry;
use kuvo::stand_in::{Replies, StandIn, proposals::{JobLine, job_line, job_text}};
use kuvo_box::{BoxClient, Conversation, ConversationUpdate, Where};
use kuvo_ui::{Appearance, Theme};
use serde_json::{Value, json};

use super::NOW;

const LONG: &str = "Yes, and there are two ways to do it. I'd take the first.\n\nToday every computer asks GitHub by itself, without the sign-in it may already have. GitHub allows 60 such requests an hour, so a computer with many skills runs out.\n\n### Use the sign-in that's already there\n\nMost computers have one for `git`. With it the limit is 5,000 an hour, and nobody has to do anything. Nothing is copied: each computer uses its own.\n\n### Ask once, share the answer\n\nThe main computer asks and tells the others. That's fewer requests, but a computer that's offline when the answer comes has an old list, and we'd have to say so on screen.\n\nI'd build the first now. The second only helps people with more than ten computers, and we have two of those.";
const CODE: &str = "The page is refused because `lastReply` isn't in its list of allowed fields. This is the whole fix:\n\n```rust\nconst PAGE_FIELDS: &[&str] = &[\n    \"id\", \"name\", \"sessions\", \"commands\", \"queue\",\n    \"lastReply\", // beta.102 and newer send it with every bot page they answer\n];\n```\n\n| Computer | Version | Page loads | After the fix |\n| --- | --- | --- | --- |\n| Studio | beta.102 | No | Yes |\n| devbox | beta.102 | No | Yes |\n| Office PC | beta.101 | Yes | Yes |";

/// Why an agent refused, longer than any line, with a link no line can hold.
const REFUSED: &str = "This request was refused because it may break the provider's usage policy. If you think that's a mistake, change what you asked and try again, start a new session, or read how requests are checked before they reach the model: https://example.com/help/requests/how-requests-are-checked-before-they-reach-the-model/and-what-you-can-do-when-one-of-yours-was-refused-by-mistake?reference=a1b2c3d4e5f60718293a4b5c6d7e8f90";

/// Each state, and how wide its window is.
const STATES: [(&str, f32); 56] = [
    ("job", 1080.), ("job-panel", 1440.), ("job-undone", 1440.), ("job-since", 1440.), ("job-since-narrow", 1200.), ("job-several", 1080.), ("job-narrow", 440.),
    ("empty", 1080.), ("working", 1080.), ("working-said", 1080.), ("working-quiet", 1080.), ("own-turn", 1080.), ("own-turn-narrow", 720.), ("own-turn-asked", 1080.), ("own-turn-card", 1080.),
    ("own-turn-wide", 1280.), ("own-turn-wide-asked", 1280.), ("own-turn-wake", 1080.), ("own-turn-long", 1080.), ("own-turn-long-narrow", 440.), ("own-turn-only", 1080.), ("own-turn-group", 1080.), ("own-turn-empty", 1080.), ("short", 1080.), ("pointed", 1080.), ("keyboard", 1080.), ("long", 1080.), ("code", 1080.),
    ("morning", 1080.), ("morning-narrow", 440.), ("asks", 1080.), ("late", 1080.), ("nothing-new", 1080.), ("unread", 1080.),
    ("turns", 1080.), ("error", 1080.), ("failed", 1080.), ("failed-step", 1080.), ("stopped", 1080.), ("card", 1080.), ("answered", 1080.),
    ("group-working", 1080.), ("groups", 1080.), ("groups-narrow", 440.), ("group-result", 1080.),
    ("narrow", 440.), ("code-narrow", 440.), ("session", 1080.),
    ("refused", 1080.), ("refused-narrow", 440.), ("refused-session", 1080.), ("refused-session-narrow", 440.),
    ("ended-long", 1080.), ("ended-long-session", 1080.), ("ended-long-session-narrow", 440.), ("failed-session", 1080.),
];

/// A bot's job, and what one request changed of it.
const JOB: [JobLine; 23] = [
    ("Lead the website to its 2.0: keep the Work Queue in order, hand the work out, and tell Sam when it’s ready. Bugs come first, then what was agreed for 2.0. Keep going while Sam is away.", "", "", ""), ("", "", "", ""),
    ("The release: Sam tests each build and sends what they find. Finish what’s started rather than cut the list to be sooner.", "", "", ""), ("", "", "", ""),
    ("Pace: at most ", "3 sessions", "1 session", " at once on the Claude plan, and beside that 3 on Copilot. Claude Opus 5.6 on "), ("", "", "", ""),
    ("Whatever Sam asks for goes into the next release, unless they say otherwise. Work that needs Sam’s pick on drafts goes first, so they can pick in the evening and the build runs overnight.", "", "", ""), ("", "", "", ""),
    ("Only on Sam’s word: a release, a new domain, deleting branches, and design decisions. Merges and fixes to what’s live are yours.", "", "", ""), ("", "", "", ""),
    ("When something is being reworked, its older version isn’t fixed any more.", "", "", ""), ("", "", "", ""),
    ("Read the reports from everyone who tried the latest build. Group reports of the same problem together and keep the steps that worked for each person.", "", "", ""), ("", "", "", ""),
    ("For a problem that happens on one computer, record the operating system, the browser and the window size. Check the same page on a phone.", "", "", ""), ("", "", "", ""),
    ("Keep the person who reported a problem in the loop. When a fix is ready, tell them where to try it and what to look for.", "", "", ""), ("", "", "", ""),
    ("Before a release, walk through the changes with a new account and an older one. Check the pages that visitors can use without signing in, too.", "", "", ""), ("", "", "", ""),
    ("Keep a short list of what changed for the people using the site. Link each entry to the page where they can try it.", "", "", ""), ("", "", "", ""),
    ("Every evening, say in a few lines what’s done, what’s next and what waits for Sam.", "", "", ""),
];
const ASKED: &str = "go easy on the claude plan now (1 slot). also switch worker sessions to medium thinking from now on.";

/// The job as its step carries it, the second thing it changed on the same line as the first.
fn job_changed(id: &str, says: Option<&str>) -> Value {
    let mut line = job_line(id, ("bot_mira", "Mira"), "Job changed", says, at(8.), &JOB);
    let runs = line["changes"][0]["marked"][4]["runs"].as_array_mut().expect("its runs");
    runs.extend([json!({ "t": "-", "text": "high" }), json!({ "t": "+", "text": "medium" }), json!({ "t": " ", "text": " is the default for the work it hands out." })]);
    line
}

/// That job, before the change or after it.
fn job_now(before: bool) -> String {
    let mut lines: Vec<String> = job_text(&JOB, before).lines().map(str::to_owned).collect();
    lines[4].push_str(if before { "high is the default for the work it hands out." } else { "medium is the default for the work it hands out." });
    lines.join("\n")
}

fn set_job(id: &str, says: Option<&str>) -> Value {
    json!({ "type": "tool", "id": format!("t_{id}"), "name": "kuvo_set_job", "state": { "status": "completed", "input": {}, "content": [words("ok")] }, "changed": [job_changed(id, says)] })
}

fn job(state: &str) -> Vec<Value> {
    let mut all = vec![
        you("bc_w", 52., "did the usage card fix make it in?"),
        bot("bc_z", 51., vec![words("It's on main. A reset that's being counted again now says **Checking how many resets are left**, instead of looking like zero.")]), over("bc_y", 50.),
        you("bc_u", 8.5, ASKED),
        bot("bc_a", 8., vec![set_job("prp_job", Some("1 session at a time on the Claude plan, workers on medium")),
            words("From now on one session at a time runs on the Claude plan. Two are at work there: the usage card finishes first, and the drafts wait until it's through.")]),
        over("bc_i", 7.7),
    ];
    if state == "job-several" {
        all.extend([
            you("bc_v", 6., "and write to me only when something needs me. no evening summary either"),
            bot("bc_b", 5., vec![set_job("prp_later", Some("Writes only when something needs you")), set_job("prp_last", None), words("Both are in. You hear from me when something needs you.")]),
            over("bc_j", 4.8),
        ]);
    }
    if state == "job-since-narrow" {
        // (A second place, so the arrows are there too.)
        all[4]["content"][0]["changed"][0]["changes"][0]["marked"][22] = json!({ "kind": "changed", "runs": [{ "t": "-", "text": "Every evening" }, { "t": "+", "text": "Every Friday" }, { "t": " ", "text": ", say in a few lines what’s done, what’s next and what waits for Sam." }] });
    }
    if state == "job-undone" {
        all.push(json!({ "type": "synthetic", "id": "bc_o", "time": { "created": at(2.) }, "text": "You undid the change to Mira’s job.", "metadata": { "kuvo": { "notice": true,
            "proposal": { "id": "prp_job", "kind": "bot", "title": "Mira", "words": "Job is as it was", "undone": true, "open": "bot:bot_mira", "changes": [] } } } }));
    }
    all
}

fn at(minutes: f64) -> f64 {
    NOW - minutes * 60_000.
}

fn words(text: &str) -> Value {
    json!({ "type": "text", "text": text })
}

fn ran(id: &str, command: &str) -> Value {
    json!({ "type": "tool", "id": id, "name": "shell", "state": { "status": "completed", "input": { "command": command }, "content": [words("ok")] } })
}

fn read(id: &str, file: &str) -> Value {
    json!({ "type": "tool", "id": id, "name": "read", "state": { "status": "completed", "input": { "filePath": format!("/Users/sam/Projects/website/{file}") }, "content": [words("…")] } })
}

fn you(id: &str, minutes: f64, text: &str) -> Value {
    json!({ "type": "user", "id": id, "time": { "created": at(minutes) }, "text": text, "metadata": { "kuvo": { "person": true } } })
}

fn bot(id: &str, minutes: f64, content: Vec<Value>) -> Value {
    json!({ "type": "assistant", "id": id, "time": { "created": at(minutes), "completed": at(minutes - 0.3) }, "agent": "build", "finish": "stop", "content": content })
}

/// A step of a turn that goes on after it.
fn goes_on(id: &str, minutes: f64, content: Vec<Value>) -> Value {
    let mut step = bot(id, minutes, content);
    step["finish"] = json!("tool-calls");
    step
}

fn over(id: &str, minutes: f64) -> Value {
    json!({ "type": "idle", "id": id, "time": { "created": at(minutes) }, "outcome": "succeeded" })
}

/// What a step said goes in with the steps, as its box says.
fn in_steps(mut step: Value) -> Value {
    step["metadata"] = json!({ "kuvo": { "folded": [0] } });
    step
}

/// You ask for the night's work, and in the morning it's what you were told of it: nothing says how
/// many reports, checks and messages the bot had meanwhile.
fn morning() -> Vec<Value> {
    vec![
        you("bc_u", 604., "get tonight's fixes in and prepare the next beta. I'm off, back in the morning"),
        bot("bc_a", 603., vec![ran("t0", "git log"), words("I've started on the three fixes: your recording, the picker's refresh and the Activity counts. I'll come back when the beta is ready for you to sign, or if something stands in the way.")]),
        over("bc_i", 602.),
        bot("bc_b", 411., vec![words("**The tests caught a real bug, so the beta waits for its fix.** A bot's page can't load while one of its sessions waits on a question. It isn't in any beta you have. I've started on the fix.")]),
        over("bc_j", 410.),
        bot("bc_c", 188., vec![words("All three fixes and the one for the bot's page are in, and every test passes on both computers.")]),
        over("bc_k", 187.),
        bot("bc_d", 32., vec![words("**The beta is ready for you to sign.** It's on Studio, in Downloads. Once it's signed I put it out to the testers.")]),
        over("bc_l", 31.),
    ]
}

/// You ask, and it answers after four steps.
fn short() -> Vec<Value> {
    vec![
        you("bc_u", 12., "is the marketplace rework done?"),
        in_steps(goes_on("bc_a", 11.6, vec![words("I'm reading the session's last report."), read("t1", "notes/marketplace.md"), ran("t2", "git log --oneline -5")])),
        in_steps(goes_on("bc_b", 11.4, vec![words("It says the page compiles. I'm checking its tests."), ran("t3", "npm test -- marketplace"), read("t4", "src/marketplace/Page.tsx")])),
        bot("bc_c", 11., vec![words("Not yet. The app side of the new page compiles, and its tests run tonight, behind two other jobs. I'll look at the pictures before I merge it, so expect it tomorrow morning.")]),
        over("bc_i", 10.),
    ]
}

/// The group chats Mira has a part in, each as its computer last said it.
const GROUPS: [(&str, &str); 6] = [("beta", "0.8.0 on X"), ("price", "Pricing page"), ("docs", "Docs before the release"), ("keys", "Who holds the signing key"), ("names", "Names for the new theme"), ("site", "Website on small screens")];

fn group_chats() -> Vec<(String, &'static str, Value)> {
    let said = [
        json!({ "status": "Foreman is answering…" }),
        json!({ "status": "Waiting for VPS Manager on devbox", "waiting": true }),
        json!({ "state": "resting", "status": "", "end": "decided" }),
        json!({ "state": "resting", "status": "", "end": "open", "waitsForYou": 1 }),
        json!({ "state": "resting", "status": "", "end": "stopped" }),
        json!({ "state": "resting", "status": "", "attention": "Mira ended its turn without asking anyone." }),
    ];
    GROUPS.iter().zip(said).map(|((id, name), said)| (format!("group_chat_{id}"), *name, said)).collect()
}

/// A turn it's given in one of them, and what it writes for itself there.
fn in_group(n: usize, minutes: f64) -> Vec<Value> {
    let (id, name) = GROUPS[n];
    vec![
        json!({ "type": "user", "id": format!("bc_g{n}"), "time": { "created": at(minutes) }, "text": "[Group Chat] As leader, frame the points.",
            "metadata": { "kuvo": { "person": false, "note": { "from": "Group Chat", "line": name }, "groupTurn": { "groupChat": { "host": "keyA", "id": format!("group_chat_{id}") }, "name": name, "kind": "plan" } } } }),
        bot(&format!("bc_h{n}"), minutes - 0.2, vec![read("t1", "notes/plan.md"), words("I framed the points.")]),
        over(&format!("bc_o{n}"), minutes - 0.5),
    ]
}

fn groups(state: &str) -> Vec<Value> {
    let asked = || vec![you("bc_u", 64., "plan the 0.8.0 posts for X with Foreman, and tell me what you two decide"), bot("bc_a", 63., vec![ran("t0", "ls notes"), words("I've opened a group chat with Foreman about it. You'll have our plan here.")]), over("bc_i", 62.)];
    match state {
        "group-working" => {
            let mut all = asked();
            all.extend(in_group(0, 61.));
            all.pop();
            all
        }
        "group-result" => {
            let mut all = asked();
            all.extend(in_group(2, 61.));
            all.extend([
                bot("bc_t", 7., vec![words("We have the plan: three posts on release day, and the first one shows the new chat.\n\n- **Foreman** writes the drafts tonight.\n- **I** record the two clips tomorrow.\n\nOne thing is yours: whether the price goes in the first post. The group chat asks you there.")]),
                over("bc_v", 6.),
            ]);
            all
        }
        _ => {
            let mut all = asked();
            for n in 0..3 { all.extend(in_group(n, 60. - 3. * n as f64)); }
            all.extend([
                bot("bc_f", 29., vec![ran("t9", "ls dist"), words("**The beta is ready for you to sign.** All three fixes are in, and its tests pass on both computers.")]),
                over("bc_p", 28.),
            ]);
            for n in 3..6 { all.extend(in_group(n, 24. - 3. * n as f64)); }
            all
        }
    }
}

fn finished(state: &str) -> Vec<Value> {
    let ask = |text: &str, reply: &str| vec![you("bc_u", 12., text), bot("bc_a", 11., vec![read("t1", "src/skills/list.rs"), ran("t2", "git log --oneline -5"), words(reply)]), over("bc_i", 10.)];
    match state {
        "empty" | "own-turn-empty" => Vec::new(),
        // (The last thing in it is a group chat's line, which has no buttons under it.)
        "own-turn-group" => {
            let mut all: Vec<Value> = morning().into_iter().take(3).collect();
            all.extend(in_group(2, 20.));
            all
        }
        "group-working" | "groups" | "groups-narrow" | "group-result" => groups(state),
        "morning" | "morning-narrow" => morning(),
        // (Everything since was the bot's own.)
        "nothing-new" | "unread" | "working-quiet" | "own-turn" | "own-turn-narrow" | "own-turn-card" | "own-turn-wide" | "own-turn-wake" | "own-turn-long" | "own-turn-long-narrow" | "own-turn-only" => morning().into_iter().take(3).collect(),
        "asks" => {
            let mut all: Vec<Value> = morning().into_iter().take(3).collect();
            all.push(bot("bc_b", 11., vec![words("The picker's fix changes what a press on its name does: today it opens the menu, with the fix it renames. Tests can't settle that one.\n\nShould a press rename **(Recommended)**, or keep opening the menu? The other two fixes go on meanwhile.")]));
            all.push(over("bc_j", 10.));
            all
        }
        "late" => vec![
            you("bc_u", 64., "how many people installed the last beta, and does it crash less?"),
            bot("bc_a", 63., vec![words("I've started two sessions on it, one for the installs and one for the crash reports. I'll come back with both.")]),
            over("bc_i", 62.),
            bot("bc_b", 18., vec![words("**412 people installed it, and it crashes about a third as often.** 9 crashes in 3 days, down from 27. Seven of the nine are one bug on Linux, which is fixed on main.")]),
            over("bc_j", 17.),
        ],
        "long" => ask("can we stop hitting that GitHub limit?", LONG),
        "code" | "code-narrow" => ask("why don't the bot pages load?", CODE),
        "narrow" => morning().into_iter().take(5).collect(),
        // (The stretch from the picture: yours while it finished other work.)
        "turns" | "session" => vec![
            json!({ "type": "assistant", "id": "bc_a", "time": { "created": at(20.) }, "agent": "build", "finish": "tool-calls", "content": [ran("t1", "tail -60 merges.log"), ran("t2", "npm test -- settings"),
                words("Tonight's merges aren't what's failing. The two files that stop partway hit a known fault in how our tests handle Settings, and it dates from Dec 11.\n\nThe settings test I corrected earlier passes too.")] }),
            you("bc_u", 19., "other apps also use bubbles. This is a place where I am unsure of which direction to pursue. A session working on this from first principles might be helpful, then we could decide based on that workshop."),
            bot("bc_b", 18., vec![ran("t3", "ls notes"), words("The workshop has started. It treats bubbles as an open question and counts my chat from today: how much you needed, how much was routine, and how much I said twice.\n\nIts hardest question is who decides what deserves a message, because a quiet line must never hide something you needed to see.")]),
            over("bc_i", 17.),
        ],
        "error" => vec![
            you("bc_u", 12., "start on the three small drafts"),
            json!({ "type": "assistant", "id": "bc_a", "time": { "created": at(11.), "completed": at(10.5) }, "agent": "build", "finish": "error", "error": { "type": "provider", "message": "The model is overloaded. Try again in a few minutes." }, "content": [read("t1", "notes/drafts.md")],
                "metadata": { "kuvo": { "stopped": { "title": "Stopped", "line": "The model is overloaded. Try again in a few minutes." } } } }),
            json!({ "type": "idle", "id": "bc_i", "time": { "created": at(10.) }, "outcome": "failed", "line": "The turn didn’t finish", "tone": "danger" }),
        ],
        _ if state.starts_with("refused") || state.starts_with("ended-long") => {
            let (outcome, tone) = if state.starts_with("refused") { ("failed", "danger") } else { ("interrupted", "quiet") };
            vec![
                you("bc_u", 12., "look for open ports on the test server"),
                bot("bc_a", 11., vec![read("t1", "notes/server.md"), words("I'll start with what the notes say about it."), ran("t2", "ls scripts"), read("t3", "scripts/check.sh")]),
                json!({ "type": "idle", "id": "bc_i", "time": { "created": at(10.) }, "outcome": outcome, "line": REFUSED, "tone": tone }),
            ]
        }
        "failed" | "failed-session" => {
            let mut all: Vec<Value> = morning().into_iter().take(3).collect();
            all.extend([
                json!({ "type": "assistant", "id": "bc_b", "time": { "created": at(11.), "completed": at(10.5) }, "agent": "build", "finish": "error", "error": { "type": "provider", "message": "The model is overloaded. Try again in a few minutes." }, "content": [],
                    "metadata": { "kuvo": { "stopped": { "title": "Stopped", "line": "The model is overloaded. Try again in a few minutes." } } } }),
                json!({ "type": "idle", "id": "bc_j", "time": { "created": at(10.) }, "outcome": "failed", "line": "The turn didn’t finish", "tone": "danger" }),
            ]);
            all
        }
        "failed-step" => vec![
            you("bc_w", 12., "run the nightly build now"),
            json!({ "type": "assistant", "id": "bc_a", "time": { "created": at(11.), "completed": at(10.5) }, "agent": "build", "finish": "stop", "content": [read("t1", "notes/nightly.md"),
                json!({ "type": "tool", "id": "t2", "name": "shell", "state": { "status": "error", "input": { "command": "npm run nightly" }, "error": { "type": "tool", "message": "no space left on device" }, "content": [words("no space left on device")] }, "failure": { "line": "Ran 1 command · failed", "reason": "failed", "error": "no space left on device" } })] }),
            over("bc_i", 10.),
        ],
        "stopped" => vec![
            you("bc_u", 12., "look at every page of the website"),
            json!({ "type": "assistant", "id": "bc_a", "time": { "created": at(11.), "completed": at(10.5) }, "agent": "build", "content": [ran("t1", "ls src/pages"), words("There are 48 pages. I'm going through them in order.")] }),
            json!({ "type": "idle", "id": "bc_i", "time": { "created": at(10.) }, "outcome": "interrupted", "line": "Stopped", "tone": "quiet" }),
        ],
        "card" => vec![
            bot("bc_a", 11., vec![ran("t1", "kuvo limits"), words("$91 of the key's $100 is spent, faster than I expected. If it runs out, every session on it stops until your plan resets at 21:50. I need your pick before I start more.")]),
        ],
        "answered" => vec![
            bot("bc_a", 11., vec![ran("t1", "kuvo limits"), words("$91 of the key's $100 is spent, faster than I expected. If it runs out, every session on it stops until your plan resets at 21:50. I need your pick before I start more.")]),
            json!({ "type": "user", "id": "bc_u", "time": { "created": at(9.) }, "text": "Pause until the plan resets at 21:50", "metadata": { "kuvo": { "person": true, "note": "askAnswer", "yourAnswer": { "title": "The key is nearly used up. How should tonight go on?", "words": "Pause until the plan resets at 21:50" } } } }),
            bot("bc_b", 8., vec![ran("t2", "kuvo sessions pause"), words("Paused. Everything goes on by itself at 21:50.")]),
            over("bc_i", 7.),
        ],
        _ if state.starts_with("job") => job(state),
        _ => short(),
    }
}

fn conversation(state: &str, session: &str) -> Conversation {
    let running = matches!(state, "working" | "working-said" | "working-quiet" | "card" | "group-working") || state.starts_with("own-turn");
    let mut messages = match state {
        "working" => vec![you("bc_u", 2., "is the marketplace rework done?"), json!({ "type": "assistant", "id": "bc_a", "time": { "created": at(1.) }, "agent": "build", "content": [read("t1", "notes/marketplace.md")] })],
        "working-said" => vec![you("bc_u", 2., "is the marketplace rework done?"), json!({ "type": "assistant", "id": "bc_a", "time": { "created": at(1.) }, "agent": "build", "content": [read("t1", "notes/marketplace.md"), words("The box half is in. I'm checking whether the page itself compiles.")] })],
        // (You wrote while it was at work by itself.)
        "own-turn-asked" | "own-turn-wide-asked" => morning().into_iter().take(3).chain([you("bc_now", 1., "how far is the marketplace page?")]).collect(),
        _ => finished(state),
    };
    if matches!(state, "working" | "working-said") {
        messages.splice(0..0, [bot("bc_z", 29., vec![ran("t9", "tail tests.log"), words("Your recording's fix is on main. The full tests are running on it now.")]), over("bc_y", 28.)]);
    }
    messages.reverse();
    let mut conversation = Conversation::new(session, Where::Agents);
    conversation.catch_up(serde_json::from_value(json!(messages)).expect("messages"), None, &[], Some(running));
    if running {
        conversation.working_title = Some("Working…".into());
        let line = match state {
            "own-turn" | "own-turn-narrow" | "own-turn-wide" => json!({ "step": "t2", "verb": "Looking up", "object": "keyword prices", "running": true, "look": "work", "kind": "web" }),
            "own-turn-long" | "own-turn-long-narrow" => json!({ "step": "t2", "verb": "Reading", "object": "what the last three campaigns said about the settings page and its new theme", "running": true, "look": "work", "kind": "reading" }),
            "own-turn-only" => json!({ "step": "text", "verb": "", "object": "", "running": false, "look": "rest" }),
            "working-quiet" => json!({ "step": "t2", "verb": "Running", "object": "the tests", "running": true, "look": "work" }),
            "card" | "own-turn-card" => json!({ "step": "ask", "verb": "Needs", "object": "your answer", "running": false, "look": "you" }),
            _ => json!({ "step": "t2", "verb": "Reading", "object": "the marketplace page", "running": true, "look": "work", "kind": "reading" }),
        };
        conversation.apply(&json!({ "type": "session.activity.updated", "data": { "sessionID": session, "assistantMessageID": "bc_a",
            "activity": { "phase": "running", "mark": "make", "title": "Working", "steps": 2, "order": 1, "unasked": why(state).is_some(), "why": why(state), "line": line } } }));
    }
    conversation
}

/// Why the bot works by itself, as its box says it; none where you wait for it.
fn why(state: &str) -> Option<&'static str> {
    match state {
        "own-turn-wake" => Some("Woken by “Morning numbers”"),
        "own-turn-long" | "own-turn-long-narrow" => Some("Reading the report from “Move every settings page onto the new theme”"),
        "own-turn-asked" | "own-turn-wide-asked" => None,
        _ => state.starts_with("own-turn").then_some("Working for Kuvo Foreman"),
    }
}

fn question() -> Value {
    json!({ "id": "frm_key", "kind": "question", "session": "ses_mira", "title": "Question", "questions": [{ "key": "q0", "title": "Tonight", "question": "The key is nearly used up. How should tonight go on?",
        "options": [{ "value": "pause", "label": "Pause until the plan resets at 21:50", "description": "Recommended" }, { "value": "raise", "label": "Raise the key's limit to $150", "description": null }],
        "multiple": false, "custom": true, "required": true }] })
}

pub fn shots(cx: &mut HeadlessAppContext, only: &[String], out: &Path) -> anyhow::Result<()> {
    for (state, width) in STATES {
        let slug = format!("bot-chat-{state}");
        if !only.is_empty() && !only.iter().any(|one| *one == slug || one == "bot-chat") {
            continue;
        }
        for appearance in [Appearance::Light, Appearance::Dark] {
            cx.update(|cx| {
                use kuvo::yours::{Change, TextSize, change};
                Theme::set_appearance(appearance, cx);
                change(Change::TextSize(TextSize::Default), cx);
                change(Change::SidebarWidth(kuvo::sidebar::WIDTH), cx);
            });
            let stand_in = StandIn::at(Replies::Never, NOW);
            super::mix_materials(&stand_in);
            if matches!(state, "card" | "own-turn-card") {
                stand_in.set_asks("ses_mira", vec![question()]);
            }
            // (Its row says so too, in its last message's place.)
            if let Some(why) = why(state).filter(|_| state != "own-turn-card") {
                stand_in.set_bot_now("bot_mira", json!({ "state": "working", "working": 1, "asking": 0, "since": NOW - 60_000. }));
                stand_in.set_bot_reply("bot_mira", why);
            }
            if state == "unread" {
                // (One wrote to you; what the open one did since, like the third's, is no message.)
                stand_in.unread("ses_docs", NOW - 5. * 60_000.);
                stand_in.set_bot_reply("bot_docs", "The new guide is ready for you to read.");
                stand_in.set_bot_reply("bot_mira", "The beta is ready for you to sign.");
            }
            if state.starts_with("group") || state == "own-turn-group" {
                let chats = group_chats();
                stand_in.list_group_chats(&chats.iter().map(|(id, name, said)| (id.as_str(), *name, said.clone())).collect::<Vec<_>>());
            }
            if state.starts_with("job") {
                let job = match state { "job-undone" => job_now(true), "job-since" | "job-since-narrow" => job_now(false).replace("Every evening, say", "Every Friday, say"), _ => job_now(false) };
                stand_in.write_job("ses_mira", "bot_mira", &job);
            }
            let in_session = state.contains("session");
            let session = if in_session { "ses_dark" } else { "ses_mira" };
            let client = BoxClient::new(stand_in.clone());
            let window: AnyWindowHandle = cx.open_window(size(px(width), px(640.)), |window, cx| cx.new(|cx| Workspace::new(client, false, window, cx)))?.into();
            cx.update_window(window, |root, window, cx| {
                let workspace = root.downcast::<Workspace>().expect("the workspace");
                workspace.update(cx, |workspace, cx| {
                    workspace.set_now(NOW, cx);
                    workspace.read_at_once(cx);
                    if in_session {
                        workspace.open_read_at_once(session, window, cx);
                    } else {
                        workspace.show_area(Area::Bots, window, cx);
                        workspace.open_bot_chat("bot_mira", session, None, window, cx);
                    }
                });
            })?;
            cx.run_until_parked();
            let ahead = Instant::now().saturating_duration_since(cx.background_executor().now());
            cx.advance_clock(ahead);
            let view = cx.update_window(window, |root, _, cx| {
                let workspace = root.downcast::<Workspace>().expect("the workspace");
                let workspace = workspace.read(cx);
                workspace.bot_chat().map(|(_, view)| view).or(workspace.conversation()).cloned().expect("a conversation")
            })?;
            cx.update_window(window, |_, window, cx| view.update(cx, |view, cx: &mut Context<_>| {
                view.take(ConversationUpdate::Conversation(conversation(state, session)), cx);
                if state.starts_with("job") && state != "job-undone" {
                    let undos = match state {
                        "job-several" => json!([{ "id": "prp_job", "past": "Job was changed again since" }, { "id": "prp_later", "past": "Job was changed again since" }, { "id": "prp_last" }]),
                        "job-since" | "job-since-narrow" => json!([{ "id": "prp_job", "past": "Job was changed again since" }]),
                        _ => json!([{ "id": "prp_job" }]),
                    };
                    view.take_asks(serde_json::from_value(json!({ "asks": [], "undos": undos })).expect("asks"), cx);
                }
                if matches!(state, "card" | "own-turn-card") {
                    view.take_asks(serde_json::from_value(json!({ "asks": [question()] })).expect("asks"), cx);
                }
                if matches!(state, "pointed" | "code") && let Some(key) = view.entries().iter().rev().find(|entry| matches!(entry, Entry::Words { .. })).map(|entry| entry.key().to_owned()) {
                    view.hover_row(&key, cx);
                }
                let composer = view.composer().clone();
                window.focus(&gpui::Focusable::focus_handle(composer.read(cx), cx), cx);
            }))?;
            if matches!(state, "job-panel" | "job-undone" | "job-since" | "job-since-narrow") {
                cx.update_window(window, |_, _, cx| view.update(cx, |view, cx| view.open_job("prp_job", cx)))?;
                if state == "job-since-narrow" {
                    cx.run_until_parked();
                    cx.update_window(window, |root, _, cx| root.downcast::<Workspace>().expect("the workspace").update(cx, |workspace, cx| {
                        workspace.start_resize(px(width - 480.), cx);
                        workspace.resize_to(px(width - 100.), px(width), cx);
                        workspace.end_resize(cx);
                    }))?;
                }
            }
            cx.run_until_parked();
            // (The line that says why it works by itself comes after two seconds.)
            for _ in 0..if why(state).is_some() { 150 } else { 90 } {
                cx.advance_clock(Duration::from_micros(16_667));
                cx.run_until_parked();
                cx.update_window(window, |_, window, cx| window.simulate_next_frame(cx))?;
                cx.run_until_parked();
            }
            if state == "keyboard" {
                cx.update_window(window, |_, window, cx| window.dispatch_keystroke(gpui::Keystroke::parse("shift-tab").unwrap(), cx))?;
                cx.run_until_parked();
                cx.update_window(window, |_, window, _| window.refresh())?;
                cx.run_until_parked();
            }
            let image = cx.capture_screenshot(window)?;
            let name = format!("{slug}-{}.png", appearance.slug());
            image.save(out.join(&name))?;
            println!("{name}: {}x{}", image.width(), image.height());
            cx.update_window(window, |_, window, _| window.remove_window())?;
            cx.run_until_parked();
        }
    }
    Ok(())
}
