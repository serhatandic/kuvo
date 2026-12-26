//! The picture on Kuvo's GitHub page (`readme`), light and dark: a bot's chat with its Activity
//! open (`stand_in::readme` has its made-up world). `docs/images/screenshot-{light,dark}.webp` are
//! made from it.

use std::path::Path;
use std::time::{Duration, Instant};

use gpui::{AnyWindowHandle, AppContext as _, HeadlessAppContext, px, size};
use kuvo::Workspace;
use kuvo::area::Area;
use kuvo::stand_in::readme::{LEAD, NEXT, conversation};
use kuvo::stand_in::{Replies, StandIn};
use kuvo_box::{BoxClient, Conversation, ConversationUpdate, Where};
use kuvo_ui::{ActiveTheme as _, Appearance, Theme};
use serde_json::json;

use super::NOW;

/// The window, and its sidebar's width.
const SIZE: (f32, f32) = (1440., 868.);
const SIDEBAR: f32 = 316.;

/// The picture's points to pixels.
const SCALE: f32 = 2.;
/// How round the window's corners are, in points.
const CORNER: f32 = 12.;

/// What the system draws round and over the app, and no shot has: its three buttons, the round
/// corners (see-through outside them) and a hairline, so the window has an edge on a page of its
/// own colour.
fn window_frame(image: &mut image::RgbaImage, edge: gpui::Rgba) {
    let blend = |under: &mut image::Rgba<u8>, color: [u8; 3], cover: f32| {
        for (channel, value) in color.into_iter().enumerate() {
            under.0[channel] = (f32::from(under.0[channel]) * (1. - cover) + f32::from(value) * cover).round() as u8;
        }
    };
    let edge = [edge.r, edge.g, edge.b].map(|channel| (channel * 255.).round() as u8);
    let (width, height) = (image.width() as f32, image.height() as f32);
    let corner = CORNER * SCALE;
    for (x, y, pixel) in image.enumerate_pixels_mut() {
        let (x, y) = (x as f32 + 0.5, y as f32 + 0.5);
        for (middle, color) in [(23., [255, 95, 87]), (46., [254, 188, 46]), (69., [40, 200, 64])] {
            let away = (x - middle * SCALE).hypot(y - 21. * SCALE);
            blend(pixel, color, (7. * SCALE - away + 0.5).clamp(0., 1.));
        }
        // How far inside the window's edge it is.
        let (across, down) = ((x - width / 2.).abs() - width / 2. + corner, (y - height / 2.).abs() - height / 2. + corner);
        let inside = corner - across.max(0.).hypot(down.max(0.)) - across.max(down).min(0.);
        blend(pixel, edge, (SCALE / 2. + 0.5 - inside).clamp(0., 1.));
        pixel.0[3] = ((inside + 0.5).clamp(0., 1.) * 255.).round() as u8;
    }
}

pub fn shots(cx: &mut HeadlessAppContext, only: &[String], out: &Path) -> anyhow::Result<()> {
    if !only.is_empty() && !only.iter().any(|one| one == "readme") {
        return Ok(());
    }
    for appearance in [Appearance::Light, Appearance::Dark] {
        cx.update(|cx| {
            use kuvo::yours::{Change, TextSize, change};
            Theme::set_appearance(appearance, cx);
            change(Change::TextSize(TextSize::Default), cx);
            change(Change::SidebarWidth(SIDEBAR), cx);
            // (No face caught in a blink.)
            cx.set_reduce_motion(true);
        });
        let mac = StandIn::at(Replies::Never, NOW);
        mac.readme(NOW);
        let window: AnyWindowHandle = cx.open_window(size(px(SIZE.0), px(SIZE.1)), |window, cx| cx.new(|cx| Workspace::new(BoxClient::new(mac), false, window, cx)))?.into();
        cx.update_window(window, |root, window, cx| {
            root.downcast::<Workspace>().expect("the workspace").update(cx, |workspace, cx| {
                workspace.set_now(NOW, cx);
                workspace.read_at_once(cx);
                workspace.read_bots_at_once(cx);
                workspace.show_area(Area::Bots, window, cx);
                workspace.open_bot_chat(LEAD.0, LEAD.1, None, window, cx);
                super::open_activity(workspace, cx);
                for line in kuvo::sidebar::lines(workspace) {
                    if let kuvo::sidebar::Line::Project(project) = line {
                        workspace.toggle_project(&project, cx);
                    }
                }
            });
        })?;
        cx.run_until_parked();
        // (What the box says began some time ago, by this computer's own clock, which has gone on.)
        let ahead = Instant::now().saturating_duration_since(cx.background_executor().now());
        cx.advance_clock(ahead);
        let mut newest_first = conversation(NOW);
        newest_first.reverse();
        let mut chat = Conversation::new(LEAD.1, Where::Agents);
        chat.catch_up(serde_json::from_value(json!(newest_first))?, None, &[], Some(true));
        chat.working_title = Some("Working…".into());
        chat.apply(&json!({ "type": "session.activity.updated", "data": { "sessionID": LEAD.1, "assistantMessageID": "msg_r_a2", "activity": {
            "phase": "running", "mark": "make", "title": "Running the shipping tests", "steps": 1, "order": 1,
            "line": { "step": "call_r1", "verb": "Running", "object": "the shipping tests", "running": true, "look": "work", "nods": 1, "timed": "{}", "from": 10_000, "elapsed": 53_000 },
        } } }));
        cx.update_window(window, |root, _, cx| {
            root.downcast::<Workspace>().expect("the workspace").update(cx, |workspace, cx| {
                let view = workspace.bot_chat().map(|(_, view)| view.clone()).expect("the bot's chat");
                view.update(cx, |view, cx| view.take(ConversationUpdate::Conversation(chat), cx));
                let composer = view.read(cx).composer().clone();
                composer.update(cx, |composer, cx| composer.set_suggestion(Some(kuvo_box::suggestion::Suggestion { id: "msg_r_a2".into(), text: NEXT.into() }), cx));
            });
        })?;
        for _ in 0..60 {
            cx.advance_clock(Duration::from_micros(16_667));
            cx.run_until_parked();
            cx.update_window(window, |_, window, cx| window.simulate_next_frame(cx))?;
            cx.run_until_parked();
        }
        let mut image = cx.capture_screenshot(window)?;
        let edge = cx.update(|cx| cx.theme().colors.border_strong.into());
        window_frame(&mut image, edge);
        let name = format!("screens-readme-{}.png", appearance.slug());
        image.save(out.join(&name))?;
        println!("{name}: {}x{}", image.width(), image.height());
        cx.update(|cx| cx.set_reduce_motion(false));
        cx.update_window(window, |_, window, _| window.remove_window())?;
        cx.run_until_parked();
    }
    Ok(())
}
