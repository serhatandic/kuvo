//! The one column at the window's left, in every state (`column-*`): the day it's all there, the
//! first one, narrow, hidden, in the smallest window, its menus, Settings in it, and its two pages.

use gpui::{Context, Window};
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::SessionsPage;
use kuvo::{Workspace, area::Area};
use serde_json::json;

const WEBSITE: &str = "/Users/sam/Projects/website";

/// A first day: Chief, nothing else yet.
pub fn first_day(now: f64) -> StandIn {
    let mac = StandIn::empty(Replies::Never);
    mac.add_bot("bot_chief", "Chief", json!({ "color": "sky", "shape": "round", "face": "bright" }));
    mac.change_bots(|bots| bots.pins = Some(vec!["bot_chief".into()]));
    mac.set_bot_now("bot_chief", json!({ "working": 0, "asking": 0, "state": "idle", "since": now }));
    mac
}

pub fn stand_in(stand_in: &StandIn, slug: &str, now: f64) {
    if slug == "column-first-day" {
        return;
    }
    super::pins::stand_in(stand_in, "pins-nine", now);
    let few = ["bot_mira", "bot_inbox", "group_chat_search", "bot_docs"].map(str::to_owned).to_vec();
    if slug != "column-nine" {
        stand_in.change_bots(|bots| bots.pins = Some(few));
    }
    stand_in.with_bots_sessions();
    stand_in.share_setup_lists();
    stand_in.queue_needs(2);
    stand_in.queue_says("Nothing is open now.", 2);
    if slug.starts_with("column-group-") {
        let member = |id: &str| if id.starts_with("bot_") { json!({ "bot": id }) } else { json!({ "session": id }) };
        let chats = [("two", "Two bots", &["bot_docs"][..]), ("one", "One bot, two sessions", &["ses_a", "ses_b"]), ("late", "Its second bot comes last", &["ses_a", "ses_b", "ses_c", "bot_docs"]), ("three", "Three bots", &["bot_docs", "bot_inbox"]), ("alone", "A bot and a session", &["ses_a"])];
        let chats = chats.map(|(id, name, others)| (id, name, json!({ "activity": "Mira: Which parts need a network?", "otherMembers": others.iter().map(|id| member(id)).collect::<Vec<_>>() })));
        stand_in.list_group_chats(&chats);
        stand_in.change_bots(|bots| bots.pins = Some(vec!["bot_mira".into(), "one".into()]));
        let (bots, sessions): (&[_], &[_]) = match slug {
            "column-group-bots" => (&[("bot_docs", "Docs"), ("bot_inbox", "Inbox")], &[]),
            "column-group-mixed" => (&[("bot_docs", "Docs")], &[("Neon", Some("codex"))]),
            "column-group-no-logo" => (&[], &[("Neon", None), ("Argon", Some("grok-cli"))]),
            "column-group-members" => (&[], &[("Neon", Some("codex")), ("Argon", Some("claude-code")), ("Xenon", Some("antigravity")), ("Radon", Some("grok-cli")), ("Krypton", Some("opencode")), ("Helium", Some("github-copilot")), ("Iodine", Some("zai")), ("Cobalt", Some("ollama")), ("Nickel", Some("google")), ("Zinc", None)]),
            _ => (&[], &[("Neon", Some("codex")), ("Argon", Some("claude-code"))]),
        };
        stand_in.group_chat_has(bots, sessions);
    }
    if let Some(case) = slug.strip_prefix("column-title-") {
        titled(stand_in, case);
    }
    if slug == "column-archived" {
        super::archived_setup(stand_in, "archived-list");
    }
}

/// A group chat whose title and members want more room than a narrow window has, or less.
fn titled(stand_in: &StandIn, case: &str) {
    let bots = [("bot_docs", "Docs"), ("bot_inbox", "Inbox")];
    let sessions = [("Neon", Some("codex")), ("Argon", Some("claude-code")), ("Xenon", Some("grok-cli"))];
    let case = case.split_once('-').map_or(case, |(case, _)| case);
    match case {
        "session" => stand_in.group_chat_has(&[], &sessions[..1]),
        "alone" => stand_in.group_chat_has(&[], &[]),
        _ => stand_in.group_chat_has(&bots, &sessions),
    }
    stand_in.group_chat_is_called(if case == "short" { "Offline search" } else { "What people can still find without Wi-Fi" });
}

/// Its bots read, as they are a moment after Kuvo opened.
pub fn read(workspace: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) {
    workspace.read_bots_at_once(cx);
}

pub fn open(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    workspace.read_bots_at_once(cx);
    workspace.show_area(Area::Sessions, window, cx);
}

pub fn bot(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    workspace.read_bots_at_once(cx);
    super::pick(workspace, Area::Bots, "bot:bot_mira", window, cx);
}

pub fn hidden(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    workspace.read_bots_at_once(cx);
    workspace.toggle_sidebar(window, cx);
}

pub fn full_screen(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    workspace.read_bots_at_once(cx);
    window.toggle_fullscreen();
}

pub fn full_screen_hidden(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    hidden(workspace, window, cx);
    window.toggle_fullscreen();
}

pub fn group(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    workspace.read_bots_at_once(cx);
    super::pick(workspace, Area::Bots, "group_chat:group_chat_search:keyA", window, cx);
}

pub fn settings(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    workspace.read_bots_at_once(cx);
    workspace.show_area(Area::Settings, window, cx);
}

pub fn queue(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    workspace.read_bots_at_once(cx);
    workspace.show_area(Area::Queue, window, cx);
}

pub fn library(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    workspace.read_bots_at_once(cx);
    workspace.show_area(Area::Library, window, cx);
}

pub fn by_bots(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    workspace.read_bots_at_once(cx);
    workspace.open_sessions_page(SessionsPage::BotsOf(WEBSITE.into()), window, cx);
}

pub fn archived(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    workspace.read_bots_at_once(cx);
    workspace.open_sessions_page(SessionsPage::Archived, window, cx);
}

pub fn archive_one(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    workspace.read_bots_at_once(cx);
    workspace.archive_session("ses_dark", true, window, cx);
}
