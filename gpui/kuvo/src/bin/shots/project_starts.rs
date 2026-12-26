//! The same conversation, its project question and the choices kept in Permissions.
use super::*;
use kuvo_box::project_starts::{Choices, Project, Saved};
use serde_json::json;

const CHAT: &str = "ses_signup";
const FOLDER: &str = "~/Projects/website";

const fn chat(slug: &'static str, width: f32) -> Screen {
    Screen { slug, width, height: 760., session: Some(CHAT), typed: None, empty: false, opens: &[], walks: 0, attach: &[], panel: None }
}

pub(super) static SCREENS: &[Screen] = &[
    chat("project-starts-one", 1120.),
    chat("project-starts-three", 1120.),
    chat("project-starts-nine", 1120.),
    chat("project-starts-nine-end", 1120.),
    chat("project-starts-changed", 1120.),
    chat("project-starts-address", 1120.),
    chat("project-starts-sending", 1120.),
    chat("project-starts-refused", 1120.),
    chat("project-starts-failed", 1120.),
    chat("project-starts-allowed", 1120.),
    chat("project-starts-kept-off", 1120.),
    Screen { session: Some("ses_releases"), ..chat("project-starts-away", 1120.) },
    chat("project-starts-refused-small", 720.),
    chat("project-starts-address-small", 720.),
    chat("project-starts-several", 1120.),
    chat("project-starts-running", 1120.),
    chat("project-starts-rule", 1120.),
    chat("project-starts-unavailable", 1120.),
    chat("project-starts-exception", 1120.),
    chat("project-starts-claude", 1120.),
    Screen { session: Some("ses_releases"), ..chat("project-starts-away-small", 720.) },
    chat("project-starts-full", 1120.),
    chat("project-starts-elsewhere", 1120.),
    chat("project-starts-focus", 1120.),
    chat("project-starts-folded", 1120.),
    chat("project-starts-narrow", 720.),
    chat("project-starts-narrow-end", 720.),
    chat("project-starts-long", 720.),
    chat("project-starts-unread", 720.),
    chat("project-starts-mixed", 720.),
    chat("project-starts-one-small", 720.),
    chat("project-starts-three-small", 720.),
    chat("project-starts-changed-small", 720.),
    chat("project-starts-sending-small", 720.),
    chat("project-starts-failed-small", 720.),
    chat("project-starts-allowed-small", 720.),
    chat("project-starts-kept-off-small", 720.),
    chat("project-starts-elsewhere-small", 720.),
    chat("project-starts-focus-small", 720.),
    chat("project-starts-folded-small", 720.),
    chat("project-starts-several-small", 720.),
    chat("project-starts-exception-small", 720.),
    Screen { session: None, height: 950., panel: Some(review), ..chat("project-starts-review", 1120.) },
    Screen { session: None, height: 950., panel: Some(permissions), ..chat("project-starts-settings", 1120.) },
    Screen { session: None, height: 950., panel: Some(permissions), ..chat("project-starts-settings-small", 720.) },
    Screen { session: None, height: 950., panel: Some(review), ..chat("project-starts-review-small", 720.) },
    Screen { session: None, height: 950., panel: Some(permissions), ..chat("project-starts-settings-empty", 1120.) },
    Screen { session: None, height: 950., panel: Some(permissions), ..chat("project-starts-settings-loading", 1120.) },
    Screen { session: None, height: 950., panel: Some(permissions), ..chat("project-starts-settings-saving", 720.) },
    Screen { session: None, height: 950., panel: Some(permissions), ..chat("project-starts-settings-away", 1120.) },
    Screen { session: None, height: 950., panel: Some(permissions), ..chat("project-starts-settings-changed", 720.) },
    Screen { session: None, height: 950., panel: Some(permissions), ..chat("project-starts-settings-failed", 720.) },
    Screen { session: None, height: 950., panel: Some(permissions), ..chat("project-starts-settings-read-failed", 1120.) },
    Screen { session: None, height: 950., panel: Some(unread_review), ..chat("project-starts-review-unread", 720.) },
    chat("project-starts-mixed-wide", 1120.),
    Screen { session: None, height: 950., panel: Some(mixed_review), ..chat("project-starts-review-mixed", 1120.) },
    Screen { session: None, height: 950., panel: Some(mixed_review), ..chat("project-starts-review-mixed-small", 720.) },
];

pub(super) fn fill(st: &StandIn) {
    st.show_vault();
    st.settings(|s| s.approval.default = "askFirst".into());
    st.set_running(CHAT, true);
    st.set_queue(CHAT, vec![]);
    st.hold_messages(CHAT,vec![
        json!({"type":"user","id":"msg_u","time":{"created":NOW-60000.},"text":"When an email is already taken, the sign-up form clears every field. Can you fix that?"}),
        json!({"type":"assistant","id":"msg_a","time":{"created":NOW-55000.},"agent":"build","content":[{"type":"text","text":"The form resets after every response. I’ll move the reset into the success case and add a test for a taken email."}]}),
    ]);
}

fn sample(scene: &str) -> Project {
    let all = [
        ("server", "preview", "node tools/preview.mjs --port 4173"),
        ("hook", "Stop", "node tools/check-links.mjs"),
        ("formatter", "javascript", "node tools/format.mjs"),
        ("plugin", "images", ".opencode/plugins/images.ts"),
        ("helper", "apiKeyHelper", "node tools/sign-in.mjs"),
        ("server", "issues", "https://issues.example.org/tools"),
        ("environment", "THEME", "website"),
        ("address", "provider", "https://models.example.org/v1"),
        ("inline", "preview", "node tools/preview-email.mjs"),
    ];
    let mut entries = match scene {
        "one" | "focus" | "folded" | "sending" | "allowed" | "kept-off" | "elsewhere" => all[..1].to_vec(),
        "nine" | "nine-end" | "narrow" | "narrow-end" => all.to_vec(),
        "address" => vec![all[7], all[5]],
        "claude" => vec![all[7], all[4]],
        "running" => vec![all[3], all[4], all[5]],
        "rule" => vec![("rule", "Read", "Read(./reports/**)")],
        "unavailable" => vec![("unreadable", "Settings", "This file couldn’t be read.")],
        "mixed" | "mixed-wide" => all[3..].to_vec(),
        "long" => vec![(
            "server",
            "preview",
            "node tools/preview.mjs --port 4173 --templates ./src/templates --check-links --output ./build/website/preview",
        )],
        _ => all[..3].to_vec(),
    };
    let changed = matches!(scene, "changed" | "refused");
    if changed {
        entries[0].2 = "node tools/preview.mjs --port 4174";
        entries[1].2 = "node tools/check-images.mjs";
    }
    let entries: Vec<_> = entries
        .iter()
        .enumerate()
        .map(|(i, (kind, name, what))| {
            let new = changed && i < 2;
            json!({"digest": format!("sample-{scene}-{i}"),"kind":kind,"name":name,"what":what,"connects":*kind == "server" && what.starts_with("https://"),"file":"opencode.json",
            "new":new,"agents":["opencode"],"asks":true,"covers":[],"state":if changed && !new {"yes"} else {"undecided"}})
        })
        .collect();
    serde_json::from_value(json!({"folder":FOLDER,"entries":entries,"asks":true,"held":true,
        "agents":[{"name":"OpenCode","holds":true}]}))
    .unwrap()
}

pub(super) fn draw(card: &gpui::Entity<kuvo::ask_card::AskCard>, scene: &str, cx: &mut gpui::App) {
    let scene = scene.strip_suffix("-small").unwrap_or(scene);
    let mut project = sample(scene);
    card.update(cx, |card, cx| {
        card.on_computer(Some(if scene == "away" { "devbox" } else { "This Mac" }.into()), None, cx);
        if scene == "away" {
            project.folder = "/home/sam/billing".into();
        }
        if scene == "exception" {
            project.agents[0].name = "Antigravity".into();
            project.agents[0].holds = false;
        }
        if scene == "claude" {
            for entry in &mut project.entries {
                entry.agents = vec!["claude".into()];
            }
        }
        if scene == "full" {
            project.asks = false;
            project.held = false;
        }
        if scene == "several" {
            let ask = serde_json::from_value(kuvo::stand_in::redis_permission()).unwrap();
            card.take(kuvo_box::asks::Asks { asks: vec![ask], ..Default::default() }, cx);
        }
        card.take_project(project.clone(), cx);
        match scene {
            "allowed" | "kept-off" | "elsewhere" => {
                if scene != "elsewhere" {
                    card.project_moment("sending", cx);
                }
                project.asks = false;
                project.held = scene == "kept-off";
                for e in &mut project.entries {
                    e.state = if project.held { "no" } else { "yes" }.into();
                }
                card.take_project(project, cx);
            }
            "several" => card.show(1, cx),
            "folded" => card.fold(cx),
            _ => card.project_moment(scene, cx),
        }
    });
}

fn permissions(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let view = settings(w, "yours/permissions", window, cx);
    let mut choices = Choices::default();
    for (folder, name, allowed, unasked) in
        [(FOLDER, "preview", true, false), ("~/Projects/newsletter", "issues", false, false), ("~/Projects/recipes", "database", false, true)]
    {
        let saved =
            Saved { folder: folder.into(), project: folder.into(), name: Some(name.into()), allowed, unasked, digests: vec!["sample".into()] };
        choices.rows.insert(saved.folder.clone(), saved);
    }
    view.update(cx, |view, cx| view.show_project_choices(choices, cx));
}

pub(super) fn permission_state(w: &mut Workspace, state: &str, cx: &mut Context<Workspace>) {
    // The shared loading label otherwise waits for a slow read before it shows.
    if state == "loading" {
        cx.set_reduce_motion(true);
    }
    let page = w.area_view(w.area()).unwrap().read(cx).settings().unwrap().clone();
    page.update(cx, |view, cx| view.project_choice_moment(state, FOLDER, cx));
}

fn mixed_review(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let page = settings(w, "yours/permissions", window, cx);
    let mut project = sample("mixed");
    project.asks = false;
    for entry in &mut project.entries {
        entry.state = "no".into();
    }
    let digests = project.entries.iter().map(|entry| entry.digest.clone()).collect();
    let saved = Saved { folder: FOLDER.into(), project: FOLDER.into(), name: None, allowed: false, unasked: false, digests };
    let mut choices = Choices::default();
    choices.rows.insert(saved.folder.clone(), saved);
    page.update(cx, |view, cx| {
        view.show_project_choices(choices, cx);
        view.show_project_review(project, cx);
    });
}

fn unread_review(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    permissions(w, window, cx);
    let page = w.area_view(w.area()).unwrap().read(cx).settings().unwrap().clone();
    let project = Project {
        folder: "~/Projects/newsletter".into(),
        unread: Some("Couldn’t read your project choices.".into()),
        ..Project::default()
    };
    page.update(cx, |view, cx| view.show_project_review(project, cx));
}

fn review(w: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    permissions(w, window, cx);
    let page = w.area_view(w.area()).unwrap().read(cx).settings().unwrap().clone();
    let project = serde_json::from_value(json!({
        "folder":"~/Projects/newsletter", "held":true, "asks":false, "agents":[],
        "entries":[{"kind":"server","name":"issues","digest":"sample","what":"https://issues.example.org/tools","connects":true,
            "agents":["opencode"], "file":"opencode.json","state":"no","new":false}]
    }))
    .unwrap();
    page.update(cx, |view, cx| view.show_project_review(project, cx));
}
