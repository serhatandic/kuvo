//! A turn's steps, opened right above its line (`steps-<state>`, and `-narrow`): closed, open, a
//! step opened, at work, very many, one, only thinking, its start on its way, unreadable or on a
//! computer that's offline, reached by the keyboard, and with a service that's turned off.

use gpui::{Context, Entity, Focusable as _, Window};
use kuvo::Workspace;
use kuvo::conversation::ConversationView;
use kuvo::entries::{Entry, Fold};
use kuvo_box::messages::{Away, AwayComputer, Message};
use kuvo_box::{Conversation, ConversationUpdate, Where};
use serde_json::{Value, json};

const SESSION: &str = "ses_dark";
const REPLY: &str = "The settings page follows the theme now, in light and dark.\n\n**1. The colours: moved.** The page named its own greys in four places, so it stayed light when the rest went dark. All four are the theme’s now.\n\n**2. The tests: one was out of date.** It looked for the old grey by its value. It now asks the theme, so it holds when the colours change again. All 42 pass.";

fn words(text: &str) -> Value {
    json!({ "type": "text", "text": text })
}

fn read(id: &str, file: &str) -> Value {
    json!({ "type": "tool", "id": id, "name": "read", "state": { "status": "completed", "input": { "filePath": format!("/Users/sam/Projects/website/{file}") }, "content": [words("…")] } })
}

fn ran(id: &str, command: &str) -> Value {
    json!({ "type": "tool", "id": id, "name": "shell", "state": { "status": "completed", "input": { "command": command }, "content": [words("ok")] } })
}

fn changed(mut step: Value, files: &[(&str, u32, u32)]) -> Value {
    step["state"]["metadata"] = json!({ "files": files.iter().map(|(file, added, removed)| json!({ "file": file, "additions": added, "deletions": removed })).collect::<Vec<_>>() });
    step
}

/// The turn's steps, after what the agent wrote before each run of them.
fn did() -> Vec<Value> {
    let failed = "1 failed, 41 passed\nexpected #6b7280, got var(--text-muted)";
    vec![
        words("I’ll look at how the settings page picks its colours first."),
        read("s1", "src/settings/Theme.tsx"), read("s2", "src/theme/tokens.ts"), read("s3", "src/settings/Section.tsx"),
        ran("s4", "rg -n '#[0-9a-f]{6}' src/settings"), read("s5", "src/settings/Danger.tsx"),
        words("The page still names its own greys in four places. I’m moving them onto the theme’s colours, so light and dark stay in step from here on."),
        changed(ran("s6", "npx tsc --noEmit"), &[("src/settings/Theme.tsx", 14, 9), ("src/settings/Section.tsx", 12, 6), ("src/settings/Danger.tsx", 8, 4), ("src/settings/Theme.test.tsx", 4, 2)]),
        json!({ "type": "tool", "id": "s7", "name": "shell", "state": { "status": "error", "input": { "command": "npm test -- settings" }, "error": { "type": "tool", "message": failed }, "content": [words(failed)] },
            "failure": { "line": "Ran 1 command · failed", "reason": "failed", "error": failed } }),
        read("s8", "src/settings/Theme.test.tsx"), ran("s9", "npm test -- settings Theme"), ran("s10", "npm run lint"), ran("s11", "git diff --stat"), ran("s12", "npm run build"),
    ]
}

/// A service turned off on this computer, as the agent that called it is told (`off_answer` in the box).
fn off() -> Vec<Value> {
    let told = "Linear is turned off on this computer. The user can turn it on in Marketplace.";
    vec![
        json!({ "type": "tool", "id": "s1", "name": "kuvo_integration_mcp-linear-app__list_issues", "state": { "status": "error", "input": { "assignee": "me" }, "error": { "type": "tool", "message": told }, "content": [words(told)] },
            "failure": { "line": "Used Linear · failed", "reason": "failed", "error": told } }),
        words("I can’t look up your issues: Linear is turned off on this computer. You can turn it on in Marketplace, then ask me again."),
    ]
}

fn conversation(slug: &str, now: f64) -> Conversation {
    let thinking = json!({ "type": "reasoning", "text": "The page has its own greys. The theme has the same ones by name, so moving them over keeps light as it is and gives dark for free.", "time": { "created": now - 80_000., "completed": now - 79_000. } });
    let working = slug == "working";
    let mut content = match slug {
        "one" => vec![read("s1", "src/settings/Theme.tsx"), words("The settings page follows the theme now. All 42 tests pass.")],
        "thought" => vec![thinking, words("The settings page follows the theme now. All 42 tests pass.")],
        "service-off" => off(),
        "working" => did().into_iter().take(11).collect(),
        "many" => did().into_iter().chain((0..47).map(|n| ran(&format!("m{n}"), ["npm run lint", "npm test -- settings Theme", "git diff --stat", "npx tsc --noEmit"][n % 4]))).chain([words(REPLY)]).collect(),
        "loading" | "failed" | "away" => did().into_iter().skip(7).chain([words(REPLY)]).collect(),
        _ => did().into_iter().chain([words(REPLY)]).collect(),
    };
    if working {
        content.push(json!({ "type": "tool", "id": "s10", "name": "shell", "state": { "status": "running", "input": { "command": "npm run lint" } } }));
    }
    let cut = matches!(slug, "loading" | "failed" | "away");
    let mut answer = json!({ "type": "assistant", "id": "turn", "time": { "created": now - 90_000. }, "agent": "build", "content": content });
    if !working {
        answer["time"]["completed"] = json!(now - 4_000.);
        answer["finish"] = json!("stop");
    }
    let mut messages = Vec::new();
    if !cut {
        messages.push(json!({ "type": "user", "id": "asked", "time": { "created": now - 95_000. }, "text": if slug == "service-off" { "Which issues are assigned to me in Linear?" } else { "Move the settings page onto the dark mode colours." } }));
    }
    messages.push(answer);
    if !working {
        messages.push(json!({ "type": "idle", "id": "over", "time": { "created": now - 4_000. }, "outcome": "succeeded" }));
    }
    let newest_first: Vec<Message> = messages.into_iter().rev().map(|message| serde_json::from_value(message).expect("a message")).collect();
    let mut conversation = Conversation::new(SESSION, Where::Agents);
    conversation.catch_up(newest_first, cut.then(|| "cursor".into()), &[], Some(working));
    if working {
        conversation.working_title = Some("Working…".into());
        conversation.apply(&json!({ "type": "session.activity.updated", "data": { "sessionID": SESSION, "assistantMessageID": "turn",
            "activity": { "phase": "running", "mark": "make", "title": "Checking the code", "elapsed": 72_000, "steps": 8, "order": 1,
                "line": { "step": "s10", "verb": "Checking", "object": "the code", "running": true, "look": "work", "nods": 8, "timed": "{}", "from": 10_000, "elapsed": 72_000 } } } }));
    }
    if slug == "away" {
        conversation.away = Some(Away { computer: AwayComputer { id: "key_pc".into(), name: "Office PC".into() }, last_seen: Some(now - 600_000.), updating: false, back_at: None, standby: false, missing: false });
    }
    conversation
}

fn view(workspace: &Workspace) -> Option<Entity<ConversationView>> {
    workspace.conversation().cloned()
}

fn state(slug: &str) -> &str {
    slug.trim_start_matches("steps-").trim_end_matches("-narrow")
}

/// The turn, its steps still closed.
pub fn stage(slug: &str, now: f64, workspace: &mut Workspace, cx: &mut Context<Workspace>) {
    if let Some(view) = view(workspace) {
        view.update(cx, |view, cx| view.take(ConversationUpdate::Conversation(conversation(state(slug), now)), cx));
    }
}

/// The keyboard in the message box.
pub fn write(workspace: &Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    if let Some(view) = view(workspace) {
        let composer = view.read(cx).composer().clone();
        let focus = composer.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
    }
}

/// What's pressed in it, once it's drawn: press `nth`. False once there's nothing more.
pub fn press(slug: &str, nth: usize, workspace: &mut Workspace, cx: &mut Context<Workspace>) -> bool {
    let Some(view) = view(workspace) else { return false };
    match (state(slug), nth) {
        ("closed" | "keyboard" | "keyboard-row", _) => return false,
        (_, 0) => view.update(cx, |view, cx| {
            let turn = view.entries().iter().find_map(|entry| match entry {
                Entry::Count(_) | Entry::Working(_) => entry.line().map(|(turn, _)| turn.to_owned()),
                _ => None,
            });
            view.toggle(Fold::Turn(turn.expect("a turn with steps")), cx);
        }),
        ("service-off", 1) => view.update(cx, |view, cx| view.toggle(Fold::Step("turn".into(), 0), cx)),
        ("step", 1) => view.update(cx, |view, cx| view.toggle(Fold::Step("turn".into(), 8), cx)),
        ("failed", 1) => view.update(cx, |view, cx| view.take(ConversationUpdate::EarlierFailed(kuvo_box::Error::Unreachable("Office PC didn’t answer.".into())), cx)),
        // (Its words come once it has lasted.)
        ("loading", 1) => {
            std::thread::sleep(std::time::Duration::from_millis(300));
            cx.notify();
        }
        _ => return false,
    }
    true
}
