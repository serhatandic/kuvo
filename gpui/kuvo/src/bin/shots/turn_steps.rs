//! A turn's steps, each between the words around it (`steps-<state>`, and `-narrow`): a finished turn
//! and one at work, a step opened, a file's changes, a command waiting for your permission, very many,
//! one, only thinking, reached by the keyboard, and with a service that's turned off.

use gpui::{Context, Entity, Focusable as _, Window};
use kuvo::Workspace;
use kuvo::conversation::ConversationView;
use kuvo::entries::Fold;
use kuvo_box::messages::Message;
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

fn wrote(id: &str, file: &str, added: u32) -> Value {
    let mut step = json!({ "type": "tool", "id": id, "name": "write", "state": { "status": "completed", "input": { "filePath": format!("/Users/sam/Projects/website/{file}"), "content": "…" }, "content": [words("ok")] } });
    let patch = format!("@@ -0,0 +1,{added} @@\n{}", (0..added).map(|n| format!("+line {n}\n")).collect::<String>());
    step["state"]["metadata"] = json!({ "files": [{ "file": file, "additions": added, "deletions": 0, "patch": patch }] });
    step
}

fn thought(now: f64, text: &str) -> Value {
    json!({ "type": "reasoning", "text": text, "time": { "created": now - 80_000., "completed": now - 79_000. } })
}

/// Eight paragraphs, with what was done after each.
fn between(now: f64) -> Vec<Value> {
    vec![
        words("I’ll start with how the export picks its recipes, and whether the archived ones are left out on purpose or by accident."),
        read("b1", "src/export/collect.ts"), ran("b2", "rg -n 'archived' src/export src/recipes"),
        words("By accident: the list it reads is the one the sidebar shows, and that one hides them. The export needs its own."),
        thought(now, "The sidebar’s query filters by default. A second query with no filter is simpler than a flag through three layers."),
        wrote("b3", "src/export/recipes.ts", 48),
        words("Now the page itself. It gets one switch, off by default, so nobody’s next export suddenly has twice as many recipes in it:"),
        read("b4", "src/pages/Export.tsx"), changed(ran("b5", "npx prettier --write src/pages/Export.tsx"), &[("src/pages/Export.tsx", 21, 6)]), ran("b6", "npx tsc --noEmit"),
        words("It compiles. The tests next, first the ones that were there:"),
        ran("b7", "npm test -- export"),
        words("All 18 pass, but none of them has an archived recipe in it, so they’d pass either way. I’m adding three that do."),
        wrote("b8", "src/export/recipes.test.ts", 64), ran("b9", "npm test -- export recipes"),
        words("One failed, and it’s right: a recipe archived while the export runs was counted and then skipped. The count now comes from what was written."),
        read("b10", "src/export/write.ts"), changed(ran("b11", "npx prettier --write src/export/write.ts"), &[("src/export/write.ts", 9, 4)]), ran("b12", "npm test -- export recipes"),
        words("All 21 pass. A last look at a real export, with the switch on and off:"),
        ran("b13", "npm run export -- --archived --out /tmp/with.zip"), ran("b14", "npm run export -- --out /tmp/without.zip"), ran("b15", "unzip -l /tmp/with.zip | tail -1"),
        words("The export has your archived recipes now when you switch them on: 212 with them, 164 without. The switch is under Format on the export page."),
    ]
}

fn conversation(slug: &str, now: f64) -> Conversation {
    let thinking = json!({ "type": "reasoning", "text": "The page has its own greys. The theme has the same ones by name, so moving them over keeps light as it is and gives dark for free.", "time": { "created": now - 80_000., "completed": now - 79_000. } });
    let working = matches!(slug, "working" | "between-working" | "asks");
    let mut content = match slug {
        "between" | "changes" => between(now),
        "between-working" | "asks" => between(now).into_iter().take(16).collect(),
        "one" => vec![read("s1", "src/settings/Theme.tsx"), words("The settings page follows the theme now. All 42 tests pass.")],
        "thought" => vec![thinking, words("The settings page follows the theme now. All 42 tests pass.")],
        "service-off" => off(),
        "working" => did().into_iter().take(11).collect(),
        "many" => did().into_iter().chain((0..47).map(|n| ran(&format!("m{n}"), ["npm run lint", "npm test -- settings Theme", "git diff --stat", "npx tsc --noEmit"][n % 4]))).chain([words(REPLY)]).collect(),
        _ => did().into_iter().chain([words(REPLY)]).collect(),
    };
    if slug == "asks" {
        content.push(json!({ "type": "tool", "id": "s10", "name": "shell", "state": { "status": "running", "input": { "command": "npm install ioredis@5 --save" } } }));
    } else if slug == "between-working" {
        content.push(json!({ "type": "tool", "id": "s10", "name": "shell", "state": { "status": "running", "input": { "command": "npm test -- export recipes" } } }));
    } else if working {
        content.push(json!({ "type": "tool", "id": "s10", "name": "shell", "state": { "status": "running", "input": { "command": "npm run lint" } } }));
    }
    let mut answer = json!({ "type": "assistant", "id": "turn", "time": { "created": now - 90_000. }, "agent": "build", "content": content });
    if !working {
        answer["time"]["completed"] = json!(now - 4_000.);
        answer["finish"] = json!("stop");
    }
    let mut messages = Vec::new();
    messages.push(json!({ "type": "user", "id": "asked", "time": { "created": now - 95_000. }, "text": match slug {
        "service-off" => "Which issues are assigned to me in Linear?",
        "between" | "between-working" | "changes" | "asks" => "The export leaves out my archived recipes. Can it have them too?",
        _ => "Move the settings page onto the dark mode colours.",
    } }));
    messages.push(answer);
    if !working {
        messages.push(json!({ "type": "idle", "id": "over", "time": { "created": now - 4_000. }, "outcome": "succeeded" }));
    }
    let newest_first: Vec<Message> = messages.into_iter().rev().map(|message| serde_json::from_value(message).expect("a message")).collect();
    let mut conversation = Conversation::new(SESSION, Where::Agents);
    conversation.catch_up(newest_first, None, &[], Some(working));
    if working {
        conversation.working_title = Some("Working…".into());
        let (verb, object) = if slug == "working" { ("Checking", "the code") } else { ("Running", "the tests") };
        conversation.apply(&json!({ "type": "session.activity.updated", "data": { "sessionID": SESSION, "assistantMessageID": "turn",
            "activity": { "phase": "running", "mark": "make", "title": format!("{verb} {object}"), "elapsed": 72_000, "steps": 8, "order": 1,
                "line": { "step": "s10", "verb": verb, "object": object, "running": true, "look": "work" } } } }));
    }
    conversation
}

fn view(workspace: &Workspace) -> Option<Entity<ConversationView>> {
    workspace.conversation().cloned()
}

fn state(slug: &str) -> &str {
    slug.trim_start_matches("steps-").trim_end_matches("-narrow")
}

/// The turn, every step still closed.
pub fn stage(slug: &str, now: f64, workspace: &mut Workspace, cx: &mut Context<Workspace>) {
    if let Some(view) = view(workspace) {
        view.update(cx, |view, cx| view.take(ConversationUpdate::Conversation(conversation(state(slug), now)), cx));
        if state(slug) == "asks" {
            let mut permission = kuvo::stand_in::redis_permission();
            permission["session"] = json!(SESSION);
            let asks = serde_json::from_value(json!({ "asks": [permission] })).expect("a permission");
            view.update(cx, |view, cx| view.take_asks(asks, cx));
        }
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
        ("service-off", 0) => view.update(cx, |view, cx| view.toggle(Fold::Step("turn".into(), 0), cx)),
        ("changes", 0) => view.update(cx, |view, cx| view.toggle(Fold::Step("turn".into(), 5), cx)),
        ("step", 0) => view.update(cx, |view, cx| view.toggle(Fold::Step("turn".into(), 8), cx)),
        ("thought", 0) => view.update(cx, |view, cx| view.toggle(Fold::Thinking("turn".into(), 0), cx)),
        _ => return false,
    }
    true
}
