//! Measures what a working chat costs in the app: the real window with a conversation of 500
//! messages whose turn runs, on the stand-in box, drawn offscreen. A minute of the test clock at
//! 60 Hz, a frame delivered each tick, while its agent thinks, runs a command every few seconds and
//! streams a few words. Prints a table: frames drawn, and the CPU time of the ticks that drew. How
//! many minutes can follow, and then only a bot's chat is measured: at rest, at work and at work with Reduce Motion.
//!
//! `cargo run --release -p kuvo --features shots --bin chat_bench [minutes [part of a scenario's name]]`

use std::{sync::Arc, time::Duration, time::Instant};

use gpui::{AnyWindowHandle, AppContext as _, Context, Entity, HeadlessAppContext, IntoElement, ParentElement as _, Render, Styled as _, Window, div, px, size};
use kuvo::Workspace;
use kuvo::stand_in::{Replies, StandIn};
use kuvo_box::messages::Message;
use kuvo_box::{BoxClient, Conversation, ConversationUpdate, Where};
use kuvo_ui::{Appearance, Assets, Theme};
use serde_json::{Value, json};

const NOW: f64 = 1_794_650_000_000.0;
const SESSION: &str = "ses_dark";
const BOT: &str = "ses_mira";
const HZ: u32 = 60;

const REPLY: &str = "I found it. The form clears every field when the server says the email is taken.\n\n- Moved the reset into the success path only.\n- The error now shows **under the email field**.\n\nBoth test suites pass.";

/// The window's root: drawn once each time the window is.
struct Counted {
    workspace: Entity<Workspace>,
    frames: usize,
}

impl Render for Counted {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.frames += 1;
        div().size_full().child(self.workspace.clone())
    }
}

/// A conversation of 500 messages, its last turn begun.
fn conversation(session: &str, running: bool) -> Conversation {
    let mut messages: Vec<Value> = (0..500)
        .map(|n| {
            let time = 1_000.0 + n as f64 * 1_000.0;
            if n % 2 == 0 {
                json!({ "type": "user", "id": format!("m{n:04}"), "time": { "created": time }, "text": format!("Message {n}: can you check the release notes?") })
            } else {
                json!({ "type": "assistant", "id": format!("m{n:04}"), "time": { "created": time }, "content": [{ "type": "text", "text": REPLY }] })
            }
        })
        .collect();
    messages.push(json!({ "type": "user", "id": "go", "time": { "created": 600_000.0 }, "text": "Tidy the settings page." }));
    messages.push(json!({ "type": "assistant", "id": "a", "time": { "created": 601_000.0 }, "content": [{ "type": "text", "text": "I'll look at the settings first." }] }));
    let mut newest_first: Vec<Message> = serde_json::from_value(json!(messages)).expect("messages");
    newest_first.reverse();
    let mut conversation = Conversation::new(session, Where::Agents);
    conversation.working_title = Some("Working…".into());
    conversation.catch_up(newest_first, None, &[], Some(running));
    conversation
}

/// What its box says at `tick` of the minute: every four seconds a command starts and ends two
/// seconds later, and the agent thinks, with what the turn is doing each time. (Code from before the line reads no
/// activity: the same events cost it nothing.)
fn events(session: &str, tick: u32) -> Vec<Value> {
    let (round, at) = (tick / (4 * HZ), tick % (4 * HZ));
    let said = |kind: &str, more: Value| {
        let mut data = json!({ "sessionID": session, "assistantMessageID": "a", "id": format!("c{round}") });
        data.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        json!({ "type": kind, "data": data })
    };
    let doing = |phase: &str, mark: &str, title: &str| {
        let (verb, object) = title.split_once(' ').unwrap_or((title, ""));
        let line = json!({ "step": format!("c{round}"), "verb": verb, "object": object, "running": phase == "running", "look": if phase == "running" { "work" } else { "think" } });
        said("session.activity.updated", json!({ "activity": { "phase": phase, "mark": mark, "title": title, "elapsed": 0, "steps": round, "order": tick + 1, "line": line } }))
    };
    match at {
        60 => vec![
            said("session.tool.input.started", json!({ "name": "shell" })),
            said("session.tool.called", json!({ "input": { "command": "npm test" } })),
        ],
        90 => vec![doing("running", "make", "Running the tests")],
        180 => vec![
            said("session.tool.success", json!({ "content": [{ "type": "text", "text": "ok" }] })),
            doing("thinking", "think", "Thinking"),
        ],
        _ => Vec::new(),
    }
}

fn main() -> anyhow::Result<()> {
    StandIn::drift_said_only();
    let text_system = gpui_platform::current_platform(true).text_system();
    let mut cx = HeadlessAppContext::with_platform(text_system, Arc::new(Assets), gpui_platform::current_headless_renderer);
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let only: Option<u32> = std::env::args().nth(1).and_then(|minutes| minutes.parse().ok());
    let minutes = only.unwrap_or(1);
    println!("| Scenario | Frames drawn in {minutes} min | Sidebar | Chat | Ticks that drew (CPU) avg / p95 / max | CPU a minute |\n|---|---|---|---|---|---|");
    // (`others`: the other sessions at work, each with its spinner in the sidebar.)
    const SIX: &[&str] = &["ses_signup", "ses_cms", "ses_limits", "ses_webhook", "ses_push", "ses_recipes"];
    // (`faces`: the window is in front, so the faces in the sidebar blink; `at_work`: which of them work.)
    for (label, session, running, commands, reduced, others, faces, at_work) in [
        ("Nothing running", SESSION, false, false, false, &[][..], false, &[][..]),
        ("Nothing here, one other session at work", SESSION, false, false, false, &SIX[..1], false, &[][..]),
        ("Nothing here, six other sessions at work", SESSION, false, false, false, SIX, false, &[][..]),
        ("A long think", SESSION, true, false, false, &[], false, &[][..]),
        ("Commands come and go", SESSION, true, true, false, &[], false, &[][..]),
        ("Commands come and go, Reduce Motion", SESSION, true, true, true, &[], false, &[][..]),
        ("Commands come and go, one other session at work", SESSION, true, true, false, &SIX[..1], false, &[][..]),
        ("Commands come and go, six other sessions at work", SESSION, true, true, false, SIX, false, &[][..]),
        ("A bot's chat, nothing running", BOT, false, false, false, &[], false, &[][..]),
        ("A bot at work", BOT, true, true, false, &[], false, &[][..]),
        ("A bot at work, Reduce Motion", BOT, true, true, true, &[], false, &[]),
        ("In front, all bots at rest", BOT, false, false, false, &[], true, &[]),
        ("In front, another bot at work", BOT, false, false, false, &[], true, &["bot_inbox"]),
        ("In front, the open chat's bot at work", BOT, true, true, false, &[], true, &["bot_mira"]),
    ] {
        let named = std::env::args().nth(2);
        if only.is_some() && session != BOT || named.is_some_and(|named| !label.contains(&named)) {
            continue;
        }
        cx.update(|cx| cx.set_reduce_motion(reduced));
        let stand_in = StandIn::at(Replies::Never, NOW);
        for session in SIX {
            stand_in.set_running(session, others.contains(session));
        }
        // (Only the chat's own line moves: the faces in the sidebar rest.)
        if session == BOT {
            for bot in ["bot_mira", "bot_inbox", "bot_release", "bot_docs"] {
                stand_in.set_bot_now(bot, if at_work.contains(&bot) { json!({ "state": "working", "working": 1 }) } else { json!({ "state": "idle" }) });
            }
        }
        let client = BoxClient::new(stand_in);
        let window = cx.open_window(size(px(1280.), px(820.)), |window, cx| {
            let workspace = cx.new(|cx| Workspace::new(client, false, window, cx));
            cx.new(|_| Counted { workspace, frames: 0 })
        })?;
        let any: AnyWindowHandle = window.into();
        if faces {
            cx.update_window(any, |_, window, _| window.activate_window())?;
        }
        let mut conversation = conversation(session, running);
        let (root, view) = cx.update_window(any, |root, window, cx| {
            let root = root.downcast::<Counted>().expect("the root");
            let workspace = root.read(cx).workspace.clone();
            let view = workspace.update(cx, |workspace, cx| {
                workspace.set_now(NOW, cx);
                workspace.read_at_once(cx);
                if session == BOT {
                    workspace.show_area(kuvo::area::Area::Bots, window, cx);
                    workspace.open_bot_chat("bot_mira", session, None, window, cx);
                    return workspace.bot_chat().expect("the bot's chat").1.clone();
                }
                workspace.open_read_at_once(session, window, cx);
                workspace.conversation().expect("the conversation").clone()
            });
            (root, view)
        })?;
        let take = |conversation: &Conversation, cx: &mut HeadlessAppContext| {
            let conversation = conversation.clone();
            cx.update(|cx| view.update(cx, |view, cx| view.take(ConversationUpdate::Conversation(conversation), cx)));
        };
        take(&conversation, &mut cx);
        cx.run_until_parked();
        // (How often the sidebar's list and the chat were drawn.)
        let parts = |cx: &mut HeadlessAppContext| cx.update(|cx| (root.read(cx).workspace.read(cx).list_drawn(), view.read(cx).drawn()));
        let (mut times, mut drawn) = (Vec::new(), (0, 0));
        let tick = Duration::from_secs_f64(1. / HZ as f64);
        // (Two seconds to settle in.)
        for n in 0..(60 * minutes + 2) * HZ {
            if n == 2 * HZ {
                times.clear();
                drawn = parts(&mut cx);
            }
            let before = cx.update(|cx| root.read(cx).frames);
            let started = Instant::now();
            if commands && n >= 2 * HZ {
                let said = events(session, n - 2 * HZ);
                if !said.is_empty() {
                    said.iter().for_each(|event| {
                        conversation.apply(event);
                    });
                    take(&conversation, &mut cx);
                }
            }
            cx.advance_clock(tick);
            cx.run_until_parked();
            cx.update_window(any, |_, window, cx| window.simulate_next_frame(cx))?;
            cx.run_until_parked();
            let frames = cx.update(|cx| root.read(cx).frames) - before;
            if frames > 0 {
                times.push((started.elapsed().as_secs_f64() * 1000., frames));
            }
        }
        let frames: usize = times.iter().map(|(_, frames)| frames).sum();
        let mut each: Vec<f64> = times.iter().map(|(ms, _)| *ms).collect();
        each.sort_by(f64::total_cmp);
        let avg = if each.is_empty() { 0. } else { each.iter().sum::<f64>() / each.len() as f64 };
        let p95 = each.get(each.len().saturating_sub(1) * 95 / 100).copied().unwrap_or(0.);
        let (list, chat) = parts(&mut cx);
        println!("| {label} | {frames} ({:.1}/s) | {} | {} | {avg:.2} / {p95:.2} / {:.2} ms | {:.0} ms |", frames as f64 / f64::from(60 * minutes), list - drawn.0, chat - drawn.1, each.last().copied().unwrap_or(0.), each.iter().sum::<f64>() / f64::from(minutes));
        cx.update_window(any, |_, window, _| window.remove_window())?;
        cx.run_until_parked();
    }
    Ok(())
}
