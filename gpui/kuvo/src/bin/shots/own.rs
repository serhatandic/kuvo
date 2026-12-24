//! Settings' pages of this app's own, in each state they can be in: `every-<page>-<state>`, light
//! and dark.

use gpui::HeadlessAppContext;
use kuvo::settings::SettingsView;
use kuvo::stand_in::{Replies, StandIn};
use kuvo::yours::{self, Change};
use kuvo_box::notices::NoticeKind;
use serde_json::{Value, json};

use super::every_account::{Page, take};

const SIZE: (f32, f32) = (1280., 720.);

/// The plan switch as your computers share it.
fn plan(notify: &str, stale: bool, choices: Value) -> Value {
    json!({ "revision": "one", "fields": { "underTenPercent": notify }, "choices": choices, "deleted": false, "owner": "key_studio", "stale": stale })
}

fn notifications(cx: &mut HeadlessAppContext, only: &[String], out: &std::path::Path) -> anyhow::Result<()> {
    const PLAN: (f32, f32) = (1123., 354.);
    let states: [(&str, (f32, f32), &[(f32, f32)]); 10] = [
        ("well", SIZE, &[]),
        ("narrow", (760., 720.), &[]),
        ("off", SIZE, &[]),
        ("refused", SIZE, &[]),
        ("waits", SIZE, &[PLAN]),
        ("last-heard", SIZE, &[]),
        ("both-changed", SIZE, &[]),
        ("older", SIZE, &[]),
        ("cant-be-read", SIZE, &[]),
        ("reading", SIZE, &[]),
    ];
    for (state, size, presses) in states {
        let told: Option<fn(&mut SettingsView, &mut gpui::Context<SettingsView>)> = match state {
            "refused" => Some(|settings, cx| settings.set_notifications_refused(true, cx)),
            _ => None,
        };
        take(cx, only, out, &Page { slug: format!("every-notifications-{state}"), size, presses, place: "yours/notifications", reading: state == "reading", told }, &|cx| {
            yours::init(None, cx);
            if state == "off" {
                for change in [Change::Notify(NoticeKind::Finished, false), Change::Notify(NoticeKind::Bots, false), Change::Sound(false)] {
                    yours::change(change, cx);
                }
            }
            let mac = StandIn::at(Replies::Never, super::NOW);
            let view = match state {
                "off" => Ok(plan("inKuvo", false, json!([]))),
                "last-heard" => Ok(plan("background", true, json!([]))),
                "both-changed" => Ok(plan("inKuvo", false, json!([{ "id": "one", "field": "underTenPercent", "base": "background", "proposed": "background", "accepted": "inKuvo" }]))),
                "older" => Err(400),
                "cant-be-read" => Err(500),
                _ => Ok(plan("background", false, json!([]))),
            };
            mac.plan_notices(view, state == "waits");
            mac
        })?;
    }
    Ok(())
}

pub fn shots(cx: &mut HeadlessAppContext, only: &[String], out: &std::path::Path) -> anyhow::Result<()> {
    notifications(cx, only, out)
}
