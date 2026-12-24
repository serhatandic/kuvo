//! A group chat's rows: its members' faces in the sidebar and down the chat, with two sessions
//! (`group-rows`) and with more than fit (`group-rows-more`), light and dark.

use gpui::{AppContext as _, HeadlessAppContext, px, size};
use kuvo::Workspace;
use kuvo::area::Area;
use kuvo::stand_in::{GroupWaits, Replies, StandIn};
use kuvo_box::BoxClient;
use kuvo_ui::{Appearance, Theme};
use serde_json::{Value, json};

const STATES: [&str; 2] = ["group-rows", "group-rows-more"];

fn stands(state: &str) -> StandIn {
    let mac = StandIn::at(Replies::Never, super::NOW);
    let sessions = |of: &[(&str, &str)]| -> (Vec<Value>, Value) {
        (of.iter().map(|(id, _)| json!({"session":id})).collect(), of.iter().map(|(id, agent)| ((*id).to_owned(), json!(agent))).collect::<serde_json::Map<_, _>>().into())
    };
    let row = |leader: &str, bots: &[&str], of: &[(&str, &str)], says: &str| {
        let (others, agents) = sessions(of);
        let others: Vec<Value> = bots.iter().map(|bot| json!({"bot":bot})).chain(others).collect();
        json!({"leader":leader,"otherMembers":others,"sessionProviders":agents,"activity":says,"state":"resting"})
    };
    mac.list_group_chats(&[
        ("group_chat_pricing", "Pricing page", row("bot_mira", &[], &[("ses_onyx", "claude-code")], "Mira: Onyx has the three plans side by side.")),
        ("group_chat_week", "Week 52", row("bot_release", &["bot_docs"], &[], "Release Captain: The beta goes out on Friday.")),
        ("group_chat_tests", "Search tests", row("bot_mira", &[], &[("ses_astra", "codex")], "Mira: Every search test is green.")),
        ("group_chat_docs", "Docs review", row("bot_docs", &[], &[("ses_astra", "copilot")], "Docs Keeper: Two pages are left.")),
        ("group_chat_solo", "Ideas", row("bot_mira", &[], &[], "Mira: Who should join?")),
        ("group_chat_launch", "Launch day", row("bot_docs", &["bot_mira", "bot_release"], &[("ses_astra", "codex"), ("ses_onyx", "claude-code")], "Docs Keeper: Everyone has their part.")),
    ]);
    mac.waiting_group_chat(GroupWaits::Task);
    mac.change_group_chat(|detail| {
        detail["waiting"]["sinceWords"] = "10:16".into();
        let mut of = vec![("ses_neon", "codex"), ("ses_onyx", "claude-code")];
        if state == "group-rows-more" {
            of.extend([("ses_astra", "copilot"), ("ses_atlas", "codex")]);
        }
        let (others, agents) = sessions(&of);
        detail["summary"]["otherMembers"] = others.into();
        detail["summary"]["sessionProviders"] = agents;
        let mut onyx = detail["members"][1].clone();
        for (field, value) in [("member", json!({"session":"ses_onyx"})), ("name", json!("Onyx")), ("provider", json!("claude-code"))] {
            onyx["person"][field] = value;
        }
        detail["members"].as_array_mut().unwrap().push(onyx);
        detail["page"] = json!({"after":0,"through":7,"more":false,"messages":[
            {"sequence":1,"at":121,"timeWords":"10:13","kind":"user","text":"What should people be able to find without Wi-Fi?"},
            {"sequence":2,"at":122,"timeWords":"10:13","kind":"added","author":{"session":"ses_neon"},"text":"Neon joined the group chat."},
            {"sequence":3,"at":123,"timeWords":"10:14","kind":"added","author":{"session":"ses_onyx"},"text":"Onyx joined the group chat."},
            {"sequence":4,"at":124,"timeWords":"10:15","kind":"speech","author":{"session":"ses_onyx"},"text":"We already save titles and tags on this computer. What’s inside files is only on Atlas, so without a connection it can’t be searched yet."},
            {"sequence":5,"at":125,"timeWords":"10:15","kind":"notice","text":"Neon couldn’t open Booking.pdf: Studio is off or offline."},
            {"sequence":6,"at":126,"timeWords":"10:16","kind":"question","author":{"bot":"bot_mira"},"text":"Neon, can we search both without a connection?"},
            {"sequence":7,"at":127,"timeWords":"10:16","kind":"notice","text":"Neon has Booking.pdf now."}
        ]});
    });
    mac
}

pub fn shots(cx: &mut HeadlessAppContext, only: &[String], out: &std::path::Path) -> anyhow::Result<()> {
    for slug in STATES {
        if !only.is_empty() && !only.iter().any(|one| one == slug) {
            continue;
        }
        for appearance in [Appearance::Light, Appearance::Dark] {
            cx.update(|cx| Theme::set_appearance(appearance, cx));
            let client = BoxClient::new(stands(slug));
            let window = cx.open_window(size(px(1180.), px(920.)), |window, cx| cx.new(|cx| Workspace::new(client, false, window, cx)))?;
            cx.update_window(window.into(), |root, window, cx| {
                root.downcast::<Workspace>().expect("the workspace").update(cx, |workspace, cx| {
                    workspace.set_now(super::NOW, cx);
                    workspace.read_at_once(cx);
                    workspace.read_bots_at_once(cx);
                    super::pick(workspace, Area::Bots, "group_chat:group_chat_search:keyA", window, cx);
                });
            })?;
            cx.run_until_parked();
            // (The pointer over another row: its faces' gap takes the row's colour.)
            if slug == "group-rows-more" {
                cx.update_window(window.into(), |_, window, cx| {
                    let over = gpui::MouseMoveEvent { position: gpui::point(px(150.), px(711.)), ..Default::default() };
                    window.dispatch_event(gpui::PlatformInput::MouseMove(over), cx);
                })?;
                cx.run_until_parked();
            }
            for _ in 0..2 {
                cx.update_window(window.into(), |_, window, _| window.refresh())?;
                cx.capture_screenshot(window.into())?;
            }
            let image = cx.capture_screenshot(window.into())?;
            let name = format!("screens-{slug}-{}.png", appearance.slug());
            image.save(out.join(&name))?;
            println!("{name}: {}x{}", image.width(), image.height());
            cx.update_window(window.into(), |_, window, _| window.remove_window())?;
            cx.run_until_parked();
        }
    }
    Ok(())
}
