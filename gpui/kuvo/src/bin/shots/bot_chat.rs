//! A bot's own chat in each of its states (`bot-chat-<state>`), and the same stretch in a session
//! beside it (`bot-chat-session`).

use std::path::Path;
use std::time::{Duration, Instant};

use gpui::{AnyWindowHandle, AppContext as _, Context, HeadlessAppContext, px, size};
use kuvo::Workspace;
use kuvo::area::Area;
use kuvo::entries::Entry;
use kuvo::stand_in::{Replies, StandIn};
use kuvo_box::{BoxClient, Conversation, ConversationUpdate, Where};
use kuvo_ui::{Appearance, Theme};
use serde_json::{Value, json};

use super::NOW;

const LONG: &str = "Yes, and there are two ways to do it. I'd take the first.\n\nToday every computer asks GitHub by itself, without the sign-in it may already have. GitHub allows 60 such requests an hour, so a computer with many skills runs out.\n\n### Use the sign-in that's already there\n\nMost computers have one for `git`. With it the limit is 5,000 an hour, and nobody has to do anything. Nothing is copied: each computer uses its own.\n\n### Ask once, share the answer\n\nThe main computer asks and tells the others. That's fewer requests, but a computer that's offline when the answer comes has an old list, and we'd have to say so on screen.\n\nI'd build the first now. The second only helps people with more than ten computers, and we have two of those.";
const CODE: &str = "The page is refused because `lastReply` isn't in its list of allowed fields. This is the whole fix:\n\n```rust\nconst PAGE_FIELDS: &[&str] = &[\n    \"id\", \"name\", \"sessions\", \"commands\", \"queue\",\n    \"lastReply\", // beta.102 and newer send it with every bot page they answer\n];\n```\n\n| Computer | Version | Page loads | After the fix |\n| --- | --- | --- | --- |\n| Studio | beta.102 | No | Yes |\n| devbox | beta.102 | No | Yes |\n| Office PC | beta.101 | Yes | Yes |";

/// Each state, and how wide its window is.
const STATES: [(&str, f32); 29] = [
    ("empty", 1080.), ("working", 1080.), ("working-said", 1080.), ("working-quiet", 1080.), ("short", 1080.), ("pointed", 1080.), ("keyboard", 1080.), ("long", 1080.), ("code", 1080.),
    ("morning", 1080.), ("morning-narrow", 440.), ("asks", 1080.), ("late", 1080.), ("nothing-new", 1080.), ("unread", 1080.),
    ("turns", 1080.), ("error", 1080.), ("failed", 1080.), ("failed-step", 1080.), ("stopped", 1080.), ("card", 1080.), ("answered", 1080.),
    ("group-working", 1080.), ("groups", 1080.), ("groups-narrow", 440.), ("group-result", 1080.),
    ("narrow", 440.), ("code-narrow", 440.), ("session", 1080.),
];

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
        json!({ "state": "resting", "status": "", "attention": "Mira stopped without a result." }),
    ];
    GROUPS.iter().zip(said).map(|((id, name), said)| (format!("group_chat_{id}"), *name, said)).collect()
}

/// A turn it's given in one of them, and what it writes for itself there.
fn in_group(n: usize, minutes: f64) -> Vec<Value> {
    let (id, name) = GROUPS[n];
    vec![
        json!({ "type": "user", "id": format!("bc_g{n}"), "time": { "created": at(minutes) }, "text": "[Group Chat] As leader, frame the points.",
            "metadata": { "kuvo": { "person": false, "informationOnly": true, "note": { "from": "Group Chat", "line": name }, "groupTurn": { "groupChat": { "host": "keyA", "id": format!("group_chat_{id}") }, "name": name, "kind": "plan" } } } }),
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
        "empty" => Vec::new(),
        "group-working" | "groups" | "groups-narrow" | "group-result" => groups(state),
        "morning" | "morning-narrow" => morning(),
        // (Everything since was the bot's own.)
        "nothing-new" | "unread" | "working-quiet" => morning().into_iter().take(3).collect(),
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
        "failed" => {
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
        _ => short(),
    }
}

fn conversation(state: &str, session: &str) -> Conversation {
    let running = matches!(state, "working" | "working-said" | "working-quiet" | "card" | "group-working");
    let mut messages = match state {
        "working" => vec![you("bc_u", 2., "is the marketplace rework done?"), json!({ "type": "assistant", "id": "bc_a", "time": { "created": at(1.) }, "agent": "build", "content": [read("t1", "notes/marketplace.md")] })],
        "working-said" => vec![you("bc_u", 2., "is the marketplace rework done?"), json!({ "type": "assistant", "id": "bc_a", "time": { "created": at(1.) }, "agent": "build", "content": [read("t1", "notes/marketplace.md"), words("The box half is in. I'm checking whether the page itself compiles.")] })],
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
            "working-quiet" => json!({ "step": "t2", "verb": "Running", "object": "the tests", "running": true, "look": "work", "nods": 2 }),
            "card" => json!({ "step": "ask", "verb": "", "object": "Needs your answer", "running": false, "look": "you", "nods": 1 }),
            _ => json!({ "step": "t2", "verb": "Reading", "object": "the marketplace page", "running": true, "look": "work", "nods": 2 }),
        };
        conversation.apply(&json!({ "type": "session.activity.updated", "data": { "sessionID": session, "assistantMessageID": "bc_a",
            "activity": { "phase": "running", "mark": "make", "title": "Working", "steps": 2, "order": 1, "line": line } } }));
    }
    conversation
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
            if state == "card" {
                stand_in.set_asks("ses_mira", vec![question()]);
            }
            if state == "unread" {
                // (One wrote to you; what the open one did since, like the third's, is no message.)
                stand_in.unread("ses_docs", NOW - 5. * 60_000.);
                stand_in.set_bot_reply("bot_docs", "The new guide is ready for you to read.");
                stand_in.set_bot_reply("bot_mira", "The beta is ready for you to sign.");
            }
            if state.starts_with("group") {
                let chats = group_chats();
                stand_in.list_group_chats(&chats.iter().map(|(id, name, said)| (id.as_str(), *name, said.clone())).collect::<Vec<_>>());
            }
            let session = if state == "session" { "ses_dark" } else { "ses_mira" };
            let client = BoxClient::new(stand_in.clone());
            let window: AnyWindowHandle = cx.open_window(size(px(width), px(640.)), |window, cx| cx.new(|cx| Workspace::new(client, false, window, cx)))?.into();
            cx.update_window(window, |root, window, cx| {
                let workspace = root.downcast::<Workspace>().expect("the workspace");
                workspace.update(cx, |workspace, cx| {
                    workspace.set_now(NOW, cx);
                    workspace.read_at_once(cx);
                    if state == "session" {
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
                if state == "card" {
                    view.take_asks(serde_json::from_value(json!({ "asks": [question()] })).expect("asks"), cx);
                }
                if matches!(state, "pointed" | "code") && let Some(key) = view.entries().iter().rev().find(|entry| matches!(entry, Entry::Words { .. })).map(|entry| entry.key().to_owned()) {
                    view.hover_row(&key, cx);
                }
                let composer = view.composer().clone();
                window.focus(&gpui::Focusable::focus_handle(composer.read(cx), cx), cx);
            }))?;
            cx.run_until_parked();
            for _ in 0..90 {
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
