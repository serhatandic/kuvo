//! A group chat's rows: its members' faces in the sidebar and down the chat (`group-rows`), and the
//! line at its foot in each state (`group-foot-<state>`), light and dark.

use gpui::{AppContext as _, HeadlessAppContext, px, size};
use kuvo::Workspace;
use kuvo::area::Area;
use kuvo::stand_in::{GroupWaits, Replies, StandIn, redis_permission};
use kuvo_box::BoxClient;
use kuvo_ui::{Appearance, Theme};
use serde_json::{Value, json};

const STATES: [&str; 7] = ["group-rows", "group-rows-more", "group-foot-working", "group-foot-asks", "group-foot-offline", "group-foot-limit", "group-foot-unknown"];

/// Neon at work, as its own conversation's line says it.
fn doing(detail: &mut Value, line: Value) {
    detail["speaker"] = json!({"session":"ses_neon"});
    detail["line"] = json!({ "phase": "did", "mark": "make", "title": "", "order": 4, "line": line });
}

fn stands(state: &str) -> StandIn {
    let mac = StandIn::at(Replies::Never, super::NOW);
    let sessions = |of: &[(&str, &str)]| -> (Vec<Value>, Value) {
        (of.iter().map(|(id, _)| json!({"session":id})).collect(), of.iter().map(|(id, agent)| ((*id).to_owned(), json!(agent))).collect::<serde_json::Map<_, _>>().into())
    };
    if state.starts_with("group-rows") {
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
    }
    let waits = match state {
        "group-foot-offline" => GroupWaits::Computer,
        "group-foot-limit" => GroupWaits::Limit,
        "group-rows" | "group-rows-more" => GroupWaits::Task,
        _ => GroupWaits::Turn,
    };
    mac.waiting_group_chat(waits);
    mac.change_group_chat(|detail| detail["waiting"]["sinceWords"] = "10:16".into());
    mac.change_group_chat(|detail| match state {
        "group-rows" | "group-rows-more" => {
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
        }
        "group-foot-working" => doing(detail, json!({ "step": "t5", "verb": "Running", "object": "the search tests", "running": true, "look": "work", "nods": 4, "timed": "{}", "from": 10_000, "elapsed": 84_000 })),
        "group-foot-asks" => {
            doing(detail, json!({ "step": "ask", "verb": "", "object": "Needs your answer", "running": false, "look": "you", "nods": 5 }));
            detail["members"][1]["person"]["conversation"] = "ses_neon".into();
            detail["summary"]["waitsForYou"] = 1.into();
        }
        // (Its computer answers, but says nothing of what it does.)
        "group-foot-unknown" => ["speaker", "line"].into_iter().for_each(|field| { detail.as_object_mut().unwrap().remove(field); }),
        _ => {}
    });
    if state == "group-foot-asks" {
        let mut ask = redis_permission();
        ask["session"] = "ses_neon".into();
        ask["command"] = "cargo bench --bench offline_search".into();
        ask["resources"] = json!(["cargo bench --bench offline_search"]);
        ask["choices"][1]["named"] = "cargo bench".into();
        ask["shown"] = json!({"from":{"name":"Neon","provider":"codex"},"line":"Neon asks","title":"Run this command?","about":"command"});
        mac.add_agent_session("ses_neon");
        mac.set_asks("ses_neon", vec![ask]);
    }
    mac
}

pub fn shots(cx: &mut HeadlessAppContext, only: &[String], out: &std::path::Path) -> anyhow::Result<()> {
    for slug in STATES {
        if !only.is_empty() && !only.iter().any(|one| one == slug || one == "group-foot" && slug.starts_with("group-foot")) {
            continue;
        }
        let height = if slug.starts_with("group-rows") { 920. } else { 680. };
        for appearance in [Appearance::Light, Appearance::Dark] {
            cx.update(|cx| Theme::set_appearance(appearance, cx));
            let client = BoxClient::new(stands(slug));
            let window = cx.open_window(size(px(1180.), px(height)), |window, cx| cx.new(|cx| Workspace::new(client, false, window, cx)))?;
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
