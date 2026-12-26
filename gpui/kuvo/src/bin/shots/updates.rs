//! Settings › Updates, in each state its page can be in: `every-updates-<state>`, light and dark.

use gpui::{App, HeadlessAppContext};
use kuvo::stand_in::settings::updates::{HERE, Its, Updates, agent};
use kuvo::stand_in::{Replies, StandIn};
use kuvo_protocol::settings_pages::updates::{AgentUpdates, Chosen, Doing, Trouble};
use serde_json::json;

use super::every_account::{Page, take};

/// A state, its window, and what's pressed in it, in order.
type Shot = (&'static str, (f32, f32), &'static [(f32, f32)]);

const fn shot(state: &'static str) -> Shot {
    (state, (1280., 820.), &[])
}

/// The two choices' buttons, where one line is over them.
const KUVO: (f32, f32) = (1055., 298.);
const AGENTS: (f32, f32) = (1058., 363.);

const SHOTS: &[Shot] = &[
    shot("well"),
    shot("two"),
    shot("alone"),
    shot("differs"),
    ("differs-narrow", (760., 820.), &[]),
    shot("getting"),
    shot("out"),
    shot("next-alone"),
    shot("looking"),
    shot("cant-look"),
    shot("cant-look-elsewhere"),
    shot("blocked"),
    shot("never-looked"),
    shot("went-back"),
    shot("two-away"),
    shot("betas-off"),
    shot("agents"),
    ("agents-narrow", (760., 820.), &[]),
    shot("agents-updating"),
    shot("agents-failed"),
    shot("agents-before"),
    shot("agents-own"),
    shot("changed-elsewhere"),
    shot("app-ready"),
    shot("app-ready-held"),
    shot("app-back"),
    shot("app-held"),
    shot("app-newer"),
    shot("app-build"),
    shot("reading"),
    shot("cant-be-read"),
    ("choose-kuvo", (1280., 820.), &[KUVO]),
    ("choose-agents", (1280., 820.), &[AGENTS]),
];

const WAS: &str = "0.8.0-beta.102";
const NEWEST: &str = "0.8.0-beta.103";

/// This Mac, devbox and studio-mini as `state` has them.
fn stands(state: &str) -> Updates {
    let mut computers = vec![Its::new(HERE, "This Mac", NEWEST), Its::new("key_devbox", "devbox", NEWEST), Its::new("key_studio", "studio-mini", NEWEST)];
    let mut chosen = Chosen { betas: Some(true), agents: AgentUpdates::Itself, agents_before: None };
    let codex = |version: &str| agent("codex", "Codex", version, Some("0.180.0"));
    let claude = |version: &str| agent("claude", "Claude Code", version, Some("2.5.0"));
    let updating = |mut agent: serde_json::Value| {
        agent["metadata"]["programUpdate"] = json!({ "state": "updating", "at": 1 });
        agent
    };
    match state {
        "two" => computers.truncate(2),
        "alone" => computers.truncate(1),
        "differs" | "differs-narrow" => {
            computers[1].kuvo.runs = Some(WAS);
            computers[1].kuvo.trouble = Some(Trouble::Failed("The disk was full while it got the new version"));
            computers[2].kuvo.runs = Some(WAS);
            computers[2].away = true;
        }
        "getting" => {
            for (its, doing) in computers[1..].iter_mut().zip([Doing::Preparing, Doing::Installing]) {
                its.kuvo.runs = Some(WAS);
                its.kuvo.doing = Some(doing);
            }
        }
        "out" | "next-alone" => {
            for its in &mut computers {
                its.kuvo.runs = Some(WAS);
                its.kuvo.next = Some(NEWEST);
            }
            if state == "next-alone" {
                computers.truncate(1);
            }
        }
        "looking" => computers[0].kuvo.doing = Some(Doing::Looking),
        "cant-look" => computers[0].kuvo.trouble = Some(Trouble::Look { cause: "connect", host: None, status: None }),
        "cant-look-elsewhere" => {
            computers[1].kuvo.runs = Some(WAS);
            computers[1].kuvo.trouble = Some(Trouble::Look { cause: "lookup", host: Some("github.com"), status: None });
        }
        "blocked" => {
            computers.truncate(1);
            computers[0].kuvo.trouble = Some(Trouble::Blocked("Kuvo’s update key isn’t in this build"));
        }
        "never-looked" => computers[0].kuvo.never_looked = true,
        "went-back" => {
            computers[1].kuvo.runs = Some(WAS);
            computers[1].kuvo.trouble = Some(Trouble::WentBack("It didn’t start in time"));
        }
        "two-away" => for its in &mut computers[1..] {
            its.kuvo.runs = Some(WAS);
            its.away = true;
        },
        "betas-off" => {
            chosen.betas = Some(false);
            computers.iter_mut().for_each(|its| its.kuvo.betas = false);
        }
        "agents" | "agents-narrow" => {
            chosen.agents = AgentUpdates::Asks;
            let mut own = agent("antigravity", "Antigravity", "1.0.9", Some("1.1.0"));
            own["actions"] = json!([]);
            computers[0].agents = vec![codex("0.179.0"), claude("2.4.1"), own];
            computers[1].agents = vec![codex("0.179.0"), agent("claude", "Claude Code", "2.5.0", None)];
            computers[2].agents = vec![codex("0.178.2"), agent("claude", "Claude Code", "2.5.0", None)];
        }
        "agents-updating" => {
            computers[0].agents = vec![updating(codex("0.179.0"))];
            computers[1].agents = vec![updating(codex("0.178.2"))];
        }
        "agents-failed" => {
            let mut failed = codex("0.179.0");
            failed["metadata"]["programUpdate"] = json!({ "state": "failed", "reason": "The download stopped: devbox is offline", "at": 1 });
            computers[1].agents = vec![failed];
        }
        // (They update by themselves, but this one is the person's to update.)
        "agents-own" => {
            let mut own = agent("antigravity", "Antigravity", "1.0.9", Some("1.1.0"));
            own["actions"] = json!([]);
            computers[0].agents = vec![own, codex("0.179.0")];
        }
        "agents-before" => {
            chosen.agents = AgentUpdates::Asks;
            chosen.agents_before = Some(AgentUpdates::Itself);
        }
        _ => {}
    }
    Updates { computers, chosen, asked: Vec::new() }
}

/// How the app itself stands: beside its computer's Kuvo, with nothing to say but in its own states.
fn app(state: &str, cx: &mut App) {
    use kuvo::updates::{Can, NOT_THIS_BUILD, Updates, stand_in::StandIn};
    let updater = StandIn::installed(if state.starts_with("app-") { WAS } else { NEWEST }, Some(super::NOW));
    {
        let mut facts = updater.facts.borrow_mut();
        match state {
            "app-ready" => facts.ready = Some(NEWEST.into()),
            "app-ready-held" => {
                facts.ready = Some(NEWEST.into());
                facts.held = Some("Another copy of Kuvo was still open, so the update couldn’t go in. Quit every open Kuvo, then open it again.".into());
            }
            "app-back" => facts.notice = Some("Kuvo 0.8.0-beta.103 didn’t open, so you’re back on beta.102.".into()),
            "app-held" => facts.notice = Some("Kuvo’s new version needs a library this computer doesn’t have: libxkbcommon-x11.so.0. To add it: sudo apt install libxkbcommon-x11-0. Kuvo then goes on by itself.".into()),
            "app-newer" => facts.notice = Some("Kuvo on this PC is newer than this app works with. Get the newest from kuvo.run/download and install it: your sessions and settings stay.".into()),
            "app-build" => facts.can = Can::Not(NOT_THIS_BUILD.into()),
            _ => {}
        }
    }
    Updates::install(std::rc::Rc::new(updater), None, cx);
}

pub fn shots(cx: &mut HeadlessAppContext, only: &[String], out: &std::path::Path) -> anyhow::Result<()> {
    for (state, size, presses) in SHOTS {
        take(cx, only, out, &Page { slug: format!("every-updates-{state}"), size: *size, presses, place: "yours/updates", reading: *state == "reading", told: None }, &|cx| {
            app(state, cx);
            let mac = StandIn::at(Replies::Never, super::NOW);
            mac.tell_accounts(&[]);
            mac.settings(|settings| settings.updates = stands(state));
            if *state == "changed-elsewhere" {
                mac.set_everywhere(|everywhere| {
                    everywhere.changed.insert("agent-versions".into(), ("devbox".into(), "at 14:05".into(), json!("asks")));
                });
            }
            if *state == "cant-be-read" {
                mac.settings_readable(false);
            }
            mac
        })?;
    }
    Ok(())
}
