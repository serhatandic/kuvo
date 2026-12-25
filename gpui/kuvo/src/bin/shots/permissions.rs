//! Settings › Permissions, in each state its page can be in: `every-permissions-<state>`, light
//! and dark.

use gpui::HeadlessAppContext;
use kuvo::stand_in::settings::permissions::{CLAUDE, CODEX, GROK_BUILD, ANTIGRAVITY, Its, Permissions, asked, counts, rule};
use kuvo_protocol::settings_pages::every_account::Standing;
use kuvo_protocol::settings_pages::permissions::{Counts, asked_id};
use kuvo::stand_in::{Replies, StandIn};
use serde_json::json;

use super::every_account::{Page, take};

/// A state, its window, and what's pressed in it, in order.
type Shot = (&'static str, (f32, f32), &'static [(f32, f32)]);

const SIZE: (f32, f32) = (1280., 900.);

const fn shot(state: &'static str) -> Shot {
    (state, SIZE, &[])
}

/// Start Over…, then what it asks.
const OVER: (f32, f32) = (880., 175.);
const YES: (f32, f32) = (770., 575.);

const SHOTS: &[Shot] = &[
    shot("well"),
    shot("asked-stopped"),
    shot("asked-nothing"),
    shot("asked-nothing-alone"),
    shot("asked-settled"),
    shot("asked-checking"),
    shot("asked-some-checking"),
    shot("asked-away"),
    shot("asked-away-unknown"),
    shot("asked-older"),
    shot("asked-unread"),
    shot("asked-unread-there"),
    shot("asked-many"),
    ("asked-narrow", (760., 900.), &[]),
    shot("asked-file"),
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
    shot("rule-unreadable"),
    ("rule-unreadable-ask", SIZE, &[(1077., 817.)]),
    shot("unread"),
    ("over-ask", SIZE, &[OVER]),
    ("over-alone-ask", SIZE, &[OVER]),
    shot("over-working"),
    ("over-disk-full", SIZE, &[OVER, YES]),
    ("over-not-allowed", SIZE, &[OVER, YES]),
    ("over-done", SIZE, &[OVER, YES]),
    shot("start-unread"),
    shot("reading"),
    shot("cant-be-read"),
    ("full-access", SIZE, &[(530., 330.)]),
    ("on-studio-mini", SIZE, &[(1058., 395.)]),
    ("different", SIZE, &[(585., 450.)]),
    ("its-menu", SIZE, &[(1058., 777.)]),
    ("asked-not-stopped", SIZE, &[(1089., 570.)]),
    ("add", SIZE, &[(600., 780.)]),
    ("add-kinds", SIZE, &[(600., 780.), (469., 321.)]),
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
        "asked-stopped" => {
            page.rules = json!([rule("shell", "git push *", "ask"), rule("shell", "npm run build *", "allow")]);
            page.stopped = vec![asked_id("shell", "npm run build *")];
        }
        "asked-not-stopped" => page.unsaved = Some("The disk is full on this Mac.".into()),
        "asked-nothing" | "add" | "add-kinds" => page.asked.clear(),
        "asked-nothing-alone" => {
            page.computers.clear();
            page.asked.clear();
            page.rules = json!([]);
        }
        "asked-settled" => page.asked = vec![asked("shell", "git push *", 31, &["web-shop"])],
        "asked-checking" => {
            page.asked.clear();
            page.told.push(counts("devbox", Standing::Checking, false));
        }
        "asked-some-checking" => page.told.push(counts("devbox", Standing::Checking, false)),
        "asked-away" => page.told.push(counts("studio-mini", Standing::Away(Some("at 14:05")), true)),
        "asked-away-unknown" => {
            page.asked.clear();
            page.told.push(counts("studio-mini", Standing::Away(None), false));
        }
        "asked-older" => page.told.push(counts("old-mini", Standing::Older, false)),
        "asked-unread" => {
            page.asked.clear();
            page.told[0].unread = true;
        }
        "asked-unread-there" => page.told.push(Counts { unread: true, ..counts("devbox", Standing::Answers, true) }),
        "asked-many" | "asked-narrow" => {
            page.asked = vec![
                asked("shell", "npm run build *", 1204, &["web-shop", "newsletter", "a-project-with-a-very-long-name-that-keeps-going", "notes"]),
                asked("edit", "*", 96, &["web-shop"]),
                asked("webfetch", "documentation.a-website-with-a-long-name.example.com", 31, &["web-shop", "newsletter"]),
                asked("external_directory", "~/Library/Application Support/A Folder With a Long Name/that/goes/on/for/a/while", 8, &["web-shop"]),
                asked("websearch", "*", 1, &[]),
                asked("read", "~/notes/plan.md", 1, &["notes"]),
            ];
            page.asked[1].elsewhere = true;
            page.told.extend([counts("studio-mini", Standing::Away(Some("yesterday at 21:40")), true), counts("devbox", Standing::Checking, false)]);
        }
        "asked-file" => page.asked = vec![asked("read", "~/notes/plan.md", 4, &["notes"]), asked("webfetch", "docs.rs", 1, &["web-shop"])],
        "held" => {
            page.agents = vec![CLAUDE, CODEX, GROK_BUILD, ANTIGRAVITY];
            page.rules = json!([rule("shell", "git push *", "ask"), rule("read", "*.pem", "deny"), rule("shell", "npm test *", "allow")]);
        }
        "rule-unreadable" | "rule-unreadable-ask" => page.rules = json!([rule("shell", "git push *", "ask"), { "action": "shell", "commands": ["rm *"], "effect": "deny" }, rule("shell", "npm test *", "allow")]),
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
        "over-disk-full" => page.unsaved = Some("Kuvo couldn’t start over, and nothing was changed. The disk of this Mac is full. Make room on it, then try again.".into()),
        "over-not-allowed" => page.unsaved = Some("Kuvo couldn’t start over, and nothing was changed. Kuvo isn’t allowed to change its own folder on this Mac (~/.kuvo-code/box).".into()),
        "not-saved" => page.unsaved = Some("The disk is full on this Mac.".into()),
        "start-unread" => page.start_unread = true,
        _ => {}
    }
    (page, if state == "changed-elsewhere" { "acceptEdits" } else { "askFirst" })
}

pub fn shots(cx: &mut HeadlessAppContext, only: &[String], out: &std::path::Path) -> anyhow::Result<()> {
    for (state, size, presses) in SHOTS {
        take(cx, only, out, &Page { slug: format!("every-permissions-{state}"), size: *size, presses, place: "yours/permissions", reading: *state == "reading", told: (*state == "over-working").then_some(|settings, cx| settings.draw_busy("settings-unread", "Starting over…", cx)) }, &|_| {
            let mac = StandIn::at(Replies::Never, super::NOW);
            let (page, start) = stands(state);
            mac.settings(|settings| {
                settings.permissions = page;
                settings.damaged = *state == "unread" || state.starts_with("over-");
                settings.only_copy = *state == "over-alone-ask";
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
