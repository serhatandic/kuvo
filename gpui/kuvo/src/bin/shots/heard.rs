//! "How did you hear about Kuvo?" over what was just bought.

use std::time::Duration;

use gpui::{AppContext as _, HeadlessAppContext, px, size};
use kuvo::Workspace;
use kuvo::area::Area;
use kuvo::plans::page::Choice;
use kuvo::stand_in::cloud::{Cloud, Licence, Sandbox};
use kuvo::stand_in::{Replies, StandIn};
use kuvo_box::BoxClient;
use kuvo_ui::{Appearance, Theme};

use super::NOW;

const PICTURES: &[&str] = &["sandbox", "licence", "typing", "typed", "answered", "narrow"];

pub fn shots(cx: &mut HeadlessAppContext, only: &[String], out: &std::path::Path) -> anyhow::Result<()> {
    for &picture in PICTURES {
        if !only.is_empty() && !only.iter().any(|only| only == "heard" || only == &format!("heard-{picture}")) {
            continue;
        }
        let room = if picture == "narrow" { (760., 640.) } else { (1240., 820.) };
        let licence = picture == "licence";
        for appearance in [Appearance::Light, Appearance::Dark] {
            cx.update(|cx| Theme::set_appearance(appearance, cx));
            let mac = StandIn::at(Replies::Never, NOW);
            mac.share_setup_lists();
            mac.cloud(Cloud { ask_heard: true, ..Cloud::signed_in(Vec::new(), Licence::None) });
            let client = BoxClient::new(mac.clone());
            let window = cx.open_window(size(px(room.0), px(room.1)), |window, cx| {
                window.activate_window();
                cx.new(|cx| {
                    let mut app = Workspace::new(client, false, window, cx);
                    app.set_now(NOW, cx);
                    app.read_at_once(cx);
                    app
                })
            })?;
            cx.run_until_parked();
            let goes_on = |cx: &mut HeadlessAppContext, halves: u64| -> anyhow::Result<()> {
                for _ in 0..halves {
                    cx.advance_clock(Duration::from_millis(500));
                    cx.run_until_parked();
                }
                cx.update_window(window.into(), |_, window, cx| window.simulate_next_frame(cx))?;
                cx.run_until_parked();
                Ok(())
            };
            window.update(cx, |app, window, cx| {
                app.account().clone().update(cx, |account, cx| account.refresh(cx));
                app.show_in_computers("plans", window, cx);
            })?;
            cx.run_until_parked();
            let page = window.read_with(cx, |app, cx| app.area_view(Area::Settings).and_then(|view| view.read(cx).computers_page().cloned()))?.expect("Computers");
            let plans = page.read_with(cx, |page, _| page.plans().cloned()).expect("Plans");
            plans.update(cx, |plans, cx| {
                plans.pick(Some(if licence { Choice::Licence } else { Choice::Plan("pro".into()) }), cx);
                plans.go_on(cx);
            });
            cx.run_until_parked();
            let sandboxes = if licence { Vec::new() } else { vec![Sandbox::new("Sandbox", "pro", "monthly", "starting", "2027-01-27T00:00:00.000Z")] };
            mac.cloud(Cloud { ask_heard: true, checkout: "paid", ..Cloud::signed_in(if licence { sandboxes.clone() } else { Vec::new() }, if licence { Licence::Own } else { Licence::None }) });
            plans.update(cx, |plans, cx| plans.check_now(cx));
            goes_on(cx, 2)?;
            if !licence {
                mac.cloud(Cloud { ask_heard: true, checkout: "paid", ..Cloud::signed_in(sandboxes, Licence::Included) });
                page.update(cx, |_, cx| cx.emit(kuvo::computers::ComputersEvent::ReadAgain));
                cx.run_until_parked();
            }
            goes_on(cx, 4)?;
            goes_on(cx, 1)?;
            window.update(cx, |app, window, cx| match picture {
                "answered" => app.answers_heard(Some("youtube"), "", window, cx),
                "typing" => app.answers_heard(None, "The Changelog podcast", window, cx),
                "typed" => {
                    app.answers_heard(None, "The Changelog podcast", window, cx);
                    app.answers_heard(Some("other"), "", window, cx);
                }
                _ => {}
            })?;
            goes_on(cx, 1)?;
            let image = cx.capture_screenshot(window.into())?;
            let name = format!("screens-heard-{picture}-{}.png", appearance.slug());
            image.save(out.join(&name))?;
            println!("{name}: {}x{}", image.width(), image.height());
            cx.update_window(window.into(), |_, window, _| window.remove_window())?;
            cx.run_until_parked();
        }
    }
    Ok(())
}
