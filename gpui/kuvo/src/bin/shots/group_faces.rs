//! Group chats' members' faces (`group-faces`), 2 to 8 of them, bots and sessions: the sidebar with
//! one chat open and the pointer over another, the narrow one, the search, and the title bar.

use gpui::{AppContext as _, HeadlessAppContext, px, size};
use kuvo::Workspace;
use kuvo::area::Area;
use kuvo::stand_in::{Replies, StandIn};
use kuvo_box::BoxClient;
use kuvo_ui::{Appearance, Theme};
use serde_json::{Value, json};

const OPEN: &str = "group_chat:group_chat_search:keyA";

/// A chat: its id, name, who's in it (leader first; a session by its agent), and its mark.
type Chat = (&'static str, &'static str, &'static [&'static str], &'static str);
const CHATS: &[Chat] = &[
    ("eight", "Eight, mixed", &["bot_foreman", "bot_mira", "codex", "claude-code", "bot_docs", "copilot", "grok", "bot_inbox"], "working"),
    ("odd", "Thin, wide, no logo", &["bot_foreman", "groq", "alibaba", "nobody"], ""),
    ("word", "Name written out", &["bot_foreman", "crusoe", "codex"], ""),
    ("ses4", "Four sessions", &["claude-code", "codex", "copilot", "grok"], ""),
    ("ses", "Three, led by a session", &["claude-code", "bot_docs", "antigravity"], ""),
    ("ses2", "Two sessions", &["codex", "claude-code"], ""),
    ("same", "Bot and three on Codex", &["bot_foreman", "codex", "codex", "codex"], "unread"),
    ("fourb", "Four bots", &["bot_foreman", "bot_mira", "bot_docs", "bot_release"], ""),
    ("four", "Four, mixed", &["bot_foreman", "bot_mira", "claude-code", "codex"], ""),
    ("threeb", "Three bots", &["bot_foreman", "bot_mira", "bot_docs"], ""),
    ("three", "Three, mixed", &["bot_foreman", "bot_docs", "claude-code"], "working"),
    ("twob", "Two bots", &["bot_foreman", "bot_docs"], "unread"),
    ("two", "Two, bot and Codex", &["bot_foreman", "codex"], ""),
    ("pin4", "Site, four", &["bot_foreman", "codex", "claude-code", "bot_docs"], ""),
    ("pin8", "Beta, eight", &["bot_foreman", "bot_mira", "codex", "claude-code", "bot_docs", "copilot", "grok", "bot_inbox"], "asking"),
];

fn said(who: &[&str], mark: &str) -> Value {
    let mut agents = serde_json::Map::new();
    let ids: Vec<String> = who.iter().enumerate().map(|(ix, who)| {
        if who.starts_with("bot_") { return (*who).to_owned(); }
        let id = format!("ses_{who}{ix}").replace('-', "");
        if *who != "nobody" { agents.insert(id.clone(), json!(who)); }
        id
    }).collect();
    let others: Vec<Value> = ids[1..].iter().map(|id| if id.starts_with("bot_") { json!({"bot":id}) } else { json!({"session":id}) }).collect();
    json!({
        "leader": ids[0], "otherMembers": others, "sessionProviders": agents, "activity": "Foreman: Everyone has their part.",
        "state": if mark == "working" { "discussing" } else { "resting" }, "unread": mark == "unread",
        "waitsForYou": if mark == "asking" { 1 } else { 0 }, "waiting": false,
    })
}

fn stands(open: &[&str], search: bool) -> StandIn {
    let mac = StandIn::at(Replies::Never, super::NOW);
    mac.change_bots(|bots| {
        bots.add("bot_foreman", "Foreman", json!({ "color": "coral", "shape": "round", "face": "calm" }), super::NOW);
        bots.pins = Some(vec!["bot_mira".into(), "group_chat_pin4".into(), "group_chat_pin8".into()]);
    });
    let ids: Vec<String> = CHATS.iter().map(|chat| format!("group_chat_{}", chat.0)).collect();
    let rows: Vec<(&str, &str, Value)> = CHATS.iter().zip(&ids).filter(|(chat, _)| !search || ["two", "three", "four", "same", "eight"].contains(&chat.0))
        .map(|((_, name, who, mark), id)| (id.as_str(), *name, said(who, mark))).collect();
    let names: Vec<String> = rows.iter().map(|(_, name, _)| if search { format!("Launch: {}", name.to_lowercase()) } else { (*name).to_owned() }).collect();
    let rows: Vec<(&str, &str, Value)> = rows.into_iter().zip(&names).map(|((id, _, said), name)| (id, name.as_str(), said)).collect();
    mac.list_group_chats(&rows);
    mac.change_group_chat(|detail| {
        for field in ["speaker", "line", "waiting"] { detail.as_object_mut().unwrap().remove(field); }
        for (field, value) in said(open, "").as_object().unwrap() { detail["summary"][field] = value.clone(); }
        detail["summary"]["name"] = "Launch".into();
    });
    mac
}

pub fn shots(cx: &mut HeadlessAppContext, only: &[String], out: &std::path::Path) -> anyhow::Result<()> {
    if !only.is_empty() && !only.iter().any(|one| one == "group-faces") {
        return Ok(());
    }
    let views: [(&str, f32, &[&str]); 7] = [
        ("side", kuvo::sidebar::WIDTH, &["bot_foreman", "bot_mira", "codex", "claude-code"]),
        ("strip", kuvo::sidebar::COMPACT_WIDTH, &["bot_foreman", "bot_mira", "codex", "claude-code"]),
        ("search", kuvo::sidebar::WIDTH, &["bot_foreman", "codex"]),
        ("title2", kuvo::sidebar::WIDTH, &["bot_foreman", "codex"]),
        ("title3", kuvo::sidebar::WIDTH, &["claude-code", "codex", "antigravity"]),
        ("title4", kuvo::sidebar::WIDTH, &["bot_foreman", "bot_mira", "codex", "claude-code"]),
        ("title8", kuvo::sidebar::WIDTH, &["bot_foreman", "codex", "claude-code", "bot_mira", "copilot", "grok", "bot_docs", "bot_inbox"]),
    ];
    for (view, column, open) in views {
        for appearance in [Appearance::Light, Appearance::Dark] {
            cx.update(|cx| {
                Theme::set_appearance(appearance, cx);
                kuvo::yours::change(kuvo::yours::Change::SidebarWidth(column), cx);
            });
            let client = BoxClient::new(stands(open, view == "search"));
            let window = cx.open_window(size(px(1100.), px(1400.)), |window, cx| cx.new(|cx| Workspace::new(client, false, window, cx)))?;
            cx.update_window(window.into(), |root, window, cx| {
                root.downcast::<Workspace>().expect("the workspace").update(cx, |workspace, cx| {
                    workspace.set_now(super::NOW, cx);
                    workspace.read_at_once(cx);
                    workspace.read_bots_at_once(cx);
                    super::pick(workspace, Area::Bots, OPEN, window, cx);
                    if view == "search" {
                        workspace.open_quick_search(window, cx).expect("the search").update(cx, |field, cx| field.set_text("Launch:", cx));
                    }
                });
            })?;
            cx.run_until_parked();
            for _ in 0..3 {
                cx.advance_clock(std::time::Duration::from_millis(300));
                cx.update_window(window.into(), |_, window, cx| {
                    if view == "side" {
                        let over = gpui::MouseMoveEvent { position: gpui::point(px(150.), px(714.)), ..Default::default() };
                        window.dispatch_event(gpui::PlatformInput::MouseMove(over), cx);
                    }
                    window.refresh();
                })?;
                cx.run_until_parked();
                cx.capture_screenshot(window.into())?;
            }
            let image = cx.capture_screenshot(window.into())?;
            image.save(out.join(format!("group-faces-{view}-{}.png", appearance.slug())))?;
            cx.update_window(window.into(), |_, window, _| window.remove_window())?;
            cx.run_until_parked();
        }
    }
    cx.update(|cx| kuvo::yours::change(kuvo::yours::Change::SidebarWidth(kuvo::sidebar::WIDTH), cx));
    Ok(())
}
