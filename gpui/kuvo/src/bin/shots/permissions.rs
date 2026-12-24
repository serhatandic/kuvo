//! Settings › Permissions, in each state its page can be in: `every-permissions-<state>`, light
//! and dark.

use gpui::HeadlessAppContext;
use kuvo::stand_in::settings::permissions::{CLAUDE, CODEX, GROK_BUILD, ANTIGRAVITY, Its, Permissions, rule};
use kuvo::stand_in::{Replies, StandIn};
use serde_json::json;

use super::every_account::{Page, take};

/// A state, its window, and what's pressed in it, in order.
type Shot = (&'static str, (f32, f32), &'static [(f32, f32)]);

const SIZE: (f32, f32) = (1280., 900.);

const fn shot(state: &'static str) -> Shot {
    (state, SIZE, &[])
}

const SHOTS: &[Shot] = &[
    shot("well"),
    ("narrow", (760., 900.), &[]),
    shot("held"),
    shot("alone"),
    shot("first"),
    shot("same"),
    shot("saved-for"),
    shot("older"),
    shot("changed-elsewhere"),
    shot("rule-changed-elsewhere"),
    shot("waits"),
    shot("before"),
    shot("many"),
    shot("unread"),
    shot("reading"),
    shot("cant-be-read"),
    ("full-access", SIZE, &[(530., 330.)]),
    ("on-studio-mini", SIZE, &[(1058., 395.)]),
    ("different", SIZE, &[(585., 450.)]),
    ("its-menu", SIZE, &[(1058., 570.)]),
    ("add", SIZE, &[(600., 702.)]),
    ("add-kinds", SIZE, &[(600., 702.), (469., 321.)]),
    ("not-saved", SIZE, &[(530., 265.)]),
];

/// The page as `state` has it; `start`: the mode sessions start in.
fn stands(state: &str) -> (Permissions, &'static str) {
    let its = |id: &str, name: &str, own: Option<&str>| Its { own: own.map(str::to_owned), ..Its::new(id, name) };
    let mut page = Permissions {
        computers: vec![its("key_mac", "This Mac", None), its("key_devbox", "devbox", None), its("key_studio", "studio-mini", Some("fullAccess"))],
        ..Permissions::default()
    };
    match state {
        "held" => {
            page.agents = vec![CLAUDE, CODEX, GROK_BUILD, ANTIGRAVITY];
            page.rules = json!([rule("shell", "git push *", "ask"), rule("read", "*.pem", "deny"), rule("shell", "npm test *", "allow")]);
        }
        "alone" => page.computers.clear(),
        "first" => {
            page.computers[2].own = None;
            page.rules = json!([]);
        }
        "same" => page.computers[2].own = None,
        "saved-for" => page.computers[2].waits = true,
        "older" => page.computers.push(Its { older: true, ..Its::new("key_old", "old-mini") }),
        "before" => page.rules = json!([rule("shell", "*", "ask"), rule("shell", "git *", "ask"), rule("webfetch", "*", "deny"), rule("external_directory", "*", "allow"), rule("websearch", "*", "ask")]),
        "many" => {
            page.computers[1].own = Some("acceptEdits".into());
            page.computers[0].own = Some("askFirst".into());
            page.rules = json!([
                rule("shell", "git push --force-with-lease origin release/a-very-long-branch-name-that-keeps-going-for-a-while *", "deny"),
                rule("edit", "~/Library/Application Support/A Folder With a Long Name/settings/*.json", "ask"),
                rule("webfetch", "example.com", "deny"),
                rule("external_directory", "~/Documents", "allow"),
                rule("shell", "npm test *", "allow"),
                rule("read", "*.pem", "deny"),
                rule("shell", "git status *", "allow"),
            ]);
        }
        "not-saved" => page.unsaved = Some("The disk is full on this Mac.".into()),
        "unread" => page.unread = Some("Couldn't read settings at /Users/sam/.kuvo-code/box/kuvo-settings-v1.json: invalid type: map, expected a sequence".into()),
        _ => {}
    }
    (page, if state == "changed-elsewhere" { "acceptEdits" } else { "askFirst" })
}

pub fn shots(cx: &mut HeadlessAppContext, only: &[String], out: &std::path::Path) -> anyhow::Result<()> {
    for (state, size, presses) in SHOTS {
        take(cx, only, out, &Page { slug: format!("every-permissions-{state}"), size: *size, presses, place: "yours/permissions", reading: *state == "reading", told: None }, &|_| {
            let mac = StandIn::at(Replies::Never, super::NOW);
            let (page, start) = stands(state);
            mac.settings(|settings| {
                settings.permissions = page;
                settings.approval.default = start.into();
            });
            mac.set_everywhere(|said| match *state {
                "changed-elsewhere" => drop(said.changed.insert("start".into(), ("devbox".into(), "at 21:40".into(), json!("askFirst")))),
                "rule-changed-elsewhere" => drop(said.changed.insert(kuvo_protocol::settings_pages::permissions::rule_id("shell", "git push *"), ("devbox".into(), "at 21:40".into(), json!("deny")))),
                "waits" => drop(said.waits.insert("start".into(), ("studio-mini".into(), false))),
                "older" => said.older = vec!["old-mini".into()],
                _ => {}
            });
            if *state == "cant-be-read" {
                mac.settings_readable(false);
            }
            mac
        })?;
    }
    Ok(())
}
