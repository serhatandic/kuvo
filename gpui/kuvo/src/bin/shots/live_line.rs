//! The line under a conversation while its agent works, in each of its states, in a session and in a
//! bot's chat (`line-<who>-<state>`, `-narrow`); and one nod, frame by frame (`line-nod-<who>-<ms>`).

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
    let line = |step: &str, verb: &str, object: &str, running: bool, look: &str, nods: u32| json!({ "step": step, "verb": verb, "object": object, "running": running, "look": look, "nods": nods });
    let timed = |mut line: Value, words: &str, seconds: u64| {
        for (key, value) in [("timed", json!(words)), ("from", json!(10_000)), ("elapsed", json!(seconds * 1_000))] {
            line[key] = value;
        }
        line
    };
    let noted = |mut line: Value, note: &str| {
        line["note"] = json!(note);
        line
    };
    vec![
        ("first", Some(line("thinking", "Thinking", "", false, "start", 0))),
        ("thinking", Some(timed(line("thinking", "Thinking", "", false, "think", 0), "{}", 14))),
        ("running", Some(line("t5", "Running", "the settings tests", true, "work", 4))),
        ("long", Some(timed(line("t5", "Running", "the settings tests", true, "work", 4), "{}", 84))),
        ("hour", Some(timed(line("t5", "Running", "the settings tests", true, "work", 4), "{}", 3_912))),
        ("quick", Some(line("t5", "Read", "4 files", false, "work", 5))),
        ("done", Some(line("t5", "Ran", "the settings tests", false, "work", 5))),
        ("after", Some(timed(line("t5", "Ran", "the settings tests", false, "think", 5), "thinking {}", 24))),
        ("subagent", Some(timed(line("t6", "Waiting for a subagent:", "Look for what still reads the old settings", true, "work", 5), "{}", 190))),
        ("you", Some(line("ask", "", "Needs your answer", false, "you", 5))),
        ("failed", Some(noted(line("t5", "Running", "the settings tests", false, "work", 4), "failed"))),
        ("quiet", Some(noted(line("t5", "Ran", "the settings tests", false, "shut", 5), "no word for 2 min"))),
        ("writing", Some(line("text", "Writing", "", true, "work", 5))),
        ("finished", None),
    ]
}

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
    if line.is_some_and(|line| line["step"] == "text") {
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
        "activity": { "phase": "running", "mark": "make", "title": title.trim(), "steps": line["nods"], "order": order, "line": line } } }));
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
        cases.extend(states().into_iter().filter(|(state, _)| matches!(*state, "hour" | "after" | "subagent" | "you" | "quiet")).map(|(state, line)| (format!("line-{who}-{state}-narrow"), 420., line)));
        cases.push((format!("line-nod-{who}"), 1080., None));
        cases.push((format!("line-{who}-reduced"), 1080., None));
        // (720 is the narrowest the window goes.)
        cases.push((format!("line-{who}-switched"), 720., states().into_iter().find(|(state, _)| *state == "running").and_then(|(_, line)| line)));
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
                let (nods, reduced) = (slug.starts_with("line-nod-"), slug.ends_with("-reduced"));
                let first = if nods || reduced { states().into_iter().find(|(state, _)| *state == "running").and_then(|(_, line)| line) } else { line.clone() };
                // (What the box says began some time ago, by this computer's own clock, which has gone on.)
                let ahead = Instant::now().saturating_duration_since(cx.background_executor().now());
                cx.advance_clock(ahead);
                let mut conversation = match first.as_ref().filter(|_| slug.ends_with("-switched")) {
                    Some(line) => switched(session, line),
                    None => turn(session, first.as_ref()),
                };
                show(conversation.clone(), window, cx)?;
                cx.update(|cx| cx.set_reduce_motion(reduced));
                for _ in 0..90 {
                    pass(Duration::from_micros(16_667), window, cx)?;
                }
                if nods || reduced {
                    let done = states().into_iter().find(|(state, _)| *state == "done").and_then(|(_, line)| line).expect("a step done");
                    say(&mut conversation, session, &done, 2);
                    show(conversation, window, cx)?;
                    if nods {
                        for frame in 0..=26u64 {
                            save(format!("{slug}-{:03}", frame * 1_000 / 60), cx)?;
                            pass(Duration::from_micros(16_667), window, cx)?;
                        }
                    }
                }
                if !nods {
                    save(slug.clone(), cx)?;
                }
                cx.update(|cx| cx.set_reduce_motion(false));
                cx.update_window(window, |_, window, _| window.remove_window())?;
                cx.run_until_parked();
            }
        }
    }
    Ok(())
}
