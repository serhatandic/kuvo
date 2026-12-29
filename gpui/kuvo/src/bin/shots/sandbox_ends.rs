//! A sandbox's first and last moments (`sandbox-*`, all of them `sandbox-moments`): from its payment
//! to its page, and its page once its plan ended.

use std::time::Duration;

use gpui::{AppContext as _, HeadlessAppContext, WindowHandle, px, size};
use kuvo::Workspace;
use kuvo::area::Area;
use kuvo::plans::page::Choice;
use kuvo::stand_in::cloud::{Cloud, Licence, Sandbox};
use kuvo::stand_in::{Replies, StandIn, ended};
use kuvo_box::BoxClient;
use kuvo_ui::{Appearance, TextSize, Theme};

use super::NOW;

const PICTURES: &[&str] = &[
    // Paid: waited for, waited for long, one that was given, and those bought getting ready.
    "arriving", "arriving-late", "arriving-late-narrow", "granted", "getting-ready",
    // To a plan without the work licence.
    "change-licence",
    // Its plan ended: its page in every state, a narrow window, from a tab it no longer has, over a
    // conversation on it, and in Kuvo Account.
    "ended-bots", "ended-two-days", "ended-last-day", "ended-no-bots", "ended-one-bot", "ended-many-bots", "ended-yearly", "ended-given",
    "ended-saving", "ended-exporting", "ended-verifying", "ended-saved", "ended-failed", "ended-payment", "ended-stuck", "ended-unknown",
    "ended-main", "ended-elsewhere", "ended-before", "ended-bots-narrow", "ended-many-bots-narrow", "ended-failed-narrow",
    "ended-from-storage", "ended-chat", "ended-chat-payment", "ended-chat-exporting", "ended-chat-narrow", "ended-account",
    // Any number of bots, any names, the smallest window, the largest text, two of them at once.
    "ended-two-bots", "ended-three-bots", "ended-five-bots", "ended-six-bots", "ended-hundred", "ended-hundred-narrow", "ended-five-bots-narrow",
    "ended-long-names", "ended-long-names-narrow", "ended-other-names", "ended-same-names", "ended-no-look", "ended-long-sandbox", "ended-long-sandbox-narrow",
    "ended-hundred-smallest", "ended-long-names-smallest", "ended-hundred-larger-smallest", "ended-long-names-larger", "ended-two-sandboxes", "ended-two-sandboxes-other",
    "ended-chat-long-sandbox", "ended-chat-long-sandbox-narrow",
];

/// The state a picture of an ended sandbox shows.
fn ended_state(picture: &str) -> &str {
    match picture.trim_start_matches("ended-").trim_end_matches("-narrow").trim_end_matches("-smallest").trim_end_matches("-larger").trim_end_matches("-other") {
        "from-storage" | "chat" | "account" => "bots",
        state => state.trim_start_matches("chat-"),
    }
}

fn cloud(picture: &str) -> Cloud {
    let sandbox = |name, state| Sandbox::new(name, "pro", "monthly", state, "2027-01-27T00:00:00.000Z");
    match picture {
        "granted" => Cloud { granted: Some("starter"), ..Cloud::signed_in(Vec::new(), Licence::None) },
        "change-licence" => Cloud::signed_in(vec![sandbox("Sandbox", "ready")], Licence::Included),
        _ if picture.starts_with("ended") => ended::cloud(ended_state(picture)),
        _ => Cloud::signed_in(vec![sandbox("Sandbox", "ready")], Licence::None),
    }
}

fn plays(cx: &mut HeadlessAppContext, window: WindowHandle<Workspace>, mac: &StandIn, picture: &str) -> anyhow::Result<()> {
    let goes_on = |cx: &mut HeadlessAppContext, seconds: u64| -> anyhow::Result<()> {
        for _ in 0..seconds {
            cx.advance_clock(Duration::from_secs(1));
            cx.run_until_parked();
        }
        cx.update_window(window.into(), |_, window, cx| window.simulate_next_frame(cx))?;
        cx.run_until_parked();
        Ok(())
    };
    let place = |cx: &mut HeadlessAppContext, place: &str| -> anyhow::Result<()> {
        window.update(cx, |app, window, cx| app.show_in_computers(place, window, cx))?;
        cx.run_until_parked();
        Ok(())
    };
    let page = |cx: &mut HeadlessAppContext| window.update(cx, |app, _, cx| app.area_view(Area::Settings).and_then(|view| view.read(cx).computers_page().cloned()).expect("Computers"));
    match picture {
        "ended-from-storage" => {
            window.update(cx, |app, window, cx| app.show_setting("box/key_sb_Sandbox/storage", window, cx))?;
            cx.run_until_parked();
        }
        "ended-account" => {
            window.update(cx, |app, window, cx| app.show_setting("yours/account", window, cx))?;
            cx.run_until_parked();
        }
        chat if chat.starts_with("ended-chat") => {
            window.update(cx, |app, window, cx| app.open_session_now("ses_recipes", window, cx))?;
            cx.run_until_parked();
            window.update(cx, |app, _, cx| {
                let view = app.conversation().expect("the conversation").clone();
                let conversation = ended::conversation(view.read(cx).client(), "ses_recipes");
                view.update(cx, |view, cx| view.take(kuvo_box::follow::ConversationUpdate::Conversation(conversation), cx));
            })?;
            cx.run_until_parked();
        }
        "ended-two-sandboxes-other" => place(cx, "computer:key_sb_Sandbox 2")?,
        ended if ended.starts_with("ended") => place(cx, "computer:key_sb_Sandbox")?,
        _ => {
            place(cx, if picture == "change-licence" { "plans:sub_Sandbox" } else { "plans" })?;
            let page = page(cx)?;
            let plans = page.read_with(cx, |page, _| page.plans().cloned()).expect("Plans");
            let plan = if matches!(picture, "granted" | "change-licence") { "starter" } else { "pro" };
            plans.update(cx, |plans, cx| plans.pick(Some(Choice::Plan(plan.into())), cx));
            if picture == "change-licence" {
                return goes_on(cx, 1);
            }
            plans.update(cx, |plans, cx| plans.go_on(cx));
            cx.run_until_parked();
            if picture != "granted" {
                mac.checkout_becomes("paid");
                plans.update(cx, |plans, cx| plans.check_now(cx));
                cx.run_until_parked();
            }
            if picture == "getting-ready" {
                let mut now = mac.cloud_now().expect("the account");
                now.sandboxes.extend(["Sandbox 2", "Sandbox 3"].map(|name| Sandbox::new(name, "pro", "monthly", "starting", "2027-01-27T00:00:00.000Z")));
                mac.cloud(now);
                page.update(cx, |_, cx| cx.emit(kuvo::computers::ComputersEvent::ReadAgain));
            }
            goes_on(cx, if picture.contains("late") { 31 } else { 2 })?;
        }
    }
    goes_on(cx, 1)
}

pub fn shots(cx: &mut HeadlessAppContext, only: &[String], out: &std::path::Path) -> anyhow::Result<()> {
    for picture in PICTURES {
        let slug = format!("sandbox-{picture}");
        if !only.is_empty() && !only.iter().any(|only| *only == slug || only == "sandbox-moments") {
            continue;
        }
        let room = if picture.ends_with("-narrow") { (720., 720.) } else if picture.ends_with("-smallest") { (720., 480.) } else { (1240., 820.) };
        cx.update(|cx| TextSize::set(if picture.contains("-larger") { TextSize::Larger } else { TextSize::Default }, cx));
        for appearance in [Appearance::Light, Appearance::Dark] {
            cx.update(|cx| Theme::set_appearance(appearance, cx));
            let mac = StandIn::at(Replies::Never, NOW);
            mac.share_setup_lists();
            mac.cloud(cloud(picture));
            let client = BoxClient::new(mac.clone());
            let window = cx.open_window(size(px(room.0), px(room.1)), |window, cx| {
                cx.new(|cx| {
                    let mut app = Workspace::new(client, false, window, cx);
                    app.set_now(NOW, cx);
                    app.read_at_once(cx);
                    app
                })
            })?;
            cx.run_until_parked();
            window.update(cx, |app, _, cx| app.account().clone().update(cx, |account, cx| account.refresh(cx)))?;
            cx.run_until_parked();
            plays(cx, window, &mac, picture)?;
            let image = cx.capture_screenshot(window.into())?;
            let name = format!("screens-{slug}-{}.png", appearance.slug());
            image.save(out.join(&name))?;
            println!("{name}: {}x{}", image.width(), image.height());
            cx.update_window(window.into(), |_, window, _| window.remove_window())?;
            cx.run_until_parked();
        }
    }
    cx.update(|cx| TextSize::set(TextSize::Default, cx));
    Ok(())
}
