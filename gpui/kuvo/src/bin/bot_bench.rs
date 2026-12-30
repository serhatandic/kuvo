//! Measures what live bots cost in the app: the real window, its column full (ten bots at 40 pt over the
//! sessions) beside a bot's conversation of 500 messages (its 22 pt header), its page (64 pt), a session
//! as long, or the Work Queue, on the stand-in box,
//! drawn offscreen with the Mac's own text system. A minute of the test clock at 60 Hz (and one at
//! 120 Hz), a frame delivered each tick: the window is drawn only on a tick where a bot asked for a
//! frame or a bot's timer woke. Prints a table: frames drawn, the longest still gap, and the CPU
//! time of each whole-window draw.
//!
//! `cargo run --release -p kuvo --features shots --bin bot_bench`
//!
//! With `resting`, what bots with nothing to do cost: one, five and twenty of them, beside one at
//! work, pinned, and with the window behind another, over three minutes of the test clock.
//!
//! With `materials`, the same measure of what bots are made of, flat colour beside each material:
//! one pinned at work, twelve at work in the list, all at rest, and forty of them.

use std::{sync::Arc, time::Duration, time::Instant};

use gpui::{AnyWindowHandle, AppContext as _, HeadlessAppContext, px, size};
use kuvo::Workspace;
use kuvo::area::Area;
use kuvo::stand_in::{Replies, StandIn};
use kuvo_box::messages::Message;
use kuvo_box::{BoxClient, Conversation, ConversationUpdate, Where};
use kuvo_ui::{Appearance, Assets, Theme};
use serde_json::json;

const NOW: f64 = 1_794_650_000_000.0;

const REPLY: &str = "I found it. The form clears every field when the server says the email is taken, because the error path calls `reset()` before showing the message.\n\n- Moved the reset into the success path only, so a taken email keeps what was typed.\n- The error now shows **under the email field**, see [the docs](https://kuvo.run).\n\n```ts\nexport async function save(form: Form) {\n  const response = await api.post('/accounts', form);\n  if (response.ok) reset();\n  return response;\n}\n```\n\nBoth test suites pass.";

/// The conversation `session`, long: `count` messages, yours and its replies with lists and code.
fn conversation(session: &str, count: usize) -> Conversation {
    let messages: Vec<serde_json::Value> = (0..count)
        .map(|n| {
            let time = 1_000.0 + n as f64 * 1_000.0;
            if n % 2 == 0 {
                json!({ "type": "user", "id": format!("m{n:04}"), "time": { "created": time }, "text": format!("Message {n}: can you check the release notes?") })
            } else {
                json!({ "type": "assistant", "id": format!("m{n:04}"), "time": { "created": time }, "content": [{ "type": "text", "text": REPLY }] })
            }
        })
        .collect();
    let mut newest_first: Vec<Message> = serde_json::from_value(json!(messages)).expect("messages");
    newest_first.reverse();
    let mut conversation = Conversation::new(session, Where::Engine);
    conversation.catch_up(newest_first, None, &[], Some(false));
    conversation
}

const MORE: [(&str, &str, &str, &str); 6] = [
    ("bot_ada", "Ada", "mint", "loaf"),
    ("bot_bo", "Bo", "indigo", "capsule"),
    ("bot_cleo", "Cleo", "amber", "dome"),
    ("bot_dex", "Dex", "pink", "bloom"),
    ("bot_echo", "Echo", "orange", "squircle"),
    ("bot_fern", "Fern", "graphite", "round"),
];

#[derive(Clone, Copy)]
enum Shows {
    /// A bot's conversation: its header's copy beside the rows.
    Chat,
    /// A bot's page: its 64 pt copy beside the rows.
    Page,
    /// A session of yours: only the column's rows move.
    Session,
    /// The Work Queue, likewise.
    Queue,
}

/// The processor time this thread has taken: what else the computer does isn't counted.
fn thread_time() -> f64 {
    #[cfg(unix)]
    {
        let mut time = libc::timespec { tv_sec: 0, tv_nsec: 0 };
        // SAFETY: the clock is one every Unix has, and the time is ours to write.
        unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut time) };
        time.tv_sec as f64 + time.tv_nsec as f64 / 1e9
    }
    #[cfg(not(unix))]
    {
        static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
        START.get_or_init(Instant::now).elapsed().as_secs_f64()
    }
}

/// What one round of a scenario took.
#[derive(Clone, Copy)]
struct Round {
    frames: f64,
    pictures: f64,
    draw: f64,
    core: f64,
    first: f64,
    kept: usize,
    bytes: usize,
}

/// The window with bots of each material, the first `pinned` of them on top, `working` at work:
/// the quickest of its rounds, the materials taking turns. (Each round's work is the same, so what
/// one took longer is the computer's other work.)
fn materials() -> anyhow::Result<()> {
    StandIn::drift_said_only();
    let text_system = gpui_platform::current_platform(true).text_system();
    let mut cx = HeadlessAppContext::with_platform(text_system, Arc::new(Assets), gpui_platform::current_headless_renderer);
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    const COLORS: [&str; 10] = ["mint", "sky", "indigo", "violet", "pink", "coral", "orange", "amber", "lime", "graphite"];
    const SHAPES: [&str; 8] = ["round", "squircle", "pebble", "gem", "bloom", "loaf", "capsule", "dome"];
    // Label, bots, pinned, at work (from the first on), the window's height.
    let scenarios = [("1 pinned, at work", 1, 1, 1, 820.), ("12 in the list, at work", 12, 0, 12, 1100.), ("12 in the list and 1 pinned, at work", 13, 1, 13, 1100.), ("12 in the list, at rest", 12, 0, 0, 1100.), ("40 in the list, at work", 40, 0, 40, 2700.), ("40 in the list, at rest", 40, 0, 0, 2700.)];
    const MATERIALS: [&str; 5] = ["flat", "plush", "sticker", "matrix", "yarn"];
    const SECONDS: usize = 8;
    println!("| Scenario | Material | Frames/s | Pictures/s | A draw | One core | Over flat | First draw | Kept |\n|---|---|---|---|---|---|---|---|---|");
    // ("materials pinned": only the scenarios that say so, for longer.)
    let only = std::env::args().nth(2);
    for (label, count, pinned, working, height) in scenarios.into_iter().filter(|(label, ..)| only.as_ref().is_none_or(|only| label.contains(only.as_str()))) {
        let mut rounds: [Vec<Round>; MATERIALS.len()] = Default::default();
        let many = if count > 13 { 3 } else if only.is_some() { 15 } else { 7 };
        for turn in 0..many * MATERIALS.len() {
            let which = turn % MATERIALS.len();
            let material = MATERIALS[which];
            // (Its bots start anew, so each material's do the same.)
            cx.update(|cx| *kuvo::bot_face::faces(cx).borrow_mut() = Default::default());
            let stand_in = StandIn::at(Replies::Never, NOW);
            let ids: Vec<String> = (0..count).map(|n| format!("bot_made{n:02}")).collect();
            for (n, id) in ids.iter().enumerate() {
                stand_in.add_bot(id, &format!("Bot {n}"), json!({ "color": COLORS[n % 10], "shape": SHAPES[n % 8], "face": "calm", "material": material }));
                let state = if n < working { "working" } else { "idle" };
                stand_in.set_bot_now(id, json!({ "working": usize::from(n < working), "asking": 0, "state": state, "since": NOW }));
            }
            stand_in.change_bots(|bots| {
                bots.bots.retain(|bot| ids.iter().any(|id| bot["id"] == **id));
                bots.pins = Some(ids[..pinned].to_vec());
            });
            let client = BoxClient::new(stand_in);
            let window = cx.open_window(size(px(1280.), px(height)), |window, cx| cx.new(|cx| Workspace::new(client, false, window, cx)))?;
            let any: AnyWindowHandle = window.into();
            cx.update_window(any, |root, window, cx| {
                let workspace = root.downcast::<Workspace>().expect("the workspace");
                workspace.update(cx, |workspace, cx| {
                    workspace.set_now(NOW, cx);
                    workspace.read_at_once(cx);
                    workspace.show_area(Area::Bots, window, cx);
                });
            })?;
            cx.run_until_parked();
            let started = thread_time();
            cx.update_window(any, |_, window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            })?;
            let first = (thread_time() - started) * 1000.;
            let counted = |cx: &mut HeadlessAppContext| cx.update(|cx| {
                let faces = kuvo::bot_face::faces(cx);
                let faces = faces.borrow();
                faces.frames + faces.wakes
            });
            let mut step = |cx: &mut HeadlessAppContext| -> anyhow::Result<Option<f64>> {
                let before = counted(cx);
                cx.advance_clock(Duration::from_secs_f64(1. / 60.));
                cx.run_until_parked();
                let started = thread_time();
                cx.update_window(any, |_, window, cx| window.simulate_next_frame(cx))?;
                cx.run_until_parked();
                if counted(cx) == before {
                    return Ok(None);
                }
                cx.update_window(any, |_, window, cx| window.draw(cx).clear(cx))?;
                Ok(Some(thread_time() - started))
            };
            for _ in 0..120 {
                step(&mut cx)?;
            }
            let drawn = cx.update(|cx| kuvo_ui::bot::pictures_drawn(cx));
            let (mut frames, mut draw) = (0., 0.);
            for _ in 0..60 * SECONDS {
                if let Some(took) = step(&mut cx)? {
                    frames += 1.;
                    draw += took;
                }
            }
            let drawn = cx.update(|cx| kuvo_ui::bot::pictures_drawn(cx)) - drawn;
            let (kept, bytes) = cx.update(|cx| kuvo_ui::bot::pictures_kept(cx));
            let seconds = SECONDS as f64;
            rounds[which].push(Round { frames: frames / seconds, pictures: drawn as f64 / seconds, draw: draw * 1000. / f64::max(frames, 1.), core: draw * 100. / seconds, first, kept, bytes });
            cx.update_window(any, |_, window, _| window.remove_window())?;
            cx.run_until_parked();
        }
        let quickest = rounds.map(|rounds| rounds.into_iter().min_by(|a, b| a.core.total_cmp(&b.core)).expect("a round"));
        for (material, round) in MATERIALS.iter().zip(quickest) {
            println!("| {label} | {material} | {:.1} | {:.1} | {:.2} ms | {:.2}% | {:+.2} | {:.1} ms | {}, {:.1} MB |",
                round.frames, round.pictures, round.draw, round.core, round.core - quickest[0].core, round.first, round.kept, round.bytes as f64 / 1e6);
        }
    }
    Ok(())
}

/// A window over the app's, which has the keyboard.
struct Another;

impl gpui::Render for Another {
    fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl gpui::IntoElement {
        gpui::div()
    }
}

/// What bots at rest cost: frames a minute, and the processor time of all the window does meanwhile.
fn resting() -> anyhow::Result<()> {
    StandIn::drift_said_only();
    let text_system = gpui_platform::current_platform(true).text_system();
    let mut cx = HeadlessAppContext::with_platform(text_system, Arc::new(Assets), gpui_platform::current_headless_renderer);
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    const COLORS: [&str; 10] = ["mint", "sky", "indigo", "violet", "pink", "coral", "orange", "amber", "lime", "graphite"];
    const SHAPES: [&str; 8] = ["round", "squircle", "pebble", "gem", "bloom", "loaf", "capsule", "dome"];
    const MINUTES: usize = 3;
    // Bots, pinned, at work (from the first on), what they're made of. (The last of them is the
    // stand-in's own on another computer, flat and at rest.)
    let scenarios = [(1, 0, 0, "flat"), (5, 0, 0, "flat"), (20, 0, 0, "flat"), (7, 6, 0, "flat"), (2, 0, 1, "flat"), (21, 0, 1, "flat"),
        (20, 0, 0, "plush"), (20, 0, 0, "sticker"), (20, 0, 0, "matrix"), (20, 0, 0, "yarn")];
    println!("| Bots | Window | Frames a minute | Longest still gap | A draw | Processor a minute | One core |\n|---|---|---|---|---|---|---|");
    for (count, pinned, working, material) in scenarios {
        for behind in [false, true] {
            cx.update(|cx| *kuvo::bot_face::faces(cx).borrow_mut() = Default::default());
            let stand_in = StandIn::at(Replies::Never, NOW);
            let ids: Vec<String> = (0..count - 1).map(|n| format!("bot_made{n:02}")).collect();
            for (n, id) in ids.iter().enumerate() {
                stand_in.add_bot(id, &format!("Bot {n}"), json!({ "color": COLORS[n % 10], "shape": SHAPES[n % 8], "face": "calm", "material": material }));
                let state = if n < working { "working" } else { "idle" };
                stand_in.set_bot_now(id, json!({ "working": usize::from(n < working), "asking": 0, "state": state, "since": NOW }));
            }
            stand_in.change_bots(|bots| {
                bots.bots.retain(|bot| ids.iter().any(|id| bot["id"] == **id));
                bots.pins = Some(ids[..pinned].to_vec());
            });
            let client = BoxClient::new(stand_in);
            let window = cx.open_window(size(px(1280.), px(1500.)), |window, cx| cx.new(|cx| Workspace::new(client, false, window, cx)))?;
            let any: AnyWindowHandle = window.into();
            cx.update_window(any, |root, window, cx| {
                let workspace = root.downcast::<Workspace>().expect("the workspace");
                workspace.update(cx, |workspace, cx| {
                    workspace.set_now(NOW, cx);
                    workspace.read_at_once(cx);
                    workspace.show_area(Area::Bots, window, cx);
                });
                window.activate_window();
            })?;
            cx.run_until_parked();
            let over = if behind {
                let over: AnyWindowHandle = cx.open_window(size(px(200.), px(200.)), |_, cx| cx.new(|_| Another))?.into();
                cx.update_window(over, |_, window, _| window.activate_window())?;
                Some(over)
            } else {
                None
            };
            cx.run_until_parked();
            let active = cx.update_window(any, |_, window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
                window.is_window_active()
            })?;
            assert_eq!(active, !behind);
            let counted = |cx: &mut HeadlessAppContext| cx.update(|cx| {
                let faces = kuvo::bot_face::faces(cx);
                let faces = faces.borrow();
                faces.frames + faces.wakes
            });
            let (mut frames, mut draw, mut gap, mut longest) = (0usize, 0., 0usize, 0usize);
            // (The first twenty seconds: what's awake as it's first shown comes to rest.)
            for tick in 0..60 * (20 + 60 * MINUTES) {
                let before = counted(&mut cx);
                cx.advance_clock(Duration::from_secs_f64(1. / 60.));
                cx.run_until_parked();
                let started = thread_time();
                cx.update_window(any, |_, window, cx| window.simulate_next_frame(cx))?;
                cx.run_until_parked();
                let drawn = counted(&mut cx) != before;
                if drawn {
                    cx.update_window(any, |_, window, cx| window.draw(cx).clear(cx))?;
                }
                let took = thread_time() - started;
                if tick < 60 * 20 {
                    continue;
                }
                if drawn {
                    frames += 1;
                    draw += took;
                    longest = longest.max(gap);
                    gap = 0;
                } else {
                    gap += 1;
                }
            }
            longest = longest.max(gap);
            let what = match (pinned, working) { (0, 0) => format!("{count} at rest"), (0, _) => format!("{} at rest, {working} at work", count - working), _ => format!("{count} at rest, {pinned} of them pinned") };
            let minutes = MINUTES as f64;
            println!("| {what}, {material} | {} | {:.0} | {:.1} s | {:.2} ms | {:.0} ms | {:.2}% |", if behind { "behind another" } else { "in front" },
                frames as f64 / minutes, longest as f64 / 60., draw * 1000. / f64::max(frames as f64, 1.), draw * 1000. / minutes, draw * 100. / minutes / 60.);
            for window in over.into_iter().chain([any]) {
                cx.update_window(window, |_, window, _| window.remove_window())?;
            }
            cx.run_until_parked();
        }
    }
    Ok(())
}

fn main() -> anyhow::Result<()> {
    if std::env::args().any(|arg| arg == "resting") {
        return resting();
    }
    if std::env::args().any(|arg| arg == "materials") {
        return materials();
    }
    // (A screen set up as no test does may meet drift from the box: said, not stopped on.)
    StandIn::drift_said_only();
    let text_system = gpui_platform::current_platform(true).text_system();
    let mut cx = HeadlessAppContext::with_platform(text_system, Arc::new(Assets), gpui_platform::current_headless_renderer);
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let idle = json!({ "working": 0, "asking": 0, "state": "idle", "since": NOW });
    let mixed = [("bot_release", "working"), ("bot_mira", "thinking"), ("bot_ada", "needsYou"), ("bot_bo", "asleep"), ("bot_cleo", "blocked"), ("bot_dex", "working")];
    let scenarios: [(&str, &[(&str, &str)], Shows, bool, u32); 13] = [
        ("All idle", &[], Shows::Chat, false, 60),
        ("One working", &[("bot_release", "working")], Shows::Chat, false, 60),
        ("One working, 120 Hz display", &[("bot_release", "working")], Shows::Chat, false, 120),
        ("One thinking", &[("bot_release", "thinking")], Shows::Chat, false, 60),
        ("One needs you", &[("bot_release", "needsYou")], Shows::Chat, false, 60),
        ("One blocked", &[("bot_release", "blocked")], Shows::Chat, false, 60),
        ("A mix: 2 working, thinking, needs you, asleep, blocked, 4 idle", &mixed, Shows::Chat, false, 60),
        ("The same mix, 120 Hz display", &mixed, Shows::Chat, false, 120),
        ("One asleep, on its 64 pt page", &[("bot_release", "asleep")], Shows::Page, false, 60),
        ("One working, a session open", &[("bot_release", "working")], Shows::Session, false, 60),
        ("The mix, a session open", &mixed, Shows::Session, false, 60),
        ("One working, the Work Queue open", &[("bot_release", "working")], Shows::Queue, false, 60),
        ("All idle, Reduce Motion", &[], Shows::Chat, true, 60),
    ];
    println!("| Scenario | Frames drawn in 60 s | Longest still gap | Draw (CPU) avg / p95 / max | CPU a minute |\n|---|---|---|---|---|");
    for (label, changes, shows, reduced, hz) in scenarios {
        let stand_in = StandIn::at(Replies::Never, NOW);
        for (id, name, color, shape) in MORE {
            stand_in.add_bot(id, name, json!({ "color": color, "shape": shape, "face": "calm" }));
        }
        for bot in ["bot_mira", "bot_inbox", "bot_release", "bot_docs"] {
            stand_in.set_bot_now(bot, idle.clone());
        }
        for (bot, state) in changes {
            let (working, asking) = (usize::from(matches!(*state, "working" | "thinking")), usize::from(*state == "needsYou"));
            stand_in.set_bot_now(bot, json!({ "working": working, "asking": asking, "state": state, "since": NOW }));
        }
        cx.update(|cx| cx.set_reduce_motion(reduced));
        let client = BoxClient::new(stand_in);
        let window = cx.open_window(size(px(1280.), px(820.)), |window, cx| cx.new(|cx| Workspace::new(client, false, window, cx)))?;
        let any: AnyWindowHandle = window.into();
        cx.update_window(any, |root, window, cx| {
            let workspace = root.downcast::<Workspace>().expect("the workspace");
            workspace.update(cx, |workspace, cx| {
                workspace.set_now(NOW, cx);
                workspace.read_at_once(cx);
                match shows {
                    Shows::Chat | Shows::Page => workspace.show_area(Area::Bots, window, cx),
                    Shows::Queue => workspace.show_area(Area::Queue, window, cx),
                    Shows::Session => {
                        workspace.open_read_at_once("ses_signup", window, cx);
                        if let Some(view) = workspace.conversation().cloned() {
                            view.update(cx, |view, cx| view.take(ConversationUpdate::Conversation(conversation("ses_signup", 500)), cx));
                        }
                    }
                }
                if let Shows::Chat = shows {
                    workspace.open_bot_chat("bot_release", "ses_release", None, window, cx);
                    // Its conversation long, as a bot's gets: what a frame of the window redraws.
                    if let Some((_, view)) = workspace.bot_chat() {
                        view.clone().update(cx, |view, cx| view.take(ConversationUpdate::Conversation(conversation("ses_release", 500)), cx));
                    }
                }
            });
        })?;
        if let Shows::Page = shows {
            cx.update_window(any, |root, _, cx| {
                let workspace = root.downcast::<Workspace>().expect("the workspace");
                let view = workspace.read(cx).area_view(Area::Bots).cloned().expect("Bots");
                view.update(cx, |view, cx| view.select(Some("bot:bot_release".into()), cx));
            })?;
        }
        cx.run_until_parked();
        cx.update_window(any, |_, window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        })?;
        // Two seconds to settle in (what's first drawn starts settled; this passes its first glance).
        let tick = Duration::from_secs_f64(1. / hz as f64);
        let counted = |cx: &mut HeadlessAppContext| cx.update(|cx| {
            let faces = kuvo::bot_face::faces(cx);
            let faces = faces.borrow();
            faces.frames + faces.wakes
        });
        let step = |cx: &mut HeadlessAppContext| -> anyhow::Result<Option<f64>> {
            let before = counted(cx);
            cx.advance_clock(tick);
            cx.run_until_parked();
            cx.update_window(any, |_, window, cx| window.simulate_next_frame(cx))?;
            cx.run_until_parked();
            if counted(cx) == before {
                return Ok(None);
            }
            let started = Instant::now();
            cx.update_window(any, |_, window, cx| window.draw(cx).clear(cx))?;
            Ok(Some(started.elapsed().as_secs_f64() * 1000.))
        };
        for _ in 0..2 * hz {
            step(&mut cx)?;
        }
        let (mut times, mut gap, mut longest) = (Vec::new(), 0u32, 0u32);
        for _ in 0..60 * hz {
            match step(&mut cx)? {
                Some(ms) => {
                    times.push(ms);
                    longest = longest.max(gap);
                    gap = 0;
                }
                None => gap += 1,
            }
        }
        longest = longest.max(gap);
        times.sort_by(f64::total_cmp);
        let avg = if times.is_empty() { 0. } else { times.iter().sum::<f64>() / times.len() as f64 };
        let p95 = times.get(times.len().saturating_sub(1) * 95 / 100).copied().unwrap_or(0.);
        let max = times.last().copied().unwrap_or(0.);
        println!("| {label} | {} ({:.1}/s) | {:.1} s | {avg:.2} / {p95:.2} / {max:.2} ms | {:.0} ms |", times.len(), times.len() as f64 / 60., longest as f64 / hz as f64, times.iter().sum::<f64>());
        cx.update_window(any, |_, window, _| window.remove_window())?;
        cx.run_until_parked();
    }
    Ok(())
}
