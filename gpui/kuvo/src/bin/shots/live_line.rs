//! The line under a conversation while its agent works, in each of its states, in a session and in a
//! bot's chat (`line-<who>-<state>`, `-narrow`); and its changes, frame by frame.

use std::path::Path;
use std::time::{Duration, Instant};

use gpui::{AnyWindowHandle, AppContext as _, Context, HeadlessAppContext, px, size};
use kuvo::Workspace;
use kuvo::area::Area;
use kuvo::stand_in::{Replies, StandIn};
use kuvo_box::{BoxClient, Conversation, ConversationUpdate, Where};
use kuvo_ui::{Appearance, Theme};
use serde_json::{Value, json};

use super::NOW;

/// Whose conversation it is: its id, and the bot whose chat it is.
const WHO: [(&str, &str, Option<&str>); 2] = [("session", "ses_dark", None), ("bot", "ses_mira", Some("bot_mira"))];

/// Each state, as a box says it.
fn states() -> Vec<(&'static str, Option<Value>)> {
    let line = |look: &str, kind: Option<&str>, verb: &str, object: &str| {
        let mut line = json!({ "step": format!("{verb} {object}"), "verb": verb, "object": object, "running": look == "work", "look": look });
        if let Some(kind) = kind {
            line["kind"] = json!(kind);
        }
        Some(line)
    };
    vec![
        ("first", line("start", None, "Thinking", "")),
        ("thinking", line("think", None, "Thinking", "")),
        ("reading", line("work", Some("reading"), "Reading", "Theme.tsx")),
        ("searching", line("work", Some("searching"), "Searching", "the code")),
        ("web", line("work", Some("web"), "Searching", "the web")),
        ("running", line("work", None, "Running", "the tests")),
        ("long", line("work", None, "Check that the settings follow the dark mode", "")),
        ("writing", line("work", None, "Writing", "")),
        ("waiting", line("work", Some("waiting"), "Waiting", "for a subagent")),
        ("again", line("work", Some("again"), "Trying", "again")),
        ("summarising", line("work", None, "Summarising", "")),
        ("you", line("you", None, "Needs", "your answer")),
        ("ok", line("you", Some("ok"), "Needs", "your OK")),
        ("quiet", line("shut", None, "No word", "for 2 min")),
        ("finished", None),
    ]
}

/// The state of that name.
fn state(name: &str) -> Option<Value> {
    states().into_iter().find(|(state, _)| *state == name).and_then(|(_, line)| line)
}

/// What the line goes from and to, picture by picture (`line-to-<which>-<who>-<ms>`); to none: the
/// reply comes where it stood.
const CHANGES: [(&str, &str, Option<&str>); 3] = [("step", "reading", Some("running")), ("thinking", "running", Some("thinking")), ("reply", "writing", None)];

/// A turn of a few paragraphs with steps between them: at work, its box saying `line`, or finished.
fn turn(session: &str, line: Option<&Value>) -> Conversation {
    let words = |text: &str| json!({ "type": "text", "text": text });
    let step = |id: &str, name: &str, input: Value| json!({ "type": "tool", "id": id, "name": name, "state": { "status": "completed", "input": input, "content": [words("ok")] } });
    let read = |id: &str, file: &str| step(id, "read", json!({ "filePath": format!("/Users/sam/Projects/website/{file}") }));
    let shell = |id: &str, command: &str| step(id, "shell", json!({ "command": command }));
    let mut answer = json!({ "type": "assistant", "id": "line_a", "time": { "created": NOW - 90_000. }, "agent": "build", "content": [
        words("I'll look at how the settings page picks its colours first."),
        read("t1", "src/settings/Theme.tsx"), read("t2", "src/theme/tokens.ts"),
        words("The page still names its own greys in four places. I'm moving them onto the theme's tokens, so light and dark stay in step."),
        shell("t3", "npx tsc --noEmit"), shell("t4", "npm run lint"),
        shell("t5", "npm test -- settings"),
    ] });
    if line.is_some_and(|line| line["verb"] == "Writing") {
        answer["content"].as_array_mut().unwrap().push(words("The settings page follows the theme in light and dark now, and its"));
    }
    let mut newest_first = vec![json!({ "type": "user", "id": "line_u", "time": { "created": NOW - 95_000. }, "text": "Move the settings page onto the dark mode tokens." })];
    if line.is_none() {
        answer["content"].as_array_mut().unwrap().push(words("The settings page follows the theme in light and dark now, and its 42 tests pass."));
        answer["time"]["completed"] = json!(NOW - 4_000.);
        answer["finish"] = json!("stop");
        newest_first.insert(0, json!({ "type": "idle", "id": "line_i", "time": { "created": NOW - 4_000. }, "outcome": "succeeded" }));
        newest_first.insert(1, answer);
    } else {
        newest_first.insert(0, answer);
    }
    let mut conversation = Conversation::new(session, Where::Agents);
    conversation.catch_up(serde_json::from_value(json!(newest_first)).expect("messages"), None, &[], Some(line.is_some()));
    if let Some(line) = line {
        conversation.working_title = Some("Working…".into());
        say(&mut conversation, session, line, 1);
    }
    conversation
}

/// A turn its lead put on another model twice as it worked, the second by a long name: the lines
/// that say so, and the turn still at work (`line-<who>-switched`, at the narrowest window).
fn switched(session: &str, line: &Value) -> Conversation {
    let mut conversation = Conversation::new(session, Where::Agents);
    let said = |id: &str, ago: f64, text: &str| json!({ "type": "system", "id": id, "time": { "created": NOW - ago }, "text": text });
    let answer = |id: &str, ago: f64, text: &str| json!({ "type": "assistant", "id": id, "time": { "created": NOW - ago }, "agent": "build", "content": [
        { "type": "text", "text": text },
        { "type": "tool", "id": format!("{id}_t"), "name": "shell", "state": { "status": "completed", "input": { "command": "npm test" }, "content": [{ "type": "text", "text": "ok" }] } },
    ] });
    conversation.catch_up(serde_json::from_value(json!([
        answer("line_a", 20_000., "Two of the four places are left. I'm on the sidebar's now."),
        said("line_s2", 30_000., "The release captain for the website and its docs switched to Qwen 3 Coder 480B Instruct Turbo · Extra High on Work account"),
        answer("line_b", 60_000., "The page names its own greys in four places. I'm moving them onto the theme's tokens."),
        said("line_s1", 70_000., "Kuvo Foreman switched to Opus 5.6 · Low"),
        answer("line_c", 90_000., "I'll look at how the settings page picks its colours first."),
        json!({ "type": "user", "id": "line_u", "time": { "created": NOW - 95_000. }, "text": "Move the settings page onto the dark mode tokens." }),
    ])).expect("messages"), None, &[], Some(true));
    conversation.working_title = Some("Working…".into());
    say(&mut conversation, session, line, 1);
    conversation
}

fn say(conversation: &mut Conversation, session: &str, line: &Value, order: u64) {
    let title = format!("{} {}", line["verb"].as_str().unwrap_or_default(), line["object"].as_str().unwrap_or_default());
    conversation.apply(&json!({ "type": "session.activity.updated", "data": { "sessionID": session, "assistantMessageID": "line_a",
        "activity": { "phase": "running", "mark": "make", "title": title.trim(), "steps": 5, "order": order, "line": line } } }));
}

fn show(conversation: Conversation, window: AnyWindowHandle, cx: &mut HeadlessAppContext) -> anyhow::Result<()> {
    cx.update_window(window, |root, _, cx| {
        let workspace = root.downcast::<Workspace>().expect("the workspace");
        workspace.update(cx, |workspace, cx: &mut Context<Workspace>| {
            // (A bot's chat is the Bots area's own.)
            let view = workspace.bot_chat().map(|(_, view)| view).or(workspace.conversation()).cloned().expect("a conversation");
            view.update(cx, |view, cx| view.take(ConversationUpdate::Conversation(conversation), cx));
        });
    })?;
    cx.run_until_parked();
    Ok(())
}

/// Lets `time` pass, and draws.
fn pass(time: Duration, window: AnyWindowHandle, cx: &mut HeadlessAppContext) -> anyhow::Result<()> {
    cx.advance_clock(time);
    cx.run_until_parked();
    cx.update_window(window, |_, window, cx| window.simulate_next_frame(cx))?;
    cx.run_until_parked();
    Ok(())
}

pub fn shots(cx: &mut HeadlessAppContext, only: &[String], out: &Path) -> anyhow::Result<()> {
    let wanted = |slug: &str| only.is_empty() || only.iter().any(|one| one == slug || one == "line");
    for (who, session, bot) in WHO {
        let mut cases: Vec<(String, f32, Option<Value>)> = states().into_iter().map(|(state, line)| (format!("line-{who}-{state}"), 1080., line)).collect();
        cases.extend(states().into_iter().filter(|(state, _)| matches!(*state, "long" | "you" | "quiet")).map(|(state, line)| (format!("line-{who}-{state}-narrow"), 420., line)));
        cases.extend(CHANGES.map(|(which, from, _)| (format!("line-to-{which}-{who}"), 1080., state(from))));
        cases.push((format!("line-{who}-reduced"), 1080., state("running")));
        // (720 is the narrowest the window goes.)
        cases.push((format!("line-{who}-switched"), 720., state("running")));
        for (slug, width, line) in cases.into_iter().filter(|(slug, ..)| wanted(slug)) {
            for appearance in [Appearance::Light, Appearance::Dark] {
                cx.update(|cx| {
                    use kuvo::yours::{Change, TextSize, change};
                    Theme::set_appearance(appearance, cx);
                    change(Change::TextSize(TextSize::Default), cx);
                    change(Change::SidebarWidth(kuvo::sidebar::WIDTH), cx);
                });
                let client = BoxClient::new(StandIn::at(Replies::Never, NOW));
                let window: AnyWindowHandle = cx.open_window(size(px(width), px(560.)), |window, cx| cx.new(|cx| Workspace::new(client, false, window, cx)))?.into();
                cx.update_window(window, |root, window, cx| {
                    let workspace = root.downcast::<Workspace>().expect("the workspace");
                    workspace.update(cx, |workspace, cx| {
                        workspace.set_now(NOW, cx);
                        workspace.read_at_once(cx);
                        match bot {
                            Some(bot) => {
                                workspace.show_area(Area::Bots, window, cx);
                                workspace.open_bot_chat(bot, session, None, window, cx);
                            }
                            None => workspace.open_read_at_once(session, window, cx),
                        }
                    });
                })?;
                cx.run_until_parked();
                let save = |name: String, cx: &mut HeadlessAppContext| -> anyhow::Result<()> {
                    let image = cx.capture_screenshot(window)?;
                    let name = format!("{name}-{}.png", appearance.slug());
                    image.save(out.join(&name))?;
                    println!("{name}: {}x{}", image.width(), image.height());
                    Ok(())
                };
                let change = CHANGES.iter().find(|(which, ..)| slug == format!("line-to-{which}-{who}"));
                // (What the box says began some time ago, by this computer's own clock, which has gone on.)
                let ahead = Instant::now().saturating_duration_since(cx.background_executor().now());
                cx.advance_clock(ahead);
                let mut conversation = match line.as_ref().filter(|_| slug.ends_with("-switched")) {
                    Some(line) => switched(session, line),
                    None => turn(session, line.as_ref()),
                };
                show(conversation.clone(), window, cx)?;
                cx.update(|cx| cx.set_reduce_motion(slug.ends_with("-reduced")));
                // (The light is on the words again by then.)
                for _ in 0..160 {
                    pass(Duration::from_micros(16_667), window, cx)?;
                }
                match change {
                    None => save(slug.clone(), cx)?,
                    Some((_, _, to)) => {
                        match to.and_then(state) {
                            Some(to) => say(&mut conversation, session, &to, 2),
                            None => conversation = turn(session, None),
                        }
                        show(conversation, window, cx)?;
                        for frame in 0..=36u64 {
                            if frame % 3 == 0 {
                                save(format!("{slug}-{:03}", frame * 1_000 / 60), cx)?;
                            }
                            pass(Duration::from_micros(16_667), window, cx)?;
                        }
                    }
                }
                cx.update(|cx| cx.set_reduce_motion(false));
                cx.update_window(window, |_, window, _| window.remove_window())?;
                cx.run_until_parked();
            }
        }
    }
    Ok(())
}
